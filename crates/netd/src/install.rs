//! Installing the helper: its program, a systemd service and a polkit policy.
//!
//! The files go under a root folder (`/` for real; tests use a temp folder). The
//! service gets only `CAP_NET_ADMIN` and a read-only view of the system.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use vm_core::branding::{APP_ID, DIR_NAME, DISPLAY_NAME, INSTALL_DIR, NETWORK_HELPER, REPOSITORY};

use crate::service::Action;

/// The helper's socket while its service runs.
pub fn socket_path() -> PathBuf {
    PathBuf::from(format!("/run/{NETWORK_HELPER}/netd.sock"))
}

/// Where the helper lists the bridges it keeps, so it makes them again after a reboot.
pub fn state_path() -> PathBuf {
    PathBuf::from(format!("/var/lib/{NETWORK_HELPER}/bridges.json"))
}

/// Where each installed file goes, under `root`.
#[derive(Debug, Clone)]
pub struct Layout {
    root: PathBuf,
}

impl Layout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn under(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    /// The program's path once installed, outside any test root.
    pub fn program_target() -> PathBuf {
        Path::new(INSTALL_DIR).join("bin").join(NETWORK_HELPER)
    }

    pub fn program(&self) -> PathBuf {
        self.under(&Self::program_target().to_string_lossy())
    }

    pub fn unit(&self) -> PathBuf {
        self.under(&format!("/etc/systemd/system/{NETWORK_HELPER}.service"))
    }

    pub fn policy(&self) -> PathBuf {
        self.under(&format!(
            "/usr/share/polkit-1/actions/{APP_ID}.network.policy"
        ))
    }

    /// The AppArmor profile some distributions (Ubuntu, Debian) confine swtpm with.
    pub fn swtpm_profile(&self) -> PathBuf {
        self.under(SWTPM_PROFILE)
    }

    /// The profile's local additions, which it includes and package updates keep.
    pub fn swtpm_local(&self) -> PathBuf {
        self.under(SWTPM_LOCAL)
    }

    /// Whether swtpm's AppArmor profile is here without the rules VMs' TPMs need.
    pub fn swtpm_rules_missing(&self) -> bool {
        self.swtpm_profile().is_file()
            && !fs::read_to_string(self.swtpm_local())
                .is_ok_and(|text| text.contains(&swtpm_rules()))
    }

    /// Copies `program` and writes the service and policy files, and the TPM rules
    /// where swtpm's AppArmor profile is installed.
    pub fn install(&self, program: &Path) -> io::Result<Vec<PathBuf>> {
        let bytes = fs::read(program)?;
        write_file(&self.program(), &bytes, 0o755)?;
        write_file(&self.unit(), unit_file().as_bytes(), 0o644)?;
        write_file(&self.policy(), policy_file().as_bytes(), 0o644)?;
        let mut written = vec![self.program(), self.unit(), self.policy()];
        if self.swtpm_profile().is_file() {
            let local = self.swtpm_local();
            let others = without_block(&fs::read_to_string(&local).unwrap_or_default());
            let mut text = others.trim_end().to_owned();
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&swtpm_rules());
            write_file(&local, text.as_bytes(), 0o644)?;
            written.push(local);
        }
        Ok(written)
    }

    /// Removes the files [`Self::install`] wrote, and its TPM rules (anything else in
    /// that file stays), returning those that were there.
    pub fn uninstall(&self) -> io::Result<Vec<PathBuf>> {
        let mut removed = Vec::new();
        for path in [self.unit(), self.policy(), self.program()] {
            match fs::remove_file(&path) {
                Ok(()) => removed.push(path),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        let local = self.swtpm_local();
        match fs::read_to_string(&local) {
            Ok(text) if text.contains(&block_start()) => {
                write_file(&local, without_block(&text).as_bytes(), 0o644)?;
                removed.push(local);
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(removed)
    }
}

/// swtpm's AppArmor profile, and its local additions.
pub const SWTPM_PROFILE: &str = "/etc/apparmor.d/usr.bin.swtpm";
const SWTPM_LOCAL: &str = "/etc/apparmor.d/local/usr.bin.swtpm";

fn block_start() -> String {
    format!("# BEGIN {NETWORK_HELPER}: TPMs of {DISPLAY_NAME}'s VMs")
}

fn block_end() -> String {
    format!("# END {NETWORK_HELPER}")
}

/// The rules swtpm needs for VMs' TPMs: its socket, `swtpm.sock` in the VM's runtime
/// folder (the user's runtime folder, or the temporary folder named for the user
/// without one), and the TPM's state in the VM's own folder (`tpm/`), wherever the user
/// keeps VMs. Only files the user running swtpm owns.
pub fn swtpm_rules() -> String {
    format!(
        "{start}\n\
         # Written by {NETWORK_HELPER} install for {DIR_NAME}, removed by its uninstall.\n\
         owner /**/swtpm.sock rwk,\n\
         owner /**/tpm/ r,\n\
         owner /**/tpm/** rwk,\n\
         {end}\n",
        start = block_start(),
        end = block_end(),
    )
}

/// `text` without the rules' block, if it has one.
fn without_block(text: &str) -> String {
    let (start, end) = (block_start(), block_end());
    let mut out = String::new();
    let mut inside = false;
    for line in text.lines() {
        if line == start {
            inside = true;
        } else if inside && line == end {
            inside = false;
        } else if !inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Writes `bytes` to `path` in one step (a new file renamed over it), with `mode`.
fn write_file(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("new");
    let _ = fs::remove_file(&temporary);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    // The umask may have taken bits away.
    fs::set_permissions(&temporary, fs::Permissions::from_mode(mode))?;
    fs::rename(&temporary, path)
}

/// The systemd service.
pub fn unit_file() -> String {
    let program = Layout::program_target();
    let program = program.display();
    format!(
        "[Unit]\n\
         Description={DISPLAY_NAME} network helper (bridges, taps and shared NAT)\n\
         Documentation={REPOSITORY}\n\
         \n\
         [Service]\n\
         ExecStart={program} serve\n\
         RuntimeDirectory={NETWORK_HELPER}\n\
         RuntimeDirectoryMode=0755\n\
         StateDirectory={NETWORK_HELPER}\n\
         StateDirectoryMode=0700\n\
         # Networks; giving a VM's SR-IOV function's device to its user, with the\n\
         # locked memory VFIO needs.\n\
         CapabilityBoundingSet=CAP_NET_ADMIN CAP_CHOWN CAP_SYS_RESOURCE\n\
         NoNewPrivileges=yes\n\
         ProtectSystem=strict\n\
         ProtectHome=yes\n\
         PrivateTmp=yes\n\
         ProtectControlGroups=yes\n\
         ProtectKernelTunables=yes\n\
         # Kernel settings stay read-only except IP forwarding (shared NAT), the huge page\n\
         # pools (isolated VMs' memory), resctrl (their cache and bandwidth shares) and\n\
         # PCI devices (SR-IOV functions: turned on, bound to vfio-pci).\n\
         ReadWritePaths=/proc/sys/net/ipv4/ip_forward /sys/kernel/mm/hugepages /sys/devices /sys/bus/pci -/sys/fs/resctrl\n\
         ProtectClock=yes\n\
         ProtectHostname=yes\n\
         RestrictAddressFamilies=AF_UNIX AF_NETLINK\n\
         RestrictNamespaces=yes\n\
         RestrictRealtime=yes\n\
         RestrictSUIDSGID=yes\n\
         LockPersonality=yes\n\
         MemoryDenyWriteExecute=yes\n\
         SystemCallArchitectures=native\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

/// The polkit actions. Attaching VMs needs no password for any local user: the host
/// agent runs as a user service, outside a login session, and a tap only ever joins
/// one of vmcraft's own bridges. Changing the host's networks asks for an
/// administrator, at most once every few minutes. USB is the same: a device an
/// administrator allowed is given to VMs without a password.
pub fn policy_file() -> String {
    let mut actions = String::new();
    for action in Action::ALL {
        let (description, message, any, active) = match action {
            Action::Attach => (
                "Connect virtual machines to virtual networks",
                "Authentication is required to connect a virtual machine to a network",
                "yes",
                "yes",
            ),
            Action::Configure => (
                "Change virtual networks",
                "Authentication is required to change this computer's virtual networks",
                "auth_admin_keep",
                "auth_admin_keep",
            ),
            Action::UsbAttach => (
                "Give USB devices an administrator allowed to virtual machines",
                "Authentication is required to give a USB device to a virtual machine",
                "yes",
                "yes",
            ),
            Action::UsbConfigure => (
                "Choose which USB devices virtual machines may be given",
                "Authentication is required to let virtual machines use a USB device",
                "auth_admin_keep",
                "auth_admin_keep",
            ),
            Action::IsolationReserve => (
                "Reserve huge pages, cache shares, cores and network adapters' virtual functions for isolated virtual machines, within what an administrator allowed",
                "Authentication is required to reserve memory, cache, cores or a network adapter for a virtual machine",
                "yes",
                "yes",
            ),
            Action::IsolationConfigure => (
                "Choose how much memory, cache and cores isolated virtual machines may reserve",
                "Authentication is required to let virtual machines reserve memory, cache or cores",
                "auth_admin_keep",
                "auth_admin_keep",
            ),
        };
        actions.push_str(&format!(
            "  <action id=\"{id}\">\n    <description>{description}</description>\n    <message>{message}</message>\n    <defaults>\n      <allow_any>{any}</allow_any>\n      <allow_inactive>{any}</allow_inactive>\n      <allow_active>{active}</allow_active>\n    </defaults>\n  </action>\n",
            id = action.id()
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE policyconfig PUBLIC \"-//freedesktop//DTD PolicyKit Policy Configuration 1.0//EN\"\n \
         \"http://www.freedesktop.org/standards/PolicyKit/1/policyconfig.dtd\">\n\
         <policyconfig>\n  <vendor>{DISPLAY_NAME}</vendor>\n  <vendor_url>{REPOSITORY}</vendor_url>\n{actions}</policyconfig>\n"
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn files_go_under_the_root_and_come_out_again() {
        let dir = tempfile::TempDir::new().unwrap();
        let program = dir.path().join("netd-build");
        fs::write(&program, b"#!fake").unwrap();
        let layout = Layout::new(dir.path().join("root"));
        let written = layout.install(&program).unwrap();
        assert_eq!(written.len(), 3);
        assert!(
            written
                .iter()
                .all(|p| p.starts_with(dir.path().join("root")))
        );
        assert_eq!(fs::read(layout.program()).unwrap(), b"#!fake");
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&layout.program()), 0o755);
        assert_eq!(mode(&layout.unit()), 0o644);
        assert!(
            layout
                .unit()
                .ends_with("etc/systemd/system/vmcraft-netd.service")
        );
        // Installing again replaces the files.
        layout.install(&program).unwrap();
        assert_eq!(layout.uninstall().unwrap().len(), 3);
        assert!(layout.uninstall().unwrap().is_empty());
    }

    #[test]
    fn the_tpm_rules_join_swtpm_s_profile_and_leave_with_the_helper() {
        let dir = tempfile::TempDir::new().unwrap();
        let program = dir.path().join("netd-build");
        fs::write(&program, b"#!fake").unwrap();
        let layout = Layout::new(dir.path().join("root"));
        // No AppArmor profile for swtpm: nothing to add.
        assert_eq!(layout.install(&program).unwrap().len(), 3);
        assert!(!layout.swtpm_local().exists());
        assert!(!layout.swtpm_rules_missing());
        layout.uninstall().unwrap();

        fs::create_dir_all(layout.swtpm_local().parent().unwrap()).unwrap();
        fs::write(layout.swtpm_profile(), "profile swtpm {}\n").unwrap();
        let theirs = "# Site-specific additions\n/srv/tpm/** rwk,\n";
        fs::write(layout.swtpm_local(), theirs).unwrap();
        assert!(layout.swtpm_rules_missing());
        let written = layout.install(&program).unwrap();
        assert!(written.contains(&layout.swtpm_local()));
        assert!(!layout.swtpm_rules_missing());
        let text = fs::read_to_string(layout.swtpm_local()).unwrap();
        assert!(text.starts_with(theirs), "{text}");
        assert!(
            text.contains("owner /**/swtpm.sock rwk,\nowner /**/tpm/ r,\n"),
            "{text}"
        );
        // Installing again keeps one block.
        layout.install(&program).unwrap();
        let again = fs::read_to_string(layout.swtpm_local()).unwrap();
        assert_eq!(again, text);
        // Uninstalling takes only the block away; the file stays, as the profile
        // includes it.
        assert!(layout.uninstall().unwrap().contains(&layout.swtpm_local()));
        assert_eq!(fs::read_to_string(layout.swtpm_local()).unwrap(), theirs);
    }

    #[test]
    fn the_service_is_confined() {
        let unit = unit_file();
        assert!(unit.contains("ExecStart=/opt/vmcraft/bin/vmcraft-netd serve\n"));
        assert!(unit.contains("CapabilityBoundingSet=CAP_NET_ADMIN CAP_CHOWN CAP_SYS_RESOURCE\n"));
        assert!(unit.contains("ProtectSystem=strict\n"));
        // /sys is read-only under ProtectKernelTunables, but for what the helper writes.
        assert!(unit.contains("ProtectKernelTunables=yes\n"));
        let writable = unit
            .lines()
            .find_map(|line| line.strip_prefix("ReadWritePaths="))
            .unwrap();
        for path in [
            "/proc/sys/net/ipv4/ip_forward",
            "/sys/kernel/mm/hugepages",
            "/sys/devices",
            "/sys/bus/pci",
            "-/sys/fs/resctrl",
        ] {
            assert!(writable.split(' ').any(|p| p == path), "{path}: {writable}");
        }
        assert!(unit.contains("RuntimeDirectory=vmcraft-netd\n"));
        assert!(unit.contains("StateDirectory=vmcraft-netd\n"));
    }

    #[test]
    fn the_policy_names_every_action() {
        let policy = policy_file();
        for action in Action::ALL {
            assert!(policy.contains(&format!("<action id=\"{}\">", action.id())));
        }
        assert!(policy.contains("<allow_any>yes</allow_any>"));
        assert!(policy.contains("<allow_any>auth_admin_keep</allow_any>"));
        assert!(policy.contains("<allow_active>auth_admin_keep</allow_active>"));
        assert_eq!(policy.matches("<action ").count(), Action::ALL.len());
        // Giving a VM an allowed USB device needs no password; allowing one does.
        let usb = policy
            .split("<action ")
            .find(|a| a.contains(".usb.configure"))
            .unwrap();
        assert!(usb.contains("<allow_active>auth_admin_keep</allow_active>"));
    }
}
