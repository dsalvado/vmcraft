#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

/// Messages as they reach people, each with the problem it should be read as.
const SEEN: &[(&str, &str)] = &[
    (
        "qemu-system-x86_64 stopped while starting: Could not access KVM kernel module: No such file or directory\nqemu-system-x86_64: failed to initialize kvm: No such file or directory",
        "kvm-off",
    ),
    (
        "qemu-system-x86_64 stopped while starting: Could not access KVM kernel module: Permission denied\nqemu-system-x86_64: failed to initialize kvm: Permission denied",
        "kvm-access",
    ),
    (
        "swtpm stopped while starting: swtpm: Could not open UnixIO socket: Permission denied",
        "tpm-blocked",
    ),
    ("swtpm is not installed", "missing-part"),
    (
        "qemu-system-x86_64 stopped while starting: qemu-system-x86_64: -blockdev node-name=disk0: Failed to get \"write\" lock\nIs another process using the image [/vms/a/disk.qcow2]?",
        "disk-in-use",
    ),
    (
        "the VM's state could not be saved or loaded: write: No space left on device (os error 28)",
        "disk-full",
    ),
    (
        "qemu-system-x86_64 stopped while starting: cannot set up guest memory 'pc.ram': Cannot allocate memory",
        "memory",
    ),
    (
        "qemu-system-x86_64 stopped while starting: Could not set up host forwarding rule 'tcp::2222-:22': Address already in use",
        "port-in-use",
    ),
    (
        "qemu-system-x86_64 stopped while starting: vfio 0000:01:00.0: group 12 is not viable",
        "passthrough",
    ),
    (
        "qemu-system-x86_64 stopped while starting: unsupported machine type\nUse -machine help to list supported machines",
        "machine-version",
    ),
    (
        "qemu-system-x86_64 stopped while starting: 'pvpanic-pci' is not a valid device model name",
        "missing-part",
    ),
    ("no UEFI firmware is installed for this VM", "missing-part"),
    (
        "the network helper isn't running (No such file or directory (os error 2)); run the setup to install it",
        "helper-missing",
    ),
    ("netd: not authorized by polkit", "not-allowed"),
    (
        "qemu-img: Could not open '/vms/b/disk.qcow2': Could not open backing file: Could not open '/vms/t/base.qcow2': No such file or directory",
        "bad-image",
    ),
    (
        "/vms/a/disk.qcow2: Input/output error (os error 5)",
        "drive-error",
    ),
    (
        "/mnt/usb/vm/vm.json: Read-only file system (os error 30)",
        "read-only",
    ),
    (
        "The library was saved by a newer version of the app (format 2; this version reads up to 1). Update the app to open it; nothing was changed.",
        "newer-file",
    ),
    ("Too many open files (os error 24)", "open-files"),
    (
        "QEMU refused device_add: failed to open host usb device /dev/fdset/1 (GenericError)",
        "usb-open",
    ),
    (
        "could not open /dev/bus/usb/001/004: Device or resource busy (os error 16)",
        "device-busy",
    ),
    ("QEMU did not answer in time", "qemu-slow"),
    ("the connection to QEMU closed", "qemu-stopped"),
    (
        "the guest agent did not answer in time; is it installed and running in the guest?",
        "no-guest-tools",
    ),
    (
        "https://example.org/x.iso: invalid peer certificate: UnknownIssuer",
        "certificate",
    ),
    (
        "https://example.org/x.iso: Dns Failed: failed to lookup address information: Name or service not known",
        "no-dns",
    ),
    (
        "https://example.org/x.iso: Connection Failed: Connect error: connection timed out",
        "no-connection",
    ),
    (
        "/home/someone/disk.qcow2: Permission denied (os error 13)",
        "access-denied",
    ),
    ("Operation not permitted (os error 1)", "access-denied"),
    (
        "/isos/debian.iso: No such file or directory (os error 2)",
        "missing-file",
    ),
];

#[test]
fn errors_seen_are_read_as_their_problem() {
    for (message, code) in SEEN {
        let problem = explain(message).unwrap_or_else(|| panic!("no rule for {message:?}"));
        assert_eq!(problem.code, *code, "{message:?}");
        assert!(!unmapped(message), "{message:?}");
    }
}

#[test]
fn every_problem_is_reached_and_named_once() {
    let mut codes: Vec<&str> = known().map(|p| p.code).collect();
    for problem in known() {
        assert!(
            SEEN.iter().any(|(_, code)| *code == problem.code),
            "no sample message for {}",
            problem.code
        );
    }
    let all = codes.len();
    codes.sort_unstable();
    codes.dedup();
    assert_eq!(codes.len(), all, "a code is used twice");
}

#[test]
fn problems_are_plain_sentences_without_the_product_name() {
    for problem in known() {
        for text in [problem.what, problem.why, problem.todo] {
            assert!(text.ends_with('.'), "{text:?}");
            assert!(
                text.chars().next().is_some_and(char::is_uppercase),
                "{text:?}"
            );
            assert!(
                !text.to_lowercase().contains(crate::branding::DISPLAY_NAME),
                "{text:?}"
            );
            assert!(text.len() < 240, "{text:?}");
        }
        if let Some(fix) = problem.fix {
            assert!(fix.command.contains('.'), "{}", fix.command);
            assert!(!fix.label.is_empty());
        }
    }
}

#[test]
fn own_sentences_are_not_raw_and_unknown_raw_errors_are_unmapped() {
    for own in [
        "the VM is already running",
        "This VM needs 4 dedicated cores, and 2 are free.",
        "Copied 192.168.122.5",
        "/isos/kvm-notes.txt: the file is empty",
    ] {
        assert!(!looks_raw(own), "{own:?}");
        assert!(!unmapped(own), "{own:?}");
    }
    let odd = "QEMU refused device_add: Bus 'pcie.7' not found (GenericError)";
    assert!(looks_raw(odd));
    assert!(unmapped(odd));
}

#[test]
fn hostile_messages_are_read_within_bounds() {
    let long = "x".repeat(10_000_000) + "permission denied";
    assert_eq!(
        explain(&long),
        None,
        "only the start of a long message is read"
    );
    assert!(explain("").is_none());
    assert!(!unmapped(""));
    let odd = "\u{0}\u{202e}PERMISSION DENIED\u{feff}";
    assert_eq!(explain(odd).map(|p| p.code), Some("access-denied"));
}
