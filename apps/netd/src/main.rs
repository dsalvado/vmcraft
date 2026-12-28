//! vmcraft's network helper, `vmcraft-netd`: the one part of vmcraft that runs as root.
//!
//! - `serve`: what its systemd service runs. Listens on `/run/vmcraft-netd/netd.sock`
//!   for anyone, and asks polkit about every change, for the process on the other end.
//! - `install`: copies itself to `/opt/vmcraft/bin` and writes its service and polkit
//!   policy, then starts the service. The setup runs it through `pkexec`.
//! - `uninstall`: stops the service and removes those files.
//! - `stage-package --root DIR`: writes the service and policy a deb or rpm package
//!   carries into its staging folder. On a computer where a package installed the
//!   helper, `install` only adds the TPM rules and starts the service, and `uninstall`
//!   only stops it and takes the rules away (the package's scripts run them).

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    app::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("The network helper runs on Linux only.");
    ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
mod app {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use netd::install::{Layout, socket_path, state_path};
    use netd::system::SystemRunner;
    use netd::{Action, Authority, Peer, Service};
    use vm_core::branding::NETWORK_HELPER;
    use zbus::zvariant::Value;

    const PROGRAM: &str = env!("CARGO_BIN_NAME");

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let result = match args.as_slice() {
            ["-V" | "--version"] => {
                println!("{PROGRAM} {}", env!("CARGO_PKG_VERSION"));
                Ok(())
            }
            [] | ["-h" | "--help"] => {
                println!(
                    "{PROGRAM}: vmcraft's network helper, the one part of vmcraft that runs as root.\n\n\
                     Usage:\n  \
                     {PROGRAM} serve                       (run by its systemd service)\n  \
                     {PROGRAM} install [--root DIR] [--no-start] [--shared-nat BRIDGE ADDRESS]\n  \
                     {PROGRAM} uninstall [--root DIR] [--no-stop]\n  \
                     {PROGRAM} stage-package --root DIR   (for building packages)\n\n\
                     It makes and removes only vmcraft's own bridges, taps and nftables table,\n\
                     and asks polkit about every change."
                );
                Ok(())
            }
            ["serve"] => serve(),
            ["install", "--shared-nat", bridge, address] => {
                install(Path::new("/"), false).map(|()| share(bridge, address))
            }
            ["install", rest @ ..] => {
                options(rest, "--no-start").and_then(|(root, skip)| install(&root, skip))
            }
            ["uninstall", rest @ ..] => {
                options(rest, "--no-stop").and_then(|(root, skip)| uninstall(&root, skip))
            }
            ["stage-package", "--root", root] => stage_package(Path::new(root)),
            _ => Err(format!("unexpected arguments; see {PROGRAM} --help")),
        };
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(problem) => {
                eprintln!("{PROGRAM}: {problem}");
                ExitCode::FAILURE
            }
        }
    }

    /// `--root DIR` and a skip flag, in any order.
    fn options(args: &[&str], skip_flag: &str) -> Result<(PathBuf, bool), String> {
        let mut root = PathBuf::from("/");
        let mut skip = false;
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match *arg {
                "--root" => {
                    root = PathBuf::from(args.next().ok_or("--root needs a folder")?);
                    if !root.is_absolute() {
                        return Err("--root needs an absolute path".into());
                    }
                }
                flag if flag == skip_flag => skip = true,
                other => return Err(format!("unexpected argument {other:?}")),
            }
        }
        Ok((root, skip))
    }

    fn is_root() -> bool {
        nix::unistd::geteuid().is_root()
    }

    fn serve() -> Result<(), String> {
        if !is_root() {
            return Err("serve runs as root, from its systemd service".into());
        }
        let socket = socket_path();
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        match std::fs::remove_file(&socket) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", socket.display())),
        }
        let listener =
            UnixListener::bind(&socket).map_err(|e| format!("{}: {e}", socket.display()))?;
        // Anyone may ask; polkit decides who is allowed.
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o666))
            .map_err(|e| format!("{}: {e}", socket.display()))?;
        let polkit = Polkit::connect()?;
        let service =
            Service::new(Box::new(SystemRunner), Box::new(polkit), "/sys").with_state(state_path());
        for problem in service.restore() {
            eprintln!("{PROGRAM}: couldn't make a saved bridge again: {problem}");
        }
        let service = Arc::new(service);

        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
            .map_err(|e| format!("can't watch for SIGTERM: {e}"))?;
        eprintln!("{PROGRAM}: listening on {}", socket.display());
        netd::server::serve(&listener, &service, Path::new("/proc"), &stop);
        let _ = std::fs::remove_file(&socket);
        Ok(())
    }

    /// Loads swtpm's AppArmor profile again, with the TPM rules added or taken away.
    /// Where AppArmor or the profile isn't there, there is nothing to load. A failure
    /// is reported but doesn't stop the setup: only VMs with a TPM need it.
    fn reload_swtpm_profile() {
        let profile = Path::new(netd::install::SWTPM_PROFILE);
        let Some(parser) = ["/usr/sbin/apparmor_parser", "/sbin/apparmor_parser"]
            .into_iter()
            .map(Path::new)
            .find(|p| p.is_file())
        else {
            return;
        };
        if !profile.is_file() {
            return;
        }
        match Command::new(parser).arg("-r").arg(profile).output() {
            Ok(output) if output.status.success() => {
                println!("reloaded {}", profile.display());
            }
            Ok(output) => eprintln!(
                "warning: {} wasn't reloaded, so VMs with a TPM may not start until the next restart: {}",
                profile.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            Err(e) => eprintln!(
                "warning: can't run {}: {e}; VMs with a TPM may not start until the next restart",
                parser.display()
            ),
        }
    }

    fn systemctl(args: &[&str]) -> Result<(), String> {
        let program = ["/usr/bin/systemctl", "/bin/systemctl"]
            .into_iter()
            .map(Path::new)
            .find(|p| p.is_file())
            .ok_or("systemd's systemctl was not found")?;
        let output = Command::new(program)
            .args(args)
            .output()
            .map_err(|e| format!("can't run systemctl: {e}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "systemctl {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    fn install(root: &Path, no_start: bool) -> Result<(), String> {
        let real = root == Path::new("/");
        if real && !is_root() {
            return Err("install needs root; the setup runs it through pkexec".into());
        }
        let program = std::env::current_exe().map_err(|e| format!("can't find myself: {e}"))?;
        let written = Layout::new(root)
            .install(&program)
            .map_err(|e| format!("can't install: {e}"))?;
        for path in &written {
            println!("installed {}", path.display());
        }
        if real {
            reload_swtpm_profile();
        }
        if real && !no_start {
            let unit = format!("{NETWORK_HELPER}.service");
            systemctl(&["daemon-reload"])?;
            systemctl(&["enable", &unit])?;
            // Restart, so a reinstall runs the new program.
            systemctl(&["restart", &unit])?;
            println!("started {unit}");
        }
        Ok(())
    }

    /// Makes the shared NAT network's bridge through the helper just started, as root, so
    /// the setup's one password covers it. VMs run without it, so a failure is reported
    /// and doesn't stop the setup. The helper checks the name and address.
    fn share(bridge: &str, address: &str) {
        match netd::install::share(&socket_path(), bridge, address) {
            Ok(()) => println!("shared {bridge} ({address})"),
            Err(e) => eprintln!("warning: the shared network wasn't made: {e}"),
        }
    }

    /// Writes the packaged service and policy under `root`, a package's staging folder.
    fn stage_package(root: &Path) -> Result<(), String> {
        if !root.is_absolute() || root == Path::new("/") {
            return Err("stage-package needs an absolute staging folder other than /".into());
        }
        let written = Layout::new(root)
            .stage_package()
            .map_err(|e| format!("can't stage the package's files: {e}"))?;
        for path in &written {
            println!("staged {}", path.display());
        }
        Ok(())
    }

    fn uninstall(root: &Path, no_stop: bool) -> Result<(), String> {
        let real = root == Path::new("/");
        if real && !is_root() {
            return Err("uninstall needs root".into());
        }
        let unit = format!("{NETWORK_HELPER}.service");
        if real && !no_stop {
            // It may not be installed at all; removing the files still goes ahead.
            let _ = systemctl(&["disable", "--now", &unit]);
        }
        let removed = Layout::new(root)
            .uninstall()
            .map_err(|e| format!("can't uninstall: {e}"))?;
        for path in &removed {
            println!("removed {}", path.display());
        }
        if real {
            reload_swtpm_profile();
        }
        if real && !no_stop {
            let _ = systemctl(&["daemon-reload"]);
        }
        Ok(())
    }

    /// polkit, over the system bus, on a connection of its own for each question.
    ///
    /// zbus before 6.9 stops reading a connection at a message whose header has a field
    /// it doesn't know (RUSTSEC-2026-0724), and on the system bus any local user can send
    /// one. A connection kept open would then fail every later check, so the helper would
    /// refuse every request until it restarted; a connection per check lasts one question.
    /// Checks are rare (connecting a VM, changing a network), so the cost doesn't show.
    pub(crate) struct Polkit;

    impl Polkit {
        /// Checks once that the system bus is there, so the helper fails at its start
        /// rather than at its first request.
        pub(crate) fn connect() -> Result<Self, String> {
            Self::bus().map(|_| Self)
        }

        fn bus() -> Result<zbus::blocking::Connection, String> {
            zbus::blocking::Connection::system()
                .map_err(|e| format!("can't reach the system bus for polkit: {e}"))
        }
    }

    /// polkit may ask the user for a password.
    const ALLOW_USER_INTERACTION: u32 = 1;

    impl Authority for Polkit {
        fn allows(&self, peer: &Peer, action: Action) -> Result<bool, String> {
            let uid = i32::try_from(peer.uid).map_err(|_| "uid out of range".to_owned())?;
            let subject: HashMap<&str, Value<'_>> = HashMap::from([
                ("pid", Value::U32(peer.pid)),
                ("start-time", Value::U64(peer.start_time)),
                ("uid", Value::I32(uid)),
            ]);
            let details: HashMap<&str, &str> = HashMap::new();
            let reply = Self::bus()?
                .call_method(
                    Some("org.freedesktop.PolicyKit1"),
                    "/org/freedesktop/PolicyKit1/Authority",
                    Some("org.freedesktop.PolicyKit1.Authority"),
                    "CheckAuthorization",
                    &(
                        ("unix-process", subject),
                        action.id(),
                        details,
                        ALLOW_USER_INTERACTION,
                        "",
                    ),
                )
                .map_err(|e| e.to_string())?;
            let (authorized, _challenge, _details): (bool, bool, HashMap<String, String>) =
                reply.body().deserialize().map_err(|e| e.to_string())?;
            Ok(authorized)
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use netd::{Action, Authority, Peer};

    /// polkit is asked about this test process. The actions aren't installed on a
    /// development machine, so polkit answers that it doesn't know them: proof that it
    /// read the request, subject included, rather than rejecting its shape.
    #[test]
    #[ignore = "needs the system bus and polkit"]
    fn polkit_reads_our_question() {
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        let peer: Peer = netd::server::peer_of(&a, std::path::Path::new("/proc")).unwrap();
        let polkit = super::app::Polkit::connect().unwrap();
        match polkit.allows(&peer, Action::Attach) {
            Err(e) => {
                eprintln!("polkit: {e}");
                assert!(e.contains("not registered"), "{e}");
            }
            Ok(answer) => {
                // On a machine with the policy installed, polkit answers yes or no.
                let _ = answer;
            }
        }
    }
}
