//! `display`: the console's socket, passed with the agent's reply.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use agent::{Client, ClientError, Server};
use engine::Engine;
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

/// An agent serving `host` on a socket in `dir`, stopped when dropped.
struct Agent {
    socket: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Agent {
    fn start(dir: &Path, host: Host) -> Self {
        let socket = dir.join("agent.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = Server::new(Engine::new(host));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || server.serve(&listener, &stop))
        };
        Self {
            socket,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// A diskless VM "Display" in `dir`; its bundle.
fn create(client: &mut Client, dir: &Path) -> PathBuf {
    let made = client
        .run(
            "vm.create",
            &args(json!({"folder": dir, "name": "Display", "disk-gib": 0,
                         "firmware": "bios"})),
        )
        .unwrap();
    PathBuf::from(made["bundle"].as_str().unwrap())
}

#[test]
fn a_vm_that_isnt_running_has_no_display_to_give() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_version = Some((8, 2));
    let agent = Agent::start(dir.path(), host);
    let mut client = Client::connect(&agent.socket).unwrap();
    let bundle = create(&mut client, dir.path());
    let refused = client.open_display(&bundle).unwrap_err();
    assert!(
        matches!(&refused, ClientError::Refused(m) if m.contains("not running")),
        "{refused}"
    );
    let refused = client.open_vnc(&bundle).unwrap_err();
    assert!(
        matches!(&refused, ClientError::Refused(m) if m.contains("not running")),
        "{refused}"
    );
    let missing = client
        .open_display(&dir.path().join("Missing.vmcraft"))
        .unwrap_err();
    assert!(matches!(missing, ClientError::Refused(_)), "{missing}");
    // The connection still serves ordinary requests afterwards.
    assert!(client.describe().is_ok());
}

#[test]
#[ignore = "needs QEMU with its D-Bus display; run with --ignored"]
fn the_agent_hands_out_a_running_vms_display() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.netd_socket = dir.path().join("netd.sock");
    let has_display = host.dbus_display;
    let agent = Agent::start(dir.path(), host);
    let mut client = Client::connect(&agent.socket).unwrap();
    let bundle = create(&mut client, dir.path());
    let arguments = args(json!({"bundle": bundle}));
    client.run("vm.power-on", &arguments).unwrap();
    let opened = client.open_display(&bundle);
    if has_display {
        let stream: UnixStream = opened.unwrap();
        let connection = zbus::blocking::connection::Builder::async_io_unix_stream(stream)
            .p2p()
            .build()
            .unwrap();
        let vm = zbus::blocking::Proxy::new(
            &connection,
            "org.qemu",
            "/org/qemu/Display1/VM",
            "org.qemu.Display1.VM",
        )
        .unwrap();
        let name: String = vm.get_property("Name").unwrap();
        assert_eq!(name, "Display");
    } else {
        let refused = opened.unwrap_err();
        assert!(refused.to_string().contains("D-Bus display"), "{refused}");
    }
    // QEMU's VNC server, the console's fallback, answers as a VNC server should.
    {
        use std::io::Read as _;
        let mut vnc = client.open_vnc(&bundle).unwrap();
        let mut version = [0; 12];
        vnc.read_exact(&mut version).unwrap();
        assert_eq!(&version, b"RFB 003.008\n");
    }
    client.run("vm.power-off", &arguments).unwrap();
}
