//! The REST API over a real socket, beside the JSON channel on the same engine.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use agent::{Client, Server};
use engine::Engine;
use engine::commands::Registry;
use engine::host::Host;
use serde_json::{Value, json};
use tempfile::TempDir;

struct Running {
    dir: TempDir,
    json: PathBuf,
    api: PathBuf,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for thread in self.threads.drain(..) {
            thread.join().unwrap();
        }
    }
}

/// An agent serving both sockets, whose host knows a QEMU version but has no programs.
fn start() -> Running {
    let dir = TempDir::new().unwrap();
    let json = agent::socket_path(dir.path());
    let api = agent::api_socket_path(dir.path());
    let (json_listener, api_listener) = (
        UnixListener::bind(&json).unwrap(),
        UnixListener::bind(&api).unwrap(),
    );
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    let server = Server::new(Engine::new(host));
    let stop = Arc::new(AtomicBool::new(false));
    let threads = vec![
        {
            let (server, stop) = (Arc::clone(&server), Arc::clone(&stop));
            std::thread::spawn(move || server.serve(&json_listener, &stop))
        },
        {
            let (server, stop) = (Arc::clone(&server), Arc::clone(&stop));
            std::thread::spawn(move || server.serve_api(&api_listener, &stop))
        },
    ];
    Running {
        dir,
        json,
        api,
        stop,
        threads,
    }
}

/// Sends raw bytes and returns the status, the head and the body as JSON.
fn raw(socket: &PathBuf, request: &[u8]) -> (u16, String, Value) {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.write_all(request).unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).unwrap();
    let text = String::from_utf8(answer).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_owned(), serde_json::from_str(body).unwrap())
}

fn get(socket: &PathBuf, path: &str) -> (u16, Value) {
    let (status, _, body) = raw(
        socket,
        format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes(),
    );
    (status, body)
}

fn post(socket: &PathBuf, path: &str, body: &Value) -> (u16, Value) {
    let body = body.to_string();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let (status, _, body) = raw(socket, request.as_bytes());
    (status, body)
}

#[test]
fn hello_and_commands() {
    let agent = start();
    let (status, hello) = get(&agent.api, "/v1");
    assert_eq!(status, 200);
    assert_eq!(hello["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(hello["protocol"], 1);
    assert_eq!(
        get(&agent.api, "/v1/commands"),
        (200, Registry::default().describe())
    );
    let (status, create) = get(&agent.api, "/v1/commands/vm.create");
    assert_eq!(status, 200);
    assert_eq!(create["id"], "vm.create");
    let (status, unknown) = get(&agent.api, "/v1/commands/vm.explode");
    assert_eq!(status, 404);
    assert_eq!(unknown["error"]["code"], "unknown");
}

#[test]
fn commands_run_in_the_engine_both_channels_share() {
    let agent = start();
    let folder = agent.dir.path().to_str().unwrap();
    let (status, created) = post(
        &agent.api,
        "/v1/commands/vm.create",
        &json!({"folder": folder, "name": "A", "disk-gib": 0}),
    );
    assert_eq!(status, 200, "{created}");
    let bundle = json!({"bundle": created["bundle"]});

    // The JSON channel sees the VM the REST API made.
    let mut client = Client::connect(&agent.json).unwrap();
    let status_args = bundle.as_object().unwrap().clone();
    assert_eq!(
        client.run("vm.status", &status_args).unwrap(),
        json!({"state": "stopped", "running": false})
    );

    assert_eq!(
        post(&agent.api, "/v1/commands/vm.status", &bundle),
        (200, json!({"state": "stopped", "running": false}))
    );
    assert_eq!(
        post(
            &agent.api,
            "/v1/commands/vm.power-off/availability",
            &bundle
        ),
        (
            200,
            json!({"state": "disabled", "reason": "The VM is not running."})
        )
    );
    let (status, error) = post(&agent.api, "/v1/commands/vm.power-off", &bundle);
    assert_eq!(
        (status, error["error"]["code"].as_str()),
        (409, Some("disabled"))
    );
    let (status, error) = post(&agent.api, "/v1/commands/vm.power-on-connect", &bundle);
    assert_eq!(
        (status, error["error"]["planned"].as_str()),
        (501, Some("M2"))
    );
    let (status, error) = post(
        &agent.api,
        "/v1/commands/vm.create",
        &json!({"folder": "relative"}),
    );
    assert_eq!(
        (status, error["error"]["code"].as_str()),
        (400, Some("bad-arguments"))
    );
}

#[test]
fn hostile_requests_get_errors_not_crashes() {
    let agent = start();
    let status = |request: &[u8]| raw(&agent.api, request).0;
    assert_eq!(status(b"DELETE /v1/commands HTTP/1.1\r\n\r\n"), 405);
    assert_eq!(status(b"GET /admin HTTP/1.1\r\n\r\n"), 404);
    assert_eq!(status(b"GET /v1/commands/a/b/c HTTP/1.1\r\n\r\n"), 404);
    assert_eq!(
        status(b"POST /v1/commands/host.info HTTP/1.1\r\nContent-Length: 3\r\n\r\na=1"),
        415
    );
    assert_eq!(status(b"POST /v1/commands/host.info HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: 3\r\n\r\n[1]"), 400);
    assert_eq!(status(b"\x16\x03\x01 not http\r\n\r\n"), 400);
    let (_, head, _) = raw(&agent.api, b"PUT /v1 HTTP/1.1\r\n\r\n");
    assert!(head.lines().any(|line| line == "Allow: GET"), "{head}");

    // A client that never finishes its head is cut off at the limit, not read forever.
    let mut stream = UnixStream::connect(&agent.api).unwrap();
    stream.write_all(b"GET /v1 HTTP/1.1\r\n").unwrap();
    let line = format!("X-Pad: {}\r\n", "a".repeat(1000));
    for _ in 0..=agent::rest::MAX_HEAD / line.len() {
        if stream.write_all(line.as_bytes()).is_err() {
            break;
        }
    }
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    assert!(answer.starts_with("HTTP/1.1 431 "), "{answer}");

    // And the agent still answers.
    assert_eq!(get(&agent.api, "/v1").0, 200);
}
