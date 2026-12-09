#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};

/// The guest's side: its files and folders, and how it behaves.
#[derive(Default)]
struct Guest {
    files: HashMap<String, Vec<u8>>,
    folders: HashSet<String>,
    handles: HashMap<i64, String>,
    next: i64,
    /// `guest-exec` runs (else it is refused, as where it is turned off).
    exec: bool,
    /// Each write takes at most this many bytes.
    short: Option<usize>,
    /// `guest-file-open` answers with text instead of a handle.
    hostile: bool,
    connections: usize,
    commands: Vec<String>,
}

fn parent(path: &str) -> &str {
    path.rfind(['/', '\\']).map_or("", |at| &path[..at])
}

impl Guest {
    fn answer(&mut self, request: &Value) -> Value {
        let name = request["execute"].as_str().unwrap().to_owned();
        let args = &request["arguments"];
        self.commands.push(name.clone());
        let refuse = |desc: &str| json!({"error": {"class": "GenericError", "desc": desc}});
        match name.as_str() {
            "guest-sync-delimited" => json!({"return": args["id"]}),
            "guest-file-open" => {
                if self.hostile {
                    return json!({"return": "a handle"});
                }
                let path = args["path"].as_str().unwrap().to_owned();
                if !self.folders.contains(parent(&path)) {
                    return refuse("No such file or directory");
                }
                if args["mode"] == "r" && !self.files.contains_key(&path) {
                    return refuse("No such file or directory");
                }
                if args["mode"] == "wb" {
                    self.files.insert(path.clone(), Vec::new());
                }
                self.next += 1;
                self.handles.insert(self.next, path);
                json!({"return": self.next})
            }
            "guest-file-write" => {
                let path = &self.handles[&args["handle"].as_i64().unwrap()];
                let mut bytes = base64::engine::general_purpose::STANDARD
                    .decode(args["buf-b64"].as_str().unwrap())
                    .unwrap();
                if let Some(short) = self.short {
                    bytes.truncate(short);
                }
                let count = bytes.len();
                self.files.get_mut(path).unwrap().extend(bytes);
                json!({"return": {"count": count, "eof": false}})
            }
            "guest-file-close" => {
                self.handles.remove(&args["handle"].as_i64().unwrap());
                json!({"return": {}})
            }
            "guest-exec" if self.exec => {
                let made = args["arg"].as_array().unwrap().last().unwrap();
                let mut folder = made.as_str().unwrap().to_owned();
                while !folder.is_empty() {
                    self.folders.insert(folder.clone());
                    folder = parent(&folder).to_owned();
                }
                json!({"return": {"pid": 7}})
            }
            "guest-exec-status" => json!({"return": {"exited": true, "exitcode": 0}}),
            _ => refuse("Command is disabled"),
        }
    }
}

/// One connection to the fake guest: answers each request line as it is written.
struct Stream {
    guest: Arc<Mutex<Guest>>,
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
            let reply = lock(&self.guest).answer(&request);
            if delimited {
                self.replies.push_back(0xFF);
            }
            self.replies.extend(
                serde_json::to_vec(&reply)
                    .unwrap()
                    .into_iter()
                    .chain(std::iter::once(b'\n')),
            );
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

fn guest(exec: bool) -> Arc<Mutex<Guest>> {
    let guest = Guest {
        exec,
        folders: ["/var", "/var/tmp", "C:", "C:\\Users"]
            .iter()
            .map(|f| (*f).to_owned())
            .collect(),
        ..Guest::default()
    };
    Arc::new(Mutex::new(guest))
}

fn connect_to(
    guest: &Arc<Mutex<Guest>>,
) -> impl Fn() -> Result<GuestAgent<Stream>, GaError> + Send + 'static {
    let guest = Arc::clone(guest);
    move || {
        lock(&guest).connections += 1;
        GuestAgent::sync(
            Stream {
                guest: Arc::clone(&guest),
                written: Vec::new(),
                replies: VecDeque::new(),
            },
            CALL_TIMEOUT,
            42,
        )
    }
}

fn host_file(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn job(source: PathBuf, family: Family) -> Job {
    Job {
        source,
        folder: drop_folder(family),
        family,
    }
}

fn finished(entry: &Entry) -> State {
    let started = Instant::now();
    loop {
        let state = entry.state();
        if matches!(state, State::Done(_) | State::Failed(_)) {
            return state;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{state:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn names_never_leave_the_folder_and_follow_the_guests_rules() {
    for name in ["report.pdf", "a b.txt", ".bashrc", "naïve.md", "a:b"] {
        assert_eq!(guest_name(name, Family::Posix).as_deref(), Ok(name));
    }
    for bad in [
        "",
        ".",
        "..",
        "a/b",
        "..\\x",
        "tab\there",
        "nul\0",
        &"x".repeat(256),
    ] {
        assert!(guest_name(bad, Family::Posix).is_err(), "{bad:?}");
        assert!(guest_name(bad, Family::Windows).is_err(), "{bad:?}");
    }
    for bad in [
        "a:b", "what?", "dot.", "space ", "CON", "con.txt", "COM1", "lpt9.log", "<x>",
    ] {
        assert!(guest_name(bad, Family::Windows).is_err(), "{bad:?}");
    }
    for fine in ["COM10", "console.txt", "LPT", "report.pdf"] {
        assert!(guest_name(fine, Family::Windows).is_ok(), "{fine:?}");
    }
    assert_eq!(numbered("report.pdf", 1), "report.pdf");
    assert_eq!(numbered("report.pdf", 2), "report (2).pdf");
    assert_eq!(numbered("archive.tar.gz", 3), "archive.tar (3).gz");
    assert_eq!(numbered(".bashrc", 2), ".bashrc (2)");
    assert_eq!(numbered("README", 2), "README (2)");
}

#[test]
fn folders_are_absolute_with_no_way_out() {
    assert_eq!(
        guest_folder("/home/me//drop/", Family::Posix).as_deref(),
        Ok("/home/me/drop")
    );
    assert_eq!(
        guest_folder("D:\\Drop\\", Family::Windows).as_deref(),
        Ok("D:\\Drop")
    );
    for bad in ["relative", "/a/../etc", "/a/./b", "/a\nb", ""] {
        assert!(guest_folder(bad, Family::Posix).is_err(), "{bad:?}");
    }
    for bad in [
        "C:",
        "C:/x",
        "\\\\server\\share",
        "C:\\a\\..\\b",
        "C:\\a:b",
        "1:\\x",
    ] {
        assert!(guest_folder(bad, Family::Windows).is_err(), "{bad:?}");
    }
    assert_eq!(drop_folder(Family::Posix), "/var/tmp/vmcraft-drop");
    assert!(guest_folder(&drop_folder(Family::Windows), Family::Windows).is_ok());
}

#[test]
fn a_file_is_copied_in_pieces_into_a_folder_made_for_it() {
    let dir = tempfile::TempDir::new().unwrap();
    // Over two batches, so the copy reconnects twice.
    let bytes: Vec<u8> = (0..(2 * BATCH as usize + 1000))
        .map(|n| (n % 251) as u8)
        .collect();
    let source = host_file(&dir, "disk image.bin", &bytes);
    let guest = guest(true);
    let transfers = Transfers::default();
    let vm = Uuid::new_v4();
    let entry = transfers
        .start(vm, job(source, Family::Posix), connect_to(&guest))
        .unwrap();
    assert_eq!(entry.size, bytes.len() as u64);
    assert_eq!(
        finished(&entry),
        State::Done("/var/tmp/vmcraft-drop/disk image.bin".into())
    );
    assert_eq!(entry.done(), bytes.len() as u64);
    let guest = lock(&guest);
    assert_eq!(guest.files["/var/tmp/vmcraft-drop/disk image.bin"], bytes);
    assert!(guest.handles.is_empty(), "the file was closed");
    assert_eq!(guest.connections, 3);
    assert_eq!(
        guest.commands.iter().filter(|c| *c == "guest-exec").count(),
        1
    );
    let json = transfers.of(vm)[0].to_json();
    assert_eq!(json["state"], "done");
    assert_eq!(json["guest_path"], "/var/tmp/vmcraft-drop/disk image.bin");
    assert!(transfers.of(Uuid::new_v4()).is_empty());
}

#[test]
fn a_name_taken_in_the_guest_gets_a_number_and_is_never_overwritten() {
    let dir = tempfile::TempDir::new().unwrap();
    let source = host_file(&dir, "notes.txt", b"new");
    let guest = guest(true);
    {
        let mut guest = lock(&guest);
        guest
            .folders
            .insert("C:\\Users\\Public\\Downloads\\vmcraft-drop".into());
        guest.files.insert(
            "C:\\Users\\Public\\Downloads\\vmcraft-drop\\notes.txt".into(),
            b"old".to_vec(),
        );
    }
    let transfers = Transfers::default();
    let entry = transfers
        .start(
            Uuid::new_v4(),
            job(source, Family::Windows),
            connect_to(&guest),
        )
        .unwrap();
    assert_eq!(
        finished(&entry),
        State::Done("C:\\Users\\Public\\Downloads\\vmcraft-drop\\notes (2).txt".into())
    );
    let guest = lock(&guest);
    assert_eq!(
        guest.files["C:\\Users\\Public\\Downloads\\vmcraft-drop\\notes.txt"],
        b"old"
    );
    assert_eq!(
        guest.files["C:\\Users\\Public\\Downloads\\vmcraft-drop\\notes (2).txt"],
        b"new"
    );
    assert!(!guest.commands.contains(&"guest-exec".to_owned()));
}

#[test]
fn failures_say_what_to_do() {
    let dir = tempfile::TempDir::new().unwrap();
    let source = host_file(&dir, "a.txt", b"hello");
    let transfers = Transfers::default();
    let vm = Uuid::new_v4();

    // No guest-exec, and no folder: make it by hand.
    let no_exec = guest(false);
    let entry = transfers
        .start(vm, job(source.clone(), Family::Posix), connect_to(&no_exec))
        .unwrap();
    let State::Failed(why) = finished(&entry) else {
        panic!("copied without a folder");
    };
    assert!(
        why.contains("make the folder /var/tmp/vmcraft-drop"),
        "{why}"
    );

    // A full disk: the guest writes less than it was given.
    let full = guest(true);
    lock(&full).short = Some(2);
    let entry = transfers
        .start(vm, job(source.clone(), Family::Posix), connect_to(&full))
        .unwrap();
    let State::Failed(why) = finished(&entry) else {
        panic!("a short write passed");
    };
    assert!(
        why.contains("disk full") && why.contains("keeps what was copied"),
        "{why}"
    );
    assert!(lock(&full).handles.is_empty(), "closed after the failure");

    // A hostile answer.
    let hostile = guest(true);
    lock(&hostile).hostile = true;
    let entry = transfers
        .start(vm, job(source, Family::Posix), connect_to(&hostile))
        .unwrap();
    let State::Failed(why) = finished(&entry) else {
        panic!("a text handle was taken");
    };
    assert!(why.contains("unexpected"), "{why}");

    // No agent at all.
    let entry = transfers
        .start(
            vm,
            job(host_file(&dir, "b.txt", b"x"), Family::Posix),
            || -> Result<GuestAgent<Stream>, GaError> { Err(GaError::NoAnswer) },
        )
        .unwrap();
    let State::Failed(why) = finished(&entry) else {
        panic!("copied with no agent");
    };
    assert!(why.contains("is it installed"), "{why}");
}

#[test]
fn folders_and_unsafe_names_are_refused_before_anything_starts() {
    let dir = tempfile::TempDir::new().unwrap();
    let transfers = Transfers::default();
    let guest = guest(true);
    let folder = transfers
        .start(
            Uuid::new_v4(),
            job(dir.path().to_path_buf(), Family::Posix),
            connect_to(&guest),
        )
        .unwrap_err();
    assert!(folder.contains("only files"), "{folder}");
    let colon = host_file(&dir, "a:b.txt", b"x");
    let refused = transfers
        .start(
            Uuid::new_v4(),
            job(colon, Family::Windows),
            connect_to(&guest),
        )
        .unwrap_err();
    assert!(refused.contains("Windows"), "{refused}");
    let missing = transfers
        .start(
            Uuid::new_v4(),
            job(dir.path().join("missing"), Family::Posix),
            connect_to(&guest),
        )
        .unwrap_err();
    assert!(missing.contains("missing"), "{missing}");
    assert_eq!(lock(&guest).connections, 0, "nothing reached the guest");
}

#[test]
fn one_vms_copies_run_one_at_a_time_and_can_be_cancelled() {
    let dir = tempfile::TempDir::new().unwrap();
    let guest = guest(true);
    let transfers = Transfers::default();
    let vm = Uuid::new_v4();
    // The first copy waits on its connection until the test lets it go.
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let inner = connect_to(&guest);
    let gated = move || {
        let _ = lock(&wait).recv_timeout(Duration::from_secs(10));
        inner()
    };
    let first = transfers
        .start(
            vm,
            job(host_file(&dir, "one.txt", &[1; 1000]), Family::Posix),
            gated,
        )
        .unwrap();
    let second = transfers
        .start(
            vm,
            job(host_file(&dir, "two.txt", &[2; 1000]), Family::Posix),
            connect_to(&guest),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(first.state(), State::Copying);
    assert_eq!(second.state(), State::Waiting, "behind the first");
    assert!(transfers.cancel(vm, second.id));
    assert!(
        !transfers.cancel(Uuid::new_v4(), second.id),
        "another VM's id"
    );
    for _ in 0..10 {
        let _ = go.send(());
    }
    assert!(matches!(finished(&first), State::Done(_)));
    let State::Failed(why) = finished(&second) else {
        panic!("a cancelled copy ran");
    };
    assert!(why.contains("Cancelled"), "{why}");
    assert!(
        !transfers.cancel(vm, first.id),
        "finished: nothing to cancel"
    );
    assert!(
        !lock(&guest)
            .files
            .contains_key("/var/tmp/vmcraft-drop/two.txt")
    );
}
