//! Talking to the helper, for the host agent.

use std::io::{self, BufReader};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::proto::{MAX_REPLY, Reply, Request};
use crate::server::{read_line, send};

/// How long an answer may take. polkit may be waiting for the user to type a password.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("the network helper isn't running ({0}); run the setup to install it")]
    NotRunning(io::Error),
    #[error("the network helper stopped answering: {0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Denied(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Failed(String),
    #[error("the network helper's answer can't be read")]
    BadReply,
}

#[derive(Debug)]
pub struct Client {
    stream: BufReader<UnixStream>,
}

impl Client {
    pub fn connect(socket: &Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(socket).map_err(ClientError::NotRunning)?;
        stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        Ok(Self {
            stream: BufReader::new(stream),
        })
    }

    /// Sends `request` and waits for its answer.
    pub fn call(&mut self, request: &Request) -> Result<Value, ClientError> {
        send(self.stream.get_mut(), request)?;
        let line = read_line(&mut self.stream, MAX_REPLY)
            .map_err(|_| ClientError::BadReply)?
            .ok_or(ClientError::BadReply)?;
        match serde_json::from_slice::<Reply>(&line).map_err(|_| ClientError::BadReply)? {
            Reply::Ok { result } => Ok(result),
            Reply::Denied { message } => Err(ClientError::Denied(message)),
            Reply::Invalid { message } => Err(ClientError::Invalid(message)),
            Reply::Failed { message } => Err(ClientError::Failed(message)),
        }
    }
}
