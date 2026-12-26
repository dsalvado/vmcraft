//! The polish bar's Windows checks (M9.7): an unattended install from the user's ISO
//! to a desktop with the guest tools, then a cold boot to a desktop, timed in a
//! throwaway VM made as the New VM wizard makes it, in a temporary library.
//!
//! "A desktop" is when Remote Desktop answers: the install signs the account in by
//! itself, and Remote Desktop starts with the desktop's services. The ISO is only read;
//! nothing is downloaded.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::run::{Lab, lab_host, made_with, now, round1};

const USER: &str = "bench";
/// How long the install may take, and each wait after it.
const INSTALL_LIMIT: Duration = Duration::from_secs(120 * 60);
const WAIT_LIMIT: Duration = Duration::from_secs(20 * 60);

/// What the Windows checks run with.
#[derive(Debug, Clone)]
pub struct Options {
    /// The user's Windows ISO.
    pub iso: PathBuf,
    /// The catalog's entry for it (`windows-11`, `windows-server-2022`, ...).
    pub os: String,
    /// The edition to install, as the ISO names it, and whether it is evaluation media
    /// (which takes no product key).
    pub edition: Option<String>,
    pub evaluation: bool,
    /// virtio-win, when this computer's isn't found.
    pub virtio_win: Option<PathBuf>,
    /// Where the results file goes.
    pub out: PathBuf,
}

/// Runs the checks and returns the results file written.
pub fn run(options: &Options) -> Result<PathBuf, String> {
    let iso =
        fs::canonicalize(&options.iso).map_err(|e| format!("{}: {e}", options.iso.display()))?;
    fs::create_dir_all(&options.out).map_err(|e| format!("{}: {e}", options.out.display()))?;
    let dir = tempfile::TempDir::new().map_err(|e| e.to_string())?;
    let mut host = lab_host(dir.path());
    if let Some(virtio) = &options.virtio_win {
        host.virtio_win = engine::guest_tools::inspect(virtio);
    }
    if let Err(why) = &host.virtio_win {
        return Err(format!("virtio-win: {why}"));
    }
    let made_with = made_with(&host, &iso);
    let mut lab = Lab::new(host);

    let mut create = Map::new();
    create.insert("folder".into(), json!(dir.path().join("vms")));
    create.insert("name".into(), json!("Bench Windows"));
    create.insert("os".into(), json!(options.os));
    create.insert("iso".into(), json!(iso));
    create.insert("guest-user".into(), json!(USER));
    create.insert("disk-gib".into(), json!(64));
    if let Some(edition) = &options.edition {
        create.insert("edition".into(), json!(edition));
    }
    if options.evaluation {
        create.insert("evaluation".into(), json!(true));
    }
    let made = lab.run("vm.create", Value::Object(create))?;
    let vm = PathBuf::from(
        made.get("bundle")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );

    let mut results = Map::new();
    let measured = measure(&mut lab, &vm, &mut results);
    let _ = lab.run("vm.power-off", json!({"bundle": vm}));
    let client = measured?;
    let unmapped = lab.run("log.unmapped-errors", json!({}))?;

    let when = now();
    let mut report = made_with;
    report.insert("version".into(), json!(1));
    report.insert("when".into(), json!(when));
    report.insert("repeats".into(), json!(1));
    report.insert("results".into(), Value::Object(results));
    report.insert("unmapped_errors".into(), unmapped);
    // Without a Remote Desktop client here, the guest answering on its port counted.
    report.insert("remote_desktop_client".into(), json!(client));
    let file = options.out.join(format!("windows-{when}.json"));
    let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    fs::write(&file, text + "\n").map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

/// Returns whether this computer has a Remote Desktop client.
fn measure(lab: &mut Lab, vm: &Path, results: &mut Map<String, Value>) -> Result<bool, String> {
    let started = Instant::now();
    lab.run("vm.power-on", json!({"bundle": vm}))?;
    until(
        lab,
        vm,
        INSTALL_LIMIT,
        "the install to finish",
        |said| match said.get("state").and_then(Value::as_str) {
            Some("done") => Ok(true),
            Some("failed") => Err(format!("the install failed: {said}")),
            _ => Ok(false),
        },
    )?;
    results.insert("windows_install_min".into(), json!(minutes(started)));
    until_tools(lab, vm)?;
    let desktop = until_desktop(lab, vm)?;
    results.insert(
        "windows_install_to_desktop_min".into(),
        json!(minutes(started)),
    );

    // A cold boot: shut down from the guest, started again.
    lab.run("vm.shut-down", json!({"bundle": vm}))?;
    let end = Instant::now() + WAIT_LIMIT;
    let mut busy = 0;
    while ask(lab, &mut busy, "vm.status", json!({"bundle": vm}))?
        .is_none_or(|said| said.get("running").and_then(Value::as_bool) == Some(true))
    {
        if Instant::now() > end {
            return Err("Windows didn't shut down".into());
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    let started = Instant::now();
    lab.run("vm.power-on", json!({"bundle": vm}))?;
    until_desktop(lab, vm)?;
    results.insert(
        "windows_boot_to_desktop_s".into(),
        json!(round1(started.elapsed().as_secs_f64())),
    );
    Ok(desktop)
}

/// Asks `vm.install-status` until `done` says so.
fn until(
    lab: &mut Lab,
    vm: &Path,
    limit: Duration,
    what: &str,
    done: impl Fn(&Value) -> Result<bool, String>,
) -> Result<(), String> {
    let end = Instant::now() + limit;
    let mut busy = 0;
    loop {
        if let Some(said) = ask(lab, &mut busy, "vm.install-status", json!({"bundle": vm}))?
            && done(&said)?
        {
            return Ok(());
        }
        if Instant::now() > end {
            return Err(format!("timed out waiting for {what}"));
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// Waits for the guest tools (virtio-win's drivers and guest agent) to be in.
fn until_tools(lab: &mut Lab, vm: &Path) -> Result<(), String> {
    let end = Instant::now() + WAIT_LIMIT;
    let mut busy = 0;
    loop {
        let said = ask(lab, &mut busy, "vm.tools", json!({"bundle": vm}))?;
        if said
            .as_ref()
            .and_then(|s| s.get("state"))
            .and_then(Value::as_str)
            == Some("installed")
        {
            return Ok(());
        }
        if Instant::now() > end {
            return Err(format!(
                "the guest tools never showed as installed: {said:?}"
            ));
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// Waits for Remote Desktop to answer (Connect now ready). Returns whether this
/// computer has a client for it; without one, the guest answering is enough.
fn until_desktop(lab: &mut Lab, vm: &Path) -> Result<bool, String> {
    let end = Instant::now() + WAIT_LIMIT;
    let mut busy = 0;
    loop {
        match ask(lab, &mut busy, "vm.connect", json!({"bundle": vm})) {
            Ok(Some(said)) if said.get("ready").and_then(Value::as_bool) == Some(true) => {
                return Ok(true);
            }
            Ok(_) => {}
            Err(why) if why.contains("no Remote Desktop client") => return Ok(false),
            Err(why) => return Err(why),
        }
        if Instant::now() > end {
            return Err("Remote Desktop never answered".into());
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// How many busy answers in a row a poll lets pass.
const BUSY_TRIES: u32 = 6;

/// `lab.run` for a poll: `None` while QEMU is too busy to answer (Setup's disk work on
/// a slow disk), up to [`BUSY_TRIES`] times in a row.
fn ask(lab: &mut Lab, busy: &mut u32, id: &str, arguments: Value) -> Result<Option<Value>, String> {
    match lab.run(id, arguments) {
        Ok(said) => {
            *busy = 0;
            Ok(Some(said))
        }
        Err(why) if why.contains("did not answer in time") && *busy < BUSY_TRIES => {
            *busy += 1;
            Ok(None)
        }
        Err(why) => Err(why),
    }
}

fn minutes(started: Instant) -> f64 {
    round1(started.elapsed().as_secs_f64() / 60.0)
}
