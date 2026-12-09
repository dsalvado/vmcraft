//! Talking to the helper, for the host agent.

use std::io::{self, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::proto::{MAX_REPLY, Reply, Request};
use crate::server::send;
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};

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
    stream: UnixStream,
    /// What was read past the last reply line.
    buffer: Vec<u8>,
    /// Devices that came with the reply being read.
    devices: Vec<OwnedFd>,
}

/// The most devices one read takes; more are closed by the kernel.
const MAX_DEVICES: usize = 4;

impl Client {
    pub fn connect(socket: &Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(socket).map_err(ClientError::NotRunning)?;
        stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        Ok(Self {
            stream,
            buffer: Vec::new(),
            devices: Vec::new(),
        })
    }

    pub fn call(&mut self, request: &Request) -> Result<Value, ClientError> {
        self.call_with_device(request).map(|(result, _)| result)
    }

    /// Sends `request`, returning the result and the device that came with it, if any
    /// (`macvtap.create`'s).
    pub fn call_with_device(
        &mut self,
        request: &Request,
    ) -> Result<(Value, Option<OwnedFd>), ClientError> {
        self.devices.clear();
        send(&mut self.stream, request)?;
        let line = self.read_line()?;
        let device = self.devices.pop();
        self.devices.clear();
        match serde_json::from_slice::<Reply>(&line).map_err(|_| ClientError::BadReply)? {
            Reply::Ok { result } => Ok((result, device)),
            Reply::Denied { message } => Err(ClientError::Denied(message)),
            Reply::Invalid { message } => Err(ClientError::Invalid(message)),
            Reply::Failed { message } => Err(ClientError::Failed(message)),
        }
    }

    /// One reply line, keeping any devices sent with it. Every read takes ancillary
    /// data, so a device is never lost to a plain read.
    fn read_line(&mut self) -> Result<Vec<u8>, ClientError> {
        loop {
            if let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
                let rest = self.buffer.split_off(end.saturating_add(1));
                let mut line = std::mem::replace(&mut self.buffer, rest);
                line.pop();
                return Ok(line);
            }
            if self.buffer.len() > MAX_REPLY {
                return Err(ClientError::BadReply);
            }
            let mut chunk = [0_u8; 8192];
            let mut space =
                [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(MAX_DEVICES))];
            let mut control = RecvAncillaryBuffer::new(&mut space);
            let received = rustix::net::recvmsg(
                &self.stream,
                &mut [IoSliceMut::new(&mut chunk)],
                &mut control,
                RecvFlags::CMSG_CLOEXEC,
            )
            .map_err(io::Error::from)?;
            for message in control.drain() {
                if let RecvAncillaryMessage::ScmRights(devices) = message {
                    self.devices.extend(devices);
                }
            }
            if received.bytes == 0 {
                return Err(ClientError::BadReply);
            }
            self.buffer
                .extend_from_slice(chunk.get(..received.bytes).unwrap_or_default());
        }
    }
}
