//! USB devices plugged in and out, from the kernel's uevents: a netlink socket
//! (`NETLINK_KOBJECT_UEVENT`, the kernel's group) read in Rust, with no libudev.
//!
//! Each message is `<action>@<devpath>` then `KEY=value` lines, each ending in a NUL.
//! Only messages from the kernel itself are read (the sender's port id is 0), and of
//! those only whole USB devices (`SUBSYSTEM=usb`, `DEVTYPE=usb_device`); everything
//! else, interfaces included, is ignored. Values are checked as sysfs's are: the port
//! must be a device folder's name and the numbers must parse.

use crate::is_device_name;

/// The longest message read; longer ones are cut and fail to parse.
pub const MAX_MESSAGE: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Add,
    Remove,
}

/// A USB device that came or went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub action: Action,
    /// Its port, as sysfs names it (`2-1.4`).
    pub port: String,
    pub bus: u16,
    pub address: u16,
}

/// The event in `message`, if it is a USB device's coming or going.
pub fn parse(message: &[u8]) -> Option<Event> {
    let mut fields = message.split(|b| *b == 0);
    let header = std::str::from_utf8(fields.next()?).ok()?;
    let (_, devpath_in_header) = header.split_once('@')?;
    let mut action = None;
    let mut devpath = None;
    let mut subsystem = None;
    let mut devtype = None;
    let mut bus = None;
    let mut address = None;
    for field in fields.take(128) {
        let Ok(field) = std::str::from_utf8(field) else {
            continue;
        };
        let Some((key, value)) = field.split_once('=') else {
            continue;
        };
        match key {
            "ACTION" => action = Some(value),
            "DEVPATH" => devpath = Some(value),
            "SUBSYSTEM" => subsystem = Some(value),
            "DEVTYPE" => devtype = Some(value),
            "BUSNUM" => bus = number(value),
            "DEVNUM" => address = number(value),
            _ => {}
        }
    }
    if subsystem != Some("usb") || devtype != Some("usb_device") {
        return None;
    }
    let action = match action? {
        "add" => Action::Add,
        "remove" => Action::Remove,
        _ => return None,
    };
    let devpath = devpath?;
    if devpath != devpath_in_header {
        return None;
    }
    let port = devpath.rsplit('/').next()?;
    if !is_device_name(port) {
        return None;
    }
    Some(Event {
        action,
        port: port.to_owned(),
        bus: bus?,
        address: address?,
    })
}

fn number(text: &str) -> Option<u16> {
    (!text.is_empty() && text.len() <= 5 && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// The kernel's uevents, as they come.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub struct Listener {
    socket: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl Listener {
    /// The kernel's multicast group of uevents.
    const KERNEL_GROUP: u32 = 1;

    /// Starts listening. Any user may: the kernel sends uevents to everyone.
    pub fn open() -> std::io::Result<Self> {
        use rustix::net::netlink::{KOBJECT_UEVENT, SocketAddrNetlink};
        use rustix::net::{AddressFamily, SocketFlags, SocketType};
        let socket = rustix::net::socket_with(
            AddressFamily::NETLINK,
            SocketType::DGRAM,
            SocketFlags::CLOEXEC,
            Some(KOBJECT_UEVENT),
        )?;
        rustix::net::bind(&socket, &SocketAddrNetlink::new(0, Self::KERNEL_GROUP))?;
        Ok(Self { socket })
    }

    /// The next USB device event, waiting at most `timeout`; `None` when nothing came
    /// in time, or what came was something else.
    pub fn next(&self, timeout: std::time::Duration) -> std::io::Result<Option<Event>> {
        use rustix::net::netlink::SocketAddrNetlink;
        use rustix::net::sockopt::{Timeout, set_socket_timeout};
        set_socket_timeout(&self.socket, Timeout::Recv, Some(timeout))?;
        let mut buffer = vec![0_u8; MAX_MESSAGE];
        match rustix::net::recvfrom(&self.socket, &mut buffer, rustix::net::RecvFlags::empty()) {
            Ok((_, received, Some(sender))) => {
                let from_kernel = SocketAddrNetlink::try_from(sender).is_ok_and(|s| s.pid() == 0);
                Ok(from_kernel
                    .then(|| buffer.get(..received.min(MAX_MESSAGE)).and_then(parse))
                    .flatten())
            }
            Ok((_, _, None)) => Ok(None),
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}
