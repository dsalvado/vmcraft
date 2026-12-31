//! vmcraft's nftables table, `inet vmcraft`, written whole from the bridges the helper
//! keeps and loaded in one transaction (`nft -f`), so it is never half-made.
//!
//! - A NAT bridge's subnet is masqueraded when it leaves through any other interface;
//!   its VMs may start connections out, and only replies come back in.
//! - A bridge without NAT (host-only) is never forwarded, either way: IP forwarding is
//!   on for the whole host once any NAT network exists.
//! - Nothing is forwarded between two of vmcraft's bridges.
//!
//! Other tables (Docker's, ufw's, firewalld's) still see the traffic: a drop there wins.
//! [`blocking_chains`] finds them so the user can be told why NAT doesn't reach out.

use std::fmt::Write as _;
use std::net::Ipv4Addr;

use serde_json::Value;
use vm_core::branding::{DIR_NAME, INTERFACE_PREFIX};

use crate::names::HostAddress;

/// One bridge as the firewall sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bridge {
    pub name: String,
    /// The host's address on it; NAT needs one.
    pub address: Option<HostAddress>,
    pub nat: bool,
}

/// The subnet `address` is in, `10.1.0.0/24`.
fn subnet(address: HostAddress) -> String {
    let mask = u32::MAX << (32 - u32::from(address.prefix));
    format!(
        "{}/{}",
        Ipv4Addr::from(u32::from(address.ip) & mask),
        address.prefix
    )
}

/// The `nft -f` input that replaces the table with one for `bridges`. Names and
/// addresses were checked when the bridges were made, so nothing here needs quoting
/// beyond the double quotes nft wants around interface names.
pub fn ruleset(bridges: &[Bridge]) -> String {
    // Making the table first lets `delete` succeed when there was none.
    let mut text = format!("table inet {DIR_NAME}\ndelete table inet {DIR_NAME}\n");
    if bridges.is_empty() {
        return text;
    }
    let ours = format!("{INTERFACE_PREFIX}b-*");
    let mut forward = format!(
        "\t\ttype filter hook forward priority filter; policy accept;\n\
         \t\tiifname \"{ours}\" oifname \"{ours}\" drop\n"
    );
    let mut postrouting =
        String::from("\t\ttype nat hook postrouting priority srcnat; policy accept;\n");
    for bridge in bridges {
        let name = &bridge.name;
        if let (true, Some(address)) = (bridge.nat, bridge.address) {
            let subnet = subnet(address);
            let _ = writeln!(forward, "\t\tiifname \"{name}\" ip saddr {subnet} accept");
            let _ = writeln!(
                forward,
                "\t\toifname \"{name}\" ct state established,related accept"
            );
            let _ = writeln!(
                postrouting,
                "\t\tip saddr {subnet} oifname != \"{name}\" masquerade"
            );
        }
        let _ = writeln!(forward, "\t\tiifname \"{name}\" drop");
        let _ = writeln!(forward, "\t\toifname \"{name}\" drop");
    }
    let _ = write!(
        text,
        "table inet {DIR_NAME} {{\n\tchain forward {{\n{forward}\t}}\n\tchain postrouting {{\n{postrouting}\t}}\n}}\n"
    );
    text
}

/// Other tables' forward chains whose policy drops packets, from `nft -j list ruleset`:
/// `ip filter FORWARD` and the like. Each would stop NAT networks reaching out, unless
/// its table accepts what comes in from vmcraft's bridges (`ufw route allow in on
/// vmcb+`, or a rule in Docker's `DOCKER-USER`): that table is left out.
pub fn blocking_chains(listing: &str) -> Vec<String> {
    let Ok(listing) = serde_json::from_str::<Value>(listing) else {
        return Vec::new();
    };
    let Some(entries) = listing.get("nftables").and_then(Value::as_array) else {
        return Vec::new();
    };
    let text_of = |object: &Value, key: &str| -> String {
        object
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let open: Vec<(String, String)> = entries
        .iter()
        .filter_map(|entry| entry.get("rule"))
        .filter(|rule| accepts_our_bridges(rule))
        .map(|rule| (text_of(rule, "family"), text_of(rule, "table")))
        .collect();
    entries
        .iter()
        .filter_map(|entry| entry.get("chain"))
        .filter(|chain| {
            let text = |key: &str| chain.get(key).and_then(Value::as_str).unwrap_or("");
            text("hook") == "forward"
                && text("policy") == "drop"
                && !(text("family") == "inet" && text("table") == DIR_NAME)
                && !open
                    .iter()
                    .any(|(family, table)| family == text("family") && table == text("table"))
        })
        .map(|chain| {
            let text = |key: &str| {
                chain
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .chars()
                    .take(64)
                    .collect::<String>()
            };
            format!("{} {} {}", text("family"), text("table"), text("name"))
        })
        .take(16)
        .collect()
}

/// A rule that accepts packets coming in from vmcraft's bridges (`iifname "vmcb*"`, as
/// iptables writes `-i vmcb+`, or one bridge's name, `vmcb-…`).
fn accepts_our_bridges(rule: &Value) -> bool {
    let Some(parts) = rule.get("expr").and_then(Value::as_array) else {
        return false;
    };
    let from_ours = parts
        .iter()
        .filter_map(|part| part.get("match"))
        .any(|matched| {
            matched.pointer("/left/meta/key").and_then(Value::as_str) == Some("iifname")
                && matched.get("op").and_then(Value::as_str) == Some("==")
                && matched
                    .get("right")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.starts_with(&format!("{INTERFACE_PREFIX}b")))
        });
    from_ours && parts.iter().any(|part| part.get("accept").is_some())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn bridge(name: &str, address: &str, nat: bool) -> Bridge {
        Bridge {
            name: name.into(),
            address: HostAddress::parse(address),
            nat,
        }
    }

    #[test]
    fn no_bridges_means_no_table() {
        assert_eq!(
            ruleset(&[]),
            "table inet vmcraft\ndelete table inet vmcraft\n"
        );
    }

    #[test]
    fn nat_is_masqueraded_and_host_only_never_forwarded() {
        let text = ruleset(&[
            bridge("vmcb-nat1", "10.1.0.1/24", true),
            bridge("vmcb-host", "10.2.0.1/24", false),
        ]);
        let expected = "table inet vmcraft\n\
            delete table inet vmcraft\n\
            table inet vmcraft {\n\
            \tchain forward {\n\
            \t\ttype filter hook forward priority filter; policy accept;\n\
            \t\tiifname \"vmcb-*\" oifname \"vmcb-*\" drop\n\
            \t\tiifname \"vmcb-nat1\" ip saddr 10.1.0.0/24 accept\n\
            \t\toifname \"vmcb-nat1\" ct state established,related accept\n\
            \t\tiifname \"vmcb-nat1\" drop\n\
            \t\toifname \"vmcb-nat1\" drop\n\
            \t\tiifname \"vmcb-host\" drop\n\
            \t\toifname \"vmcb-host\" drop\n\
            \t}\n\
            \tchain postrouting {\n\
            \t\ttype nat hook postrouting priority srcnat; policy accept;\n\
            \t\tip saddr 10.1.0.0/24 oifname != \"vmcb-nat1\" masquerade\n\
            \t}\n\
            }\n";
        assert_eq!(text, expected);
    }

    #[test]
    fn nat_without_an_address_masquerades_nothing() {
        let text = ruleset(&[bridge("vmcb-odd", "", true)]);
        assert!(!text.contains("masquerade"));
        assert!(text.contains("iifname \"vmcb-odd\" drop"));
    }

    #[test]
    fn a_table_that_accepts_our_bridges_doesn_t_block() {
        // ufw's FORWARD keeps its drop policy; `ufw route allow in on vmcb+` adds an
        // accept to a chain of the same table, which opens it for our bridges.
        let chain = |family: &str| {
            serde_json::json!({"chain": {"family": family, "table": "filter",
                "name": "FORWARD", "hook": "forward", "policy": "drop"}})
        };
        let rule = |family: &str, name: &str, verdict: &str| {
            serde_json::json!({"rule": {"family": family, "table": "filter",
                "chain": "ufw-user-forward", "expr": [
                {"match": {"op": "==", "left": {"meta": {"key": "iifname"}}, "right": name}},
                {"counter": {"packets": 0, "bytes": 0}},
                {verdict: null}]}})
        };
        let listing = |entries: Vec<serde_json::Value>| {
            serde_json::json!({ "nftables": entries }).to_string()
        };
        assert_eq!(
            blocking_chains(&listing(vec![chain("ip"), chain("ip6")])),
            ["ip filter FORWARD", "ip6 filter FORWARD"]
        );
        assert_eq!(
            blocking_chains(&listing(vec![
                chain("ip"),
                chain("ip6"),
                rule("ip", "vmcb*", "accept")
            ])),
            ["ip6 filter FORWARD"],
            "only the table with the rule is open"
        );
        for (name, verdict) in [("vmcb*", "drop"), ("eth0", "accept"), ("vmct*", "accept")] {
            assert_eq!(
                blocking_chains(&listing(vec![chain("ip"), rule("ip", name, verdict)])),
                ["ip filter FORWARD"],
                "{name} {verdict}"
            );
        }
        assert!(
            blocking_chains(&listing(vec![
                chain("ip"),
                rule("ip", "vmcb-0a1b2c3d", "accept")
            ]))
            .is_empty()
        );
    }

    #[test]
    fn dropping_forward_chains_elsewhere_are_found() {
        let listing = r#"{"nftables": [
            {"metainfo": {"version": "1.0.9"}},
            {"chain": {"family": "ip", "table": "filter", "name": "FORWARD", "hook": "forward", "policy": "drop"}},
            {"chain": {"family": "inet", "table": "vmcraft", "name": "forward", "hook": "forward", "policy": "drop"}},
            {"chain": {"family": "inet", "table": "firewalld", "name": "filter_FORWARD", "hook": "forward", "policy": "accept"}},
            {"chain": {"family": "ip", "table": "filter", "name": "DOCKER"}}
        ]}"#;
        assert_eq!(blocking_chains(listing), ["ip filter FORWARD"]);
        assert!(blocking_chains("not json").is_empty());
        assert!(blocking_chains(r#"{"nftables": 5}"#).is_empty());
    }
}
