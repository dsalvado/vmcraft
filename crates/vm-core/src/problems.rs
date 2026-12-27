//! Plain words for known errors (M9.4).
//!
//! Errors reach people as text: QEMU's own messages, QMP refusals, the operating
//! system's errors, the helper's answers. [`explain`] maps the ones known to what
//! happened, why, and what to do, with a command that fixes it or takes the user
//! there where there is one. The text stays the detail, shown on request.
//!
//! Every front end shares this table (the desktop app, the web build, the CLI, the
//! agent's API), so it lives here, with no dependencies. [`unmapped`] says whether a
//! message looks like a raw error no rule knows: the engine logs and counts those,
//! and the real tests fail on them.

/// What a known error means, in the product's own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Problem {
    /// A stable name, for logs, tests and the API.
    pub code: &'static str,
    /// What happened, as a short sentence: the toast's title.
    pub what: &'static str,
    /// Why it happens.
    pub why: &'static str,
    /// What to do about it.
    pub todo: &'static str,
    /// A command that fixes it or opens where it's fixed.
    pub fix: Option<Fix>,
}

/// A command to offer next to a problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fix {
    /// The command's id, in the engine's or the window's registry.
    pub command: &'static str,
    /// The button's label.
    pub label: &'static str,
}

const CHECK: Option<Fix> = Some(Fix {
    command: "help.check-computer",
    label: "Check This Computer",
});
const SETTINGS: Option<Fix> = Some(Fix {
    command: "vm.settings",
    label: "Open Settings",
});
const LOG: Option<Fix> = Some(Fix {
    command: "vm.log",
    label: "Show the VM's Log",
});
const TOOLS: Option<Fix> = Some(Fix {
    command: "vm.install-tools",
    label: "Install Guest Tools",
});

impl Problem {
    /// The troubleshooting section of the user guide for this problem.
    pub fn help(&self) -> String {
        crate::guide::problem(self.code)
    }
}

/// One rule: it matches when the message holds every word of `all` and, when `any`
/// isn't empty, at least one of `any` (both lowercase).
struct Rule {
    all: &'static [&'static str],
    any: &'static [&'static str],
    problem: Problem,
}

const fn rule(
    all: &'static [&'static str],
    any: &'static [&'static str],
    problem: Problem,
) -> Rule {
    Rule { all, any, problem }
}

const fn problem(
    code: &'static str,
    what: &'static str,
    why: &'static str,
    todo: &'static str,
    fix: Option<Fix>,
) -> Problem {
    Problem {
        code,
        what,
        why,
        todo,
        fix,
    }
}

/// The rules, most particular first: the first that matches wins.
const RULES: &[Rule] = &[
    rule(
        &[crate::formats::NEWER_WORDS],
        &[],
        problem(
            "newer-file",
            "A file comes from a newer version of this app.",
            "A newer version saved it in a format this one can't read, so it was left as it is.",
            "Update this app through the launcher, or open the file on the computer that saved it.",
            None,
        ),
    ),
    rule(
        &[],
        &[
            "kvm kernel module: no such",
            "failed to initialize kvm: no such",
            "/dev/kvm: no such",
            "kvm not supported",
        ],
        problem(
            "kvm-off",
            "This computer's processor virtualization is off or missing.",
            "VMs run on KVM, which needs the processor's virtualization (Intel VT-x or AMD-V). It is turned off in the firmware settings, or the kvm module isn't loaded.",
            "Turn on virtualization in the computer's firmware (BIOS or UEFI) settings, restart, then check this computer again.",
            CHECK,
        ),
    ),
    rule(
        &[],
        &[
            "kvm kernel module: permission",
            "failed to initialize kvm: permission",
            "/dev/kvm: permission",
        ],
        problem(
            "kvm-access",
            "Your account isn't allowed to use KVM yet.",
            "Running VMs needs access to /dev/kvm, given to the kvm group. Your account isn't in it, or joined it without signing out since.",
            "Run the setup from Check This Computer, then sign out and back in.",
            CHECK,
        ),
    ),
    rule(
        &["swtpm"],
        &[
            "permission denied",
            "apparmor",
            "stopped while starting",
            "did not start in time",
        ],
        problem(
            "tpm-blocked",
            "The VM's TPM couldn't start.",
            "The TPM program (swtpm) was refused access to the VM's folder: its security profile doesn't have this app's rules yet.",
            "Run the setup from Check This Computer: it adds the rules with one administrator password.",
            CHECK,
        ),
    ),
    rule(
        &[],
        &[
            "failed to get \"write\" lock",
            "failed to get \"shared\" lock",
            "is another process using the image",
        ],
        problem(
            "disk-in-use",
            "A disk of this VM is in use by another program.",
            "Each disk is locked while it's open, so two programs can't write it at once. Another VM or a disk tool has it open.",
            "Shut down the other VM or close the program using the disk, then try again.",
            None,
        ),
    ),
    rule(
        &[],
        &[
            "no space left on device",
            "os error 28",
            "disk quota exceeded",
            "os error 122",
        ],
        problem(
            "disk-full",
            "The disk is full.",
            "The drive holding the VM, its images or its saved state has no room left to write.",
            "Free some space on that drive, or move the VM to a larger one, then try again.",
            CHECK,
        ),
    ),
    rule(
        &[],
        &[
            "cannot allocate memory",
            "os error 12",
            "cannot set up guest memory",
            "out of memory",
        ],
        problem(
            "memory",
            "This computer doesn't have enough free memory for the VM.",
            "The VM's memory couldn't be reserved: other programs or VMs are using it.",
            "Close other programs or VMs, or give this VM less memory in Settings › Hardware.",
            SETTINGS,
        ),
    ),
    rule(
        &[],
        &["address already in use", "os error 98"],
        problem(
            "port-in-use",
            "A port this VM uses is already taken.",
            "Another program on this computer already listens on a host port given to the VM, such as a forwarded port.",
            "Pick another host port in the VM's network settings, or close the program using it.",
            SETTINGS,
        ),
    ),
    rule(
        &[],
        &["group is not viable", "vfio"],
        problem(
            "passthrough",
            "A device couldn't be passed to the VM.",
            "Passing a device through needs the IOMMU on and every device in its group given to the VM together.",
            "Turn on the IOMMU (Intel VT-d or AMD-Vi) in the firmware settings, then check this computer again.",
            CHECK,
        ),
    ),
    rule(
        &[],
        &["unsupported machine type", "machine type not found"],
        problem(
            "machine-version",
            "This QEMU can't run the VM's virtual hardware version.",
            "The VM was made for a newer QEMU than the one installed here.",
            "Install a newer QEMU, or start the VM on the computer it came from.",
            CHECK,
        ),
    ),
    rule(
        &[],
        &[
            "is not a valid device model name",
            "unknown device",
            "could not load module",
            "no d-bus display",
            "is not installed",
            "no uefi firmware",
        ],
        problem(
            "missing-part",
            "A program or part VMs need isn't installed.",
            "The VM uses something this computer's installation doesn't have: a QEMU module, a device, UEFI firmware or a helper program.",
            "Check This Computer lists what's missing and the package that provides it.",
            CHECK,
        ),
    ),
    rule(
        &["network helper"],
        &["isn't running", "is older", "stopped answering"],
        problem(
            "helper-missing",
            "The system helper isn't ready.",
            "Networks, USB devices and isolation go through a small system helper, installed by the setup. It isn't installed, isn't running, or is older than this app.",
            "Run the setup again from Check This Computer.",
            CHECK,
        ),
    ),
    rule(
        &[],
        &["not authorized", "polkit", "authentication failed"],
        problem(
            "not-allowed",
            "An administrator's permission wasn't given.",
            "Changing networks or devices for the whole computer asks for an administrator's password, and it wasn't entered.",
            "Try again and enter the password when asked, or ask an administrator.",
            None,
        ),
    ),
    rule(
        &[],
        &[
            "image is not in qcow2 format",
            "invalid image",
            "unknown file format",
            "could not open backing file",
            "not in a supported format",
            "image is corrupt",
        ],
        problem(
            "bad-image",
            "A disk image can't be read.",
            "The file is damaged or incomplete, isn't a disk image, or the base disk a linked clone needs has moved.",
            "Check the file copied in full; for a linked clone, put its template back where it was.",
            None,
        ),
    ),
    rule(
        &[],
        &["input/output error", "os error 5)"],
        problem(
            "drive-error",
            "The drive reported a read or write error.",
            "The storage holding the VM failed an operation. This can mean a failing drive or an external disk that came loose.",
            "Check the drive is connected and healthy, then try again.",
            None,
        ),
    ),
    rule(
        &[],
        &["read-only file system", "os error 30"],
        problem(
            "read-only",
            "The drive is read-only.",
            "The drive holding the VM is mounted read-only, so nothing can be written to it.",
            "Mount the drive for writing, or move the VM to another drive.",
            None,
        ),
    ),
    rule(
        &[],
        &["too many open files", "os error 24"],
        problem(
            "open-files",
            "Too many files are open.",
            "This app reached the computer's limit on open files, often with many VMs or disks running.",
            "Shut down VMs you aren't using, or raise the open-file limit, then try again.",
            None,
        ),
    ),
    rule(
        &[],
        &["failed to open host usb device"],
        problem(
            "usb-open",
            "The USB device couldn't be connected.",
            "QEMU couldn't open the device: it may have been unplugged, or the computer may not allow it.",
            "Unplug the device, plug it back in, then connect it again.",
            None,
        ),
    ),
    rule(
        &[],
        &["device or resource busy", "os error 16"],
        problem(
            "device-busy",
            "A device is busy.",
            "Another program, VM or the computer's own driver is using the device.",
            "Close what is using it, or disconnect it from the other VM, then try again.",
            None,
        ),
    ),
    rule(
        &["qemu did not answer in time"],
        &[],
        problem(
            "qemu-slow",
            "QEMU didn't answer in time.",
            "QEMU is busy, often writing the VM's disks to a slow drive, or has stopped responding.",
            "Wait a moment and try again. If it keeps happening, the VM's log says what QEMU was doing.",
            LOG,
        ),
    ),
    rule(
        &[],
        &[
            "the connection to qemu closed",
            "qemu-system-x86_64 stopped while starting",
            "stopped while starting",
            "the qmp connection is no longer usable",
        ],
        problem(
            "qemu-stopped",
            "QEMU stopped unexpectedly.",
            "The program running the VM ended before it finished what it was asked to do.",
            "The VM's log has QEMU's last words; start the VM again.",
            LOG,
        ),
    ),
    rule(
        &["guest agent"],
        &["did not answer", "connection to the guest agent closed"],
        problem(
            "no-guest-tools",
            "The guest tools didn't answer.",
            "This needs the guest tools running inside the VM. They aren't installed, haven't started yet, or the guest is busy.",
            "Install the guest tools, or wait for the guest to finish starting, then try again.",
            TOOLS,
        ),
    ),
    rule(
        &[],
        &["certificate", "unknown issuer"],
        problem(
            "certificate",
            "A server's certificate couldn't be verified.",
            "Downloads are refused unless the server proves who it is. The computer's date may be wrong, or something on the network is in the way.",
            "Check the computer's date and time and the network, then try again.",
            None,
        ),
    ),
    rule(
        &[],
        &[
            "failed to lookup address",
            "name or service not known",
            "temporary failure in name resolution",
            "dns error",
        ],
        problem(
            "no-dns",
            "A server's name couldn't be found.",
            "This computer couldn't look up the server's address: it may be offline.",
            "Check the internet connection, then try again.",
            None,
        ),
    ),
    rule(
        &[],
        &[
            "timed out",
            "os error 110",
            "connection refused",
            "os error 111",
        ],
        problem(
            "no-connection",
            "A connection couldn't be made.",
            "The other end didn't answer or refused: the network may be down, or the service isn't running.",
            "Check the network connection, then try again.",
            None,
        ),
    ),
    rule(
        &[],
        &[
            "permission denied",
            "os error 13",
            "operation not permitted",
            "os error 1)",
        ],
        problem(
            "access-denied",
            "Access to a file or device was refused.",
            "Your account isn't allowed to read or write something the VM uses.",
            "Check who owns the file and its permissions, or move it to a folder you own.",
            None,
        ),
    ),
    rule(
        &[],
        &["no such file or directory", "os error 2)"],
        problem(
            "missing-file",
            "A file the VM uses is missing.",
            "It was moved, renamed or deleted, or it's on a drive that isn't connected.",
            "Put it back or connect the drive, or pick the file again in the VM's settings.",
            SETTINGS,
        ),
    ),
];

/// Words that mark a message as a raw error from outside (QEMU, QMP, the system)
/// rather than a sentence of the product's own.
const RAW: &[&str] = &[
    "os error",
    "qemu refused",
    "qemu-system",
    "qemu-img:",
    "could not talk to",
    "the connection to qemu closed",
    "qemu did not answer",
    "stopped while starting",
    "genericerror",
    "devicenotfound",
    "commandnotfound",
    "devicenotactive",
    "errno",
    "permission denied",
    "no such file",
    "polkit",
    "error:",
];

/// How much of a message is read: errors can quote long logs.
const READ: usize = 16 * 1024;

fn lower(message: &str) -> String {
    message
        .chars()
        .take(READ)
        .collect::<String>()
        .to_lowercase()
}

fn matches(rule: &Rule, text: &str) -> bool {
    rule.all.iter().all(|word| text.contains(word))
        && (rule.any.is_empty() || rule.any.iter().any(|word| text.contains(word)))
}

/// What `message` means, when a rule knows it.
pub fn explain(message: &str) -> Option<&'static Problem> {
    let text = lower(message);
    RULES
        .iter()
        .find(|rule| matches(rule, &text))
        .map(|rule| &rule.problem)
}

/// Whether `message` looks like a raw error from outside.
pub fn looks_raw(message: &str) -> bool {
    let text = lower(message);
    RAW.iter().any(|word| text.contains(word))
}

/// Whether `message` is a raw error no rule knows: worth logging and counting, so
/// the table grows.
pub fn unmapped(message: &str) -> bool {
    looks_raw(message) && explain(message).is_none()
}

/// Every problem the table knows, for tests and documentation.
pub fn known() -> impl Iterator<Item = &'static Problem> {
    RULES.iter().map(|rule| &rule.problem)
}

#[cfg(test)]
mod tests;
