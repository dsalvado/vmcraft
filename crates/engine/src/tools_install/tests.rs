#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::test_agent::{Stream, agent};

const QUICK: Pace = Pace {
    poll: Duration::from_millis(1),
    limit: Duration::from_secs(5),
    reconnect: Duration::from_millis(100),
};

/// The fake guest's side.
#[derive(Default)]
struct Guest {
    /// What `guest-exec-status` answers, in turn; the last one repeats.
    statuses: Vec<Value>,
    /// `guest-exec` is refused.
    no_exec: bool,
    connections: usize,
    /// Whether the agent knows the installer's process (a replaced one doesn't).
    knows: bool,
    asked: usize,
    /// Connections fail from this one on.
    gone_from: Option<usize>,
    /// The agent is replaced right after `guest-exec`.
    first_goes_away: bool,
    ran: Vec<Value>,
}

fn guest(statuses: Vec<Value>) -> Arc<Mutex<Guest>> {
    Arc::new(Mutex::new(Guest {
        statuses,
        ..Guest::default()
    }))
}

fn connector(
    guest: &Arc<Mutex<Guest>>,
) -> impl Fn() -> Result<GuestAgent<Stream>, GaError> + Send + 'static {
    let guest = Arc::clone(guest);
    move || {
        {
            let mut g = lock(&guest);
            g.connections += 1;
            if g.gone_from.is_some_and(|from| g.connections >= from) {
                return Err(GaError::Protocol("no agent".into()));
            }
        }
        let guest = Arc::clone(&guest);
        Ok(agent(move |name, args| {
            let mut g = lock(&guest);
            match name {
                "guest-ping" => json!({"return": {}}),
                "guest-exec" if g.no_exec => {
                    json!({"error": {"class": "GenericError", "desc": "Command guest-exec has been disabled"}})
                }
                "guest-exec" => {
                    g.ran.push(args.clone());
                    g.knows = !g.first_goes_away;
                    json!({"return": {"pid": 5}})
                }
                "guest-exec-status" if !g.knows => {
                    json!({"error": {"class": "GenericError", "desc": "Invalid parameter 'pid'"}})
                }
                "guest-exec-status" => {
                    let at = g.asked.min(g.statuses.len() - 1);
                    g.asked += 1;
                    json!({"return": g.statuses[at].clone()})
                }
                other => panic!("{other}"),
            }
        }))
    }
}

fn wait(install: &Install) -> Value {
    let end = Instant::now() + Duration::from_secs(10);
    while !install.finished() {
        assert!(Instant::now() < end, "the install never finished");
        std::thread::sleep(Duration::from_millis(2));
    }
    install.to_json()
}

fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}

#[test]
fn an_install_is_followed_to_its_end() {
    let vm = Uuid::new_v4();
    let installs = Installs::default();
    let g = guest(vec![
        json!({"exited": false}),
        json!({"exited": true, "exitcode": 0, "out-data": b64("installed\n"),
               "err-data": b64("a warning")}),
    ]);
    let install = installs
        .start(vm, unix_plan(), connector(&g), QUICK)
        .unwrap();
    let said = wait(&install);
    assert_eq!(said["state"], "done", "{said}");
    assert_eq!(said["restart_needed"], false);
    assert_eq!(said["output"], "installed\na warning");
    assert!(install.newly_finished());
    assert!(!install.newly_finished(), "only once");
    assert!(lock(&g).connections >= 3, "a connection per call");
    let ran = &lock(&g).ran[0];
    assert_eq!(ran["path"], "/bin/sh");
    assert_eq!(ran["capture-output"], true);
    assert!(installs.of(&vm).is_some());
    installs.forget(&vm);
    assert!(installs.of(&vm).is_none());
}

#[test]
fn windows_restart_codes_are_success() {
    let g = guest(vec![json!({"exited": true, "exitcode": 3010})]);
    let install = Installs::default()
        .start(Uuid::new_v4(), windows_plan(), connector(&g), QUICK)
        .unwrap();
    let said = wait(&install);
    assert_eq!(said["state"], "done");
    assert_eq!(said["restart_needed"], true);
    assert_eq!(said.get("output"), Some(&Value::Null));
    assert_eq!(lock(&g).ran[0]["path"], "powershell.exe");
}

#[test]
fn failures_say_why() {
    let cases = [
        (
            json!({"exited": true, "exitcode": NO_DISK}),
            "doesn't see the tools disk",
        ),
        (
            json!({"exited": true, "exitcode": NO_MOUNT}),
            "couldn't mount",
        ),
        (json!({"exited": true, "exitcode": 1}), "journalctl"),
        (json!({"exited": true, "signal": 9}), "signal"),
        (json!({"exited": true, "exitcode": "zero"}), "signal"),
    ];
    for (status, says) in cases {
        let g = guest(vec![status]);
        let install = Installs::default()
            .start(Uuid::new_v4(), unix_plan(), connector(&g), QUICK)
            .unwrap();
        let said = wait(&install);
        assert_eq!(said["state"], "failed", "{said}");
        assert!(said["why"].as_str().unwrap().contains(says), "{said}");
    }

    let g = guest(vec![json!({"exited": false})]);
    lock(&g).no_exec = true;
    let install = Installs::default()
        .start(Uuid::new_v4(), unix_plan(), connector(&g), QUICK)
        .unwrap();
    let said = wait(&install);
    assert!(
        said["why"].as_str().unwrap().contains("won't run"),
        "{said}"
    );

    let g = guest(vec![json!({"exited": false})]);
    lock(&g).gone_from = Some(1);
    let install = Installs::default()
        .start(Uuid::new_v4(), unix_plan(), connector(&g), QUICK)
        .unwrap();
    let said = wait(&install);
    assert!(
        said["why"].as_str().unwrap().contains("didn't answer"),
        "{said}"
    );

    // Never finishing.
    let g = guest(vec![json!({"exited": false})]);
    let pace = Pace {
        limit: Duration::from_millis(30),
        ..QUICK
    };
    let install = Installs::default()
        .start(Uuid::new_v4(), unix_plan(), connector(&g), pace)
        .unwrap();
    let said = wait(&install);
    assert!(
        said["why"].as_str().unwrap().contains("30 minutes"),
        "{said}"
    );

    assert_eq!(outcome(NO_INSTALLER, true), outcome(NO_INSTALLER, true));
    assert!(matches!(outcome(NO_INSTALLER, true), State::Failed(why) if why.contains("No drive")));
    assert!(
        matches!(outcome(3010, false), State::Failed(_)),
        "Windows codes only for Windows"
    );
}

#[test]
fn an_agent_replaced_mid_install_is_reported() {
    // A new agent answers, not knowing the process.
    let g = guest(vec![json!({"exited": false})]);
    lock(&g).first_goes_away = true;
    let install = Installs::default()
        .start(Uuid::new_v4(), unix_plan(), connector(&g), QUICK)
        .unwrap();
    let said = wait(&install);
    assert_eq!(said["state"], "agent-restarted", "{said}");

    // Gone for good after starting it.
    let g = guest(vec![json!({"exited": false})]);
    lock(&g).gone_from = Some(2);
    let install = Installs::default()
        .start(Uuid::new_v4(), unix_plan(), connector(&g), QUICK)
        .unwrap();
    let said = wait(&install);
    assert!(
        said["why"].as_str().unwrap().contains("hasn't come back"),
        "{said}"
    );
}

#[test]
fn one_install_at_a_time_per_vm() {
    let vm = Uuid::new_v4();
    let installs = Installs::default();
    let slow = guest(vec![json!({"exited": false})]);
    let pace = Pace {
        limit: Duration::from_millis(200),
        ..QUICK
    };
    let first = installs
        .start(vm, unix_plan(), connector(&slow), pace)
        .unwrap();
    let refused = installs
        .start(vm, unix_plan(), connector(&slow), pace)
        .unwrap_err();
    assert!(refused.contains("already"), "{refused}");
    // Another VM may.
    installs
        .start(Uuid::new_v4(), unix_plan(), connector(&slow), pace)
        .unwrap();
    wait(&first);
    installs
        .start(vm, unix_plan(), connector(&slow), pace)
        .unwrap();
}

#[test]
fn output_is_bounded_and_cleaned() {
    let long = format!("{}\u{1b}[31mend\u{7}", "x".repeat(5000));
    let tail = output_tail(&json!({"out-data": b64(&long)}), "out-data");
    assert_eq!(tail.chars().count(), MAX_OUTPUT);
    assert!(tail.ends_with("[31mend"));
    assert_eq!(
        output_tail(&json!({"out-data": "not base64!"}), "out-data"),
        ""
    );
    assert_eq!(output_tail(&json!({"out-data": 7}), "out-data"), "");
    assert_eq!(output_tail(&json!({}), "out-data"), "");
}

#[test]
fn the_plans_name_the_disk_and_installer() {
    let unix = unix_plan();
    let script = &unix.args[1];
    let label = crate::guest_tools::unix_tools_label();
    assert!(script.contains(&format!("/dev/disk/by-label/{label}")));
    assert!(script.contains(&format!("/dev/iso9660/{label}")));
    assert!(script.contains("systemd-run --wait"));
    assert!(script.contains("sleep 1"), "waits for the disk's label");
    // On this host there is no tools disk: the wrapper stops before mounting anything.
    if !std::path::Path::new(&format!("/dev/disk/by-label/{label}")).exists() {
        let quick = unix_plan_waiting(0);
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", &quick.args[1]])
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(NO_DISK as i32));
    }
    let windows = windows_plan();
    let command = windows.args.last().unwrap();
    assert!(command.contains(crate::guest_tools::INSTALLER));
    assert!(command.contains("'/install','/quiet','/norestart'"));
    assert!(windows.windows && !unix.windows);
}
