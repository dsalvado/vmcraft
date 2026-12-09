//! A VM adapter's addresses, from what each source can tell, most reliable first:
//!
//! 1. the guest agent, which reads the guest's own interfaces (IPv4 and IPv6);
//! 2. vmcraft's DHCP leases on the adapter's network, bound and not expired;
//! 3. the host's neighbour table (`/proc/net/arp`, IPv4), for networks the host is on.
//!
//! Each address keeps the first source that gave it. Everything here is read from the
//! guest or from files a guest's traffic shaped, so it is parsed defensively and capped.

use std::net::{IpAddr, Ipv4Addr};

use dhcp::LeaseRecord;
use qmp::ga::{Interface, normal_mac};
use serde::Serialize;

/// The most addresses kept for one adapter.
const MAX_ADDRESSES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    GuestAgent,
    Dhcp,
    Neighbours,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    pub address: IpAddr,
    /// The prefix length, when the source says (the guest agent) or the network's
    /// subnet does.
    pub prefix: Option<u8>,
    pub family: &'static str,
    pub source: Source,
}

impl Found {
    fn new(address: IpAddr, prefix: Option<u8>, source: Source) -> Self {
        let family = if address.is_ipv4() { "ipv4" } else { "ipv6" };
        Self {
            address,
            prefix,
            family,
            source,
        }
    }
}

/// Whether an address is worth showing: not loopback, unspecified, multicast or (for
/// IPv6) link-local, which can't be connected to without naming the host's interface.
fn useful(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_unspecified() && !v4.is_multicast(),
        IpAddr::V6(v6) => {
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && !v6.is_unicast_link_local()
        }
    }
}

/// The addresses the guest agent reports on the interface with MAC `mac`.
pub fn from_agent(interfaces: &[Interface], mac: &str) -> Vec<Found> {
    let Some(mac) = normal_mac(mac) else {
        return Vec::new();
    };
    interfaces
        .iter()
        .filter(|interface| interface.mac.as_deref() == Some(mac.as_str()))
        .flat_map(|interface| &interface.addresses)
        .filter(|a| useful(a.ip))
        .map(|a| Found::new(a.ip, Some(a.prefix), Source::GuestAgent))
        .collect()
}

/// The address leased to `mac`, if its lease is bound and runs past `now` (seconds
/// since the Unix epoch).
pub fn from_leases(records: &[LeaseRecord], mac: &str, now: u64, prefix: Option<u8>) -> Vec<Found> {
    let Some(mac) = normal_mac(mac) else {
        return Vec::new();
    };
    records
        .iter()
        .filter(|r| r.mac == mac && r.bound && r.expires > now)
        .map(|r| Found::new(IpAddr::V4(r.ip), prefix, Source::Dhcp))
        .collect()
}

/// `ATF_COM`: the neighbour's hardware address is known.
const COMPLETE: u32 = 0x2;

/// The addresses `/proc/net/arp` (`arp`, its text) knows for `mac`.
pub fn from_arp(arp: &str, mac: &str, prefix: Option<u8>) -> Vec<Found> {
    let Some(mac) = normal_mac(mac) else {
        return Vec::new();
    };
    arp.lines()
        .skip(1)
        .take(4096)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let address: Ipv4Addr = fields.first()?.parse().ok()?;
            let flags = u32::from_str_radix(fields.get(2)?.trim_start_matches("0x"), 16).ok()?;
            let hardware = normal_mac(fields.get(3)?)?;
            (flags & COMPLETE != 0 && hardware == mac)
                .then(|| Found::new(IpAddr::V4(address), prefix, Source::Neighbours))
        })
        .filter(|found| useful(found.address))
        .collect()
}

/// The sources' addresses in order, each address once, capped.
pub fn merge(sources: impl IntoIterator<Item = Vec<Found>>) -> Vec<Found> {
    let mut all: Vec<Found> = Vec::new();
    for found in sources.into_iter().flatten() {
        if all.len() < MAX_ADDRESSES && !all.iter().any(|f| f.address == found.address) {
            all.push(found);
        }
    }
    all
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use qmp::ga::Address;

    use super::*;

    const MAC: &str = "52:54:00:AB:cd:01";

    #[test]
    fn the_agent_gives_the_adapters_useful_addresses() {
        let interfaces = vec![
            Interface {
                name: "lo".into(),
                mac: Some("00:00:00:00:00:00".into()),
                addresses: vec![Address {
                    ip: "127.0.0.1".parse().unwrap(),
                    prefix: 8,
                }],
            },
            Interface {
                name: "eth0".into(),
                mac: Some("52:54:00:ab:cd:01".into()),
                addresses: ["10.43.0.2", "fe80::1", "fd00::2", "224.0.0.1"]
                    .iter()
                    .map(|ip| Address {
                        ip: ip.parse().unwrap(),
                        prefix: 24,
                    })
                    .collect(),
            },
        ];
        let found = from_agent(&interfaces, MAC);
        let addresses: Vec<String> = found.iter().map(|f| f.address.to_string()).collect();
        assert_eq!(addresses, ["10.43.0.2", "fd00::2"]);
        assert_eq!(found[1].family, "ipv6");
        assert!(from_agent(&interfaces, "not a mac").is_empty());
    }

    #[test]
    fn only_bound_unexpired_leases_count() {
        let lease = |mac: &str, ip: [u8; 4], expires, bound| LeaseRecord {
            mac: mac.into(),
            ip: Ipv4Addr::from(ip),
            expires,
            bound,
        };
        let records = vec![
            lease("52:54:00:ab:cd:01", [10, 0, 0, 2], 200, true),
            lease("52:54:00:ab:cd:01", [10, 0, 0, 3], 50, true),
            lease("52:54:00:ab:cd:01", [10, 0, 0, 4], 200, false),
            lease("52:54:00:ab:cd:02", [10, 0, 0, 5], 200, true),
        ];
        let found = from_leases(&records, MAC, 100, Some(24));
        assert_eq!(
            found,
            [Found::new(
                "10.0.0.2".parse().unwrap(),
                Some(24),
                Source::Dhcp
            )]
        );
    }

    #[test]
    fn complete_neighbours_with_the_mac_count() {
        let arp = "IP address       HW type     Flags       HW address            Mask     Device\n\
                   10.43.0.2        0x1         0x2         52:54:00:ab:cd:01     *        vmcb-1\n\
                   10.43.0.3        0x1         0x0         52:54:00:ab:cd:01     *        vmcb-1\n\
                   10.43.0.4        0x1         0x2         52:54:00:ab:cd:09     *        vmcb-1\n\
                   garbage line\n\
                   0.0.0.0          0x1         0x2         52:54:00:ab:cd:01     *        vmcb-1\n";
        let found = from_arp(arp, MAC, None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].address.to_string(), "10.43.0.2");
        assert_eq!(found[0].source, Source::Neighbours);
    }

    #[test]
    fn merging_keeps_the_first_source_and_a_cap() {
        let ip = |n: u8| IpAddr::V4(Ipv4Addr::new(10, 0, 0, n));
        let merged = merge([
            vec![Found::new(ip(2), Some(24), Source::GuestAgent)],
            vec![
                Found::new(ip(2), None, Source::Dhcp),
                Found::new(ip(3), None, Source::Dhcp),
            ],
            (0..40)
                .map(|n| Found::new(ip(n), None, Source::Neighbours))
                .collect(),
        ]);
        assert_eq!(merged[0].source, Source::GuestAgent);
        assert_eq!(merged[1].address, ip(3));
        assert_eq!(merged.len(), MAX_ADDRESSES);
    }
}
