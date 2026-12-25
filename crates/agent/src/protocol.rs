//! The wire format: lines of JSON, and command errors as JSON.

use std::io::{self, BufRead, ErrorKind};

use engine::commands::{Availability, CommandError};
use serde_json::{Value, json};

/// Changes when a request or reply changes incompatibly.
pub const PROTOCOL: u64 = 1;

/// The longest request line the agent reads.
pub const MAX_REQUEST: usize = 1 << 20;

/// The longest reply line a client reads (`describe` and `vm.info` are the large ones).
pub const MAX_REPLY: usize = 16 << 20;

/// Reads one line without its newline, refusing lines longer than `max` bytes before
/// reading them whole. `Ok(None)` at the end of the stream.
pub fn read_line(reader: &mut impl BufRead, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "the line has no end",
                ))
            };
        }
        let (part, newline) = match buffer.iter().position(|b| *b == b'\n') {
            Some(end) => (buffer.split_at(end).0, true),
            None => (buffer, false),
        };
        if line.len().saturating_add(part.len()) > max {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "the line is too long",
            ));
        }
        line.extend_from_slice(part);
        let used = part.len() + usize::from(newline);
        reader.consume(used);
        if newline {
            return Ok(Some(line));
        }
    }
}

/// Writes `line` with `file` attached to its first bytes (`SCM_RIGHTS`), as the reply
/// to `display` carries the console's socket.
pub fn send_line_with_file(
    stream: &mut std::os::unix::net::UnixStream,
    line: &[u8],
    file: std::os::fd::BorrowedFd<'_>,
) -> io::Result<()> {
    use std::io::{IoSlice, Write};
    use std::mem::MaybeUninit;

    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};

    let files = [file];
    let mut space = [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !control.push(SendAncillaryMessage::ScmRights(&files)) {
        return Err(io::Error::other("no room to attach the file"));
    }
    let sent = rustix::net::sendmsg(
        &*stream,
        &[IoSlice::new(line)],
        &mut control,
        SendFlags::NOSIGNAL,
    )?;
    stream.write_all(line.get(sent..).unwrap_or_default())?;
    stream.flush()
}

/// Reads what is waiting on `stream` into `buffer`, with the file attached to it if
/// any: `(bytes read, file)`. Extra files, which a well-behaved agent never sends, are
/// closed. Files arrive close-on-exec.
pub fn receive_with_file(
    stream: &std::os::unix::net::UnixStream,
    buffer: &mut [u8],
) -> io::Result<(usize, Option<std::os::fd::OwnedFd>)> {
    use std::io::IoSliceMut;
    use std::mem::MaybeUninit;

    use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};

    let mut space = [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(4))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let received = rustix::net::recvmsg(
        stream,
        &mut [IoSliceMut::new(buffer)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    let mut file = None;
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(files) = message {
            for received in files {
                if file.is_none() {
                    file = Some(received);
                }
            }
        }
    }
    Ok((received.bytes, file))
}

/// Error codes, for clients to act on; the message is for people.
pub mod code {
    pub const UNKNOWN: &str = "unknown";
    pub const NOT_IMPLEMENTED: &str = "not-implemented";
    pub const DISABLED: &str = "disabled";
    pub const BAD_ARGUMENTS: &str = "bad-arguments";
    pub const FAILED: &str = "failed";
    /// The request itself was malformed.
    pub const BAD_REQUEST: &str = "bad-request";
}

pub fn error_to_json(error: &CommandError) -> Value {
    let message = error.to_string();
    match error {
        CommandError::Unknown(id) => {
            json!({"code": code::UNKNOWN, "message": message, "command": id})
        }
        CommandError::NotImplemented { id, planned } => json!({
            "code": code::NOT_IMPLEMENTED, "message": message, "command": id, "planned": planned,
        }),
        CommandError::Disabled(reason) => json!({"code": code::DISABLED, "message": reason}),
        CommandError::BadArguments(problems) => {
            json!({"code": code::BAD_ARGUMENTS, "message": message, "problems": problems})
        }
        CommandError::Failed(reason) => match engine::problems::explained(reason) {
            Some(problem) => json!({"code": code::FAILED, "message": reason, "problem": problem}),
            None => json!({"code": code::FAILED, "message": reason}),
        },
    }
}

/// The error a reply describes. Anything unrecognised becomes `Failed`.
pub fn error_from_json(error: &Value) -> CommandError {
    let text = |name: &str| {
        error
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let message = text("message");
    match error.get("code").and_then(Value::as_str) {
        Some(code::UNKNOWN) => CommandError::Unknown(text("command")),
        Some(code::NOT_IMPLEMENTED) => CommandError::NotImplemented {
            id: text("command"),
            planned: text("planned"),
        },
        Some(code::DISABLED) => CommandError::Disabled(message),
        Some(code::BAD_ARGUMENTS) => CommandError::BadArguments(
            error
                .get("problems")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        ),
        Some(code::BAD_REQUEST) => {
            CommandError::Failed(format!("the host agent refused the request: {message}"))
        }
        _ if message.is_empty() => CommandError::Failed("the host agent failed".into()),
        _ => CommandError::Failed(message),
    }
}

pub fn availability_to_json(availability: &Availability) -> Value {
    match availability {
        Availability::Enabled => json!({"state": "enabled"}),
        Availability::Disabled(reason) => json!({"state": "disabled", "reason": reason}),
        Availability::NotImplemented { planned } => {
            json!({"state": "not-implemented", "planned": planned})
        }
    }
}

pub fn availability_from_json(value: &Value) -> Option<Availability> {
    let text = |name: &str| value.get(name).and_then(Value::as_str).map(str::to_owned);
    match value.get("state").and_then(Value::as_str)? {
        "enabled" => Some(Availability::Enabled),
        "disabled" => Some(Availability::Disabled(text("reason")?)),
        "not-implemented" => Some(Availability::NotImplemented {
            planned: text("planned")?,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn lines_are_read_and_capped() {
        let mut input = Cursor::new(b"one\n\ntwo\nthree".to_vec());
        assert_eq!(read_line(&mut input, 10).unwrap(), Some(b"one".to_vec()));
        assert_eq!(read_line(&mut input, 10).unwrap(), Some(Vec::new()));
        assert_eq!(read_line(&mut input, 10).unwrap(), Some(b"two".to_vec()));
        assert_eq!(
            read_line(&mut input, 10).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
        assert_eq!(read_line(&mut input, 10).unwrap(), None);

        let mut long = Cursor::new(b"0123456789A\n".to_vec());
        assert_eq!(
            read_line(&mut long, 10).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        // Exactly the limit is fine, even when it arrives in small pieces.
        let mut exact = io::BufReader::with_capacity(3, Cursor::new(b"0123456789\n".to_vec()));
        assert_eq!(
            read_line(&mut exact, 10).unwrap(),
            Some(b"0123456789".to_vec())
        );
    }

    #[test]
    fn errors_survive_the_round_trip() {
        let errors = [
            CommandError::Unknown("vm.explode".into()),
            CommandError::NotImplemented {
                id: "vm.suspend".into(),
                planned: "M1".into(),
            },
            CommandError::Disabled("The VM is not running.".into()),
            CommandError::BadArguments(vec!["name is required".into(), "x".into()]),
            CommandError::Failed("disk full".into()),
        ];
        for error in errors {
            assert_eq!(error_from_json(&error_to_json(&error)), error);
        }
        assert_eq!(
            error_from_json(&json!({"code": "bad-request", "message": "not JSON"})),
            CommandError::Failed("the host agent refused the request: not JSON".into())
        );
        assert_eq!(
            error_from_json(&json!(42)),
            CommandError::Failed("the host agent failed".into())
        );
    }

    #[test]
    fn availability_survives_the_round_trip() {
        for availability in [
            Availability::Enabled,
            Availability::Disabled("The VM is not running.".into()),
            Availability::NotImplemented {
                planned: "M1".into(),
            },
        ] {
            assert_eq!(
                availability_from_json(&availability_to_json(&availability)),
                Some(availability)
            );
        }
        assert_eq!(availability_from_json(&json!({"state": "maybe"})), None);
    }
}
