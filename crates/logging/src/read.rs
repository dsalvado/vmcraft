//! Reading logs back (LOG.3): the programs' logs and the VMs' share one line format
//! ([`crate::format_line`]), so one reader parses both for the log commands and the viewer.
//!
//! A log file is read as hostile: it may have been edited, cut off by a power loss, or
//! put in a VM's folder by someone else. Only a regular file is read (never a link, a
//! pipe or a device), at most its last [`MAX_READ`] bytes; invalid UTF-8 is kept readable
//! (as U+FFFD); a line that isn't in the format is kept as it is, as more lines of the
//! entry before it (a message with several lines, a backtrace) or, at the top, as an entry
//! of its own with no level.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

pub use log::Level;

/// The most of a log that is read: its end, where the latest records are.
pub const MAX_READ: u64 = 32 * 1024 * 1024;

/// The longest message kept for one entry, its extra lines included.
pub const MAX_MESSAGE: usize = 16 * 1024;

/// The longest time, thread or source kept.
const MAX_FIELD: usize = 200;

/// One record of a log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The line of the file it starts on, from 1 (counted in what was read).
    pub line: usize,
    /// UTC, as written: `2026-12-15T21:51:47.335Z`. `None` for a line not in the format.
    pub time: Option<String>,
    pub level: Option<Level>,
    pub thread: Option<String>,
    /// Who wrote it: a module (`engine::jobs`), or in a VM's log `vmcraft`, `event`,
    /// `command` or a helper program's name.
    pub source: Option<String>,
    /// The message, with any lines that followed it.
    pub message: String,
}

/// A log as read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Log {
    pub entries: Vec<Entry>,
    /// Its start was left out, since the file is larger than [`MAX_READ`].
    pub cut: bool,
}

/// Reads the log at `path`. A missing file is `NotFound`; anything but a regular file is
/// refused.
pub fn read(path: &Path) -> io::Result<Log> {
    let refuse = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        )
    };
    if !std::fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(refuse());
    }
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    if !file.metadata()?.is_file() {
        return Err(refuse());
    }
    let cut = size > MAX_READ;
    if cut {
        file.seek(SeekFrom::Start(size - MAX_READ))?;
    }
    let mut bytes = Vec::new();
    file.take(MAX_READ).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let text = if cut {
        // The first line is only the end of one.
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &text
    };
    Ok(Log {
        entries: parse(text),
        cut,
    })
}

/// The entries in `text`.
pub fn parse(text: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        match (parse_line(line), entries.last_mut()) {
            (Some(mut entry), _) => {
                entry.line = index + 1;
                entries.push(entry);
            }
            (None, Some(last)) => {
                if last.message.len() < MAX_MESSAGE {
                    last.message.push('\n');
                    push_capped(&mut last.message, line, MAX_MESSAGE);
                }
            }
            (None, None) if line.is_empty() => {}
            (None, None) => {
                let mut message = String::new();
                push_capped(&mut message, line, MAX_MESSAGE);
                entries.push(Entry {
                    line: index + 1,
                    time: None,
                    level: None,
                    thread: None,
                    source: None,
                    message,
                });
            }
        }
    }
    entries
}

/// One line in the format `<time> <LEVEL> [<thread>] <source>: <message>`, or `None`.
pub fn parse_line(line: &str) -> Option<Entry> {
    let (time, rest) = line.split_once(' ')?;
    if !is_time(time) {
        return None;
    }
    let rest = rest.trim_start_matches(' ');
    let (level, rest) = rest.split_once(' ')?;
    let level: Level = level.parse().ok()?;
    let rest = rest.trim_start_matches(' ').strip_prefix('[')?;
    let (thread, rest) = rest.split_once("] ")?;
    let (source, message) = match rest.split_once(": ") {
        Some((source, message)) => (source, message),
        None => (rest.strip_suffix(':')?, ""),
    };
    if source.is_empty() || source.contains(' ') {
        return None;
    }
    let mut kept = String::new();
    push_capped(&mut kept, message, MAX_MESSAGE);
    Some(Entry {
        line: 0,
        time: Some(time.to_owned()),
        level: Some(level),
        thread: Some(capped(thread, MAX_FIELD)),
        source: Some(capped(source, MAX_FIELD)),
        message: kept,
    })
}

/// `2026-12-15T21:51:47.335Z`: a UTC time as [`crate::timestamp`] writes it (any number
/// of fraction digits accepted).
fn is_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    let at = |index: usize, byte: u8| bytes.get(index) == Some(&byte);
    digits(0..4)
        && at(4, b'-')
        && digits(5..7)
        && at(7, b'-')
        && digits(8..10)
        && at(10, b'T')
        && digits(11..13)
        && at(13, b':')
        && digits(14..16)
        && at(16, b':')
        && digits(17..19)
        && text.ends_with('Z')
        && text.len() <= 40
}

/// Appends as much of `text` as fits in `limit` bytes, at a character boundary.
fn push_capped(into: &mut String, text: &str, limit: usize) {
    let room = limit.saturating_sub(into.len());
    if text.len() <= room {
        into.push_str(text);
        return;
    }
    let mut end = room;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    into.push_str(text.get(..end).unwrap_or(""));
    into.push('…');
}

fn capped(text: &str, limit: usize) -> String {
    let mut kept = String::new();
    push_capped(&mut kept, text, limit);
    kept
}

/// Which entries a reader wants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// The least severe level shown (`Warn` shows warnings and errors). Lines with no
    /// level are always shown.
    pub level: Option<Level>,
    /// Words the time, thread, source or message must hold, case ignored.
    pub search: Option<String>,
    /// The first matching entry to give, from 0; `None` gives the last page.
    pub offset: Option<usize>,
    pub limit: usize,
}

/// A page of the entries that match a [`Query`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub entries: Vec<Entry>,
    /// Where `entries` start among the matching entries.
    pub offset: usize,
    /// How many entries match.
    pub total: usize,
    /// How many entries of each level the whole log has: error, warn, info, debug,
    /// trace, then those with no level.
    pub counts: [usize; 6],
}

/// The page of the entries matching `query`, in file order.
pub fn select(log: &Log, query: &Query) -> Page {
    let mut counts = [0; 6];
    for entry in &log.entries {
        let slot = match entry.level {
            Some(Level::Error) => 0,
            Some(Level::Warn) => 1,
            Some(Level::Info) => 2,
            Some(Level::Debug) => 3,
            Some(Level::Trace) => 4,
            None => 5,
        };
        if let Some(count) = counts.get_mut(slot) {
            *count += 1;
        }
    }
    let words = query
        .search
        .as_deref()
        .map(str::to_lowercase)
        .filter(|words| !words.trim().is_empty());
    let matching: Vec<&Entry> = log
        .entries
        .iter()
        .filter(|entry| match (entry.level, query.level) {
            (Some(level), Some(least)) => level <= least,
            _ => true,
        })
        .filter(|entry| {
            words.as_deref().is_none_or(|words| {
                [
                    entry.time.as_deref(),
                    entry.thread.as_deref(),
                    entry.source.as_deref(),
                    Some(entry.message.as_str()),
                ]
                .into_iter()
                .flatten()
                .any(|field| field.to_lowercase().contains(words))
            })
        })
        .collect();
    let total = matching.len();
    let limit = query.limit.max(1);
    let offset = query
        .offset
        .unwrap_or_else(|| total.saturating_sub(limit))
        .min(total);
    let entries = matching
        .into_iter()
        .skip(offset)
        .take(limit)
        .cloned()
        .collect();
    Page {
        entries,
        offset,
        total,
        counts,
    }
}

/// The lowercase name the commands use for a level: `error`, `warn`, `info`, `debug`,
/// `trace`.
pub fn level_name(level: Level) -> &'static str {
    match level {
        Level::Error => "error",
        Level::Warn => "warn",
        Level::Info => "info",
        Level::Debug => "debug",
        Level::Trace => "trace",
    }
}

#[cfg(test)]
mod tests;
