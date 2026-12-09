//! DHCP inside Ethernet frames, for the user-space switch, which sees whole frames.
//!
//! Only plain Ethernet II, IPv4 and UDP from port 68 to port 67 are accepted: no VLAN
//! tags, IP options are skipped, fragments are dropped, and the IPv4 and UDP checksums
//! are checked when present.

use std::net::Ipv4Addr;

use crate::packet::Mac;
use crate::server::Destination;

const ETHERNET: usize = 14;
const IPV4: u16 = 0x0800;
const UDP: u8 = 17;
const CLIENT_PORT: u16 = 68;
const SERVER_PORT: u16 = 67;
const BROADCAST_MAC: Mac = [0xff; 6];

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let pair = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([*pair.first()?, *pair.get(1)?]))
}

fn ip_at(bytes: &[u8], at: usize) -> Option<Ipv4Addr> {
    let four: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(Ipv4Addr::from(four))
}

/// The Internet checksum (RFC 1071) of `parts` laid end to end, each of even length
/// except perhaps the last.
fn checksum(parts: &[&[u8]]) -> u16 {
    let mut sum: u32 = 0;
    for part in parts {
        let (pairs, rest) = part.as_chunks::<2>();
        for pair in pairs {
            sum = sum.wrapping_add(u32::from(u16::from_be_bytes(*pair)));
        }
        if let [last] = rest {
            sum = sum.wrapping_add(u32::from(*last) << 8);
        }
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn udp_checksum(source: Ipv4Addr, destination: Ipv4Addr, udp: &[u8]) -> u16 {
    let length = u16::try_from(udp.len()).unwrap_or(u16::MAX).to_be_bytes();
    let pseudo = [0, UDP, length[0], length[1]];
    let sum = checksum(&[&source.octets(), &destination.octets(), &pseudo, udp]);
    // Zero means "no checksum", so a computed zero is sent as all ones.
    if sum == 0 { 0xffff } else { sum }
}

/// A DHCP message from a client found in an Ethernet frame: the sender's MAC and the
/// DHCP payload. `None` for anything else, including damaged frames.
pub fn client_message(frame: &[u8]) -> Option<(Mac, &[u8])> {
    let source: Mac = frame.get(6..12)?.try_into().ok()?;
    if u16_at(frame, 12)? != IPV4 {
        return None;
    }
    let ip = frame.get(ETHERNET..)?;
    let first = *ip.first()?;
    let header = usize::from(first & 0x0f) * 4;
    if first >> 4 != 4 || header < 20 {
        return None;
    }
    let total = usize::from(u16_at(ip, 2)?);
    let fragment = u16_at(ip, 6)?;
    // More fragments, or an offset: part of a larger packet.
    if fragment & 0x3fff != 0 || *ip.get(9)? != UDP || total < header {
        return None;
    }
    let ip = ip.get(..total)?;
    if checksum(&[ip.get(..header)?]) != 0 {
        return None;
    }
    let (from, to) = (ip_at(ip, 12)?, ip_at(ip, 16)?);
    let udp = ip.get(header..)?;
    let length = usize::from(u16_at(udp, 4)?);
    if u16_at(udp, 0)? != CLIENT_PORT || u16_at(udp, 2)? != SERVER_PORT || length < 8 {
        return None;
    }
    let udp = udp.get(..length)?;
    if u16_at(udp, 6)? != 0 && checksum_ok(from, to, udp) != Some(true) {
        return None;
    }
    Some((source, udp.get(8..)?))
}

fn checksum_ok(from: Ipv4Addr, to: Ipv4Addr, udp: &[u8]) -> Option<bool> {
    let length = u16::try_from(udp.len()).ok()?.to_be_bytes();
    let pseudo = [0, UDP, length[0], length[1]];
    Some(checksum(&[&from.octets(), &to.octets(), &pseudo, udp]) == 0)
}

/// An Ethernet frame carrying `payload` from the server (`mac`, `ip`) to `to`.
/// `None` only if the payload is too large for one frame.
pub fn server_frame(mac: Mac, ip: Ipv4Addr, to: Destination, payload: &[u8]) -> Option<Vec<u8>> {
    let (dest_mac, dest_ip) = match to {
        Destination::Broadcast => (BROADCAST_MAC, Ipv4Addr::BROADCAST),
        Destination::Unicast { ip, mac } => (mac, ip),
    };
    let udp_length = u16::try_from(payload.len().checked_add(8)?).ok()?;
    let total = udp_length.checked_add(20)?;
    if usize::from(total) > 1500 {
        return None;
    }
    let mut udp = Vec::with_capacity(usize::from(udp_length));
    udp.extend_from_slice(&SERVER_PORT.to_be_bytes());
    udp.extend_from_slice(&CLIENT_PORT.to_be_bytes());
    udp.extend_from_slice(&udp_length.to_be_bytes());
    udp.extend_from_slice(&[0, 0]);
    udp.extend_from_slice(payload);
    let sum = udp_checksum(ip, dest_ip, &udp).to_be_bytes();
    if let Some(slot) = udp.get_mut(6..8) {
        slot.copy_from_slice(&sum);
    }

    let mut header = Vec::with_capacity(20);
    header.extend_from_slice(&[0x45, 0]);
    header.extend_from_slice(&total.to_be_bytes());
    // Identification 0, "don't fragment", TTL 64, UDP, checksum filled in below.
    header.extend_from_slice(&[0, 0, 0x40, 0, 64, UDP, 0, 0]);
    header.extend_from_slice(&ip.octets());
    header.extend_from_slice(&dest_ip.octets());
    let sum = checksum(&[&header]).to_be_bytes();
    if let Some(slot) = header.get_mut(10..12) {
        slot.copy_from_slice(&sum);
    }

    let mut frame = Vec::with_capacity(ETHERNET + usize::from(total));
    frame.extend_from_slice(&dest_mac);
    frame.extend_from_slice(&mac);
    frame.extend_from_slice(&IPV4.to_be_bytes());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(&udp);
    Some(frame)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::packet::tests::CLIENT;

    const SERVER_MAC: Mac = [0x52, 0x54, 0, 0, 0, 1];
    const SERVER_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);

    /// A client's frame, built the same way as the server's, with the ports swapped.
    fn client_frame(payload: &[u8]) -> Vec<u8> {
        let mut frame = server_frame(
            CLIENT,
            Ipv4Addr::UNSPECIFIED,
            Destination::Broadcast,
            payload,
        )
        .unwrap();
        frame[34..36].copy_from_slice(&CLIENT_PORT.to_be_bytes());
        frame[36..38].copy_from_slice(&SERVER_PORT.to_be_bytes());
        frame[40..42].copy_from_slice(&[0, 0]);
        let sum =
            udp_checksum(Ipv4Addr::UNSPECIFIED, Ipv4Addr::BROADCAST, &frame[34..]).to_be_bytes();
        frame[40..42].copy_from_slice(&sum);
        frame
    }

    #[test]
    fn a_client_message_is_found_and_checked() {
        let frame = client_frame(b"hello dhcp");
        assert_eq!(client_message(&frame), Some((CLIENT, &b"hello dhcp"[..])));
        // Ethernet padding after the IP packet is ignored.
        let mut padded = frame.clone();
        padded.extend_from_slice(&[0; 20]);
        assert_eq!(client_message(&padded), Some((CLIENT, &b"hello dhcp"[..])));
        // No UDP checksum is allowed.
        let mut unchecked = frame.clone();
        unchecked[40..42].copy_from_slice(&[0, 0]);
        assert!(client_message(&unchecked).is_some());
    }

    #[test]
    fn damaged_or_other_frames_are_ignored() {
        let frame = client_frame(b"hello dhcp");
        let mut cases: Vec<Vec<u8>> = Vec::new();
        let mut changed = |at: usize, value: u8| {
            let mut copy = frame.clone();
            copy[at] = value;
            cases.push(copy);
        };
        changed(12, 0x86); // IPv6
        changed(14, 0x65); // IP version 6
        changed(14, 0x44); // header too short
        changed(20, 0x20); // more fragments
        changed(23, 6); // TCP
        changed(24, 0x12); // bad IP checksum
        changed(37, 68); // to port 68
        changed(50, b'H'); // bad UDP checksum
        changed(16, 0xff); // total length past the frame
        changed(39, 4); // UDP length below 8
        cases.push(frame[..30].to_vec());
        cases.push(Vec::new());
        for (n, case) in cases.iter().enumerate() {
            assert_eq!(client_message(case), None, "case {n}");
        }
    }

    #[test]
    fn any_bytes_are_survived() {
        let mut seed: u32 = 0x1234_5678;
        let base = client_frame(&[7; 300]);
        for round in 0..20_000 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let mut frame = base.clone();
            let at = seed as usize % frame.len();
            frame[at] = (seed >> 8) as u8;
            frame.truncate(seed as usize % (frame.len() + 1).max(1) + round % 2);
            let _ = client_message(&frame);
        }
    }

    #[test]
    fn server_frames_have_correct_headers_and_checksums() {
        let to = Destination::Unicast {
            ip: Ipv4Addr::new(10, 0, 0, 2),
            mac: CLIENT,
        };
        let frame = server_frame(SERVER_MAC, SERVER_IP, to, b"offer").unwrap();
        assert_eq!(&frame[0..6], &CLIENT);
        assert_eq!(&frame[6..12], &SERVER_MAC);
        assert_eq!(checksum(&[&frame[14..34]]), 0, "IP header checksum");
        assert_eq!(frame[22], 64, "TTL");
        assert_eq!(&frame[30..34], &[10, 0, 0, 2]);
        assert_eq!(u16_at(&frame, 34), Some(SERVER_PORT));
        assert_eq!(u16_at(&frame, 36), Some(CLIENT_PORT));
        assert_eq!(
            checksum_ok(SERVER_IP, Ipv4Addr::new(10, 0, 0, 2), &frame[34..]),
            Some(true)
        );
        assert_eq!(&frame[42..], b"offer");

        let frame = server_frame(SERVER_MAC, SERVER_IP, Destination::Broadcast, b"nak").unwrap();
        assert_eq!(&frame[0..6], &[0xff; 6]);
        assert_eq!(&frame[30..34], &[255; 4]);
        assert!(server_frame(SERVER_MAC, SERVER_IP, Destination::Broadcast, &[0; 1500]).is_none());
    }
}
