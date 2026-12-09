//! What the helper accepts: interface names with vmcraft's prefix, host adapter names,
//! private IPv4 addresses and unicast MAC addresses.

use std::net::Ipv4Addr;

use vm_core::branding::INTERFACE_PREFIX;

/// Linux allows 15 characters in an interface name.
pub const MAX_NAME: usize = 15;

/// Whether `name` is an interface vmcraft may make or remove: its prefix, then lowercase
/// letters, digits and `-`, at most 15 characters.
pub fn is_ours(name: &str) -> bool {
    name.len() <= MAX_NAME
        && name.len() > INTERFACE_PREFIX.len()
        && name.starts_with(INTERFACE_PREFIX)
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether `name` could be one of the host's own adapters: 1 to 15 letters, digits,
/// `-`, `_` and `.` (not starting with `.`), and not one of vmcraft's.
pub fn is_adapter_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !name.starts_with('.')
        && !is_ours(name)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// A unicast MAC address, `52:54:00:12:34:56`, not all zeros.
pub fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let mut mac = [0_u8; 6];
    let mut parts = text.split(':');
    for byte in &mut mac {
        let part = parts.next()?;
        if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    if parts.next().is_some() || mac == [0; 6] || mac.first().is_some_and(|b| b & 1 == 1) {
        return None;
    }
    Some(mac)
}

/// A host address on a bridge, `10.1.0.1/24`: a private IPv4 address that is neither
/// the network's nor its broadcast address, prefix 16 to 30.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostAddress {
    pub ip: Ipv4Addr,
    pub prefix: u8,
}

impl HostAddress {
    pub fn parse(text: &str) -> Option<Self> {
        let (ip, prefix) = text.split_once('/')?;
        // Only plain digits: no signs, spaces or leading `+`.
        if prefix.is_empty() || prefix.len() > 2 || !prefix.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let ip: Ipv4Addr = ip.parse().ok()?;
        let prefix: u8 = prefix.parse().ok()?;
        if !(16..=30).contains(&prefix) || !ip.is_private() {
            return None;
        }
        let mask = u32::MAX << (32 - u32::from(prefix));
        let host = u32::from(ip) & !mask;
        (host != 0 && host != !mask).then_some(Self { ip, prefix })
    }
}

impl std::fmt::Display for HostAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.ip, self.prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_interfaces_are_accepted() {
        for good in ["vmcbr-lab", "vmct-1000-0", "vmc0", "vmc-123456789ab"] {
            assert!(is_ours(good), "{good}");
        }
        for bad in [
            "vmc",
            "eth0",
            "lo",
            "VMCbr",
            "vmcbr lab",
            "vmc/../eth0",
            "vmc-1234567890ab",
            "vmcbr.1",
            "",
            "vmcé",
        ] {
            assert!(!is_ours(bad), "{bad}");
        }
    }

    #[test]
    fn adapter_names_and_macs_are_checked() {
        for good in ["eth0", "enp3s0", "wlp2s0", "bond0.100", "en_x"] {
            assert!(is_adapter_name(good), "{good}");
        }
        for bad in [
            "",
            ".x",
            "vmcb-1",
            "eth 0",
            "eth0/..",
            "a234567890123456",
            "et\u{e9}",
        ] {
            assert!(!is_adapter_name(bad), "{bad}");
        }
        assert_eq!(
            parse_mac("52:54:00:aB:34:56"),
            Some([0x52, 0x54, 0, 0xab, 0x34, 0x56])
        );
        for bad in [
            "01:00:5e:00:00:01",
            "00:00:00:00:00:00",
            "52:54:00:12:34",
            "52:54:00:12:34:56:78",
            "52-54-00-12-34-56",
            "52:54:00:12:34:+6",
            "",
        ] {
            assert_eq!(parse_mac(bad), None, "{bad}");
        }
    }

    #[test]
    fn host_addresses_are_private_and_not_network_or_broadcast() {
        assert_eq!(
            HostAddress::parse("10.1.0.1/24").map(|a| a.to_string()),
            Some("10.1.0.1/24".into())
        );
        assert!(HostAddress::parse("192.168.100.1/24").is_some());
        for bad in [
            "8.8.8.1/24",
            "10.1.0.0/24",
            "10.1.0.255/24",
            "10.1.0.1/8",
            "10.1.0.1/31",
            "10.1.0.1",
            "10.1.0.1/+24",
            "10.1.0.1/ 24",
            "10.1.0.1/024",
            "fd00::1/64",
            "10.1.0.1/24,dev,eth0",
        ] {
            assert_eq!(HostAddress::parse(bad), None, "{bad}");
        }
    }
}
