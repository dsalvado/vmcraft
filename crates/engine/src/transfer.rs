//! Copying files from the host into a running guest: drag-and-drop on the console.
//!
//! A file goes through the guest agent (`guest-file-open`, `guest-file-write` in pieces
//! of [`CHUNK`] bytes, `guest-file-close`) into the guest's drop folder
//! ([`drop_folder`]), which `guest-exec mkdir` makes the first time it is missing. Only
//! the file's own name is used, checked by the guest's rules ([`guest_name`]), so
//! nothing lands outside the folder; a name already there gets a number ("name (2).txt")
//! and is never overwritten.
//!
//! Copies run on threads of their own, one VM's files one after another, so no engine
//! command waits on the guest ([`Transfers`]). QEMU serves one guest agent connection at
//! a time: a copy reconnects every [`BATCH`] bytes, so the engine's own agent calls
//! (addresses, shutdown) get their turn. Everything from the guest is hostile: its
//! answers are checked, and each call has a deadline.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use qmp::ga::{GaError, GuestAgent, Timed};
use serde_json::{Value, json};
use uuid::Uuid;

/// The bytes sent in one `guest-file-write`.
pub const CHUNK: usize = 64 * 1024;
/// The bytes a copy sends on one connection before letting it go for a moment.
pub const BATCH: u64 = 4 * 1024 * 1024;
/// How long each guest agent call may take.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long `mkdir` in the guest may take.
const MKDIR_TIMEOUT: Duration = Duration::from_secs(5);
/// The most names tried for a file whose name is taken ("name (2)" to this).
const MAX_NUMBER: u32 = 99;
/// The longest file name, in bytes, and the longest folder path.
const MAX_NAME: usize = 255;
const MAX_FOLDER: usize = 1024;
/// Finished copies remembered for `vm.transfers`.
const KEPT: usize = 50;

/// How the guest names files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// `/` paths: Linux, BSD and others.
    Posix,
    /// `C:\` paths, with Windows' rules for names.
    Windows,
}

impl Family {
    pub fn of(guest: &spec::GuestFamily) -> Self {
        match guest {
            spec::GuestFamily::Windows => Family::Windows,
            _ => Family::Posix,
        }
    }

    fn separator(self) -> char {
        match self {
            Family::Posix => '/',
            Family::Windows => '\\',
        }
    }
}

/// Where dropped files go in the guest unless asked otherwise: a folder every user of
/// the guest can read.
pub fn drop_folder(family: Family) -> String {
    let name = format!("{}-drop", vm_core::branding::DIR_NAME);
    match family {
        Family::Posix => format!("/var/tmp/{name}"),
        Family::Windows => format!("C:\\Users\\Public\\Downloads\\{name}"),
    }
}

/// Characters no name may have, on any guest.
fn unsafe_char(c: char) -> bool {
    c.is_control() || c == '/' || c == '\\'
}

/// Device names Windows reserves, with or without an extension.
fn windows_reserved(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ((stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.len() == 4
        && stem
            .chars()
            .nth(3)
            .is_some_and(|c| ('1'..='9').contains(&c)))
}

/// `name` as a file name in the guest's drop folder, or why it can't be one: never a
/// path, never `.` or `..`, nothing the guest's system refuses.
pub fn guest_name(name: &str, family: Family) -> Result<String, String> {
    let refuse = |why: &str| Err(format!("{name:?} can't be copied: {why}."));
    if name.is_empty() || name == "." || name == ".." {
        return refuse("it isn't a file name");
    }
    if name.len() > MAX_NAME {
        return refuse("its name is longer than 255 bytes");
    }
    if name.chars().any(unsafe_char) {
        return refuse("its name has a slash or a control character");
    }
    if family == Family::Windows {
        if name
            .chars()
            .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        {
            return refuse("Windows doesn't allow < > : \" | ? * in names");
        }
        if name.ends_with('.') || name.ends_with(' ') {
            return refuse("Windows doesn't allow a name ending in a dot or a space");
        }
        if windows_reserved(name) {
            return refuse("Windows keeps that name for a device");
        }
    }
    Ok(name.to_owned())
}

/// A folder in the guest given for the copy, checked: absolute, with no `.` or `..`
/// part and nothing a name may not have.
pub fn guest_folder(folder: &str, family: Family) -> Result<String, String> {
    let refuse = || {
        Err(format!(
            "{folder:?} isn't a folder in the guest files can be copied to."
        ))
    };
    if folder.len() > MAX_FOLDER || folder.chars().any(char::is_control) {
        return refuse();
    }
    let (root, rest) = match family {
        Family::Posix => match folder.strip_prefix('/') {
            Some(rest) => ("/".to_owned(), rest),
            None => return refuse(),
        },
        Family::Windows => {
            let mut chars = folder.chars();
            let (Some(drive), Some(':'), Some('\\')) = (chars.next(), chars.next(), chars.next())
            else {
                return refuse();
            };
            if !drive.is_ascii_alphabetic() {
                return refuse();
            }
            (format!("{drive}:\\"), folder.get(3..).unwrap_or_default())
        }
    };
    let separator = family.separator();
    let mut parts = Vec::new();
    for part in rest.split(separator).filter(|part| !part.is_empty()) {
        if part == "." || part == ".." || guest_name(part, family).is_err() {
            return refuse();
        }
        parts.push(part);
    }
    Ok(format!("{root}{}", parts.join(&separator.to_string())))
}

/// `name`, or with ` (n)` before its extension for n above 1.
fn numbered(name: &str, n: u32) -> String {
    if n <= 1 {
        return name.to_owned();
    }
    match name.rfind('.').filter(|at| *at > 0) {
        Some(at) => {
            let (stem, extension) = name.split_at(at);
            format!("{stem} ({n}){extension}")
        }
        None => format!("{name} ({n})"),
    }
}

fn join(folder: &str, name: &str, family: Family) -> String {
    let separator = family.separator();
    if folder.ends_with(separator) {
        format!("{folder}{name}")
    } else {
        format!("{folder}{separator}{name}")
    }
}

/// Where a copy stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Behind another copy into the same VM.
    Waiting,
    Copying,
    /// Copied, to this path in the guest.
    Done(String),
    Failed(String),
}

/// One copy, as `vm.transfers` reports it.
#[derive(Debug)]
pub struct Entry {
    pub id: u64,
    pub vm: Uuid,
    /// The file's name on the host.
    pub name: String,
    pub size: u64,
    done: AtomicU64,
    cancel: AtomicBool,
    state: Mutex<State>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Entry {
    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    fn set(&self, state: State) {
        *lock(&self.state) = state;
    }

    fn finished(&self) -> bool {
        matches!(self.state(), State::Done(_) | State::Failed(_))
    }

    /// The copy as JSON: id, name, size, bytes done, state, and the guest path or the
    /// reason it failed.
    pub fn to_json(&self) -> Value {
        let (state, guest_path, error) = match self.state() {
            State::Waiting => ("waiting", None, None),
            State::Copying => ("copying", None, None),
            State::Done(path) => ("done", Some(path), None),
            State::Failed(why) => ("failed", None, Some(why)),
        };
        json!({"id": self.id, "name": self.name, "size": self.size, "done": self.done(),
               "state": state, "guest_path": guest_path, "error": error})
    }
}

/// What a copy needs.
#[derive(Debug, Clone)]
pub struct Job {
    /// The file on the host.
    pub source: PathBuf,
    /// The folder in the guest, checked ([`guest_folder`]).
    pub folder: String,
    pub family: Family,
}

/// The engine's copies, running and recently finished.
#[derive(Debug, Clone, Default)]
pub struct Transfers(Arc<Mutex<Registry>>);

/// A copy waiting to run.
type Task = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Registry {
    next: u64,
    entries: Vec<Arc<Entry>>,
    /// Each VM's copies waiting, in the order they were asked for. One copy at a time
    /// per VM, its guest agent taking one connection: a VM has a queue while a worker
    /// thread runs it, and none otherwise.
    queues: HashMap<Uuid, std::collections::VecDeque<Task>>,
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry")
            .field("entries", &self.entries)
            .finish_non_exhaustive()
    }
}

impl Transfers {
    /// Starts copying `job` into the VM `vm` on a thread of its own, after the VM's
    /// earlier copies; `connect` opens a guest agent session. The file is checked
    /// first: a folder or an unsafe name is refused here.
    pub fn start<S, C>(&self, vm: Uuid, job: Job, connect: C) -> Result<Arc<Entry>, String>
    where
        S: Timed + 'static,
        C: Fn() -> Result<GuestAgent<S>, GaError> + Send + 'static,
    {
        let metadata =
            std::fs::metadata(&job.source).map_err(|e| format!("{}: {e}", job.source.display()))?;
        let name = job
            .source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !metadata.is_file() {
            return Err(format!(
                "{name:?} isn't a file: only files are copied (put a folder in an archive first)."
            ));
        }
        let file_name = job
            .source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{name:?} can't be copied: its name isn't valid UTF-8."))?;
        guest_name(file_name, job.family)?;
        let mut registry = lock(&self.0);
        let entry = {
            registry.next = registry.next.wrapping_add(1);
            let entry = Arc::new(Entry {
                id: registry.next,
                vm,
                name: name.clone(),
                size: metadata.len(),
                done: AtomicU64::new(0),
                cancel: AtomicBool::new(false),
                state: Mutex::new(State::Waiting),
            });
            registry.entries.push(Arc::clone(&entry));
            // Forget the oldest finished copies beyond the number kept.
            while registry.entries.len() > KEPT {
                match registry.entries.iter().position(|e| e.finished()) {
                    Some(at) => {
                        registry.entries.remove(at);
                    }
                    None => break,
                }
            }
            entry
        };
        let copying = Arc::clone(&entry);
        let task: Task = Box::new(move || {
            let outcome = if copying.cancel.load(Ordering::Relaxed) {
                Err("Cancelled before it started.".to_owned())
            } else {
                copying.set(State::Copying);
                copy(&connect, &job, &copying)
            };
            copying.set(match outcome {
                Ok(path) => State::Done(path),
                Err(why) => State::Failed(why),
            });
        });
        if let Some(queue) = registry.queues.get_mut(&vm) {
            // The VM's worker runs it after the copies before it.
            queue.push_back(task);
            return Ok(entry);
        }
        registry
            .queues
            .insert(vm, std::collections::VecDeque::from([task]));
        drop(registry);
        let registry = Arc::clone(&self.0);
        let started = std::thread::Builder::new()
            .name("transfer".into())
            .spawn(move || work(&registry, vm));
        if let Err(e) = started {
            lock(&self.0).queues.remove(&vm);
            entry.set(State::Failed(format!("the copy couldn't start: {e}")));
        }
        Ok(entry)
    }

    /// The copies into VM `vm`, oldest first.
    pub fn of(&self, vm: Uuid) -> Vec<Arc<Entry>> {
        lock(&self.0)
            .entries
            .iter()
            .filter(|entry| entry.vm == vm)
            .cloned()
            .collect()
    }

    /// Asks copy `id` of VM `vm` to stop; `false` when there is no such copy running.
    pub fn cancel(&self, vm: Uuid, id: u64) -> bool {
        match lock(&self.0)
            .entries
            .iter()
            .find(|entry| entry.vm == vm && entry.id == id)
        {
            Some(entry) if !entry.finished() => {
                entry.cancel.store(true, Ordering::Relaxed);
                true
            }
            _ => false,
        }
    }
}

/// A VM's worker: runs its queued copies in order, and ends (removing the queue under
/// the same lock a new copy takes) once none is left.
fn work(registry: &Mutex<Registry>, vm: Uuid) {
    loop {
        let task = {
            let mut registry = lock(registry);
            match registry
                .queues
                .get_mut(&vm)
                .and_then(|queue| queue.pop_front())
            {
                Some(task) => task,
                None => {
                    registry.queues.remove(&vm);
                    return;
                }
            }
        };
        task();
    }
}

/// A whole number the guest returned for `key`, or why not.
fn number(reply: &Value, key: Option<&str>, call: &str) -> Result<i64, String> {
    let value = match key {
        Some(key) => reply.get(key),
        None => Some(reply),
    };
    value
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("the guest agent answered {call} with something unexpected"))
}

fn agent_error(error: &GaError) -> String {
    match error {
        GaError::Command { desc, .. } => format!("the guest refused it: {desc}"),
        other => other.to_string(),
    }
}

/// Opens `path` in the guest with `mode`, giving its handle.
fn open<S: Timed>(agent: &mut GuestAgent<S>, path: &str, mode: &str) -> Result<i64, GaError> {
    let reply = agent.execute("guest-file-open", &json!({"path": path, "mode": mode}))?;
    number(&reply, None, "guest-file-open").map_err(GaError::Protocol)
}

fn close<S: Timed>(agent: &mut GuestAgent<S>, handle: i64) -> Result<(), GaError> {
    agent
        .execute("guest-file-close", &json!({"handle": handle}))
        .map(|_| ())
}

/// Makes `folder` in the guest (`mkdir`), waiting for it to finish. Errors are left to
/// the open that follows.
fn make_folder<S: Timed>(agent: &mut GuestAgent<S>, folder: &str, family: Family) {
    let (path, args) = match family {
        // Readable by all, and anyone may add to it, as /var/tmp itself.
        Family::Posix => ("mkdir", json!(["-p", "-m", "1777", folder])),
        Family::Windows => ("cmd.exe", json!(["/c", "mkdir", folder])),
    };
    let Ok(reply) = agent.execute(
        "guest-exec",
        &json!({"path": path, "arg": args, "capture-output": false}),
    ) else {
        return;
    };
    let Ok(pid) = number(&reply, Some("pid"), "guest-exec") else {
        return;
    };
    let deadline = Instant::now() + MKDIR_TIMEOUT;
    while Instant::now() < deadline {
        match agent.execute("guest-exec-status", &json!({"pid": pid})) {
            Ok(status) if status.get("exited").and_then(Value::as_bool) == Some(true) => return,
            Ok(_) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => return,
        }
    }
}

/// Copies `job`'s file into the guest; the path it got, or why it failed.
fn copy<S: Timed>(
    connect: &dyn Fn() -> Result<GuestAgent<S>, GaError>,
    job: &Job,
    entry: &Entry,
) -> Result<String, String> {
    let mut file = File::open(&job.source).map_err(|e| format!("{}: {e}", job.source.display()))?;
    let name = guest_name(&entry.name, job.family)?;
    let mut agent = connect().map_err(|e| agent_error(&e))?;

    // The first free name: an existing file opens for reading.
    let mut target = None;
    for n in 1..=MAX_NUMBER {
        let path = join(&job.folder, &numbered(&name, n), job.family);
        match open(&mut agent, &path, "r") {
            Ok(handle) => {
                let _ = close(&mut agent, handle);
            }
            Err(GaError::Command { .. }) => {
                target = Some(path);
                break;
            }
            Err(other) => return Err(agent_error(&other)),
        }
    }
    let target = target.ok_or_else(|| {
        format!(
            "{name:?} and {MAX_NUMBER} numbered copies of it are already in the guest's folder."
        )
    })?;
    let handle = match open(&mut agent, &target, "wb") {
        Ok(handle) => handle,
        Err(GaError::Command { .. }) => {
            make_folder(&mut agent, &job.folder, job.family);
            open(&mut agent, &target, "wb").map_err(|e| {
                format!(
                    "{} couldn't be made in the guest ({}); make the folder {} there.",
                    target,
                    agent_error(&e),
                    job.folder
                )
            })?
        }
        Err(other) => return Err(agent_error(&other)),
    };

    let written = send(connect, &mut agent, &mut file, handle, entry);
    // A session that failed may be gone: close on a new one.
    if close(&mut agent, handle).is_err()
        && let Ok(mut fresh) = connect()
    {
        let _ = close(&mut fresh, handle);
    }
    written
        .map(|()| target.clone())
        .map_err(|why| format!("{why} The guest keeps what was copied of it, in {target}."))
}

/// Writes the file to the guest's `handle` in pieces, reconnecting every [`BATCH`].
fn send<S: Timed>(
    connect: &dyn Fn() -> Result<GuestAgent<S>, GaError>,
    agent: &mut GuestAgent<S>,
    file: &mut File,
    handle: i64,
    entry: &Entry,
) -> Result<(), String> {
    let mut buffer = vec![0; CHUNK];
    let mut session: u64 = 0;
    loop {
        if entry.cancel.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("Reading the file failed: {e}."))?;
        if read == 0 {
            return Ok(());
        }
        let piece = buffer.get(..read).unwrap_or_default();
        let encoded = base64::engine::general_purpose::STANDARD.encode(piece);
        let reply = agent
            .execute(
                "guest-file-write",
                &json!({"handle": handle, "buf-b64": encoded}),
            )
            .map_err(|e| format!("Writing to the guest failed: {}.", agent_error(&e)))?;
        let count = number(&reply, Some("count"), "guest-file-write")?;
        if u64::try_from(count).ok() != Some(read as u64) {
            return Err(format!(
                "The guest wrote {count} of {read} bytes: is its disk full?"
            ));
        }
        entry.done.fetch_add(read as u64, Ordering::Relaxed);
        session = session.saturating_add(read as u64);
        if session >= BATCH {
            session = 0;
            *agent = connect().map_err(|e| agent_error(&e))?;
        }
    }
}

/// The guest agent's socket of a running VM, for [`Transfers::start`].
pub fn connector(
    socket: &Path,
) -> impl Fn() -> Result<GuestAgent<std::os::unix::net::UnixStream>, GaError> + Send + 'static {
    let socket = socket.to_path_buf();
    move || GuestAgent::connect_unix(&socket, CALL_TIMEOUT)
}

#[cfg(test)]
mod tests;
