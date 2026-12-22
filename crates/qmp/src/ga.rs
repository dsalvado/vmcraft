//! A QEMU guest agent client.
//!
//! The guest agent (`qemu-ga`) runs inside the guest and answers on a virtio-serial port
//! that QEMU exposes on the host as a socket. Its protocol is QMP's framing, one JSON
//! object per line, without a greeting or command ids. A client can't tell a late reply
//! from the one it waits for, so every session starts with `guest-sync-delimited`: the
//! client sends a 0xFF byte (the agent resets its parser on it) and a random id; the
//! agent answers with a 0xFF byte and that id, and everything before it is stale.
//!
//! Everything from the guest is hostile, and the guest may not answer at all (no agent
//! installed, the guest booting or hung):
//!
//! - lines are capped at [`MAX_LINE`] bytes, and stale bytes before the sync at
//!   [`MAX_STALE`];
//! - each call has one deadline for all its reads, so a guest trickling bytes can't
//!   stretch it;
//! - replies are parsed into small typed shapes with caps on counts and string lengths;
//!   unknown fields are ignored, malformed entries dropped.

use std::io::{ErrorKind, Read, Write};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

/// The longest line accepted from the guest.
pub const MAX_LINE: usize = 1024 * 1024;
/// Stale bytes skipped while waiting for the sync reply.
pub const MAX_STALE: usize = 4 * 1024 * 1024;
/// Network interfaces kept from one reply.
pub const MAX_INTERFACES: usize = 64;
/// Addresses kept per interface.
pub const MAX_ADDRESSES: usize = 64;

const DELIMITER: u8 = 0xFF;
const READ_CHUNK: usize = 16 * 1024;
const MAX_TEXT: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GaError {
    #[error("the guest agent did not answer in time; is it installed and running in the guest?")]
    NoAnswer,
    #[error("the connection to the guest agent closed")]
    Closed,
    #[error("could not talk to the guest agent: {0}")]
    Io(String),
    #[error("the guest agent sent a line longer than {MAX_LINE} bytes")]
    LineTooLong,
    #[error("the guest agent sent something unexpected: {0}")]
    Protocol(String),
    #[error("the guest agent refused {command}: {desc} ({class})")]
    Command {
        command: String,
        class: String,
        desc: String,
    },
}

/// A stream that can bound its next read; implemented for Unix sockets, and by tests.
pub trait Timed: Read + Write {
    fn set_read_deadline(&mut self, left: Duration) -> std::io::Result<()>;
}

#[cfg(unix)]
impl Timed for std::os::unix::net::UnixStream {
    fn set_read_deadline(&mut self, left: Duration) -> std::io::Result<()> {
        // A zero timeout means "block forever" to the OS.
        self.set_read_timeout(Some(left.max(Duration::from_millis(1))))
    }
}

/// A guest agent session, synchronised and ready for commands.
#[derive(Debug)]
pub struct GuestAgent<S> {
    stream: S,
    buffer: Vec<u8>,
    timeout: Duration,
}

#[cfg(unix)]
impl GuestAgent<std::os::unix::net::UnixStream> {
    /// Connects to the guest agent's socket and synchronises. `timeout` bounds each
    /// call, the sync included.
    pub fn connect_unix(path: &std::path::Path, timeout: Duration) -> Result<Self, GaError> {
        let stream = std::os::unix::net::UnixStream::connect(path)
            .map_err(|e| GaError::Io(format!("{}: {e}", path.display())))?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|e| GaError::Io(e.to_string()))?;
        Self::sync(stream, timeout, rand_id())
    }
}

impl<S: Timed> GuestAgent<S> {
    /// Synchronises with the agent on `stream` using `id`; replies to anything sent
    /// before are skipped.
    pub fn sync(stream: S, timeout: Duration, id: u32) -> Result<Self, GaError> {
        let mut agent = Self {
            stream,
            buffer: Vec::new(),
            timeout,
        };
        let deadline = Instant::now() + timeout;
        let mut request = vec![DELIMITER];
        request.extend(request_line("guest-sync-delimited", &json!({"id": id}))?);
        agent.write(&request)?;
        // Skip to the agent's delimiter, then to the reply carrying our id: a reply to a
        // sync sent by an earlier session that timed out may come first.
        let mut skipped = 0_usize;
        loop {
            match agent.buffer.iter().position(|&b| b == DELIMITER) {
                Some(at) => {
                    agent.buffer.drain(..=at);
                    break;
                }
                None => {
                    skipped = skipped.saturating_add(agent.buffer.len());
                    agent.buffer.clear();
                    if skipped > MAX_STALE {
                        return Err(GaError::Protocol("too much output before the sync".into()));
                    }
                    agent.fill(deadline)?;
                }
            }
        }
        loop {
            let reply = agent.read_line(deadline)?;
            match reply.get("return").and_then(Value::as_u64) {
                Some(got) if got == u64::from(id) => return Ok(agent),
                // A stale sync reply: keep looking.
                Some(_) => {}
                None => {
                    return Err(GaError::Protocol(
                        "the sync reply did not carry an id".into(),
                    ));
                }
            }
        }
    }

    /// Runs `name` with `arguments` and returns its `return` value.
    pub fn execute(&mut self, name: &str, arguments: &Value) -> Result<Value, GaError> {
        let deadline = Instant::now() + self.timeout;
        let line = request_line(name, arguments)?;
        self.write(&line)?;
        let mut reply = self.read_line(deadline)?;
        if let Some(value) = reply.get_mut("return") {
            return Ok(value.take());
        }
        if let Some(error) = reply.get("error") {
            let text = |key: &str| {
                error
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(1000)
                    .collect::<String>()
            };
            return Err(GaError::Command {
                command: name.to_owned(),
                class: text("class"),
                desc: text("desc"),
            });
        }
        Err(GaError::Protocol(
            "a reply with neither return nor error".into(),
        ))
    }

    /// Checks the agent answers.
    pub fn ping(&mut self) -> Result<(), GaError> {
        self.execute("guest-ping", &json!({})).map(|_| ())
    }

    /// Asks the guest OS to restart. The agent answers only a refusal: silence, or a
    /// closed connection, means the guest is on its way down.
    pub fn restart(&mut self) -> Result<(), GaError> {
        match self.execute("guest-shutdown", &json!({"mode": "reboot"})) {
            Ok(_) | Err(GaError::NoAnswer | GaError::Closed) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// The agent's version.
    pub fn info(&mut self) -> Result<AgentInfo, GaError> {
        let reply = self.execute("guest-info", &json!({}))?;
        Ok(AgentInfo {
            version: reply
                .get("version")
                .and_then(Value::as_str)
                .map(clip)
                .unwrap_or_default(),
        })
    }

    /// The guest's network interfaces as it reports them.
    pub fn interfaces(&mut self) -> Result<Vec<Interface>, GaError> {
        let reply = self.execute("guest-network-get-interfaces", &json!({}))?;
        Ok(parse_interfaces(&reply))
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), GaError> {
        self.stream
            .write_all(bytes)
            .and_then(|()| self.stream.flush())
            .map_err(|e| failure(&e))
    }

    /// Reads more bytes, waiting until `deadline` at most.
    fn fill(&mut self, deadline: Instant) -> Result<(), GaError> {
        loop {
            let left = deadline
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
                .ok_or(GaError::NoAnswer)?;
            self.stream
                .set_read_deadline(left)
                .map_err(|e| GaError::Io(e.to_string()))?;
            let mut chunk = vec![0_u8; READ_CHUNK];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(GaError::Closed),
                Ok(read) => {
                    self.buffer
                        .extend_from_slice(chunk.get(..read).unwrap_or_default());
                    return Ok(());
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(failure(&e)),
            }
        }
    }

    /// Reads one non-empty line and parses it as a JSON object.
    fn read_line(&mut self, deadline: Instant) -> Result<Value, GaError> {
        loop {
            if let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
                let rest = self.buffer.split_off(end.saturating_add(1));
                let line = std::mem::replace(&mut self.buffer, rest);
                let text = line.trim_ascii();
                if text.is_empty() {
                    continue;
                }
                let value: Value = serde_json::from_slice(text)
                    .map_err(|e| GaError::Protocol(format!("a line that isn't JSON ({e})")))?;
                if !value.is_object() {
                    return Err(GaError::Protocol("a reply that isn't an object".into()));
                }
                return Ok(value);
            }
            if self.buffer.len() > MAX_LINE {
                return Err(GaError::LineTooLong);
            }
            self.fill(deadline)?;
        }
    }
}

fn failure(error: &std::io::Error) -> GaError {
    match error.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => GaError::NoAnswer,
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof => {
            GaError::Closed
        }
        _ => GaError::Io(error.to_string()),
    }
}

fn request_line(name: &str, arguments: &Value) -> Result<Vec<u8>, GaError> {
    let mut request = serde_json::Map::new();
    request.insert("execute".into(), json!(name));
    if arguments.as_object().is_some_and(|a| !a.is_empty()) {
        request.insert("arguments".into(), arguments.clone());
    }
    let mut line = serde_json::to_vec(&request).map_err(|e| GaError::Protocol(e.to_string()))?;
    line.push(b'\n');
    Ok(line)
}

/// A sync id that differs between sessions, so a reply left over from an earlier
/// session is never taken for this one's.
fn rand_id() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    nanos ^ std::process::id().rotate_left(16)
}

fn clip(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect()
}

/// What the agent says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentInfo {
    pub version: String,
}

/// A guest network interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    /// The MAC address, lowercase with colons, when the guest gives a valid one.
    pub mac: Option<String>,
    pub addresses: Vec<Address>,
}

/// An address on a guest interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub ip: IpAddr,
    pub prefix: u8,
}

/// The interfaces in a `guest-network-get-interfaces` reply, capped and checked:
/// addresses that don't parse or whose prefix doesn't fit are left out.
pub fn parse_interfaces(reply: &Value) -> Vec<Interface> {
    #[derive(Deserialize)]
    struct WireInterface {
        #[serde(default)]
        name: Value,
        #[serde(default, rename = "hardware-address")]
        mac: Value,
        #[serde(default, rename = "ip-addresses")]
        addresses: Value,
    }
    let Some(list) = reply.as_array() else {
        return Vec::new();
    };
    list.iter()
        .take(MAX_INTERFACES)
        .filter_map(|item| WireInterface::deserialize(item).ok())
        .map(|wire| Interface {
            name: wire.name.as_str().map(clip).unwrap_or_default(),
            mac: wire.mac.as_str().and_then(normal_mac),
            addresses: wire
                .addresses
                .as_array()
                .map(|list| {
                    list.iter()
                        .take(MAX_ADDRESSES)
                        .filter_map(parse_address)
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect()
}

fn parse_address(item: &Value) -> Option<Address> {
    let text = item.get("ip-address")?.as_str()?;
    if text.len() > 64 {
        return None;
    }
    // IPv6 link-local addresses may carry a zone (`fe80::1%eth0`).
    let ip: IpAddr = text.split('%').next()?.parse().ok()?;
    let prefix = u8::try_from(item.get("prefix")?.as_u64()?).ok()?;
    let fits = match ip {
        IpAddr::V4(_) => prefix <= 32,
        IpAddr::V6(_) => prefix <= 128,
    };
    fits.then_some(Address { ip, prefix })
}

/// `text` as a MAC address, lowercase with colons, if it is one.
pub fn normal_mac(text: &str) -> Option<String> {
    let parts: Vec<&str> = text.split([':', '-']).collect();
    let valid = parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
    valid.then(|| parts.join(":").to_ascii_lowercase())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    /// A guest agent made of canned bytes: each read returns the next chunk, then times
    /// out. Writes are kept.
    #[derive(Debug)]
    struct Script {
        chunks: VecDeque<Vec<u8>>,
        written: Vec<u8>,
    }

    impl Script {
        fn new(chunks: &[&[u8]]) -> Self {
            Self {
                chunks: chunks.iter().map(|c| c.to_vec()).collect(),
                written: Vec::new(),
            }
        }
    }

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.chunks.pop_front() {
                Some(chunk) => {
                    let n = chunk.len().min(buf.len());
                    buf[..n].copy_from_slice(&chunk[..n]);
                    if n < chunk.len() {
                        self.chunks.push_front(chunk[n..].to_vec());
                    }
                    Ok(n)
                }
                None => Err(std::io::Error::new(ErrorKind::WouldBlock, "no data")),
            }
        }
    }

    impl Write for Script {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Timed for Script {
        fn set_read_deadline(&mut self, _left: Duration) -> std::io::Result<()> {
            Ok(())
        }
    }

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn sync_skips_stale_output_and_replies() {
        let script = Script::new(&[
            b"{\"return\": {}}\n garbage",
            b"\xff{\"return\": 6}\n",
            b"{\"return\": 7}\n",
        ]);
        let agent = GuestAgent::sync(script, SECOND, 7).unwrap();
        assert_eq!(
            agent.stream.written[0], 0xFF,
            "the agent's parser is reset first"
        );
        let sent = String::from_utf8_lossy(&agent.stream.written[1..]).into_owned();
        assert!(sent.contains("\"guest-sync-delimited\""), "{sent}");
        assert!(sent.contains("\"id\":7"), "{sent}");
    }

    #[test]
    fn a_silent_guest_times_out() {
        let error = GuestAgent::sync(Script::new(&[]), SECOND, 1).unwrap_err();
        assert_eq!(error, GaError::NoAnswer);
    }

    #[test]
    fn a_restart_takes_silence_as_yes_and_reports_a_refusal() {
        let mut silent =
            GuestAgent::sync(Script::new(&[b"\xff{\"return\": 1}\n"]), SECOND, 1).unwrap();
        assert_eq!(silent.restart(), Ok(()));
        let sent = String::from_utf8_lossy(&silent.stream.written[1..]).into_owned();
        assert!(sent.contains("\"guest-shutdown\""), "{sent}");
        assert!(sent.contains("\"mode\":\"reboot\""), "{sent}");

        let mut refusing = GuestAgent::sync(
            Script::new(&[
                b"\xff{\"return\": 1}\n",
                b"{\"error\": {\"class\": \"GenericError\", \"desc\": \"not allowed\"}}\n",
            ]),
            SECOND,
            1,
        )
        .unwrap();
        assert!(matches!(
            refusing.restart(),
            Err(GaError::Command { desc, .. }) if desc == "not allowed"
        ));
    }

    #[test]
    fn a_closed_port_is_reported() {
        #[derive(Debug)]
        struct Closed;
        impl Read for Closed {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Ok(0)
            }
        }
        impl Write for Closed {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl Timed for Closed {
            fn set_read_deadline(&mut self, _: Duration) -> std::io::Result<()> {
                Ok(())
            }
        }
        assert_eq!(
            GuestAgent::sync(Closed, SECOND, 1).unwrap_err(),
            GaError::Closed
        );
    }

    #[test]
    fn endless_output_without_a_delimiter_is_refused() {
        let big = vec![b'x'; MAX_STALE / 4 + 1];
        let chunks: Vec<&[u8]> = (0..5).map(|_| big.as_slice()).collect();
        let error = GuestAgent::sync(Script::new(&chunks), SECOND, 1).unwrap_err();
        assert!(matches!(error, GaError::Protocol(_)), "{error:?}");
    }

    #[test]
    fn an_overlong_line_is_refused() {
        let mut long = vec![0xFF];
        long.extend(vec![b'{'; MAX_LINE + 2]);
        let error = GuestAgent::sync(Script::new(&[&long]), SECOND, 1).unwrap_err();
        assert_eq!(error, GaError::LineTooLong);
    }

    #[test]
    fn commands_return_values_and_errors() {
        let script = Script::new(&[
            b"\xff{\"return\": 3}\n",
            b"{\"return\": {\"version\": \"8.2.2\\u0007\"}}\n",
            b"{\"error\": {\"class\": \"CommandNotFound\", \"desc\": \"no\"}}\n",
        ]);
        let mut agent = GuestAgent::sync(script, SECOND, 3).unwrap();
        assert_eq!(
            agent.info().unwrap().version,
            "8.2.2",
            "control characters dropped"
        );
        assert_eq!(
            agent.ping().unwrap_err(),
            GaError::Command {
                command: "guest-ping".into(),
                class: "CommandNotFound".into(),
                desc: "no".into()
            }
        );
    }

    #[test]
    fn interfaces_are_parsed_and_checked() {
        let reply = json!([
            {
                "name": "eth0",
                "hardware-address": "52:54:00:AB:cd:01",
                "ip-addresses": [
                    {"ip-address-type": "ipv4", "ip-address": "10.0.2.15", "prefix": 24},
                    {"ip-address-type": "ipv6", "ip-address": "fe80::1%eth0", "prefix": 64},
                    {"ip-address-type": "ipv4", "ip-address": "10.0.2.16", "prefix": 33},
                    {"ip-address-type": "ipv4", "ip-address": "not an address", "prefix": 8},
                    {"ip-address-type": "ipv4", "ip-address": "1.2.3.4"}
                ]
            },
            {"name": "lo", "hardware-address": "00:00:00:00:00:00:00"},
            "not an object",
            {"name": 5}
        ]);
        let interfaces = parse_interfaces(&reply);
        assert_eq!(interfaces.len(), 3);
        assert_eq!(interfaces[0].mac.as_deref(), Some("52:54:00:ab:cd:01"));
        let ips: Vec<String> = interfaces[0]
            .addresses
            .iter()
            .map(|a| format!("{}/{}", a.ip, a.prefix))
            .collect();
        assert_eq!(ips, ["10.0.2.15/24", "fe80::1/64"]);
        assert_eq!(interfaces[1].mac, None, "seven bytes is no MAC");
        assert_eq!(interfaces[2].name, "", "a name that isn't text is dropped");
        assert!(parse_interfaces(&json!({"x": 1})).is_empty());
    }

    #[test]
    fn huge_replies_are_capped() {
        let address = json!({"ip-address": "10.0.0.1", "prefix": 8});
        let interface = json!({"name": "e", "ip-addresses": vec![address; 1000]});
        let interfaces = parse_interfaces(&json!(vec![interface; 1000]));
        assert_eq!(interfaces.len(), MAX_INTERFACES);
        assert_eq!(interfaces[0].addresses.len(), MAX_ADDRESSES);
    }
}
