//! The switch with real Unix socket clients speaking QEMU's stream framing.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{ErrorKind, Read, Write};
use std::net::Ipv4Addr;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use dhcp::{Config, Destination, Mac};
use switch::{Dhcp, SERVER_MAC, Switch, load_leases};
use tempfile::TempDir;

const A: Mac = [0x52, 0x54, 0, 0, 0, 0xa];
const B: Mac = [0x52, 0x54, 0, 0, 0, 0xb];
const C: Mac = [0x52, 0x54, 0, 0, 0, 0xc];
const BROADCAST: Mac = [0xff; 6];

fn connect(switch: &Switch, expected_ports: usize) -> UnixStream {
    let stream = UnixStream::connect(switch.socket()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    wait_for(|| switch.ports() == expected_ports);
    stream
}

fn wait_for(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn frame(to: Mac, from: Mac, payload: &[u8]) -> Vec<u8> {
    let mut frame = to.to_vec();
    frame.extend_from_slice(&from);
    frame.extend_from_slice(&[0x88, 0xb5]);
    frame.extend_from_slice(payload);
    frame
}

fn send(stream: &mut UnixStream, frame: &[u8]) {
    stream
        .write_all(&(frame.len() as u32).to_be_bytes())
        .unwrap();
    stream.write_all(frame).unwrap();
}

/// The next frame, or `None` if none comes within the read timeout.
fn receive(stream: &mut UnixStream) -> Option<Vec<u8>> {
    let mut length = [0; 4];
    match stream.read_exact(&mut length) {
        Ok(()) => {}
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return None,
        Err(e) => panic!("read failed: {e}"),
    }
    let mut frame = vec![0; u32::from_be_bytes(length) as usize];
    stream.read_exact(&mut frame).unwrap();
    Some(frame)
}

fn start(dir: &TempDir, dhcp: Option<Dhcp>) -> Switch {
    Switch::start(&dir.path().join("lab.sock"), dhcp).unwrap()
}

#[test]
fn frames_are_flooded_until_addresses_are_learned() {
    let dir = TempDir::new().unwrap();
    let switch = start(&dir, None);
    let mut a = connect(&switch, 1);
    let mut b = connect(&switch, 2);
    let mut c = connect(&switch, 3);

    // A broadcast reaches everyone else, not its sender.
    let hello = frame(BROADCAST, A, b"hello");
    send(&mut a, &hello);
    assert_eq!(receive(&mut b), Some(hello.clone()));
    assert_eq!(receive(&mut c), Some(hello));
    assert_eq!(receive(&mut a), None);

    // A is known now: a frame for it goes to A only.
    let reply = frame(A, B, b"reply");
    send(&mut b, &reply);
    assert_eq!(receive(&mut a), Some(reply));
    assert_eq!(receive(&mut c), None);

    // B is known too; C is not, so frames for C are flooded.
    let to_c = frame(C, A, b"to c");
    send(&mut a, &to_c);
    assert_eq!(receive(&mut b), Some(to_c.clone()));
    assert_eq!(receive(&mut c), Some(to_c));
}

#[test]
fn a_bad_length_disconnects_only_that_port() {
    let dir = TempDir::new().unwrap();
    let switch = start(&dir, None);
    let mut good = connect(&switch, 1);
    let mut bad = connect(&switch, 2);
    bad.write_all(&5_u32.to_be_bytes()).unwrap();
    wait_for(|| switch.ports() == 1);
    let mut rest = Vec::new();
    assert_eq!(bad.read_to_end(&mut rest).unwrap(), 0, "the switch hung up");

    let mut other = connect(&switch, 2);
    let hello = frame(BROADCAST, A, b"still here");
    send(&mut good, &hello);
    assert_eq!(receive(&mut other), Some(hello));
}

#[test]
fn frames_claiming_the_servers_or_a_group_address_are_dropped() {
    let dir = TempDir::new().unwrap();
    let switch = start(&dir, None);
    let mut a = connect(&switch, 1);
    let mut b = connect(&switch, 2);
    send(&mut a, &frame(BROADCAST, SERVER_MAC, b"spoof"));
    send(
        &mut a,
        &frame(BROADCAST, [0x01, 0, 0x5e, 0, 0, 1], b"group"),
    );
    assert_eq!(receive(&mut b), None);
}

#[test]
fn stopping_disconnects_every_port_and_removes_the_socket() {
    let dir = TempDir::new().unwrap();
    let switch = start(&dir, None);
    let socket = switch.socket().to_path_buf();
    let mut a = connect(&switch, 1);
    drop(switch);
    assert!(!Path::new(&socket).exists());
    let mut rest = Vec::new();
    assert_eq!(a.read_to_end(&mut rest).unwrap(), 0);
}

/// A DHCPDISCOVER from `mac` in an Ethernet frame, as a guest sends it.
fn discover(mac: Mac) -> Vec<u8> {
    let mut message = vec![0_u8; 240];
    message[..4].copy_from_slice(&[1, 1, 6, 0]);
    message[4..8].copy_from_slice(&0x1234_5678_u32.to_be_bytes());
    message[10] = 0x80; // broadcast replies
    message[28..34].copy_from_slice(&mac);
    message[236..240].copy_from_slice(&[99, 130, 83, 99]);
    message.extend_from_slice(&[53, 1, 1, 255]);
    message.resize(300, 0);
    // Built like a server frame, then turned around: ports swapped, no UDP checksum.
    let mut frame =
        dhcp::frame::server_frame(mac, Ipv4Addr::UNSPECIFIED, Destination::Broadcast, &message)
            .unwrap();
    frame[34..36].copy_from_slice(&68_u16.to_be_bytes());
    frame[36..38].copy_from_slice(&67_u16.to_be_bytes());
    frame[40..42].copy_from_slice(&[0, 0]);
    frame
}

#[test]
fn the_dhcp_server_answers_on_the_switch_and_keeps_its_leases() {
    let dir = TempDir::new().unwrap();
    let leases = dir.path().join("leases").join("lab.json");
    let config = Config::new(
        Ipv4Addr::new(10, 7, 0, 0),
        24,
        Ipv4Addr::new(10, 7, 0, 1),
        None,
        vec![],
        3600,
    )
    .unwrap();
    let dhcp = Dhcp {
        config: config.clone(),
        leases: Some(leases.clone()),
    };
    let switch = start(&dir, Some(dhcp.clone()));
    let mut a = connect(&switch, 1);
    let mut b = connect(&switch, 2);

    send(&mut a, &discover(A));
    let offer = receive(&mut a).expect("an offer");
    assert_eq!(&offer[6..12], &SERVER_MAC);
    assert_eq!(&offer[0..6], &BROADCAST, "the client asked for broadcast");
    assert_eq!(&offer[42 + 16..42 + 20], &[10, 7, 0, 2], "yiaddr");
    // The other port sees the client's broadcast, as on any LAN, but not the offer.
    assert!(receive(&mut b).is_some());
    assert_eq!(receive(&mut b), None);

    assert_eq!(switch.leases().len(), 1);
    assert_eq!(load_leases(&leases), switch.leases(), "saved as it changed");

    // A new switch for the same network offers A the same address.
    drop((a, b, switch));
    let switch = start(&dir, Some(dhcp));
    let mut b = connect(&switch, 1);
    send(&mut b, &discover(B));
    let offer = receive(&mut b).unwrap();
    assert_eq!(
        &offer[42 + 16..42 + 20],
        &[10, 7, 0, 3],
        "A's address is kept"
    );
}
