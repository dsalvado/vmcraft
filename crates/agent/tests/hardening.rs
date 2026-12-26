//! Property tests (M9.6): requests to the host agent are hostile. Any bytes on the REST
//! socket, and any line on the JSON socket, get an answer or are dropped, never a panic.
//! The engine is a fresh one in a temporary folder; the commands run are ones that only
//! read, so nothing outside the test changes whatever the arguments.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{Cursor, Read, Write};
use std::sync::Arc;

use agent::rest::{self, Request};
use agent::server::Server;
use engine::Engine;
use engine::host::Host;
use proptest::prelude::*;
use serde_json::{Value, json};
use tempfile::TempDir;

/// Reads a script and keeps what is written, as a client socket would.
struct Script {
    input: Cursor<Vec<u8>>,
    output: Vec<u8>,
}

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Script {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.output.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn server() -> (TempDir, Arc<Server>) {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    (dir, Server::new(Engine::new(host)))
}

/// Commands that only read: whatever arguments they get, they change nothing.
const READING: &[&str] = &[
    "vm.info",
    "vm.status",
    "vm.verify",
    "vm.compatibility",
    "vm.device-status",
    "vm.log",
    "snapshot.list",
];

fn any_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        "\\PC{0,24}".prop_map(Value::from),
        Just(Value::from("../../../etc/passwd")),
    ];
    leaf.prop_recursive(3, 24, 5, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            proptest::collection::btree_map(
                prop_oneof![
                    Just("bundle".to_owned()),
                    Just("name".to_owned()),
                    Just("lines".to_owned()),
                    "[a-z-]{0,10}",
                ],
                inner,
                0..4
            )
            .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

fn http_head() -> impl Strategy<Value = Vec<u8>> {
    (
        prop_oneof![
            Just("GET".to_owned()),
            Just("POST".to_owned()),
            Just("PUT".to_owned()),
            "[A-Z]{0,8}",
        ],
        prop_oneof![
            Just("/v1/".to_owned()),
            Just("/v1/commands".to_owned()),
            proptest::sample::select(READING).prop_map(|id| format!("/v1/commands/{id}")),
            proptest::sample::select(READING)
                .prop_map(|id| format!("/v1/commands/{id}/availability")),
            "/v1/[a-z./%-]{0,30}",
            "[ -~]{0,30}",
        ],
        proptest::collection::vec(
            prop_oneof![
                Just("Content-Type: application/json".to_owned()),
                Just("Expect: 100-continue".to_owned()),
                Just("Transfer-Encoding: chunked".to_owned()),
                "Content-Length: [0-9]{0,22}",
                "[A-Za-z-]{1,12}: [ -~]{0,20}",
            ],
            0..5,
        ),
    )
        .prop_map(|(method, path, headers)| {
            let mut head = format!("{method} {path} HTTP/1.1\r\nHost: x\r\n");
            for header in headers {
                head.push_str(&header);
                head.push_str("\r\n");
            }
            head.push_str("\r\n");
            head.into_bytes()
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn any_rest_request_is_answered_or_dropped(
        bytes in proptest::collection::vec(any::<u8>(), 0..600),
        head in http_head(),
        body in prop_oneof![any_json().prop_map(|v| v.to_string().into_bytes()),
                            proptest::collection::vec(any::<u8>(), 0..100)],
    ) {
        let (_dir, server) = server();
        for input in [bytes, [head, body].concat()] {
            let mut stream = Script { input: Cursor::new(input), output: Vec::new() };
            let response = match rest::read_request(&mut stream) {
                Ok(request) => server.answer(&request),
                Err(rest::ReadError::Refuse(response)) => response,
                Err(rest::ReadError::Gone) => continue,
            };
            let mut out = Vec::new();
            rest::write_response(&mut out, &response).unwrap();
            prop_assert!(out.starts_with(b"HTTP/1.1 "));
        }
    }

    #[test]
    fn any_rest_body_for_a_reading_command_is_answered(
        id in proptest::sample::select(READING),
        body in any_json(),
        json_type in any::<bool>(),
    ) {
        let (_dir, server) = server();
        let request = Request {
            method: "POST".into(),
            path: format!("/v1/commands/{id}"),
            body: body.to_string().into_bytes(),
            json: json_type,
        };
        let _ = server.answer(&request);
    }

    #[test]
    fn any_json_line_is_answered(
        bytes in proptest::collection::vec(any::<u8>(), 0..300),
        method in prop_oneof![
            proptest::sample::select(&["hello", "describe", "availability", "run", "display"][..])
                .prop_map(str::to_owned),
            "[a-z]{0,10}",
        ],
        command in prop_oneof![proptest::sample::select(READING).prop_map(str::to_owned),
                               "[a-z.-]{0,16}"],
        arguments in any_json(),
        id in any_json(),
    ) {
        let (_dir, server) = server();
        let answer = server.handle(&bytes);
        prop_assert!(answer.get("result").is_some() || answer.get("error").is_some());
        let line = json!({"id": id, "method": method, "command": command, "arguments": arguments});
        let answer = server.handle(line.to_string().as_bytes());
        prop_assert!(answer.get("result").is_some() || answer.get("error").is_some());
    }

    #[test]
    fn any_stream_gives_capped_lines(
        bytes in proptest::collection::vec(any::<u8>(), 0..2000),
        max in 1_usize..300,
    ) {
        let mut reader = std::io::BufReader::with_capacity(16, Cursor::new(bytes));
        for _ in 0..2000 {
            match agent::protocol::read_line(&mut reader, max) {
                Ok(Some(line)) => prop_assert!(line.len() <= max && !line.contains(&b'\n')),
                Ok(None) | Err(_) => break,
            }
        }
    }
}
