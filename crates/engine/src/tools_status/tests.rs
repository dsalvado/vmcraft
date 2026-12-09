#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::time::Duration;

use super::*;

type Answer = Box<dyn FnMut(&str, &Value) -> Value>;

/// A fake guest agent: answers each request line with `answer(command, arguments)`,
/// a whole reply (`{"return": ...}` or `{"error": ...}`).
struct Stream {
    answer: Answer,
    written: Vec<u8>,
    replies: VecDeque<u8>,
}

impl Write for Stream {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.written.extend_from_slice(data);
        while let Some(at) = self.written.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.written.drain(..=at).collect();
            let delimited = line.first() == Some(&0xFF);
            let text = if delimited { &line[1..] } else { &line[..] };
            let request: Value = serde_json::from_slice(text).unwrap();
            let name = request["execute"].as_str().unwrap().to_owned();
            let reply = if name == "guest-sync-delimited" {
                json!({"return": request["arguments"]["id"]})
            } else {
                (self.answer)(&name, &request["arguments"])
            };
            if delimited {
                self.replies.push_back(0xFF);
            }
            self.replies.extend(serde_json::to_vec(&reply).unwrap());
            self.replies.push_back(b'\n');
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = buffer.len().min(self.replies.len());
        for (to, from) in buffer.iter_mut().zip(self.replies.drain(..n)) {
            *to = from;
        }
        Ok(n)
    }
}

impl Timed for Stream {
    fn set_read_deadline(&mut self, _left: Duration) -> std::io::Result<()> {
        Ok(())
    }
}

fn agent(answer: impl FnMut(&str, &Value) -> Value + 'static) -> GuestAgent<Stream> {
    let stream = Stream {
        answer: Box::new(answer),
        written: Vec::new(),
        replies: VecDeque::new(),
    };
    GuestAgent::sync(stream, Duration::from_secs(1), 7).unwrap()
}

fn refused() -> Value {
    json!({"error": {"class": "GenericError", "desc": "Command is disabled"}})
}

fn device(vendor: u64, name: &str, version: &str) -> Value {
    json!({"driver-name": name, "driver-version": version, "driver-date": 0,
           "id": {"type": "pci", "vendor-id": vendor, "device-id": 4161}})
}

#[test]
fn versions_and_driver_builds_are_read_strictly() {
    assert_eq!(parse_version("0.1.0\n"), Some([0, 1, 0]));
    assert_eq!(parse_version(" 2.10.300 "), Some([2, 10, 300]));
    for bad in [
        "",
        "1.2",
        "1.2.3.4",
        "1..3",
        "a.b.c",
        "1.2.-3",
        "1.2.1234567",
        "1.2.3x",
    ] {
        assert_eq!(parse_version(bad), None, "{bad}");
    }
    assert_eq!(driver_build("100.101.104.28500"), Some(285));
    assert_eq!(driver_build("100.94.104.26200"), Some(262));
    assert_eq!(driver_build("62.73.104.11"), Some(0));
    for bad in ["", "1.2.", "100.1.x", "1.2.99999999999"] {
        assert_eq!(driver_build(bad), None, "{bad}");
    }
    assert!(
        parse_version(TOOLS_VERSION).is_some(),
        "the workspace version"
    );
}

#[test]
fn only_virtio_drivers_are_kept_and_cleaned() {
    let reply = json!([
        device(VIRTIO_VENDOR, "vioscsi", "100.101.104.28500"),
        device(VIRTIO_VENDOR, "netkvm", "100.94.104.26200"),
        device(VIRTIO_VENDOR, "netkvm", "100.94.104.26200"),
        device(0x8086, "e1000e", "12.18.9.10"),
        device(VIRTIO_VENDOR, "", "1.2.3.4"),
        device(VIRTIO_VENDOR, "bad\u{7}name", &"9".repeat(200)),
        {"driver-name": "usb", "id": {"type": "usb", "vendor-id": VIRTIO_VENDOR}},
        "not a device",
        {"driver-name": 7, "id": {"type": "pci", "vendor-id": VIRTIO_VENDOR}},
    ]);
    let drivers = parse_devices(&reply);
    let names: Vec<&str> = drivers.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["badname", "netkvm", "vioscsi"]);
    assert_eq!(drivers[0].version.len(), MAX_TEXT);
    assert_eq!(drivers[0].build, None);
    assert_eq!(drivers[1].build, Some(262));
    assert!(parse_devices(&json!({"not": "a list"})).is_empty());
    let many: Vec<Value> = (0..2000)
        .map(|n| device(VIRTIO_VENDOR, &format!("d{n}"), "1.1.1.100"))
        .collect();
    assert_eq!(parse_devices(&Value::Array(many)).len(), MAX_DRIVERS);
}

#[test]
fn a_linux_guest_is_read_from_its_marker() {
    let [linux_marker, _] = marker_paths();
    let wanted = linux_marker.clone();
    let mut agent = agent(move |name, args| match name {
        "guest-info" => json!({"return": {"version": "8.2.2\n", "supported_commands": []}}),
        "guest-file-open" => {
            if args["path"] == wanted.as_str() {
                json!({"return": 3})
            } else {
                refused()
            }
        }
        "guest-file-read" => {
            assert_eq!(args["count"], MAX_MARKER);
            json!({"return": {"count": 6, "buf-b64": "MC4wLjkK", "eof": true}})
        }
        "guest-file-close" => json!({"return": {}}),
        other => panic!("{other}"),
    });
    let seen = read(&mut agent, false).unwrap();
    assert_eq!(seen.agent_version, "8.2.2");
    assert_eq!(seen.marker, Some([0, 0, 9]));

    let report = assess(&seen, false, None);
    let ours = parse_version(TOOLS_VERSION).unwrap();
    if [0, 0, 9] < ours {
        assert_eq!(report.state, ToolsState::Outdated);
        assert!(report.why.unwrap().contains("0.0.9"));
    }
    assert_eq!(report.tools_version.as_deref(), Some("0.0.9"));

    // Current, and with no marker at all (the agent came from elsewhere).
    let current = Seen {
        marker: Some(ours),
        ..seen.clone()
    };
    let report = assess(&current, false, None);
    assert_eq!(report.state, ToolsState::Installed);
    assert_eq!(report.why, None);
    let none = Seen {
        marker: None,
        ..seen
    };
    let report = assess(&none, false, None);
    assert_eq!(report.state, ToolsState::Installed);
    assert!(report.why.unwrap().contains("tools disk"));
}

#[test]
fn file_access_turned_off_or_hostile_markers_mean_no_marker() {
    let answers: [fn(&str, &Value) -> Value; 3] = [
        // File access turned off, as Fedora and RHEL ship the agent.
        |name, _| match name {
            "guest-info" => json!({"return": {"version": "9.0"}}),
            _ => refused(),
        },
        // A handle that isn't a number.
        |name, _| match name {
            "guest-info" => json!({"return": {"version": "9.0"}}),
            "guest-file-open" => json!({"return": "three"}),
            _ => json!({"return": {}}),
        },
        // Far more than was asked for, or not a version.
        |name, args| match name {
            "guest-info" => json!({"return": {"version": "9.0"}}),
            "guest-file-open" => json!({"return": 1}),
            "guest-file-read" if args["handle"] == 1 => {
                let huge = base64::engine::general_purpose::STANDARD.encode(vec![b'1'; 5000]);
                json!({"return": {"count": 5000, "buf-b64": huge}})
            }
            _ => json!({"return": {}}),
        },
    ];
    for answer in answers {
        let seen = read(&mut agent(answer), false).unwrap();
        assert_eq!(seen.marker, None);
        assert_eq!(seen.agent_version, "9.0");
    }
    let not_version = |name: &str, _: &Value| match name {
        "guest-info" => json!({"return": {"version": "9.0"}}),
        "guest-file-open" => json!({"return": 1}),
        "guest-file-read" => json!({"return": {"buf-b64": "bm9wZQ=="}}),
        _ => json!({"return": {}}),
    };
    assert_eq!(read(&mut agent(not_version), false).unwrap().marker, None);

    // Without guest-info, nothing can be said.
    assert!(read(&mut agent(|_, _| refused()), false).is_err());
}

#[test]
fn a_windows_guests_drivers_are_compared_with_the_hosts_virtio_win() {
    let mut windows = agent(|name, _| match name {
        "guest-info" => json!({"return": {"version": "108.0.2"}}),
        "guest-get-devices" => json!({"return": [
            device(VIRTIO_VENDOR, "vioser", "100.101.104.28500"),
            device(VIRTIO_VENDOR, "netkvm", "100.94.104.26200"),
        ]}),
        other => panic!("{other}"),
    });
    let seen = read(&mut windows, true).unwrap();
    assert!(seen.drivers_read);
    assert_eq!(seen.drivers.len(), 2);

    let report = assess(&seen, true, Some([0, 1, 285]));
    assert_eq!(report.state, ToolsState::Outdated);
    assert!(report.why.as_ref().unwrap().contains("0.1.262"));
    let json = report.to_json();
    assert_eq!(json["state"], "outdated");
    assert_eq!(json["agent_version"], "108.0.2");
    assert_eq!(json["drivers"][0]["name"], "netkvm");
    assert!(json["drivers"][0].get("build").is_none());

    assert_eq!(
        assess(&seen, true, Some([0, 1, 262])).state,
        ToolsState::Installed
    );
    assert_eq!(assess(&seen, true, None).state, ToolsState::Installed);
    // A virtio-win numbered differently isn't compared.
    assert_eq!(
        assess(&seen, true, Some([1, 0, 999])).state,
        ToolsState::Installed
    );

    // An agent too old for guest-get-devices: installed, versions unknown.
    let seen = read(
        &mut agent(|name, _| match name {
            "guest-info" => json!({"return": {"version": "5.1"}}),
            _ => refused(),
        }),
        true,
    )
    .unwrap();
    assert!(!seen.drivers_read);
    let report = assess(&seen, true, Some([0, 1, 285]));
    assert_eq!(report.state, ToolsState::Installed);
    assert!(report.why.unwrap().contains("unknown"));
}

#[test]
fn reports_say_why_when_theres_nothing_to_read() {
    let json = Report::new(ToolsState::Unknown, "The VM is not running.").to_json();
    assert_eq!(
        json,
        json!({"state": "unknown", "why": "The VM is not running."})
    );
    assert_eq!(
        Report::new(ToolsState::Missing, "x").to_json()["state"],
        "missing"
    );
}
