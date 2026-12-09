//! The Network panel on a VM's summary page: each adapter's network, state, addresses
//! and port forwards, read from the backend's `vm.addresses`.
//!
//! [`read`] turns the report into what the panel shows, without the engine (this crate
//! builds for the web); [`main_address`] is what Copy IP Address copies. Every string
//! from the report is cut to a sane length before it is shown.

use serde_json::Value;

/// The longest text kept from the report.
const MAX_TEXT: usize = 500;
/// The most addresses or forwards shown per adapter.
const MAX_ITEMS: usize = 16;

/// One address, with where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub address: String,
    pub ipv4: bool,
    /// "the guest agent", "vmcraft's DHCP", "the neighbour table".
    pub source: String,
}

/// One port forward on the VM's own NAT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    /// Such as `localhost:2222 → guest port 22 (TCP)`.
    pub text: String,
    /// The ssh command for a forward to port 22.
    pub ssh: Option<String>,
}

/// One adapter as the panel shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    pub id: String,
    /// The `mode` the report gives: `nat`, `host-only`, `bridged`, ...
    pub mode: String,
    /// Such as "Host-only network lab".
    pub title: String,
    /// `ok`, `waiting`, `forwarded`, `stopped` or `disconnected`.
    pub state: String,
    pub addresses: Vec<Address>,
    pub forwards: Vec<Forward>,
    pub hint: Option<String>,
}

/// The whole report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub running: bool,
    pub adapters: Vec<Adapter>,
}

impl Report {
    /// Whether an adapter of the running VM still waits for an address, so the panel
    /// should look again soon.
    pub fn waiting(&self) -> bool {
        self.running && self.adapters.iter().any(|a| a.state == "waiting")
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(MAX_TEXT)
        .collect()
}

fn list<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_ITEMS)
}

fn title(mode: &str, network: &str) -> String {
    match mode {
        "nat" => "NAT (this VM's own)".to_owned(),
        "nat-network" => format!("NAT network {network}"),
        "host-only" => format!("Host-only network {network}"),
        "bridged" => format!("Bridged network {network}"),
        "private" => format!("Private network {network}"),
        "disconnected" => "Not connected".to_owned(),
        other => other.to_owned(),
    }
}

fn source(name: &str) -> String {
    match name {
        "guest-agent" => "the guest agent",
        "dhcp" => "vmcraft's DHCP",
        "neighbours" => "the neighbour table",
        _ => "unknown",
    }
    .to_owned()
}

/// What `vm.addresses` reported, as the panel shows it.
pub fn read(report: &Value) -> Report {
    let adapters = list(report, "adapters")
        .map(|adapter| {
            let mode = text(adapter, "mode");
            Adapter {
                id: text(adapter, "adapter"),
                title: title(&mode, &text(adapter, "network")),
                mode,
                state: text(adapter, "state"),
                addresses: list(adapter, "addresses")
                    .map(|found| Address {
                        address: text(found, "address"),
                        ipv4: text(found, "family") == "ipv4",
                        source: source(&text(found, "source")),
                    })
                    .filter(|found| !found.address.is_empty())
                    .collect(),
                forwards: list(adapter, "forwards")
                    .map(|forward| {
                        let port =
                            |key: &str| forward.get(key).and_then(Value::as_u64).unwrap_or(0);
                        Forward {
                            text: format!(
                                "{}:{} → guest port {} ({})",
                                text(forward, "host"),
                                port("port"),
                                port("guest_port"),
                                text(forward, "protocol").to_uppercase()
                            ),
                            ssh: forward
                                .get("ssh")
                                .and_then(Value::as_str)
                                .map(|s| s.chars().take(MAX_TEXT).collect()),
                        }
                    })
                    .collect(),
                hint: adapter
                    .get("hint")
                    .and_then(Value::as_str)
                    .map(|s| s.chars().take(MAX_TEXT).collect()),
            }
        })
        .collect();
    Report {
        running: report.get("running").and_then(Value::as_bool) == Some(true),
        adapters,
    }
}

/// The VM's main address, as Copy IP Address copies it: the first address on a
/// network this computer is on (host-only, NAT network), IPv4 first; else the first on
/// any adapter, IPv4 first.
pub fn main_address(report: &Report) -> Option<String> {
    let pick = |adapters: &mut dyn Iterator<Item = &Adapter>| {
        let all: Vec<&Address> = adapters.flat_map(|a| a.addresses.iter()).collect();
        all.iter()
            .find(|a| a.ipv4)
            .or_else(|| all.first())
            .map(|a| a.address.clone())
    };
    pick(
        &mut report
            .adapters
            .iter()
            .filter(|a| matches!(a.mode.as_str(), "host-only" | "nat-network")),
    )
    .or_else(|| pick(&mut report.adapters.iter()))
}

/// What the panel says when no adapter has an address to copy.
pub fn no_address(report: &Report) -> String {
    if !report.running {
        return "The VM is not running, so it has no address.".to_owned();
    }
    report
        .adapters
        .iter()
        .find_map(|a| a.hint.clone())
        .unwrap_or_else(|| "The VM has no address yet.".to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use serde_json::json;

    use super::*;

    fn sample() -> Value {
        json!({"running": true, "guest_agent": "answered", "adapters": [
            {"adapter": "net0", "mode": "nat", "network": null, "state": "forwarded",
             "forwards": [{"protocol": "tcp", "host": "localhost", "port": 2222,
                           "guest_port": 22, "ssh": "ssh -p 2222 localhost"}],
             "addresses": [{"address": "10.0.2.15", "family": "ipv4", "source": "guest-agent"}],
             "hint": "This adapter's NAT is the VM's own."},
            {"adapter": "net1", "mode": "host-only", "network": "lab", "state": "ok",
             "addresses": [{"address": "fd00::5", "family": "ipv6", "source": "guest-agent"},
                           {"address": "10.43.0.5", "family": "ipv4", "source": "dhcp"}]},
            {"adapter": "net2", "mode": "bridged", "network": "office", "state": "waiting",
             "addresses": [], "hint": "Waiting for address: install the guest agent."},
        ]})
    }

    #[test]
    fn the_report_reads_as_the_panel_shows_it() {
        let report = read(&sample());
        assert!(report.running && report.waiting());
        let [nat, lab, office] = &report.adapters[..] else {
            panic!("three adapters");
        };
        assert_eq!(nat.title, "NAT (this VM's own)");
        assert_eq!(nat.forwards[0].text, "localhost:2222 → guest port 22 (TCP)");
        assert_eq!(
            nat.forwards[0].ssh.as_deref(),
            Some("ssh -p 2222 localhost")
        );
        assert_eq!(lab.title, "Host-only network lab");
        assert_eq!(lab.addresses[1].source, "vmcraft's DHCP");
        assert_eq!(
            office.hint.as_deref(),
            Some("Waiting for address: install the guest agent.")
        );
    }

    #[test]
    fn the_main_address_is_one_this_computer_reaches() {
        let report = read(&sample());
        assert_eq!(main_address(&report).as_deref(), Some("10.43.0.5"));
        let mut only_nat = report.clone();
        only_nat.adapters.retain(|a| a.mode == "nat");
        assert_eq!(main_address(&only_nat).as_deref(), Some("10.0.2.15"));
        only_nat.adapters[0].addresses.clear();
        assert_eq!(main_address(&only_nat), None);
        assert_eq!(no_address(&only_nat), "This adapter's NAT is the VM's own.");
    }

    #[test]
    fn hostile_reports_are_cut_down() {
        let long = "x".repeat(10_000);
        let many: Vec<Value> = (0..100)
            .map(|_| json!({"address": long, "family": "ipv4", "source": "dhcp"}))
            .collect();
        let report = read(&json!({"running": true, "adapters": [
            {"adapter": long, "mode": "host-only", "state": "ok", "addresses": many}]}));
        let adapter = &report.adapters[0];
        assert_eq!(adapter.id.len(), MAX_TEXT);
        assert_eq!(adapter.addresses.len(), MAX_ITEMS);
        assert_eq!(read(&json!("nonsense")), Report::default());
    }
}
