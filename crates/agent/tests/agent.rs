//! The control channel over a real socket.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use agent::{Client, Server};
use engine::Engine;
use engine::commands::{Availability, CommandError, Registry};
use engine::host::Host;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

struct Running {
    dir: TempDir,
    socket: PathBuf,
    server: Arc<Server>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

fn start(host: impl FnOnce(&TempDir) -> Host) -> Running {
    let dir = TempDir::new().unwrap();
    let socket = agent::socket_path(dir.path());
    let listener = UnixListener::bind(&socket).unwrap();
    let server = Server::new(Engine::new(host(&dir)));
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let (server, stop) = (Arc::clone(&server), Arc::clone(&stop));
        std::thread::spawn(move || server.serve(&listener, &stop))
    };
    Running {
        dir,
        socket,
        server,
        stop,
        thread: Some(thread),
    }
}

/// An agent whose host knows a QEMU version but has no programs.
fn offline() -> Running {
    start(|dir| {
        let mut host = Host::empty(dir.path().join("run"));
        host.qemu_version = Some((8, 2));
        host
    })
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// Sends raw lines and reads one reply per line.
fn raw(socket: &PathBuf, lines: &[&[u8]]) -> Vec<Value> {
    let mut stream = UnixStream::connect(socket).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    lines
        .iter()
        .map(|line| {
            stream.write_all(line).unwrap();
            let mut reply = String::new();
            reader.read_line(&mut reply).unwrap();
            serde_json::from_str(&reply).unwrap()
        })
        .collect()
}

#[test]
fn hello_and_describe() {
    let agent = offline();
    let mut client = Client::connect(&agent.socket).unwrap();
    assert_eq!(client.agent_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(client.describe().unwrap(), Registry::default().describe());
}

#[test]
fn commands_run_in_the_shared_engine() {
    let agent = offline();
    let folder = agent.dir.path().to_str().unwrap().to_owned();
    let mut client = Client::connect(&agent.socket).unwrap();
    let created = client
        .run(
            "vm.create",
            &args(json!({"folder": folder, "name": "A", "disk-gib": 0})),
        )
        .unwrap();
    let bundle = json!({"bundle": created["bundle"]});

    // A second connection sees the same VM, and the same engine.
    let mut other = Client::connect(&agent.socket).unwrap();
    assert_eq!(
        other.run("vm.status", &args(bundle.clone())).unwrap(),
        json!({"state": "stopped", "running": false})
    );
    assert_eq!(
        other
            .availability("vm.power-off", &args(bundle.clone()))
            .unwrap(),
        Availability::Disabled("The VM is not running.".into())
    );
    assert_eq!(
        other
            .availability("vm.power-on-connect", &args(bundle.clone()))
            .unwrap(),
        Availability::NotImplemented {
            planned: "M2".into()
        }
    );
    assert_eq!(agent.server.engine().running_count(), 0);
}

#[test]
fn jobs_run_beside_other_commands_and_are_followed_and_cancelled() {
    use engine::jobs::Outcome;
    use std::sync::mpsc;

    let agent = offline();
    let folder = agent.dir.path().to_str().unwrap().to_owned();
    let (go, wait) = mpsc::channel::<()>();
    let job = agent
        .server
        .engine()
        .jobs()
        .start(
            "test.copy",
            "Copying a disk",
            None,
            Box::new(move |ticket| {
                ticket.phase("Copying disk0.qcow2", Some(10));
                ticket.progress(4);
                wait.recv().unwrap();
                Ok(Outcome::Finish(Box::new(|engine: &mut Engine| {
                    Ok(json!({"vms_running": engine.running_count()}))
                })))
            }),
        )
        .unwrap();

    // While it works, other commands are answered.
    let mut client = Client::connect(&agent.socket).unwrap();
    client
        .run(
            "vm.create",
            &args(json!({"folder": folder, "name": "Meanwhile", "disk-gib": 0})),
        )
        .unwrap();
    let mut listed = Value::Null;
    for _ in 0..500 {
        listed = client.run("job.list", &Map::new()).unwrap();
        if listed["jobs"][0]["done"] == 4 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let report = &listed["jobs"][0];
    assert_eq!(report["id"], job.id());
    assert_eq!(report["state"], "running");
    assert_eq!(report["phase"], "Copying disk0.qcow2");
    assert_eq!(
        (report["done"].clone(), report["total"].clone()),
        (json!(4), json!(10))
    );

    // Its last step runs in the agent's engine once the work is through.
    go.send(()).unwrap();
    for _ in 0..500 {
        listed = client.run("job.list", &Map::new()).unwrap();
        if listed["jobs"][0]["state"] == "done" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(listed["jobs"][0]["result"], json!({"vms_running": 0}));
    client
        .run("job.dismiss", &args(json!({"id": job.id()})))
        .unwrap();

    // And one can be cancelled from another connection.
    let waiting = agent
        .server
        .engine()
        .jobs()
        .start(
            "test.wait",
            "Waiting",
            None,
            Box::new(|ticket| {
                while !ticket.cancelled() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Ok(Outcome::Done(Value::Null))
            }),
        )
        .unwrap();
    let cancelled = Client::connect(&agent.socket)
        .unwrap()
        .run("job.cancel", &args(json!({"id": waiting.id()})))
        .unwrap();
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(
        client.run("job.list", &Map::new()).unwrap()["jobs"][0]["state"],
        "cancelled"
    );
}

#[test]
fn command_errors_arrive_intact() {
    let agent = offline();
    let mut client = Client::connect(&agent.socket).unwrap();
    assert_eq!(
        client.run("vm.explode", &Map::new()),
        Err(CommandError::Unknown("vm.explode".into()))
    );
    assert_eq!(
        client.run("vm.power-on-connect", &Map::new()),
        Err(CommandError::NotImplemented {
            id: "vm.power-on-connect".into(),
            planned: "M2".into()
        })
    );
    let Err(CommandError::BadArguments(problems)) =
        client.run("vm.create", &args(json!({"folder": "relative"})))
    else {
        panic!("expected argument problems");
    };
    assert_eq!(
        problems,
        ["folder must be an absolute path", "name is required"]
    );
}

#[test]
fn hostile_requests_get_errors_not_crashes() {
    let agent = offline();
    let bad = |reply: &Value| reply["error"]["code"] == "bad-request";
    let replies = raw(
        &agent.socket,
        &[
            b"not json\n",
            b"[1, 2]\n",
            b"{\"id\": {\"deep\": 1}, \"method\": \"hello\"}\n",
            b"{\"id\": 7, \"method\": \"format-disk\"}\n",
            b"{\"id\": 8, \"method\": \"run\"}\n",
            b"{\"id\": 9, \"method\": \"run\", \"command\": \"host.info\", \"arguments\": []}\n",
            b"{\"id\": 10, \"method\": \"hello\", \"sneaky\": true}\n",
            b"{\"id\": \"ok\", \"method\": \"hello\"}\n",
        ],
    );
    for reply in replies.iter().take(7) {
        assert!(bad(reply), "{reply}");
    }
    assert_eq!(replies[3]["id"], 7, "the id is echoed when it can be read");
    assert_eq!(replies[7]["id"], "ok");
    assert_eq!(replies[7]["result"]["protocol"], 1);

    // An endless line is cut off: the agent answers and closes the connection.
    let mut stream = UnixStream::connect(&agent.socket).unwrap();
    let chunk = vec![b'x'; 64 * 1024];
    let mut written = 0;
    while written <= agent::protocol::MAX_REQUEST {
        if stream.write_all(&chunk).is_err() {
            break;
        }
        written += chunk.len();
    }
    let mut reply = String::new();
    BufReader::new(&stream).read_line(&mut reply).unwrap();
    assert!(reply.contains("the request is too long"), "{reply}");

    // And the agent still serves everyone else.
    Client::connect(&agent.socket).unwrap();
}

#[test]
fn a_missing_agent_is_told_apart_from_a_broken_one() {
    let dir = TempDir::new().unwrap();
    let missing = Client::connect(&dir.path().join("agent.sock")).unwrap_err();
    assert!(missing.is_absent(), "{missing}");

    // A stale socket file with nothing listening also means no agent.
    let stale = dir.path().join("stale.sock");
    drop(UnixListener::bind(&stale).unwrap());
    assert!(Client::connect(&stale).unwrap_err().is_absent());
}

#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn vms_outlive_the_connection_that_started_them() {
    let agent = start(|dir| {
        let mut host = Host::detect();
        host.runtime_root = dir.path().join("run");
        host.library = dir.path().join("library.json");
        host.networks = dir.path().join("networks.json");
        host
    });
    let folder = agent.dir.path().to_str().unwrap().to_owned();
    let bundle = {
        let mut client = Client::connect(&agent.socket).unwrap();
        let created = client
            .run(
                "vm.create",
                &args(
                    json!({"folder": folder, "name": "A", "disk-gib": 1, "memory-mib": 256,
                    "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"}),
                ),
            )
            .unwrap();
        let bundle = args(json!({"bundle": created["bundle"]}));
        client.run("vm.power-on", &bundle).unwrap();
        bundle
    };
    // That client is gone; the VM still runs, and a new client controls it.
    let mut client = Client::connect(&agent.socket).unwrap();
    assert_eq!(
        client.run("vm.status", &bundle).unwrap()["state"],
        "running"
    );
    client.run("vm.power-off", &bundle).unwrap();
    assert_eq!(
        client.run("vm.status", &bundle).unwrap()["state"],
        "stopped"
    );

    // Stopping the agent stops its VMs.
    client.run("vm.power-on", &bundle).unwrap();
    agent
        .server
        .engine()
        .shut_down_all(std::time::Duration::from_secs(1));
    assert_eq!(agent.server.engine().running_count(), 0);
}

#[test]
fn vms_set_to_start_with_the_host_are_started_in_order() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_img = Some(PathBuf::from("/nonexistent/qemu-img"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    let server = Server::new(Engine::new(host));
    let run = |id: &str, arguments: Value| {
        server
            .run(id, arguments.as_object().unwrap())
            .unwrap_or_else(|e| panic!("{id}: {e}"))
    };
    for (name, order) in [("web", Some(20)), ("db", Some(10)), ("desktop", None)] {
        let created = run(
            "vm.create",
            json!({"folder": dir.path(), "name": name, "disk-gib": 0, "memory-mib": 256,
                   "cpus": 1, "cpu-model": "x86-64-v2"}),
        );
        if let Some(order) = order {
            run(
                "vm.autostart",
                json!({"bundle": created["bundle"], "on": true, "order": order}),
            );
        }
    }

    let mut lines = Vec::new();
    let stop = AtomicBool::new(false);
    agent::autostart::start_all(&server, &stop, &mut |line| lines.push(line));
    // This host has no QEMU, so each start fails; in order, and the rest still tried.
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[0], "starting 2 VM(s) with the host");
    assert!(lines[1].starts_with("db didn't start: "), "{lines:?}");
    assert!(lines[2].starts_with("web didn't start: "), "{lines:?}");
}

#[test]
fn nothing_starts_once_the_agent_is_stopping() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::empty(dir.path().join("run"));
    host.qemu_img = Some(PathBuf::from("/nonexistent/qemu-img"));
    host.qemu_version = Some((8, 2));
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    let server = Server::new(Engine::new(host));
    let created = server
        .run(
            "vm.create",
            json!({"folder": dir.path(), "name": "db", "disk-gib": 0, "memory-mib": 256,
                   "cpus": 1, "cpu-model": "x86-64-v2"})
            .as_object()
            .unwrap(),
        )
        .unwrap();
    server
        .run(
            "vm.autostart",
            json!({"bundle": created["bundle"], "on": true})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let mut lines = Vec::new();
    let stop = AtomicBool::new(true);
    agent::autostart::start_all(&server, &stop, &mut |line| lines.push(line));
    assert_eq!(
        lines,
        [
            "starting 1 VM(s) with the host",
            "db wasn't started: the agent is stopping"
        ]
    );
}

/// M6.9: two real VMs start with the host in their order, the second after its delay,
/// and both are stopped when the agent stops (forced off: with no OS, nothing answers
/// the power button).
#[test]
#[ignore = "needs QEMU; run with --ignored"]
fn two_real_vms_start_with_the_host_in_order_and_stop_with_it() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::detect();
    host.runtime_root = dir.path().join("run");
    host.library = dir.path().join("library.json");
    host.networks = dir.path().join("networks.json");
    host.settings = dir.path().join("settings.json");
    let server = Server::new(Engine::new(host));
    let run = |id: &str, arguments: Value| {
        server
            .run(id, arguments.as_object().unwrap())
            .unwrap_or_else(|e| panic!("{id}: {e}"))
    };
    let mut bundles = Vec::new();
    for (name, order, delay) in [("web", 20, 3), ("db", 10, 0)] {
        let created = run(
            "vm.create",
            json!({"folder": dir.path(), "name": name, "disk-gib": 1, "memory-mib": 256,
                   "cpus": 1, "cpu-model": "x86-64-v2", "firmware": "bios"}),
        );
        run(
            "vm.autostart",
            json!({"bundle": created["bundle"], "on": true, "order": order, "delay": delay}),
        );
        bundles.push((name, created["bundle"].clone()));
    }

    let mut lines = Vec::new();
    let stop = AtomicBool::new(false);
    agent::autostart::start_all(&server, &stop, &mut |line| lines.push(line));
    assert_eq!(
        lines,
        [
            "starting 2 VM(s) with the host",
            "started db",
            "started web"
        ]
    );
    // When each QEMU started: its serial port's socket is made then.
    let started = |name: &str| {
        let bundle = &bundles.iter().find(|(n, _)| *n == name).unwrap().1;
        let status = run("vm.status", json!({"bundle": bundle}));
        assert_eq!(status["state"], "running", "{name}: {status}");
        let id = run("vm.info", json!({"bundle": bundle}))["spec"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        std::fs::metadata(dir.path().join("run").join(id).join("serial.sock"))
            .unwrap()
            .modified()
            .unwrap()
    };
    let waited = started("web").duration_since(started("db")).unwrap();
    assert!(
        waited >= std::time::Duration::from_millis(2900),
        "web starts 3 s after db: {waited:?}"
    );

    server
        .engine()
        .shut_down_all(std::time::Duration::from_secs(2));
    assert_eq!(server.engine().running_count(), 0);
}
