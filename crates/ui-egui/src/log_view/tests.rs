#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

fn answer() -> Value {
    json!({
        "file": "/vms/Desk.vmcraft/Logs/vm.log",
        "exists": true,
        "cut": false,
        "runs": [0, 1],
        "total": 5,
        "offset": 0,
        "counts": {"error": 2, "warn": 1, "info": 1, "debug": 1, "trace": 0, "other": 0},
        "entries": [
            {"line": 1, "time": "2026-12-15T21:51:47.335Z", "level": "info", "thread": "vm",
             "source": "vmcraft", "message": "VM Desk starting"},
            {"line": 2, "time": "2026-12-15T21:51:48.000Z", "level": "error", "thread": "vm",
             "source": "qemu", "message": "could not open\nsecond line"},
            {"line": 4, "time": "2026-12-15T21:51:49.000Z", "level": "warn", "thread": "vm",
             "source": "swtpm", "message": "slow \u{1b}[31mred\u{7}"},
            {"line": 5, "time": "2026-12-15T21:51:50.000Z", "level": "debug", "thread": "vm",
             "source": "vmcraft", "message": "command line: qemu"},
            {"line": 6, "time": "2026-12-15T21:51:51.000Z", "level": "error", "thread": "vm",
             "source": "event", "message": "GUEST_PANICKED {}"},
        ],
    })
}

fn viewer() -> LogViewer {
    let mut viewer = LogViewer::new(Source::Vm {
        bundle: "/vms/Desk.vmcraft".into(),
        name: "Desk".into(),
    });
    viewer.load(Ok(answer()));
    viewer
}

#[test]
fn an_answer_is_read_and_cleaned() {
    let viewer = viewer();
    let loaded = &viewer.loaded;
    assert_eq!(loaded.entries.len(), 5);
    assert_eq!(loaded.runs, vec![0, 1]);
    assert_eq!(loaded.counts, [2, 1, 1, 1, 0, 0]);
    let error = &loaded.entries[1];
    assert_eq!(error.level, Some(Level::Error));
    assert_eq!(error.clock(), "21:51:48.000");
    assert_eq!(error.first_line(), "could not open");
    // Control characters never reach the screen; line breaks stay.
    assert_eq!(loaded.entries[2].message, "slow [31mred");
    assert!(error.message.contains('\n'));
    assert_eq!(loaded.summary(), "2 errors, 1 warning, 5 entries shown");
    // The last page opens at its end.
    assert_eq!(viewer.reveal, Some(6));
    assert!(!viewer.stale);
}

#[test]
fn levels_read_in_their_colours() {
    assert_eq!(Level::Error.tone(), Tone::Bad);
    assert_eq!(Level::Warn.tone(), Tone::Warn);
    assert_eq!(Level::Debug.tone(), Tone::Neutral);
    assert!(Level::Error < Level::Warn);
}

#[test]
fn next_error_goes_round_the_errors() {
    let mut viewer = viewer();
    assert_eq!(viewer.next_error(), Ok(2));
    assert_eq!(viewer.selection.items, vec![2]);
    assert_eq!(viewer.lead().unwrap().source, "qemu");
    assert_eq!(viewer.next_error(), Ok(6));
    assert_eq!(viewer.next_error(), Ok(2), "from the top after the last");
    // None shown: says why.
    viewer
        .loaded
        .entries
        .retain(|e| e.level != Some(Level::Error));
    assert!(viewer.next_error().unwrap_err().contains("No error among"));
    viewer.loaded.counts[0] = 0;
    assert_eq!(viewer.next_error().unwrap_err(), "This log has no errors.");
}

#[test]
fn copying_gives_the_selected_entries_as_the_log_reads() {
    let mut viewer = viewer();
    viewer.selection = Selection::new(vec![4, 1], Some(4), Some(1));
    assert_eq!(
        viewer.copied(),
        "2026-12-15T21:51:47.335Z INFO  [vm] vmcraft: VM Desk starting\n\
         2026-12-15T21:51:49.000Z WARN  [vm] swtpm: slow [31mred"
    );
}

#[test]
fn requests_name_the_log_and_the_view() {
    let mut viewer = viewer();
    let (id, arguments) = viewer.request();
    assert_eq!(id, "vm.log");
    assert_eq!(arguments["bundle"], "/vms/Desk.vmcraft");
    assert_eq!(arguments["level"], "trace");
    assert!(!arguments.contains_key("search"));
    assert!(!arguments.contains_key("offset"));
    viewer.search = "  disk ".into();
    viewer.run = 1;
    viewer.offset = Some(10);
    let (_, arguments) = viewer.request();
    assert_eq!(arguments["search"], "disk");
    assert_eq!(arguments["run"], 1);
    assert_eq!(arguments["offset"], 10);
    let app = LogViewer::new(Source::App {
        program: "agent".into(),
    });
    let (id, arguments) = app.request();
    assert_eq!(id, "log.read");
    assert_eq!(arguments["program"], "agent");
    assert!(app.stale, "a new viewer reads its log first");
}

#[test]
fn pages_turn_and_the_last_follows_the_end() {
    let mut viewer = viewer();
    viewer.loaded.total = 5000;
    viewer.loaded.offset = 3000;
    viewer.loaded.entries.truncate(5);
    viewer.turn_page(true);
    assert_eq!(viewer.offset, Some(1000));
    assert!(viewer.stale);
    viewer.loaded.offset = 0;
    viewer.turn_page(false);
    assert_eq!(viewer.offset, Some(5));
    viewer.loaded.offset = 2900;
    viewer.turn_page(false);
    assert_eq!(viewer.offset, Some(2905), "a whole page still follows");
    viewer.loaded.offset = 3000;
    viewer.turn_page(false);
    assert_eq!(viewer.offset, None, "near the end: the last page");
}

#[test]
fn a_reload_keeps_the_selection_it_still_has() {
    let mut viewer = viewer();
    viewer.selection = Selection::new(vec![2, 6], Some(6), Some(2));
    let mut fewer = answer();
    fewer["entries"].as_array_mut().unwrap().truncate(3);
    viewer.load(Ok(fewer));
    assert_eq!(viewer.selection.items, vec![2]);
    assert_eq!(viewer.selection.lead, None);
    viewer.load(Err("permission denied\u{7}".into()));
    assert_eq!(viewer.error.as_deref(), Some("permission denied"));
    assert!(viewer.loaded.entries.is_empty());
}

#[test]
fn hostile_answers_are_bounded() {
    let mut huge = answer();
    huge["entries"] = Value::Array(
        (0..PAGE + 50)
            .map(|line| json!({"line": line, "message": "x".repeat(40_000), "level": "loud"}))
            .collect(),
    );
    huge["runs"] = json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, "x"]);
    let loaded = Loaded::from_answer(&huge);
    assert_eq!(loaded.entries.len() as u64, PAGE);
    assert!(loaded.entries[0].message.len() <= MAX_MESSAGE + '…'.len_utf8());
    assert_eq!(loaded.entries[0].level, None);
    assert_eq!(loaded.runs.len(), 8);
    // Nothing readable at all is an empty log.
    let nothing = Loaded::from_answer(&json!("garbage"));
    assert!(nothing.entries.is_empty());
    assert_eq!(nothing.summary(), "There is no log for this run yet.");
}

#[test]
fn the_same_log_opens_once() {
    let a = Source::Vm {
        bundle: "/a".into(),
        name: "A".into(),
    };
    let renamed = Source::Vm {
        bundle: "/a".into(),
        name: "B".into(),
    };
    assert!(a.same_log(&renamed));
    assert!(!a.same_log(&Source::App {
        program: "desktop".into()
    }));
    assert!(
        Source::App {
            program: "cli".into()
        }
        .same_log(&Source::App {
            program: "desktop".into()
        })
    );
}
