//! The helper's socket: who is asking (from the kernel), and one request a line.

use std::io::{self, BufRead, BufReader, ErrorKind, IoSlice, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};

use crate::proto::{MAX_REQUEST, Reply, Request};
use crate::service::{Peer, Service};

/// Connections served at once.
pub const MAX_CONNECTIONS: usize = 32;
/// A connection idle this long is closed.
const IDLE: Duration = Duration::from_secs(60);
/// How long a reply may take to write.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const TICK: Duration = Duration::from_millis(50);
/// How often the service looks for VMs that ended without saying so.
const SERVICE_TICK: Duration = Duration::from_secs(5);

/// The process on the other end of `stream`, from the kernel (`SO_PEERCRED`) and
/// `/proc` under `proc_root`.
pub fn peer_of(stream: &UnixStream, proc_root: &Path) -> io::Result<Peer> {
    let credentials = getsockopt(stream, PeerCredentials).map_err(io::Error::from)?;
    let pid = u32::try_from(credentials.pid())
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "the peer has no pid"))?;
    let stat = std::fs::read_to_string(proc_root.join(pid.to_string()).join("stat"))?;
    let start_time = start_time(&stat)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "unreadable process start time"))?;
    Ok(Peer {
        pid,
        uid: credentials.uid(),
        start_time,
    })
}

/// Field 22 of `/proc/<pid>/stat`, the start time. The command name (field 2) is in
/// parentheses and may hold spaces or parentheses itself, so fields are counted from
/// the last `)`.
pub fn start_time(stat: &str) -> Option<u64> {
    let (_, rest) = stat.rsplit_once(')')?;
    // After `)` come field 3 (state) onwards; field 22 is the 20th of them.
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// Serves `listener` until `stop` is set.
pub fn serve(listener: &UnixListener, service: &Arc<Service>, proc_root: &Path, stop: &AtomicBool) {
    let connections = Arc::new(AtomicUsize::new(0));
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    let mut last_tick = std::time::Instant::now();
    while !stop.load(Ordering::SeqCst) {
        if last_tick.elapsed() >= SERVICE_TICK {
            service.tick();
            last_tick = std::time::Instant::now();
        }
        let Ok((stream, _)) = listener.accept() else {
            std::thread::sleep(TICK);
            continue;
        };
        if connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            connections.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (service, counter) = (Arc::clone(service), Arc::clone(&connections));
        let proc_root: PathBuf = proc_root.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("netd-connection".into())
            .spawn(move || {
                connection(&service, stream, &proc_root);
                counter.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            connections.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn connection(service: &Service, stream: UnixStream, proc_root: &Path) {
    if stream.set_nonblocking(false).is_err()
        || stream.set_read_timeout(Some(IDLE)).is_err()
        || stream.set_write_timeout(Some(WRITE_TIMEOUT)).is_err()
    {
        return;
    }
    // Read once, as the connection opens: the process that connected is the one asking.
    let Ok(peer) = peer_of(&stream, proc_root) else {
        return;
    };
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let mut writer = writer;
    let mut reader = BufReader::new(stream);
    loop {
        let reply = match read_line(&mut reader, MAX_REQUEST) {
            Ok(Some(line)) => match serde_json::from_slice::<Request>(&line) {
                Ok(request) => service.handle_with_device(&peer, &request),
                Err(e) => (Reply::invalid(format!("not a request: {e}")), None),
            },
            Ok(None) => return,
            Err(e) if e.kind() == ErrorKind::InvalidData => {
                let _ = send(&mut writer, &Reply::invalid("the request is too long"));
                return;
            }
            Err(_) => return,
        };
        let (reply, device) = reply;
        if send_with_device(&mut writer, &reply, device.as_ref()).is_err() {
            return;
        }
    }
}

/// One line without its newline, at most `limit` bytes; `None` at the end.
pub fn read_line(reader: &mut impl BufRead, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let cap = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    reader.by_ref().take(cap).read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    } else if line.len() > limit {
        return Err(io::Error::new(ErrorKind::InvalidData, "line too long"));
    }
    Ok(Some(line))
}

/// Sends `reply`, with `device` attached to its first bytes (`SCM_RIGHTS`).
fn send_with_device(
    stream: &mut UnixStream,
    reply: &Reply,
    device: Option<&OwnedFd>,
) -> io::Result<()> {
    let Some(device) = device else {
        return send(stream, reply);
    };
    let mut line = serde_json::to_vec(reply).map_err(io::Error::other)?;
    line.push(b'\n');
    let devices = [device.as_fd()];
    let mut space = [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = rustix::net::SendAncillaryBuffer::new(&mut space);
    if !control.push(rustix::net::SendAncillaryMessage::ScmRights(&devices)) {
        return Err(io::Error::other("no room for the device"));
    }
    let sent = rustix::net::sendmsg(
        &*stream,
        &[IoSlice::new(&line)],
        &mut control,
        rustix::net::SendFlags::NOSIGNAL,
    )?;
    stream.write_all(line.get(sent..).unwrap_or_default())?;
    stream.flush()
}

pub(crate) fn send(stream: &mut impl Write, value: &impl serde::Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn start_times_survive_odd_command_names() {
        let fields: Vec<String> = (3..=30).map(|n| n.to_string()).collect();
        let stat = format!("1234 (a) b (c)) {}", fields.join(" "));
        assert_eq!(start_time(&stat), Some(22));
        assert_eq!(start_time("1234 (x) S 1 2"), None);
        assert_eq!(start_time("no parens"), None);
    }

    #[test]
    fn our_own_process_is_read_from_the_socket() {
        let (a, _b) = UnixStream::pair().unwrap();
        let peer = peer_of(&a, Path::new("/proc")).unwrap();
        assert_eq!(peer.pid, std::process::id());
        assert_eq!(peer.uid, nix::unistd::getuid().as_raw());
        assert!(peer.start_time > 0);
    }

    #[test]
    fn lines_are_capped() {
        let mut ok = &b"{}\nrest"[..];
        assert_eq!(read_line(&mut ok, 10).unwrap(), Some(b"{}".to_vec()));
        let mut long = &[b'x'; 20][..];
        assert_eq!(
            read_line(&mut long, 10).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        let mut empty = &b""[..];
        assert_eq!(read_line(&mut empty, 10).unwrap(), None);
    }
}
