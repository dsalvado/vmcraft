//! A front end's side of the control channel.

use std::io::{BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use engine::commands::{Availability, CommandError};
use serde_json::{Map, Value, json};

use crate::protocol::{
    MAX_REPLY, PROTOCOL, availability_from_json, error_from_json, read_line, receive_with_file,
};

/// How long a reply may take. Powering a VM off waits for QEMU to exit.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("can't reach the host agent: {0}")]
    Io(#[from] std::io::Error),
    #[error("the host agent sent a bad reply: {0}")]
    BadReply(String),
    #[error("the host agent refused the request: {0}")]
    Refused(String),
    #[error(
        "the host agent speaks protocol {0}, but this program needs {PROTOCOL}; update both together"
    )]
    Protocol(u64),
}

impl ClientError {
    /// No agent is running: there is no socket, or nothing listens on it.
    pub fn is_absent(&self) -> bool {
        matches!(self, Self::Io(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused))
    }
}

impl From<ClientError> for CommandError {
    fn from(error: ClientError) -> Self {
        CommandError::Failed(error.to_string())
    }
}

/// A connection to the host agent.
#[derive(Debug)]
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
    /// The agent's version, from the handshake.
    pub agent_version: String,
}

impl Client {
    /// Connects and checks the agent speaks this program's protocol.
    pub fn connect(socket: &Path) -> Result<Self, ClientError> {
        let writer = UnixStream::connect(socket)?;
        writer.set_read_timeout(Some(REPLY_TIMEOUT))?;
        writer.set_write_timeout(Some(WRITE_TIMEOUT))?;
        let reader = BufReader::new(writer.try_clone()?);
        let mut client = Self {
            reader,
            writer,
            next_id: 1,
            agent_version: String::new(),
        };
        let hello = client
            .call("hello", None, None)?
            .map_err(|e| ClientError::Refused(error_from_json(&e).to_string()))?;
        match hello.get("protocol").and_then(Value::as_u64) {
            Some(PROTOCOL) => {}
            Some(other) => return Err(ClientError::Protocol(other)),
            None => return Err(ClientError::BadReply("no protocol version".into())),
        }
        client.agent_version = hello
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .chars()
            .take(64)
            .collect();
        Ok(client)
    }

    /// Runs a command in the agent.
    pub fn run(
        &mut self,
        command: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Value, CommandError> {
        self.call("run", Some(command), Some(arguments))?
            .map_err(|e| error_from_json(&e))
    }

    pub fn availability(
        &mut self,
        command: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Availability, ClientError> {
        let value = self
            .call("availability", Some(command), Some(arguments))?
            .map_err(|e| ClientError::Refused(error_from_json(&e).to_string()))?;
        availability_from_json(&value)
            .ok_or_else(|| ClientError::BadReply("unknown availability".into()))
    }

    /// A D-Bus connection to the display of the VM at `bundle`, which the agent runs:
    /// the socket comes attached to the reply ([`engine::Engine::open_display`]).
    pub fn open_display(&mut self, bundle: &Path) -> Result<UnixStream, ClientError> {
        self.open_socket("display", bundle)
    }

    /// A connection to the VNC server of the VM at `bundle`, which the agent runs
    /// ([`engine::Engine::open_vnc`]).
    pub fn open_vnc(&mut self, bundle: &Path) -> Result<UnixStream, ClientError> {
        self.open_socket("vnc", bundle)
    }

    /// A connection to the serial port of the VM at `bundle`, which the agent runs
    /// ([`engine::Engine::open_serial`]).
    pub fn open_serial(&mut self, bundle: &Path) -> Result<UnixStream, ClientError> {
        self.open_socket("serial", bundle)
    }

    /// Asks for `method`'s socket for the VM at `bundle`; it comes attached to the reply.
    fn open_socket(&mut self, method: &str, bundle: &Path) -> Result<UnixStream, ClientError> {
        if !self.reader.buffer().is_empty() {
            return Err(ClientError::BadReply(
                "the agent sent more than was asked for".into(),
            ));
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let bundle = bundle
            .to_str()
            .ok_or_else(|| ClientError::Refused("the bundle's path is not UTF-8".into()))?;
        let request = json!({"id": id, "method": method, "arguments": {"bundle": bundle}});
        let mut line =
            serde_json::to_vec(&request).map_err(|e| ClientError::BadReply(e.to_string()))?;
        line.push(b'\n');
        self.writer.write_all(&line)?;
        self.writer.flush()?;

        // The socket comes with the reply's first bytes, which a plain read would drop.
        let mut first = vec![0_u8; 64 * 1024];
        let (read, file) = receive_with_file(self.reader.get_ref(), &mut first)?;
        if read == 0 {
            return Err(ClientError::BadReply(
                "the agent closed the connection".into(),
            ));
        }
        first.truncate(read);
        let line = if first.ends_with(b"\n") {
            first.pop();
            first
        } else {
            let mut whole = std::io::Read::chain(&first[..], &mut self.reader);
            read_line(&mut whole, MAX_REPLY)?
                .ok_or_else(|| ClientError::BadReply("the agent closed the connection".into()))?
        };
        let reply: Value =
            serde_json::from_slice(&line).map_err(|e| ClientError::BadReply(e.to_string()))?;
        if let Some(error) = reply.get("error") {
            return Err(ClientError::Refused(error_from_json(error).to_string()));
        }
        if reply.get("id") != Some(&json!(id)) || reply.get("result").is_none() {
            return Err(ClientError::BadReply(format!("not the reply to {method}")));
        }
        file.map(UnixStream::from)
            .ok_or_else(|| ClientError::BadReply(format!("the {method} socket didn't come")))
    }

    /// Every command the agent offers, as [`engine::commands::Registry::describe`].
    pub fn describe(&mut self) -> Result<Value, ClientError> {
        self.call("describe", None, None)?
            .map_err(|e| ClientError::Refused(error_from_json(&e).to_string()))
    }

    /// One request and its reply: `Ok(Ok(result))`, or `Ok(Err(error))` when the agent
    /// answered with an error.
    fn call(
        &mut self,
        method: &str,
        command: Option<&str>,
        arguments: Option<&Map<String, Value>>,
    ) -> Result<Result<Value, Value>, ClientError> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let mut request = json!({"id": id, "method": method});
        if let Some(object) = request.as_object_mut() {
            if let Some(command) = command {
                object.insert("command".into(), Value::String(command.into()));
            }
            if let Some(arguments) = arguments {
                object.insert("arguments".into(), Value::Object(arguments.clone()));
            }
        }
        let mut line =
            serde_json::to_vec(&request).map_err(|e| ClientError::BadReply(e.to_string()))?;
        line.push(b'\n');
        self.writer.write_all(&line)?;
        self.writer.flush()?;

        let line = read_line(&mut self.reader, MAX_REPLY)?
            .ok_or_else(|| ClientError::BadReply("the agent closed the connection".into()))?;
        let reply: Value =
            serde_json::from_slice(&line).map_err(|e| ClientError::BadReply(e.to_string()))?;
        if reply.get("id") != Some(&json!(id)) {
            // A bad request is answered with a null id; report its message.
            if let Some(error) = reply.get("error") {
                return Ok(Err(error.clone()));
            }
            return Err(ClientError::BadReply(
                "the reply is for another request".into(),
            ));
        }
        match (reply.get("result"), reply.get("error")) {
            (Some(result), None) => Ok(Ok(result.clone())),
            (None, Some(error)) => Ok(Err(error.clone())),
            _ => Err(ClientError::BadReply("neither result nor error".into())),
        }
    }
}
