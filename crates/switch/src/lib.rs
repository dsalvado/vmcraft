//! A user-space Ethernet switch: how VMs on a private network reach each other without
//! root.
//!
//! The switch listens on a Unix socket, and each QEMU adapter on the network connects
//! with `-netdev stream`. Frames travel as QEMU sends them: a 4-byte big-endian length,
//! then the frame. The switch learns which port each MAC address sends from, sends
//! frames for a known address to its port only, and floods the rest (broadcast,
//! multicast, unknown addresses) to every other port.
//!
//! When the network has DHCP on, vmcraft's DHCP server ([`dhcp`]) sits on the switch as
//! one more host, at the subnet's first address with its own MAC ([`SERVER_MAC`]). It
//! answers DHCP messages and ARP requests for its address, and its leases are saved to
//! a file so each VM keeps its address across restarts.
//!
//! Every guest is hostile: frame size, ports, the address table and each port's queue
//! are capped, and a port that sends a bad length is disconnected. A port that can't
//! keep up loses frames rather than slowing the others.

mod table;
#[cfg(target_os = "linux")]
pub mod tap;

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dhcp::{LeaseRecord, Mac, Server};

pub use table::{AGEING, MAX_ADDRESSES, PortId, Table};

/// The largest frame accepted: QEMU's stream backend carries up to 64 KiB.
pub const MAX_FRAME: usize = 65_536;
/// The smallest: an Ethernet header.
pub const MIN_FRAME: usize = 14;
/// Adapters connected at once.
pub const MAX_PORTS: usize = 256;
/// Frames waiting for one port; more are dropped.
pub const QUEUE: usize = 512;
/// The DHCP server's MAC address: locally administered, so it can't be any adapter's.
pub const SERVER_MAC: Mac = [0x02, 0x76, 0x6d, 0x63, 0x00, 0x01];
/// The largest lease file read back.
pub const MAX_LEASE_FILE: u64 = 1 << 20;

const TICK: Duration = Duration::from_millis(50);
const ARP: u16 = 0x0806;

/// DHCP on the switch.
#[derive(Debug, Clone)]
pub struct Dhcp {
    pub config: dhcp::Config,
    /// Where the leases are kept between runs.
    pub leases: Option<PathBuf>,
}

/// A running switch. Dropping it disconnects every port and removes its socket.
#[derive(Debug)]
pub struct Switch {
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
    socket: PathBuf,
}

#[derive(Debug)]
struct Shared {
    stop: AtomicBool,
    state: Mutex<State>,
}

#[derive(Debug)]
struct State {
    table: Table,
    ports: HashMap<PortId, Port>,
    next_port: PortId,
    dhcp: Option<DhcpHost>,
}

#[derive(Debug)]
struct Port {
    queue: SyncSender<Arc<[u8]>>,
    stream: UnixStream,
}

#[derive(Debug)]
pub(crate) struct DhcpHost {
    server: Server,
    leases: Option<PathBuf>,
    saved: Vec<LeaseRecord>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Switch {
    /// Starts a switch listening on `socket` (replacing a stale one; mode 0600), with
    /// DHCP if `dhcp` is given.
    pub fn start(socket: &Path, dhcp: Option<Dhcp>) -> io::Result<Self> {
        match fs::remove_file(socket) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let listener = UnixListener::bind(socket)?;
        fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;

        let dhcp = dhcp.map(DhcpHost::new);
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            state: Mutex::new(State {
                table: Table::default(),
                ports: HashMap::new(),
                next_port: 0,
                dhcp,
            }),
        });
        let accept = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("switch-accept".into())
                .spawn(move || accept_loop(&shared, &listener))?
        };
        Ok(Self {
            shared,
            accept: Some(accept),
            socket: socket.to_path_buf(),
        })
    }

    /// The socket QEMU connects to.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// How many adapters are connected.
    pub fn ports(&self) -> usize {
        self.shared.state().ports.len()
    }

    /// The DHCP server's leases, if it has DHCP.
    pub fn leases(&self) -> Vec<LeaseRecord> {
        self.shared
            .state()
            .dhcp
            .as_ref()
            .map(|dhcp| dhcp.server.records())
            .unwrap_or_default()
    }
}

impl Drop for Switch {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
        let mut state = self.shared.state();
        for (_, port) in state.ports.drain() {
            let _ = port.stream.shutdown(Shutdown::Both);
        }
        drop(state);
        let _ = fs::remove_file(&self.socket);
    }
}

fn accept_loop(shared: &Arc<Shared>, listener: &UnixListener) {
    while !shared.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => add_port(shared, stream),
            Err(_) => std::thread::sleep(TICK),
        }
    }
}

fn add_port(shared: &Arc<Shared>, stream: UnixStream) {
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let (Ok(reader), Ok(writer)) = (stream.try_clone(), stream.try_clone()) else {
        return;
    };
    let (queue, frames) = sync_channel(QUEUE);
    let id = {
        let mut state = shared.state();
        if state.ports.len() >= MAX_PORTS {
            return;
        }
        let id = state.next_port;
        state.next_port = id.wrapping_add(1);
        state.ports.insert(id, Port { queue, stream });
        id
    };
    let writing = std::thread::Builder::new()
        .name("switch-port-out".into())
        .spawn(move || write_loop(writer, &frames));
    let reading = {
        let shared = Arc::clone(shared);
        std::thread::Builder::new()
            .name("switch-port-in".into())
            .spawn(move || {
                read_loop(&shared, id, reader);
                remove_port(&shared, id);
            })
    };
    if writing.is_err() || reading.is_err() {
        remove_port(shared, id);
    }
}

fn remove_port(shared: &Shared, id: PortId) {
    let mut state = shared.state();
    state.table.forget_port(id);
    if let Some(port) = state.ports.remove(&id) {
        let _ = port.stream.shutdown(Shutdown::Both);
    }
}

fn write_loop(stream: UnixStream, frames: &Receiver<Arc<[u8]>>) {
    let mut writer = BufWriter::new(&stream);
    let _ = write_frames(&mut writer, frames);
    drop(writer);
    let _ = stream.shutdown(Shutdown::Both);
}

/// Writes frames until the queue closes or the peer goes. Frames already waiting are
/// written together, then flushed.
fn write_frames(writer: &mut impl Write, frames: &Receiver<Arc<[u8]>>) -> io::Result<()> {
    while let Ok(first) = frames.recv() {
        let mut next = Some(first);
        while let Some(frame) = next.take() {
            let length = u32::try_from(frame.len()).map_err(io::Error::other)?;
            writer.write_all(&length.to_be_bytes())?;
            writer.write_all(&frame)?;
            next = frames.try_recv().ok();
        }
        writer.flush()?;
    }
    Ok(())
}

fn read_loop(shared: &Shared, id: PortId, stream: UnixStream) {
    let mut reader = BufReader::new(stream);
    while !shared.stop.load(Ordering::SeqCst) {
        match read_frame(&mut reader) {
            Ok(frame) => forward(shared, id, frame),
            Err(_) => return,
        }
    }
}

/// One frame in QEMU's stream framing. A length outside the limits is an error: the
/// stream can't be trusted after it.
fn read_frame(reader: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut length = [0_u8; 4];
    reader.read_exact(&mut length)?;
    let length = usize::try_from(u32::from_be_bytes(length)).unwrap_or(usize::MAX);
    if !(MIN_FRAME..=MAX_FRAME).contains(&length) {
        return Err(io::Error::new(ErrorKind::InvalidData, "bad frame length"));
    }
    let mut frame = vec![0_u8; length];
    reader.read_exact(&mut frame)?;
    Ok(frame)
}

fn mac_at(frame: &[u8], at: usize) -> Option<Mac> {
    frame.get(at..at.checked_add(6)?)?.try_into().ok()
}

fn is_group(mac: &Mac) -> bool {
    mac.first().is_some_and(|b| b & 1 == 1)
}

fn forward(shared: &Shared, from: PortId, frame: Vec<u8>) {
    let (Some(destination), Some(source)) = (mac_at(&frame, 0), mac_at(&frame, 6)) else {
        return;
    };
    // No frames from group addresses, and none claiming to be the DHCP server.
    if is_group(&source) || source == SERVER_MAC {
        return;
    }
    let now = Instant::now();
    let mut state = shared.state();
    state.table.learn(source, from, now);

    if let Some(dhcp) = state.dhcp.as_mut() {
        if let Some(reply) = dhcp.answer(&frame) {
            send(&state, from, reply.into());
        }
        if destination == SERVER_MAC {
            return;
        }
    }

    let frame: Arc<[u8]> = frame.into();
    let known = if is_group(&destination) {
        None
    } else {
        state.table.port_of(&destination, now)
    };
    match known {
        Some(port) if port == from => {}
        Some(port) => send(&state, port, frame),
        None => {
            for &port in state.ports.keys().filter(|&&port| port != from) {
                send(&state, port, Arc::clone(&frame));
            }
        }
    }
}

fn send(state: &State, port: PortId, frame: Arc<[u8]>) {
    if let Some(port) = state.ports.get(&port) {
        match port.queue.try_send(frame) {
            // A full queue drops the frame, like a congested link.
            Ok(()) | Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {}
        }
    }
}

impl DhcpHost {
    /// The DNS servers clients are told from now on.
    pub(crate) fn set_dns(&mut self, dns: Vec<std::net::Ipv4Addr>) {
        self.server.set_dns(dns);
    }

    pub(crate) fn new(dhcp: Dhcp) -> Self {
        let mut server = Server::new(dhcp.config);
        if let Some(path) = &dhcp.leases {
            server.restore(&load_leases(path));
        }
        let saved = server.records();
        Self {
            server,
            leases: dhcp.leases,
            saved,
        }
    }

    pub(crate) fn records(&self) -> Vec<LeaseRecord> {
        self.server.records()
    }

    /// The server's answer to `frame`, if it is DHCP or ARP for the server.
    pub(crate) fn answer(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        let ip = self.server.config().server();
        if let Some(reply) = arp_reply(frame, ip) {
            return Some(reply);
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let reply = dhcp::answer_frame(&mut self.server, SERVER_MAC, frame, now);
        let records = self.server.records();
        if records != self.saved {
            if let Some(path) = &self.leases {
                // A lease file that can't be written costs only stable addresses after
                // a restart; the network keeps working.
                let _ = save_leases(path, &records);
            }
            self.saved = records;
        }
        reply
    }
}

/// The answer to an ARP request for `ip`, the DHCP server's address.
fn arp_reply(frame: &[u8], ip: Ipv4Addr) -> Option<Vec<u8>> {
    let ethertype = u16::from_be_bytes(frame.get(12..14)?.try_into().ok()?);
    let arp = frame.get(14..42)?;
    // Ethernet, IPv4, 6- and 4-byte addresses, a request.
    if ethertype != ARP || arp.get(..8)? != [0, 1, 8, 0, 6, 4, 0, 1] {
        return None;
    }
    let asker_mac = arp.get(8..14)?;
    let asker_ip = arp.get(14..18)?;
    if arp.get(24..28)? != ip.octets() || is_group(&mac_at(arp, 8)?) {
        return None;
    }
    let mut reply = Vec::with_capacity(42);
    reply.extend_from_slice(asker_mac);
    reply.extend_from_slice(&SERVER_MAC);
    reply.extend_from_slice(&ARP.to_be_bytes());
    reply.extend_from_slice(&[0, 1, 8, 0, 6, 4, 0, 2]);
    reply.extend_from_slice(&SERVER_MAC);
    reply.extend_from_slice(&ip.octets());
    reply.extend_from_slice(asker_mac);
    reply.extend_from_slice(asker_ip);
    Some(reply)
}

/// Saved leases from `path`; none if it is missing, too large or not a lease list.
pub fn load_leases(path: &Path) -> Vec<LeaseRecord> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut text = Vec::new();
    if file
        .take(MAX_LEASE_FILE + 1)
        .read_to_end(&mut text)
        .is_err()
        || text.len() as u64 > MAX_LEASE_FILE
    {
        return Vec::new();
    }
    serde_json::from_slice(&text).unwrap_or_default()
}

/// Saves `records` to `path` in one step, readable by this user only.
pub fn save_leases(path: &Path, records: &[LeaseRecord]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_vec_pretty(records).map_err(io::Error::other)?;
    let temporary = path.with_extension("json.new");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(&text)?;
    file.sync_all()?;
    fs::rename(&temporary, path)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn frame_lengths_are_checked() {
        let mut ok = 20_u32.to_be_bytes().to_vec();
        ok.extend_from_slice(&[1; 20]);
        assert_eq!(read_frame(&mut ok.as_slice()).unwrap(), vec![1; 20]);
        for bad in [0_u32, 13, MAX_FRAME as u32 + 1, u32::MAX] {
            let bytes = bad.to_be_bytes();
            assert_eq!(
                read_frame(&mut bytes.as_slice()).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
        }
        let short = [0, 0, 0, 20, 1, 2];
        assert!(read_frame(&mut short.as_slice()).is_err());
    }

    #[test]
    fn arp_for_the_server_is_answered() {
        let asker = [0x52, 0x54, 0, 1, 2, 3];
        let server = Ipv4Addr::new(10, 1, 0, 1);
        let mut request = vec![0xff; 6];
        request.extend_from_slice(&asker);
        request.extend_from_slice(&ARP.to_be_bytes());
        request.extend_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1]);
        request.extend_from_slice(&asker);
        request.extend_from_slice(&[10, 1, 0, 2]);
        request.extend_from_slice(&[0; 6]);
        request.extend_from_slice(&server.octets());
        let reply = arp_reply(&request, server).unwrap();
        assert_eq!(&reply[0..6], &asker);
        assert_eq!(&reply[20..22], &[0, 2], "a reply");
        assert_eq!(&reply[22..28], &SERVER_MAC);
        assert_eq!(&reply[28..32], &server.octets());
        assert_eq!(&reply[38..42], &[10, 1, 0, 2]);
        // For another address, or truncated: no answer.
        assert!(arp_reply(&request, Ipv4Addr::new(10, 1, 0, 9)).is_none());
        assert!(arp_reply(&request[..30], server).is_none());
    }

    #[test]
    fn leases_round_trip_and_bad_files_are_ignored() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("leases").join("lab.json");
        assert!(load_leases(&path).is_empty());
        let records = vec![LeaseRecord {
            mac: "52:54:00:00:00:02".into(),
            ip: Ipv4Addr::new(10, 1, 0, 2),
            expires: 5,
            bound: true,
        }];
        save_leases(&path, &records).unwrap();
        assert_eq!(load_leases(&path), records);
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        fs::write(&path, b"{ not json").unwrap();
        assert!(load_leases(&path).is_empty());
        fs::write(&path, vec![b' '; MAX_LEASE_FILE as usize + 10]).unwrap();
        assert!(load_leases(&path).is_empty());
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1500))]

        // M9.6: every byte from a guest is hostile: the length prefix, the frame, an
        // ARP or DHCP message in it, and a lease file left by an earlier run.
        #[test]
        fn any_guest_bytes_are_framed_answered_or_dropped(
            bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..600),
            arp in proptest::prelude::any::<bool>(),
        ) {
            let mut reader = bytes.as_slice();
            for _ in 0..16 {
                match read_frame(&mut reader) {
                    Ok(frame) => proptest::prop_assert!((MIN_FRAME..=MAX_FRAME).contains(&frame.len())),
                    Err(_) => break,
                }
            }
            let mut frame = bytes.clone();
            if arp && frame.len() >= 14 {
                frame[12..14].copy_from_slice(&ARP.to_be_bytes());
            }
            let server = Ipv4Addr::new(10, 1, 0, 1);
            if let Some(reply) = arp_reply(&frame, server) {
                proptest::prop_assert_eq!(&reply[22..28], &SERVER_MAC);
            }
            let config = dhcp::Config::new(Ipv4Addr::new(10, 1, 0, 0), 24, server, None, vec![], 60).unwrap();
            let mut host = DhcpHost::new(Dhcp { config, leases: None });
            let _ = host.answer(&frame);
        }

        #[test]
        fn any_lease_file_is_read_or_ignored(text in "\\PC{0,400}") {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("leases.json");
            std::fs::write(&path, &text).unwrap();
            let _ = load_leases(&path);
        }
    }
}
