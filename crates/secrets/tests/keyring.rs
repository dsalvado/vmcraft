//! The Secret Service client against a real GNOME Keyring, started for the test in a
//! private D-Bus session with its own home folder: the user's keyring is never touched.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

use secrets::{SecretService, SecretStore};

const IN_SESSION: &str = "SECRETS_TEST_IN_PRIVATE_SESSION";

#[test]
#[ignore = "needs dbus-run-session and gnome-keyring-daemon; uses a private session"]
fn secrets_round_trip_through_a_real_keyring() {
    if std::env::var_os(IN_SESSION).is_none() {
        let home = tempfile::TempDir::new().unwrap();
        // The password makes and unlocks the private login keyring, so nothing prompts.
        let status = Command::new("dbus-run-session")
            .args(["--", "sh", "-c"])
            .arg(
                "printf 'test' | gnome-keyring-daemon --unlock --components=secrets >/dev/null && exec \"$0\" \"$@\"",
            )
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "secrets_round_trip_through_a_real_keyring",
                "--ignored",
                "--nocapture",
            ])
            .env(IN_SESSION, "1")
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path().join("data"))
            .env("XDG_RUNTIME_DIR", home.path())
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .status()
            .unwrap();
        assert!(status.success(), "the test failed in the private session");
        return;
    }
    let store = SecretService::new("io.example.vmcraft-test");
    assert!(store.get("ssh-key").unwrap().is_none());
    store.set("ssh-key", "vmcraft test key", "first").unwrap();
    store.set("ssh-key", "vmcraft test key", "second").unwrap();
    assert_eq!(store.get("ssh-key").unwrap().unwrap().as_str(), "second");
    // Another application's secret of the same name is apart.
    assert!(
        SecretService::new("io.example.other")
            .get("ssh-key")
            .unwrap()
            .is_none()
    );
    // Removed, and removing again is no error.
    store.remove("ssh-key").unwrap();
    assert!(store.get("ssh-key").unwrap().is_none());
    store.remove("ssh-key").unwrap();
}
