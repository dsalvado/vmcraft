//! Names of the host interfaces vmcraft makes for its networks.
//!
//! Linux allows 15 characters a name, and network names may have 32, so names are made
//! from a hash: the same network or adapter always gets the same name, on every start
//! and in every vmcraft process, with nothing to store. Each name is the interface
//! prefix (`vmc`), a letter for its kind and 8 hex digits: 13 characters.
//!
//! - `vmcb-<hash of network>`: a network's bridge.
//! - `vmcd-<hash of network>`: the tap the host agent's DHCP server uses on that bridge.
//! - `vmct-<hash of VM id and adapter id>`: a VM adapter's tap.
//! - `vmcv-<hash of VM id and adapter id>`: a VM adapter's macvtap (bridged networks).

use vm_core::branding::INTERFACE_PREFIX;

/// FNV-1a, 32 bits: small and stable across versions, which is all these names need.
fn fnv1a(parts: &[&[u8]]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for part in parts {
        for byte in *part {
            hash ^= u32::from(*byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        // A separator, so ("ab", "c") and ("a", "bc") differ.
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn name(kind: char, hash: u32) -> String {
    format!("{INTERFACE_PREFIX}{kind}-{hash:08x}")
}

/// Network `network`'s bridge.
pub fn bridge(network: &str) -> String {
    name('b', fnv1a(&[network.as_bytes()]))
}

/// The tap the host agent's DHCP server uses on network `network`'s bridge.
pub fn dhcp_tap(network: &str) -> String {
    name('d', fnv1a(&[network.as_bytes()]))
}

/// The tap for adapter `adapter` of the VM with id `vm`.
pub fn adapter_tap(vm: &uuid::Uuid, adapter: &str) -> String {
    name('t', fnv1a(&[vm.as_bytes(), adapter.as_bytes()]))
}

/// The macvtap for adapter `adapter` of the VM with id `vm`, on a bridged network.
pub fn adapter_macvtap(vm: &uuid::Uuid, adapter: &str) -> String {
    name('v', fnv1a(&[vm.as_bytes(), adapter.as_bytes()]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_stable_short_and_ours() {
        let vm = uuid::Uuid::from_u128(0x1234);
        let names = [
            bridge("lab"),
            dhcp_tap("lab"),
            adapter_tap(&vm, "net0"),
            adapter_macvtap(&vm, "net0"),
        ];
        for name in &names {
            assert_eq!(name.len(), 13, "{name}");
            assert!(name.starts_with(INTERFACE_PREFIX));
            assert!(
                name.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            );
        }
        // Fixed values: these names must never change between versions, or a host
        // would keep interfaces nothing knows the name of.
        assert_eq!(bridge("lab"), "vmcb-e905e751");
        assert_eq!(bridge("lab"), bridge("lab"));
        assert_ne!(bridge("lab"), bridge("lab2"));
        assert_ne!(adapter_tap(&vm, "net0"), adapter_tap(&vm, "net1"));
        assert_ne!(
            adapter_tap(&vm, "net0"),
            adapter_tap(&uuid::Uuid::from_u128(0x1235), "net0")
        );
    }
}
