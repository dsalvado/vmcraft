//! Property tests (M9.6): every byte a guest sends is hostile. Messages, frames, lease
//! files and whole conversations made up by proptest never panic, and whatever the
//! server hands out stays inside its network, off its own and reserved addresses, and
//! never goes to two clients at once.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::HashMap;
use std::net::Ipv4Addr;

use dhcp::{Config, LeaseRecord, MessageType, Request, Server, answer_frame, frame, packet};
use proptest::prelude::*;

const NETWORK: Ipv4Addr = Ipv4Addr::new(10, 7, 0, 0);
const SERVER_IP: Ipv4Addr = Ipv4Addr::new(10, 7, 0, 1);
const RESERVED: Ipv4Addr = Ipv4Addr::new(10, 7, 0, 2);
const SERVER_MAC: [u8; 6] = [0x52, 0x54, 0, 0, 0, 1];

/// A /28, so a few clients fill it and the "no room" paths run too.
fn server() -> Server {
    let config = Config::new(NETWORK, 28, SERVER_IP, Some(SERVER_IP), vec![SERVER_IP], 60)
        .unwrap()
        .with_reserved(&[RESERVED]);
    Server::new(config)
}

fn inside(ip: Ipv4Addr) -> bool {
    let (ip, net) = (u32::from(ip), u32::from(NETWORK));
    ip > net && ip < net + 15
}

/// A client message: fixed fields, the cookie, then `options` as (code, value).
fn message(op: u8, mac: [u8; 6], ciaddr: Ipv4Addr, options: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut bytes = vec![0_u8; 236];
    bytes[0..4].copy_from_slice(&[op, 1, 6, 0]);
    bytes[4..8].copy_from_slice(&7_u32.to_be_bytes());
    bytes[12..16].copy_from_slice(&ciaddr.octets());
    bytes[28..34].copy_from_slice(&mac);
    bytes.extend_from_slice(&[99, 130, 83, 99]);
    for (code, value) in options {
        bytes.push(*code);
        bytes.push(u8::try_from(value.len()).unwrap_or(u8::MAX));
        bytes.extend_from_slice(value);
    }
    bytes.push(255);
    bytes
}

fn any_ip() -> impl Strategy<Value = Ipv4Addr> {
    prop_oneof![
        // Mostly addresses on the network, so leases are asked for and given.
        (0_u8..20).prop_map(|last| Ipv4Addr::new(10, 7, 0, last)),
        any::<u32>().prop_map(Ipv4Addr::from),
    ]
}

fn any_kind() -> impl Strategy<Value = MessageType> {
    prop_oneof![
        Just(MessageType::Discover),
        Just(MessageType::Request),
        Just(MessageType::Decline),
        Just(MessageType::Release),
        Just(MessageType::Inform),
        // Server-only types a hostile guest may still send.
        Just(MessageType::Offer),
        Just(MessageType::Ack),
        Just(MessageType::Nak),
    ]
}

fn any_request() -> impl Strategy<Value = Request> {
    (
        any_kind(),
        any::<u32>(),
        any::<bool>(),
        prop_oneof![Just(Ipv4Addr::UNSPECIFIED), any_ip()],
        prop_oneof![Just(Ipv4Addr::UNSPECIFIED), any_ip()],
        // Eight clients, so they compete for a small pool.
        (0_u8..8).prop_map(|n| [0x52, 0x54, 0, 0, 1, n]),
        proptest::option::of(any_ip()),
        proptest::option::of(prop_oneof![Just(SERVER_IP), any_ip()]),
    )
        .prop_map(
            |(kind, xid, broadcast, ciaddr, giaddr, mac, requested, server)| Request {
                kind,
                xid,
                broadcast,
                ciaddr,
                giaddr,
                mac,
                requested,
                server,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn any_bytes_are_read_or_refused(bytes in proptest::collection::vec(any::<u8>(), 0..800)) {
        let _ = packet::parse(&bytes);
        let _ = frame::client_message(&bytes);
        let _ = answer_frame(&mut server(), SERVER_MAC, &bytes, 0);
    }

    #[test]
    fn any_options_are_read_or_refused(
        op in prop_oneof![Just(1_u8), any::<u8>()],
        options in proptest::collection::vec(
            (any::<u8>(), proptest::collection::vec(any::<u8>(), 0..12)), 0..24),
        cut in any::<prop::sample::Index>(),
    ) {
        let mac = [0x52, 0x54, 0, 0, 9, 9];
        let bytes = message(op, mac, Ipv4Addr::UNSPECIFIED, &options);
        if let Ok(request) = packet::parse(&bytes) {
            prop_assert_eq!(request.mac, mac);
        }
        let _ = packet::parse(&bytes[..cut.index(bytes.len() + 1)]);
    }

}

proptest! {
    // Each case is a whole conversation of up to 120 messages.
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn any_conversation_keeps_leases_sound(
        requests in proptest::collection::vec((any_request(), 0_u64..400), 1..120),
    ) {
        let mut server = server();
        let mut now = 1_000_u64;
        for (request, step) in requests {
            now += step;
            if let Some(out) = server.handle(&request, now) {
                let reply = out.reply;
                prop_assert_eq!(reply.mac, request.mac);
                prop_assert_eq!(reply.server, SERVER_IP);
                if matches!(reply.kind, MessageType::Offer | MessageType::Ack)
                    && reply.yiaddr != Ipv4Addr::UNSPECIFIED
                {
                    prop_assert!(inside(reply.yiaddr), "{} is outside", reply.yiaddr);
                    prop_assert_ne!(reply.yiaddr, SERVER_IP);
                    prop_assert_ne!(reply.yiaddr, RESERVED);
                }
            }
            let mut owners: HashMap<Ipv4Addr, String> = HashMap::new();
            for record in server.records() {
                prop_assert!(inside(record.ip));
                prop_assert_ne!(record.ip, SERVER_IP);
                prop_assert_ne!(record.ip, RESERVED);
                if let Some(other) = owners.insert(record.ip, record.mac.clone()) {
                    prop_assert!(false, "{} given to {} and {}", record.ip, other, record.mac);
                }
            }
        }
    }

    #[test]
    fn any_saved_leases_are_restored_soundly(
        records in proptest::collection::vec(
            (any::<[u8; 6]>(), any_ip(), any::<u64>(), any::<bool>(), any::<bool>()), 0..40),
    ) {
        let records: Vec<LeaseRecord> = records
            .into_iter()
            .map(|(mac, ip, expires, bound, odd)| LeaseRecord {
                mac: if odd {
                    format!("{:02x}-{:02X}", mac[0], mac[1])
                } else {
                    dhcp::server::mac_text(&mac)
                },
                ip,
                expires,
                bound,
            })
            .collect();
        let mut server = server();
        let restored = server.restore(&records);
        prop_assert!(restored <= records.len());
        let mut seen = HashMap::new();
        for record in server.records() {
            prop_assert!(inside(record.ip));
            prop_assert_ne!(record.ip, SERVER_IP);
            prop_assert_ne!(record.ip, RESERVED);
            prop_assert!(seen.insert(record.ip, ()).is_none(), "{} twice", record.ip);
        }
    }
}
