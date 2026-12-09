//! The switch's MAC address table: which port each address was last seen on.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use dhcp::Mac;

/// Addresses remembered at once. A guest sending from endless made-up addresses fills
/// the table; then new addresses are not learned and their frames are flooded, as on a
/// hardware switch, and nothing grows.
pub const MAX_ADDRESSES: usize = 4096;

/// How long an address is remembered without being seen.
pub const AGEING: Duration = Duration::from_secs(300);

pub type PortId = u64;

#[derive(Debug, Default)]
pub struct Table {
    entries: HashMap<Mac, (PortId, Instant)>,
}

impl Table {
    /// Records that `mac` sent from `port`.
    pub fn learn(&mut self, mac: Mac, port: PortId, now: Instant) {
        if self.entries.len() >= MAX_ADDRESSES && !self.entries.contains_key(&mac) {
            self.entries
                .retain(|_, (_, seen)| now.saturating_duration_since(*seen) < AGEING);
            if self.entries.len() >= MAX_ADDRESSES {
                return;
            }
        }
        self.entries.insert(mac, (port, now));
    }

    /// The port `mac` was last seen on, if recently.
    pub fn port_of(&self, mac: &Mac, now: Instant) -> Option<PortId> {
        self.entries
            .get(mac)
            .filter(|(_, seen)| now.saturating_duration_since(*seen) < AGEING)
            .map(|(port, _)| *port)
    }

    /// Forgets every address seen on `port`, which has gone.
    pub fn forget_port(&mut self, port: PortId) {
        self.entries.retain(|_, (on, _)| *on != port);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn mac(n: u32) -> Mac {
        let [a, b, c, d] = n.to_be_bytes();
        [0x52, 0x54, a, b, c, d]
    }

    #[test]
    fn addresses_are_learned_moved_aged_and_forgotten() {
        let start = Instant::now();
        let mut table = Table::default();
        table.learn(mac(1), 1, start);
        assert_eq!(table.port_of(&mac(1), start), Some(1));
        table.learn(mac(1), 2, start);
        assert_eq!(table.port_of(&mac(1), start), Some(2), "a VM moved ports");
        assert_eq!(table.port_of(&mac(1), start + AGEING), None);
        table.forget_port(2);
        assert!(table.is_empty());
    }

    #[test]
    fn a_flood_of_addresses_is_capped() {
        let start = Instant::now();
        let mut table = Table::default();
        for n in 0..(MAX_ADDRESSES as u32 + 100) {
            table.learn(mac(n), 1, start);
        }
        assert_eq!(table.len(), MAX_ADDRESSES);
        // Once the old ones age out, new ones are learned again.
        let later = start + AGEING;
        table.learn(mac(999_999), 2, later);
        assert_eq!(table.port_of(&mac(999_999), later), Some(2));
        assert_eq!(table.len(), 1);
    }
}
