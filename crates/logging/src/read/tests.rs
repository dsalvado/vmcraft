#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

const SAMPLE: &str = "\
2026-12-15T21:51:47.335Z INFO  [main] vmcraft: log opened: vmcraft 0.2.0, process 42
2026-12-15T21:51:47.336Z DEBUG [main] engine::commands: command vm.status (bundle) done in 1 ms
2026-12-15T21:51:48.000Z WARN  [vm] qemu: warning: host doesn't support requested feature
2026-12-15T21:51:49.000Z ERROR [main] vmcraft: panicked at src/main.rs:1:1: boom
   0: std::backtrace
   1: main
2026-12-15T21:51:50.000Z TRACE [worker] engine::jobs: poll
2026-12-15T21:51:51.000Z INFO  [vm] event: SHUTDOWN {\"guest\":true}
";

#[test]
fn lines_in_the_format_become_entries() {
    let entries = parse(SAMPLE);
    assert_eq!(entries.len(), 6);
    let first = &entries[0];
    assert_eq!(first.line, 1);
    assert_eq!(first.time.as_deref(), Some("2026-12-15T21:51:47.335Z"));
    assert_eq!(first.level, Some(Level::Info));
    assert_eq!(first.thread.as_deref(), Some("main"));
    assert_eq!(first.source.as_deref(), Some("vmcraft"));
    assert_eq!(first.message, "log opened: vmcraft 0.2.0, process 42");
    assert_eq!(entries[1].source.as_deref(), Some("engine::commands"));
    // A message holding ": " keeps it; the backtrace stays with its panic.
    assert_eq!(
        entries[2].message,
        "warning: host doesn't support requested feature"
    );
    assert_eq!(entries[3].level, Some(Level::Error));
    assert_eq!(
        entries[3].message,
        "panicked at src/main.rs:1:1: boom\n   0: std::backtrace\n   1: main"
    );
    assert_eq!(entries[4].line, 7);
    assert_eq!(entries[5].message, "SHUTDOWN {\"guest\":true}");
}

#[test]
fn what_the_writer_writes_the_reader_reads() {
    let line = crate::format_line(
        "2026-12-15T21:51:47.335Z",
        Level::Warn,
        "vm",
        "swtpm",
        "two\nlines",
    );
    let entries = parse(&line);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].level, Some(Level::Warn));
    assert_eq!(entries[0].source.as_deref(), Some("swtpm"));
    assert_eq!(entries[0].message, "two\nlines");
}

#[test]
fn malformed_lines_are_kept_as_they_are() {
    for line in [
        "garbage at the top",
        "2026-12-15 INFO  [main] x: not a time",
        "2026-12-15T21:51:47.335Z LOUD  [main] x: not a level",
        "2026-12-15T21:51:47.335Z INFO  main x: no thread",
        "2026-12-15T21:51:47.335Z INFO  [main] no source here",
        "\u{1b}[31m\u{0}",
    ] {
        let entries = parse(line);
        assert_eq!(entries.len(), 1, "{line}");
        assert_eq!(entries[0].level, None, "{line}");
        assert_eq!(entries[0].message, line);
    }
    // Under an entry, they are its more lines.
    let entries = parse(&format!("{}\nnot a record", SAMPLE.lines().next().unwrap()));
    assert_eq!(entries.len(), 1);
    assert!(entries[0].message.ends_with("\nnot a record"));
    // Nothing at all, or only blank lines, is no entry.
    assert!(parse("").is_empty());
    assert!(parse("\n\n").is_empty());
}

#[test]
fn long_messages_are_cut_at_a_character() {
    let long = "é".repeat(MAX_MESSAGE);
    let entries = parse(&format!("2026-12-15T21:51:47.335Z INFO  [main] x: {long}"));
    assert!(entries[0].message.len() <= MAX_MESSAGE + '…'.len_utf8());
    assert!(entries[0].message.ends_with('…'));
    // Endless extra lines stop growing the entry.
    let many = format!(
        "2026-12-15T21:51:47.335Z INFO  [main] x: start\n{}",
        "more\n".repeat(MAX_MESSAGE)
    );
    assert!(parse(&many)[0].message.len() <= MAX_MESSAGE + 8);
}

#[test]
fn levels_search_and_pages() {
    let log = Log {
        entries: parse(SAMPLE),
        cut: false,
    };
    let page = |query: Query| select(&log, &query);
    let all = page(Query {
        limit: 100,
        ..Query::default()
    });
    assert_eq!(all.total, 6);
    assert_eq!(all.counts, [1, 1, 2, 1, 1, 0]);
    let warnings = page(Query {
        level: Some(Level::Warn),
        limit: 100,
        ..Query::default()
    });
    assert_eq!(warnings.total, 2);
    assert!(
        warnings
            .entries
            .iter()
            .all(|e| e.level <= Some(Level::Warn))
    );
    // Search ignores case and looks at the source too.
    let found = page(Query {
        search: Some("BACKTRACE".into()),
        limit: 100,
        ..Query::default()
    });
    assert_eq!(found.total, 1);
    assert_eq!(found.entries[0].level, Some(Level::Error));
    let events = page(Query {
        search: Some("event".into()),
        limit: 100,
        ..Query::default()
    });
    assert_eq!(events.total, 1);
    // No offset gives the last page; an offset past the end gives nothing.
    let last = page(Query {
        limit: 2,
        ..Query::default()
    });
    assert_eq!((last.offset, last.entries.len()), (4, 2));
    assert_eq!(last.entries[1].source.as_deref(), Some("event"));
    let second = page(Query {
        offset: Some(1),
        limit: 2,
        ..Query::default()
    });
    assert_eq!(second.entries[0].line, 2);
    let past = page(Query {
        offset: Some(99),
        limit: 2,
        ..Query::default()
    });
    assert_eq!((past.offset, past.entries.len()), (6, 0));
}

#[test]
fn only_regular_files_are_read_and_large_ones_from_their_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.log");
    assert_eq!(read(&path).unwrap_err().kind(), io::ErrorKind::NotFound);
    // Invalid UTF-8 stays readable.
    std::fs::write(
        &path,
        b"2026-12-15T21:51:47.335Z INFO  [main] x: bad \xff byte\n",
    )
    .unwrap();
    let log = read(&path).unwrap();
    assert!(!log.cut);
    assert_eq!(log.entries[0].message, "bad \u{fffd} byte");
    #[cfg(unix)]
    {
        let link = dir.path().join("link.log");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(read(&link).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
    assert_eq!(
        read(dir.path()).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    // A file larger than MAX_READ is read from its end, at a whole line.
    let line = "2026-12-15T21:51:47.335Z INFO  [main] x: filler\n";
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(MAX_READ + 10).unwrap();
    drop(file);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    std::io::Write::write_all(&mut file, line.as_bytes()).unwrap();
    std::io::Write::write_all(
        &mut file,
        b"2026-12-15T21:51:48.000Z ERROR [main] x: last\n",
    )
    .unwrap();
    let log = read(&path).unwrap();
    assert!(log.cut);
    let last = log.entries.last().unwrap();
    assert_eq!(last.message, "last");
}
