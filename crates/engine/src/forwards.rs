//! Port forwards into VMs on shared NAT networks.
//!
//! On a VM's own NAT, QEMU listens on the host's ports itself. On a shared NAT network
//! this process does: it reaches the guest directly over the network's bridge, so a
//! forward is an ordinary connection made here, with no privilege and no firewall
//! rules. The ports are taken before QEMU starts (one already in use stops the start,
//! as QEMU's own does) and given back when the VM stops.
//!
//! The guest's address is looked up for each connection, from vmcraft's DHCP leases or
//! the host's neighbour table, since it is known only once the guest has started. Only
//! addresses a VM can have on the network are used. Traffic from outside is hostile, so
//! connections, UDP clients and waiting are all bounded.

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use net::Subnet;
use spec::{PortForward, Protocol};

/// How often a waiting thread looks for the VM having stopped.
const TICK: Duration = Duration::from_millis(20);
/// How long the guest has to accept a connection.
const CONNECT_WAIT: Duration = Duration::from_secs(5);
/// The most connections open at once through one forward.
const MAX_CONNECTIONS: usize = 256;
/// The most UDP clients one forward remembers.
const MAX_CLIENTS: usize = 256;
/// How long a silent UDP client is remembered.
const CLIENT_IDLE: Duration = Duration::from_secs(120);
/// The most datagrams handled between looks at the other sockets.
const BURST: usize = 64;
/// The largest UDP payload.
const MAX_DATAGRAM: usize = 65_535;

/// Where a forward leads: one adapter of a VM.
#[derive(Debug, Clone)]
pub struct Guest {
    pub mac: String,
    pub subnet: Subnet,
    /// The network's lease file.
    pub leases: PathBuf,
}

impl Guest {
    /// The guest's address now, from its lease, else the host's neighbour table.
    fn address(&self) -> Option<Ipv4Addr> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let leases = switch::load_leases(&self.leases);
        let mut arp = String::new();
        let _ = std::fs::File::open("/proc/net/arp")
            .and_then(|file| file.take(1 << 20).read_to_string(&mut arp));
        crate::addresses::from_leases(&leases, &self.mac, now, None)
            .into_iter()
            .chain(crate::addresses::from_arp(&arp, &self.mac, None))
            .find_map(|found| match found.address {
                IpAddr::V4(address) if self.can_have(address) => Some(address),
                _ => None,
            })
    }

    /// Whether a VM can have `address`: in the subnet, and not the subnet's own, the
    /// host's, the DHCP server's or the broadcast address.
    fn can_have(&self, address: Ipv4Addr) -> bool {
        let first = u32::from(self.subnet.host());
        let last = u32::from(self.subnet.last_host());
        (first.saturating_add(1)..last).contains(&u32::from(address))
    }
}

/// A VM's forwards, listening until dropped.
#[derive(Debug, Default)]
pub struct Forwards {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Forwards {
    /// Takes `forward`'s host port and leads it to `guest`.
    pub fn add(&mut self, forward: PortForward, guest: Guest) -> Result<(), String> {
        let address = SocketAddr::new(forward.host_address, forward.host_port);
        let taken = |e: io::Error| {
            format!(
                "port {} on {} can't be forwarded: {e}",
                forward.host_port, forward.host_address
            )
        };
        let stop = Arc::clone(&self.stop);
        let builder = std::thread::Builder::new().name("port-forward".into());
        let thread = match forward.protocol {
            Protocol::Tcp => {
                let listener = TcpListener::bind(address).map_err(taken)?;
                listener.set_nonblocking(true).map_err(taken)?;
                builder.spawn(move || serve_tcp(&listener, &guest, forward.guest_port, &stop))
            }
            Protocol::Udp => {
                let socket = UdpSocket::bind(address).map_err(taken)?;
                socket.set_nonblocking(true).map_err(taken)?;
                builder.spawn(move || serve_udp(&socket, &guest, forward.guest_port, &stop))
            }
        };
        self.threads.push(thread.map_err(taken)?);
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.threads.is_empty()
    }
}

impl Drop for Forwards {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// The open connections of one forward, so they end with the VM.
type Open = Mutex<Vec<Weak<TcpStream>>>;

fn serve_tcp(listener: &TcpListener, guest: &Guest, port: u16, stop: &Arc<AtomicBool>) {
    let count = Arc::new(AtomicUsize::new(0));
    let open = Arc::new(Open::default());
    while !stop.load(Ordering::SeqCst) {
        let client = match listener.accept() {
            Ok((client, _)) => client,
            Err(_) => {
                std::thread::sleep(TICK);
                continue;
            }
        };
        if count.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            // Closed at once: dropping it is the answer.
            continue;
        }
        count.fetch_add(1, Ordering::SeqCst);
        let (guest, held) = (guest.clone(), Arc::clone(&open));
        let (ended, stop) = (Arc::clone(&count), Arc::clone(stop));
        let spawned = std::thread::Builder::new()
            .name("port-forward".into())
            .spawn(move || {
                // A connection that breaks ends; there is nobody to tell.
                let _ = carry(client, &guest, port, &held, &stop);
                ended.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            count.fetch_sub(1, Ordering::SeqCst);
        }
    }
    for stream in open
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .drain(..)
        .filter_map(|stream| stream.upgrade())
    {
        let _ = stream.shutdown(Shutdown::Both);
    }
}

/// Joins `client` to the guest's `port` until both directions end.
fn carry(
    client: TcpStream,
    guest: &Guest,
    port: u16,
    open: &Open,
    stop: &AtomicBool,
) -> io::Result<()> {
    let address = guest
        .address()
        .ok_or_else(|| io::Error::from(ErrorKind::AddrNotAvailable))?;
    let server = TcpStream::connect_timeout(&SocketAddr::from((address, port)), CONNECT_WAIT)?;
    join(client, server, open, stop)
}

/// Carries both directions between `client` and `server`, noting them in `open` so they
/// can be ended with the VM.
fn join(client: TcpStream, server: TcpStream, open: &Open, stop: &AtomicBool) -> io::Result<()> {
    client.set_nonblocking(false)?;
    for stream in [&client, &server] {
        stream.set_nodelay(true)?;
        // A peer that vanished gives its place back in the end.
        rustix::net::sockopt::set_socket_keepalive(stream, true)?;
    }
    let (client, server) = (Arc::new(client), Arc::new(server));
    {
        let mut open = open.lock().unwrap_or_else(PoisonError::into_inner);
        open.retain(|stream| stream.strong_count() > 0);
        open.extend([Arc::downgrade(&client), Arc::downgrade(&server)]);
        // The VM stopped while the guest was being reached: whoever closes the open
        // connections may have looked already.
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
    }
    let (from, to) = (Arc::clone(&server), Arc::clone(&client));
    let back = std::thread::Builder::new()
        .name("port-forward".into())
        .spawn(move || copy(&from, &to))?;
    copy(&client, &server);
    let _ = back.join();
    Ok(())
}

/// Copies one direction to its end, then passes the end on. On Linux the kernel moves
/// the bytes itself (`io::copy` splices sockets).
fn copy(mut from: &TcpStream, mut to: &TcpStream) {
    if io::copy(&mut from, &mut to).is_ok() {
        let _ = to.flush();
        let _ = to.shutdown(Shutdown::Write);
        let _ = from.shutdown(Shutdown::Read);
    } else {
        // Broken: end the other direction too.
        let _ = to.shutdown(Shutdown::Both);
        let _ = from.shutdown(Shutdown::Both);
    }
}

/// One UDP client's own socket towards the guest, so answers find their way back.
struct UdpClient {
    socket: UdpSocket,
    last: Instant,
}

fn serve_udp(socket: &UdpSocket, guest: &Guest, port: u16, stop: &AtomicBool) {
    let mut clients: HashMap<SocketAddr, UdpClient> = HashMap::new();
    let mut buffer = vec![0_u8; MAX_DATAGRAM];
    while !stop.load(Ordering::SeqCst) {
        let mut busy = false;
        for _ in 0..BURST {
            let Ok((length, from)) = socket.recv_from(&mut buffer) else {
                break;
            };
            busy = true;
            if !clients.contains_key(&from) {
                clients.retain(|_, client| client.last.elapsed() < CLIENT_IDLE);
                if clients.len() >= MAX_CLIENTS {
                    continue;
                }
                let Some(new) = guest
                    .address()
                    .and_then(|address| towards(SocketAddr::from((address, port))).ok())
                else {
                    continue;
                };
                clients.insert(
                    from,
                    UdpClient {
                        socket: new,
                        last: Instant::now(),
                    },
                );
            }
            if let (Some(client), Some(data)) = (clients.get_mut(&from), buffer.get(..length)) {
                client.last = Instant::now();
                // A datagram that can't be sent is lost, as datagrams are.
                let _ = client.socket.send(data);
            }
        }
        for (to, client) in &mut clients {
            for _ in 0..BURST {
                let Ok(length) = client.socket.recv(&mut buffer) else {
                    break;
                };
                busy = true;
                client.last = Instant::now();
                if let Some(data) = buffer.get(..length) {
                    let _ = socket.send_to(data, to);
                }
            }
        }
        if !busy {
            // Quick while someone is talking, idle otherwise.
            let talking = clients
                .values()
                .any(|client| client.last.elapsed() < Duration::from_secs(1));
            std::thread::sleep(if talking {
                Duration::from_millis(1)
            } else {
                Duration::from_millis(20)
            });
        }
    }
}

fn towards(guest: SocketAddr) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect(guest)?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

#[cfg(test)]
#[path = "forwards/tests.rs"]
mod tests;
