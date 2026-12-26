//! Property tests (M9.6): QEMU's and the guest agent's output is hostile. Any bytes in
//! place of a greeting, replies or events, and any JSON in place of the guest's
//! interface list, give an answer or an error, never a panic or a wait past the input.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{Cursor, Read, Write};
use std::time::Duration;

use proptest::prelude::*;
use qmp::Client;
use qmp::ga::{GuestAgent, Timed, normal_mac, parse_interfaces};
use serde_json::{Value, json};

/// A stream that reads a script and throws away what is written; at the script's end
/// reads give 0, as a closed socket does.
struct Script(Cursor<Vec<u8>>);

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Script {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Timed for Script {
    fn set_read_deadline(&mut self, _left: Duration) -> std::io::Result<()> {
        Ok(())
    }
}

const GREETING: &str = r#"{"QMP": {"version": {"qemu": {"micro": 2, "minor": 2, "major": 8}, "package": ""}, "capabilities": ["oob"]}}"#;

/// Lines that look like QMP: replies with odd ids, errors, events, and junk.
fn qmp_line() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        (any::<i64>(), any_json())
            .prop_map(|(id, ret)| json!({"return": ret, "id": id}).to_string().into_bytes()),
        (0_u64..4, "\\PC{0,20}").prop_map(|(id, desc)| {
            json!({"error": {"class": "GenericError", "desc": desc}, "id": id})
                .to_string()
                .into_bytes()
        }),
        ("[A-Z_]{0,12}", any_json()).prop_map(|(event, data)| {
            json!({"event": event, "data": data, "timestamp": {"seconds": 1, "microseconds": 2}})
                .to_string()
                .into_bytes()
        }),
        any_json().prop_map(|v| v.to_string().into_bytes()),
        proptest::collection::vec(any::<u8>(), 0..80),
    ]
}

fn any_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        "\\PC{0,16}".prop_map(Value::from),
    ];
    leaf.prop_recursive(4, 48, 6, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::from),
            proptest::collection::btree_map(
                prop_oneof![
                    Just("name".to_owned()),
                    Just("hardware-address".to_owned()),
                    Just("ip-addresses".to_owned()),
                    Just("ip-address".to_owned()),
                    Just("prefix".to_owned()),
                    Just("return".to_owned()),
                    Just("id".to_owned()),
                    "[a-z-]{0,10}",
                ],
                inner,
                0..6
            )
            .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

fn script(lines: &[Vec<u8>]) -> Script {
    let mut bytes = Vec::new();
    for line in lines {
        bytes.extend_from_slice(line);
        bytes.push(b'\n');
    }
    Script(Cursor::new(bytes))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn any_greeting_is_read_or_refused(bytes in proptest::collection::vec(any::<u8>(), 0..300),
                                       line in qmp_line()) {
        let _ = Client::handshake(Script(Cursor::new(bytes)));
        let _ = Client::handshake(script(&[line]));
    }

    #[test]
    fn any_replies_and_events_are_read_or_refused(lines in proptest::collection::vec(qmp_line(), 0..12)) {
        let mut all = vec![GREETING.as_bytes().to_vec(), br#"{"return": {}, "id": 0}"#.to_vec()];
        all.extend(lines);
        if let Ok(mut client) = Client::handshake(script(&all)) {
            let _ = client.execute_raw("query-status", json!({}));
            let _ = client.take_events();
            let _ = client.execute_raw("cont", json!({}));
        }
    }

    #[test]
    fn any_guest_agent_output_is_read_or_refused(
        before in proptest::collection::vec(any::<u8>(), 0..64),
        lines in proptest::collection::vec(qmp_line(), 0..8),
        delimiter in any::<bool>(),
    ) {
        let mut bytes = before;
        if delimiter {
            bytes.push(0xff);
        }
        bytes.extend_from_slice(br#"{"return": 7}"#);
        bytes.push(b'\n');
        for line in &lines {
            bytes.extend_from_slice(line);
            bytes.push(b'\n');
        }
        if let Ok(mut agent) = GuestAgent::sync(Script(Cursor::new(bytes)), Duration::from_secs(5), 7) {
            let _ = agent.info();
            let _ = agent.interfaces();
            let _ = agent.ping();
        }
    }

    #[test]
    fn any_interface_list_is_capped_and_checked(reply in any_json()) {
        for interface in parse_interfaces(&reply) {
            if let Some(mac) = &interface.mac {
                prop_assert_eq!(mac.len(), 17);
            }
            for address in interface.addresses {
                let most = if address.ip.is_ipv4() { 32 } else { 128 };
                prop_assert!(address.prefix <= most, "prefix {}", address.prefix);
            }
        }
        let wrapped = json!([{"name": "eth0", "ip-addresses": [reply]}]);
        let _ = parse_interfaces(&wrapped);
    }

    #[test]
    fn any_text_is_a_mac_or_not(text in "\\PC{0,24}") {
        if let Some(mac) = normal_mac(&text) {
            prop_assert_eq!(normal_mac(&mac), Some(mac));
        }
    }
}
