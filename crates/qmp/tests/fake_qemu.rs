//! The client against a scripted fake QEMU on the other end of a socket pair, so every
//! odd or hostile reply can be produced on demand.

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use qmp::qapi::qmp::{RunState, query_status, stop};
use qmp::{Client, MAX_LINE, MAX_QUEUED_EVENTS, QmpError};
use serde_json::{Value, json};

const GREETING: &str = r#"{"QMP": {"version": {"qemu": {"micro": 2, "minor": 2, "major": 8}, "package": "Debian 1:8.2.2"}, "capabilities": ["oob"]}}"#;

/// The fake QEMU's side: reads requests and writes whatever the test says.
struct Fake {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Fake {
    fn send(&mut self, line: &str) {
        self.writer.write_all(line.as_bytes()).unwrap();
        self.writer.write_all(b"\n").unwrap();
    }

    fn receive(&mut self) -> Value {
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    /// Reads the next request and checks its command name; returns its id.
    fn expect(&mut self, command: &str) -> u64 {
        let request = self.receive();
        assert_eq!(request["execute"], command, "{request}");
        request["id"].as_u64().unwrap()
    }

    /// Greets and answers qmp_capabilities.
    fn handshake(&mut self) {
        self.send(GREETING);
        let id = self.expect("qmp_capabilities");
        self.send(&json!({"return": {}, "id": id}).to_string());
    }
}

/// Starts a fake QEMU running `script`, and a client connected to it.
fn start(
    timeout: Duration,
    script: impl FnOnce(&mut Fake) + Send + 'static,
) -> (UnixStream, JoinHandle<()>) {
    let (client, server) = UnixStream::pair().unwrap();
    client.set_read_timeout(Some(timeout)).unwrap();
    client.set_write_timeout(Some(timeout)).unwrap();
    let fake = thread::spawn(move || {
        let mut fake = Fake {
            reader: BufReader::new(server.try_clone().unwrap()),
            writer: server,
        };
        script(&mut fake);
    });
    (client, fake)
}

fn connected(
    script: impl FnOnce(&mut Fake) + Send + 'static,
) -> (Client<UnixStream>, JoinHandle<()>) {
    let (stream, fake) = start(Duration::from_secs(5), |f| {
        f.handshake();
        script(f);
    });
    (Client::handshake(stream).unwrap(), fake)
}

#[test]
fn handshake_reads_the_greeting_and_enables_commands() {
    let (client, fake) = connected(|_| {});
    let greeting = client.greeting();
    assert_eq!((greeting.major, greeting.minor, greeting.micro), (8, 2, 2));
    assert_eq!(greeting.package, "Debian 1:8.2.2");
    assert_eq!(greeting.capabilities, ["oob"]);
    fake.join().unwrap();
}

#[test]
fn typed_commands_get_typed_replies() {
    let (mut client, fake) = connected(|f| {
        let id = f.expect("query-status");
        f.send(&json!({"return": {"running": true, "status": "running"}, "id": id}).to_string());
    });
    let status = client.execute(&query_status {}).unwrap();
    assert!(status.running);
    assert_eq!(status.status, RunState::running);
    fake.join().unwrap();
}

#[test]
fn events_before_a_reply_are_kept_in_order() {
    let (mut client, fake) = connected(|f| {
        let id = f.expect("stop");
        f.send(r#"{"event": "STOP", "timestamp": {"seconds": 10, "microseconds": 5}}"#);
        f.send(r#"{"event": "SOMETHING_NEW", "data": {"x": 1}, "timestamp": {"seconds": 11, "microseconds": 0}}"#);
        f.send(&json!({"return": {}, "id": id}).to_string());
    });
    client.execute(&stop {}).unwrap();
    let events = client.take_events();
    let names: Vec<&str> = events.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["STOP", "SOMETHING_NEW"]);
    assert_eq!((events[0].seconds, events[0].microseconds), (10, 5));
    assert_eq!(events[1].data, json!({"x": 1}));
    assert!(client.take_events().is_empty());
    fake.join().unwrap();
}

#[test]
fn next_event_waits_for_one() {
    let (mut client, fake) = connected(|f| {
        f.send(r#"{"event": "SHUTDOWN", "data": {"guest": true, "reason": "guest-shutdown"}, "timestamp": {"seconds": 1, "microseconds": 0}}"#);
    });
    let event = client.next_event().unwrap();
    assert_eq!(event.name, "SHUTDOWN");
    assert_eq!(event.data["reason"], "guest-shutdown");
    fake.join().unwrap();
}

/// A log follows the VM between commands: events are taken without waiting, a line
/// still arriving waits for the next poll, and commands still work after.
#[test]
fn polled_events_come_without_waiting() {
    let (ready, go) = std::sync::mpsc::channel::<()>();
    let (sent, wait) = std::sync::mpsc::channel::<()>();
    let (mut client, fake) = connected(move |f| {
        go.recv().unwrap();
        f.send(r#"{"event": "RESET", "data": {"guest": true}, "timestamp": {"seconds": 5, "microseconds": 0}}"#);
        // Half a line: the rest comes later.
        f.writer
            .write_all(br#"{"event": "STOP", "timesta"#)
            .unwrap();
        sent.send(()).unwrap();
        go.recv().unwrap();
        f.writer
            .write_all(b"mp\": {\"seconds\": 6, \"microseconds\": 0}}\n")
            .unwrap();
        sent.send(()).unwrap();
        let id = f.expect("stop");
        f.send(&json!({"return": {}, "id": id}).to_string());
    });
    // Nothing yet: no wait, no events.
    let started = std::time::Instant::now();
    assert!(client.poll_events().unwrap().is_empty());
    assert!(started.elapsed() < Duration::from_secs(1));

    ready.send(()).unwrap();
    wait.recv().unwrap();
    let names = |events: Vec<qmp::Event>| events.into_iter().map(|e| e.name).collect::<Vec<_>>();
    assert_eq!(names(client.poll_events().unwrap()), ["RESET"]);
    ready.send(()).unwrap();
    wait.recv().unwrap();
    assert_eq!(names(client.poll_events().unwrap()), ["STOP"]);
    // The socket is blocking again for commands.
    client.execute(&stop {}).unwrap();
    fake.join().unwrap();
    // Once QEMU has gone, a poll says so.
    assert!(matches!(client.poll_events(), Err(QmpError::Closed)));
}

#[test]
fn refused_commands_report_qemus_reason() {
    let (mut client, fake) = connected(|f| {
        let id = f.expect("stop");
        f.send(
            &json!({"error": {"class": "GenericError", "desc": "not now"}, "id": id}).to_string(),
        );
    });
    assert_eq!(
        client.execute(&stop {}).err(),
        Some(QmpError::Command {
            command: "stop".into(),
            class: "GenericError".into(),
            desc: "not now".into()
        })
    );
    fake.join().unwrap();
}

#[test]
fn a_reply_of_the_wrong_shape_is_an_error_not_a_crash() {
    let (mut client, fake) = connected(|f| {
        let id = f.expect("query-status");
        f.send(&json!({"return": {"running": "yes", "status": 7}, "id": id}).to_string());
        let id = f.expect("query-status");
        f.send(
            &json!({"return": {"running": true, "status": "a-state-from-the-future"}, "id": id})
                .to_string(),
        );
    });
    for _ in 0..2 {
        assert!(matches!(
            client.execute(&query_status {}),
            Err(QmpError::Reply { .. })
        ));
    }
    fake.join().unwrap();
}

#[test]
fn a_slow_command_waits_its_own_time_then_the_usual_one_returns() {
    let (stream, fake) = start(Duration::from_millis(200), |f| {
        f.handshake();
        // `stop` flushing a slow disk: well past the usual 200 ms.
        let slow = f.expect("stop");
        thread::sleep(Duration::from_millis(600));
        f.send(&json!({"return": {}, "id": slow}).to_string());
        // The next command is back on the usual time, and this one is too late.
        let late = f.expect("query-status");
        thread::sleep(Duration::from_millis(600));
        f.send(&json!({"return": {"running": false, "status": "paused"}, "id": late}).to_string());
    });
    let mut client = Client::handshake(stream).unwrap();
    let stopped = client.execute_raw_within("stop", json!({}), Duration::from_secs(5));
    assert_eq!(stopped, Ok(json!({})));
    assert_eq!(
        client.execute(&query_status {}).err(),
        Some(QmpError::Timeout)
    );
    fake.join().unwrap();
}

#[test]
fn a_late_reply_after_a_timeout_is_skipped() {
    let (stream, fake) = start(Duration::from_millis(200), |f| {
        f.handshake();
        let first = f.expect("stop");
        // Too late for the first command; it has given up.
        thread::sleep(Duration::from_millis(400));
        f.send(&json!({"return": {}, "id": first}).to_string());
        let second = f.expect("query-status");
        f.send(
            &json!({"return": {"running": false, "status": "paused"}, "id": second}).to_string(),
        );
    });
    let mut client = Client::handshake(stream).unwrap();
    assert_eq!(client.execute(&stop {}).err(), Some(QmpError::Timeout));
    let status = client.execute(&query_status {}).unwrap();
    assert_eq!(status.status, RunState::paused);
    fake.join().unwrap();
}

#[test]
fn a_reply_to_the_wrong_command_stops_the_client() {
    let (mut client, fake) = connected(|f| {
        let id = f.expect("stop");
        f.send(&json!({"return": {}, "id": id + 5}).to_string());
    });
    assert!(matches!(
        client.execute(&stop {}),
        Err(QmpError::Protocol(_))
    ));
    assert!(matches!(client.execute(&stop {}), Err(QmpError::Broken(_))));
    fake.join().unwrap();
}

#[test]
fn junk_stops_the_client() {
    for junk in [
        "not json",
        "[1, 2]",
        "{\"neither\": 1}",
        "\"text\"",
        "{\"error\": 5}",
    ] {
        let line = junk.to_owned();
        let (mut client, fake) = connected(move |f| {
            f.expect("stop");
            f.send(&line);
        });
        let result = client.execute(&stop {});
        assert!(
            matches!(
                result,
                Err(QmpError::Protocol(_) | QmpError::Command { .. })
            ),
            "{junk}: {result:?}"
        );
        fake.join().unwrap();
    }
}

#[test]
fn an_endless_line_is_refused() {
    let (mut client, fake) = connected(|f| {
        f.expect("stop");
        let chunk = vec![b'x'; 1024 * 1024];
        for _ in 0..=(MAX_LINE / chunk.len()) {
            if f.writer.write_all(&chunk).is_err() {
                return;
            }
        }
    });
    assert_eq!(client.execute(&stop {}).err(), Some(QmpError::LineTooLong));
    assert!(matches!(client.execute(&stop {}), Err(QmpError::Broken(_))));
    drop(client);
    fake.join().unwrap();
}

#[test]
fn deeply_nested_json_is_refused() {
    let (mut client, fake) = connected(|f| {
        let id = f.expect("stop");
        let deep = format!(
            "{{\"return\": {}{}, \"id\": {id}}}",
            "[".repeat(10_000),
            "]".repeat(10_000)
        );
        f.send(&deep);
    });
    assert!(matches!(
        client.execute(&stop {}),
        Err(QmpError::Protocol(_))
    ));
    fake.join().unwrap();
}

#[test]
fn a_closed_connection_is_reported() {
    // The fake QEMU greets, then closes the connection.
    let (mut client, fake) = connected(|_| {});
    fake.join().unwrap();
    assert_eq!(client.execute(&stop {}).err(), Some(QmpError::Closed));
}

#[test]
fn the_event_queue_is_capped() {
    let (mut client, fake) = connected(|f| {
        let id = f.expect("stop");
        for n in 0..(MAX_QUEUED_EVENTS + 10) {
            f.send(&json!({"event": "TICK", "data": {"n": n}, "timestamp": {"seconds": 0, "microseconds": 0}}).to_string());
        }
        f.send(&json!({"return": {}, "id": id}).to_string());
    });
    client.execute(&stop {}).unwrap();
    assert_eq!(client.dropped_events(), 10);
    let events = client.take_events();
    assert_eq!(events.len(), MAX_QUEUED_EVENTS);
    assert_eq!(events[0].data["n"], 10, "the oldest were dropped");
    fake.join().unwrap();
}

#[test]
fn a_bad_greeting_is_refused() {
    for greeting in [r#"{"hello": 1}"#, r#"{"QMP": {"version": {}}}"#, "[]"] {
        let line = greeting.to_owned();
        let (stream, fake) = start(Duration::from_secs(5), move |f| f.send(&line));
        assert!(
            matches!(Client::handshake(stream), Err(QmpError::Greeting(_))),
            "{greeting}"
        );
        fake.join().unwrap();
    }
}

#[test]
fn raw_command_names_are_checked() {
    let (mut client, fake) = connected(|f| {
        let request = f.receive();
        assert_eq!(
            request,
            json!({"execute": "x-new-thing", "arguments": {"a": 1}, "id": 1})
        );
        f.send(r#"{"return": {"ok": true}, "id": 1}"#);
    });
    for bad in ["", "Stop", "stop\n{}", "a b", &"x".repeat(65)] {
        assert_eq!(
            client.execute_raw(bad, json!({})),
            Err(QmpError::BadCommandName(bad.to_owned()))
        );
    }
    assert_eq!(
        client.execute_raw("x-new-thing", json!({"a": 1})).unwrap(),
        json!({"ok": true})
    );
    fake.join().unwrap();
}

#[test]
fn a_file_goes_with_getfd() {
    use std::io::{IoSliceMut, Read};
    use std::mem::MaybeUninit;
    use std::os::fd::AsFd;

    use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};

    let (mut ours, theirs) = UnixStream::pair().unwrap();
    let (mut client, fake) = connected(|f| {
        let mut line = vec![0_u8; 4096];
        let mut space = [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let got = rustix::net::recvmsg(
            &f.writer,
            &mut [IoSliceMut::new(&mut line)],
            &mut control,
            RecvFlags::empty(),
        )
        .unwrap();
        let mut files = Vec::new();
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                files.extend(fds);
            }
        }
        let request: Value = serde_json::from_slice(&line[..got.bytes]).unwrap();
        assert_eq!(request["execute"], "getfd");
        assert_eq!(request["arguments"]["fdname"], "display");
        let [file] = <[_; 1]>::try_from(files).unwrap();
        let mut received = UnixStream::from(file);
        received.write_all(b"from QEMU").unwrap();
        let id = request["id"].as_u64().unwrap();
        f.send(&json!({"return": {}, "id": id}).to_string());
    });
    client
        .execute_with_fd("getfd", json!({"fdname": "display"}), theirs.as_fd())
        .unwrap();
    drop(theirs);
    let mut text = String::new();
    ours.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    ours.read_to_string(&mut text).unwrap();
    assert_eq!(text, "from QEMU");
    let refused = client.execute_with_fd("quit", json!({}), ours.as_fd());
    assert!(matches!(refused, Err(QmpError::BadCommandName(_))));
    fake.join().unwrap();
}
