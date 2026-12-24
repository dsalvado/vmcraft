//! A QMP (QEMU Machine Protocol) client.
//!
//! QMP is QEMU's JSON control channel: one JSON object per line in each direction.
//! QEMU greets the client, the client enables commands with `qmp_capabilities`, and
//! from then on each command gets a reply (`return` or `error`) carrying the command's
//! `id`. Events (`SHUTDOWN`, `STOP`, `DEVICE_DELETED`, ...) can arrive at any time,
//! including between a command and its reply.
//!
//! Command and reply types come from the `qapi` crate (generated from QEMU's own
//! schema). The transport is written here, because QMP replies are treated as hostile:
//!
//! - every line is capped at [`MAX_LINE`] bytes, and JSON nesting is capped by
//!   `serde_json`;
//! - reads and writes time out (set on the socket by [`Client::connect_unix`]);
//! - a reply must carry the id of the command waiting for it; late replies to commands
//!   that timed out are skipped, anything else stops the client ([`QmpError::Broken`])
//!   rather than guessing which reply belongs to which command;
//! - queued events are capped at [`MAX_QUEUED_EVENTS`]; the oldest are dropped and
//!   counted.
//!
//! The client is synchronous: one thread owns it per VM.
//!
//! [`ga`] is the guest agent's client, which shares QMP's framing.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};

use serde::Deserialize;
use serde_json::{Value, json};

pub use qapi;

pub mod ga;

/// The longest line accepted from QEMU. The largest normal reply, the full schema from
/// `query-qmp-schema`, is well under 1 MiB.
pub const MAX_LINE: usize = 8 * 1024 * 1024;
/// Events kept while nobody takes them.
pub const MAX_QUEUED_EVENTS: usize = 1024;

const READ_CHUNK: usize = 64 * 1024;

/// What went wrong talking to QEMU.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QmpError {
    #[error("QEMU did not answer in time")]
    Timeout,
    #[error("the connection to QEMU closed")]
    Closed,
    #[error("could not talk to QEMU: {0}")]
    Io(String),
    #[error("QEMU sent a line longer than {MAX_LINE} bytes")]
    LineTooLong,
    #[error("QEMU's greeting was not a QMP greeting: {0}")]
    Greeting(String),
    #[error("QEMU sent something unexpected: {0}")]
    Protocol(String),
    #[error("QEMU refused {command}: {desc} ({class})")]
    Command {
        command: String,
        class: String,
        desc: String,
    },
    #[error("QEMU's reply to {command} didn't have the expected shape: {message}")]
    Reply { command: String, message: String },
    #[error("{0:?} is not a valid QMP command name")]
    BadCommandName(String),
    #[error("the QMP connection is no longer usable: {0}")]
    Broken(String),
}

/// QEMU's version and offered capabilities, from its greeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Greeting {
    pub major: u32,
    pub minor: u32,
    pub micro: u32,
    /// The distribution's package string, such as `Debian 1:8.2.2+ds-0ubuntu1`.
    pub package: String,
    pub capabilities: Vec<String>,
}

/// An event from QEMU, with its data left as JSON so events this build doesn't know
/// still arrive.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: String,
    pub data: Value,
    pub seconds: i64,
    pub microseconds: i64,
}

impl Event {
    /// The event's data read as `T`.
    pub fn data_as<T: serde::de::DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_value(self.data.clone()).ok()
    }
}

/// A connected QMP client, past the greeting and with commands enabled.
#[derive(Debug)]
pub struct Client<S> {
    stream: S,
    buffer: Vec<u8>,
    next_id: u64,
    greeting: Greeting,
    events: VecDeque<Event>,
    dropped_events: u64,
    broken: Option<String>,
}

#[cfg(unix)]
impl Client<std::os::unix::net::UnixStream> {
    /// Connects to QEMU's QMP socket (`-qmp unix:<path>,server=on,wait=off`) and
    /// completes the handshake. `timeout` applies to every later read and write.
    pub fn connect_unix(
        path: &std::path::Path,
        timeout: std::time::Duration,
    ) -> Result<Self, QmpError> {
        let stream = std::os::unix::net::UnixStream::connect(path)
            .map_err(|e| QmpError::Io(format!("{}: {e}", path.display())))?;
        stream
            .set_read_timeout(Some(timeout))
            .and_then(|()| stream.set_write_timeout(Some(timeout)))
            .map_err(|e| QmpError::Io(e.to_string()))?;
        Self::handshake(stream)
    }

    /// Runs a command that may keep QEMU busy longer than the connection's usual
    /// timeout, such as `stop` or the end of a save, which flush the disks before QEMU
    /// answers: waits up to `timeout` for this reply, then restores the usual timeout.
    pub fn execute_raw_within(
        &mut self,
        name: &str,
        arguments: Value,
        timeout: std::time::Duration,
    ) -> Result<Value, QmpError> {
        let usual = self
            .stream
            .read_timeout()
            .map_err(|e| self.io_failure(&e))?;
        // A zero timeout means "block forever" to the OS.
        self.stream
            .set_read_timeout(Some(timeout.max(std::time::Duration::from_millis(1))))
            .map_err(|e| self.io_failure(&e))?;
        let reply = self.execute_raw(name, arguments);
        let restored = self.stream.set_read_timeout(usual);
        if let Err(e) = restored {
            return Err(self.io_failure(&e));
        }
        reply
    }

    /// The events QEMU has sent and nobody took, without waiting: what is queued, and
    /// whatever has arrived on the socket since. For a log that follows the VM between
    /// commands. Commands run one at a time, so nothing waiting there is a reply; a late
    /// reply to a command that timed out is dropped, as [`Client::next_event`] drops it.
    pub fn poll_events(&mut self) -> Result<Vec<Event>, QmpError> {
        self.check_usable()?;
        self.stream
            .set_nonblocking(true)
            .map_err(|e| self.io_failure(&e))?;
        let mut read_failure = None;
        let mut chunk = vec![0_u8; READ_CHUNK];
        while self.buffer.len() <= MAX_LINE {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    read_failure = Some(QmpError::Closed);
                    break;
                }
                Ok(read) => self
                    .buffer
                    .extend_from_slice(chunk.get(..read).unwrap_or_default()),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => {
                    read_failure = Some(self.io_failure(&e));
                    break;
                }
            }
        }
        self.stream
            .set_nonblocking(false)
            .map_err(|e| self.io_failure(&e))?;
        // Only whole lines: a line still arriving waits for the next poll.
        while self.buffer.contains(&b'\n') {
            let message = self.read_message()?;
            match classify(message)? {
                Message::Event(event) => self.queue(event),
                Message::Reply { id: Some(id), .. } if id < self.next_id => {}
                Message::Reply { .. } => {
                    return Err(self.break_with("a reply arrived with no command waiting"));
                }
            }
        }
        if let Some(failure) = read_failure {
            if matches!(failure, QmpError::Closed) {
                self.broken = Some("the connection closed".into());
            }
            // What arrived before the end is still given.
            if self.events.is_empty() {
                return Err(failure);
            }
        }
        Ok(self.take_events())
    }

    /// Runs command `name` with `fd` attached to it (`SCM_RIGHTS`), as `getfd` and
    /// `add-fd` take one: QEMU keeps its own copy, and the caller's stays open.
    pub fn execute_with_fd(
        &mut self,
        name: &str,
        arguments: Value,
        fd: std::os::fd::BorrowedFd<'_>,
    ) -> Result<Value, QmpError> {
        use std::io::IoSlice;
        use std::mem::MaybeUninit;

        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};

        if !matches!(name, "getfd" | "add-fd") {
            return Err(QmpError::BadCommandName(name.to_owned()));
        }
        let (id, line) = self.request(name, arguments)?;
        let fds = [fd];
        let mut space = [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !control.push(SendAncillaryMessage::ScmRights(&fds)) {
            return Err(QmpError::Io("no room to attach the file".into()));
        }
        let sent = rustix::net::sendmsg(
            &self.stream,
            &[IoSlice::new(&line)],
            &mut control,
            SendFlags::NOSIGNAL,
        )
        .map_err(|e| {
            let error = std::io::Error::from(e);
            self.io_failure(&error)
        })?;
        // The file went with the first bytes; the rest of the line follows plainly.
        self.write_all(line.get(sent..).unwrap_or_default())?;
        self.await_reply(id, name)
    }
}

impl<S: Read + Write> Client<S> {
    /// Reads QEMU's greeting from `stream` and enables commands. Any timeouts must
    /// already be set on the stream.
    pub fn handshake(stream: S) -> Result<Self, QmpError> {
        let mut client = Self {
            stream,
            buffer: Vec::new(),
            next_id: 0,
            greeting: Greeting {
                major: 0,
                minor: 0,
                micro: 0,
                package: String::new(),
                capabilities: Vec::new(),
            },
            events: VecDeque::new(),
            dropped_events: 0,
            broken: None,
        };
        let line = client.read_message()?;
        client.greeting = parse_greeting(line)?;
        client.execute(&qapi::qmp::qmp_capabilities { enable: None })?;
        Ok(client)
    }

    pub fn greeting(&self) -> &Greeting {
        &self.greeting
    }

    /// Runs a command from QEMU's schema and returns its typed reply.
    pub fn execute<C: qapi::Command>(&mut self, command: &C) -> Result<C::Ok, QmpError> {
        let arguments =
            serde_json::to_value(command).map_err(|e| QmpError::Protocol(e.to_string()))?;
        let reply = self.run(C::NAME, arguments)?;
        serde_json::from_value(reply).map_err(|e| QmpError::Reply {
            command: C::NAME.to_owned(),
            message: e.to_string(),
        })
    }

    /// Runs a command by name with JSON arguments, for commands newer than the schema
    /// this build knows.
    pub fn execute_raw(&mut self, name: &str, arguments: Value) -> Result<Value, QmpError> {
        let valid = (1..=64).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        if !valid {
            return Err(QmpError::BadCommandName(name.to_owned()));
        }
        self.run(name, arguments)
    }

    /// Events received so far, oldest first.
    pub fn take_events(&mut self) -> Vec<Event> {
        self.events.drain(..).collect()
    }

    /// Events dropped because nobody took them in time.
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events
    }

    /// The next event: a queued one, or the next to arrive (waiting up to the stream's
    /// read timeout).
    pub fn next_event(&mut self) -> Result<Event, QmpError> {
        if let Some(event) = self.events.pop_front() {
            return Ok(event);
        }
        loop {
            self.check_usable()?;
            let message = self.read_message()?;
            match classify(message)? {
                Message::Event(event) => return Ok(event),
                // A late reply to a command that timed out: nobody waits for it.
                Message::Reply { id: Some(id), .. } if id < self.next_id => {}
                Message::Reply { .. } => {
                    return Err(self.break_with("a reply arrived with no command waiting"));
                }
            }
        }
    }

    fn run(&mut self, name: &str, arguments: Value) -> Result<Value, QmpError> {
        let (id, line) = self.request(name, arguments)?;
        self.write_all(&line)?;
        self.await_reply(id, name)
    }

    /// The next command's id and its line, newline included.
    fn request(&mut self, name: &str, arguments: Value) -> Result<(u64, Vec<u8>), QmpError> {
        self.check_usable()?;
        let id = self.next_id;
        self.next_id = id.saturating_add(1);
        let mut request = serde_json::Map::new();
        request.insert("execute".into(), json!(name));
        if arguments.as_object().is_some_and(|a| !a.is_empty()) {
            request.insert("arguments".into(), arguments);
        }
        request.insert("id".into(), json!(id));
        let mut line =
            serde_json::to_vec(&request).map_err(|e| QmpError::Protocol(e.to_string()))?;
        line.push(b'\n');
        Ok((id, line))
    }

    /// Reads until the reply to command `id`, queueing events that come first.
    fn await_reply(&mut self, id: u64, name: &str) -> Result<Value, QmpError> {
        loop {
            let message = self.read_message()?;
            match classify(message)? {
                Message::Event(event) => self.queue(event),
                Message::Reply {
                    id: Some(reply_id),
                    result,
                } if reply_id == id => {
                    return result.map_err(|(class, desc)| QmpError::Command {
                        command: name.to_owned(),
                        class,
                        desc,
                    });
                }
                // A late reply to an earlier command that timed out.
                Message::Reply {
                    id: Some(reply_id), ..
                } if reply_id < id => {}
                Message::Reply {
                    id: reply_id,
                    result,
                } => {
                    let detail = match result {
                        Err((_, desc)) => desc,
                        Ok(_) => "a reply".to_owned(),
                    };
                    return Err(self.break_with(&format!(
                        "expected the reply to command {id}, got {detail} for {reply_id:?}"
                    )));
                }
            }
        }
    }

    fn queue(&mut self, event: Event) {
        if self.events.len() >= MAX_QUEUED_EVENTS {
            self.events.pop_front();
            self.dropped_events = self.dropped_events.saturating_add(1);
        }
        self.events.push_back(event);
    }

    fn check_usable(&self) -> Result<(), QmpError> {
        match &self.broken {
            Some(reason) => Err(QmpError::Broken(reason.clone())),
            None => Ok(()),
        }
    }

    fn break_with(&mut self, reason: &str) -> QmpError {
        self.broken = Some(reason.to_owned());
        QmpError::Protocol(reason.to_owned())
    }

    fn write_all(&mut self, bytes: &[u8]) -> Result<(), QmpError> {
        self.stream
            .write_all(bytes)
            .and_then(|()| self.stream.flush())
            .map_err(|e| self.io_failure(&e))
    }

    fn io_failure(&mut self, error: &std::io::Error) -> QmpError {
        match error.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => QmpError::Timeout,
            ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof => {
                self.broken = Some("the connection closed".into());
                QmpError::Closed
            }
            _ => QmpError::Io(error.to_string()),
        }
    }

    /// Reads one line and parses it as JSON.
    fn read_message(&mut self) -> Result<Value, QmpError> {
        loop {
            if let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
                let rest = self.buffer.split_off(end.saturating_add(1));
                let line = std::mem::replace(&mut self.buffer, rest);
                let text = line.trim_ascii();
                if text.is_empty() {
                    continue;
                }
                return serde_json::from_slice(text)
                    .map_err(|e| self.break_with(&format!("a line that isn't JSON ({e})")));
            }
            if self.buffer.len() > MAX_LINE {
                self.broken = Some("a line was too long".into());
                return Err(QmpError::LineTooLong);
            }
            let mut chunk = vec![0_u8; READ_CHUNK];
            let read = match self.stream.read(&mut chunk) {
                Ok(0) => {
                    self.broken = Some("the connection closed".into());
                    return Err(QmpError::Closed);
                }
                Ok(read) => read,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(self.io_failure(&e)),
            };
            self.buffer
                .extend_from_slice(chunk.get(..read).unwrap_or_default());
        }
    }
}

enum Message {
    Reply {
        id: Option<u64>,
        result: Result<Value, (String, String)>,
    },
    Event(Event),
}

fn classify(message: Value) -> Result<Message, QmpError> {
    let Value::Object(mut object) = message else {
        return Err(QmpError::Protocol(
            "a message that isn't a JSON object".into(),
        ));
    };
    if let Some(name) = object
        .get("event")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        let timestamp = object.get("timestamp");
        let number = |key: &str| {
            timestamp
                .and_then(|t| t.get(key))
                .and_then(Value::as_i64)
                .unwrap_or(0)
        };
        return Ok(Message::Event(Event {
            seconds: number("seconds"),
            microseconds: number("microseconds"),
            data: object.remove("data").unwrap_or(Value::Null),
            name,
        }));
    }
    let id = object.get("id").and_then(Value::as_u64);
    if let Some(value) = object.remove("return") {
        return Ok(Message::Reply {
            id,
            result: Ok(value),
        });
    }
    if let Some(error) = object.get("error") {
        let text = |key: &str| {
            error
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(1000)
                .collect::<String>()
        };
        return Ok(Message::Reply {
            id,
            result: Err((text("class"), text("desc"))),
        });
    }
    Err(QmpError::Protocol(
        "a message that is neither a reply nor an event".into(),
    ))
}

fn parse_greeting(message: Value) -> Result<Greeting, QmpError> {
    #[derive(Deserialize)]
    struct Wire {
        #[serde(rename = "QMP")]
        qmp: Qmp,
    }
    #[derive(Deserialize)]
    struct Qmp {
        version: Version,
        capabilities: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Version {
        qemu: Numbers,
        package: String,
    }
    #[derive(Deserialize)]
    struct Numbers {
        major: u32,
        minor: u32,
        micro: u32,
    }
    let wire: Wire =
        serde_json::from_value(message).map_err(|e| QmpError::Greeting(e.to_string()))?;
    Ok(Greeting {
        major: wire.qmp.version.qemu.major,
        minor: wire.qmp.version.qemu.minor,
        micro: wire.qmp.version.qemu.micro,
        package: wire.qmp.version.package.chars().take(200).collect(),
        capabilities: wire.qmp.capabilities.into_iter().take(32).collect(),
    })
}
