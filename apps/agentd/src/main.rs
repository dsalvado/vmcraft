//! The host agent: owns the user's running VMs and serves the JSON control channel on
//! `$XDG_RUNTIME_DIR/vmcraft/agent.sock` and the REST API on `api.sock` beside it. One runs per user; SIGTERM or Ctrl+C asks
//! every guest to shut down, then powers off any still running.

use std::process::ExitCode;

#[cfg(unix)]
fn main() -> ExitCode {
    app::main()
}

#[cfg(not(unix))]
fn main() -> ExitCode {
    eprintln!("This version runs on Linux only; Windows and macOS hosts come in v1.1 and v1.2.");
    ExitCode::FAILURE
}

#[cfg(unix)]
mod app {
    use std::fs::{File, OpenOptions, TryLockError};
    use std::io::ErrorKind;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::UnixListener;
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use agent::Server;
    use engine::Engine;
    use engine::host::{Host, ensure_private_dir};

    const PROGRAM: &str = env!("CARGO_BIN_NAME");

    /// How long guests get to shut down when the agent stops. systemd's default stop
    /// timeout is 90 s, so this leaves time to power the rest off.
    const SHUTDOWN_GRACE: Duration = Duration::from_secs(60);

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match args
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            [] => {}
            ["-V" | "--version"] => {
                println!("{PROGRAM} {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            ["-h" | "--help"] => {
                println!(
                    "{PROGRAM}: runs your virtual machines in the background.\n\n\
                     Usage: {PROGRAM}\n\n\
                     Serves the control channel that vmcraft-cli and the desktop app use, on\n\
                     $XDG_RUNTIME_DIR/vmcraft/agent.sock, and a local REST API on api.sock\n\
                     beside it (try: curl --unix-socket .../api.sock http://localhost/v1).\n\n\
                     SIGTERM or Ctrl+C asks every guest to shut down, and powers off any\n\
                     still running after {} s.",
                    SHUTDOWN_GRACE.as_secs()
                );
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("{PROGRAM}: unexpected arguments; see {PROGRAM} --help");
                return ExitCode::from(2);
            }
        }
        match run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(problem) => {
                eprintln!("{PROGRAM}: {problem}");
                ExitCode::FAILURE
            }
        }
    }

    fn run() -> Result<(), String> {
        let host = Host::detect();
        let root = host.runtime_root.clone();
        ensure_private_dir(&root).map_err(|e| e.to_string())?;
        // Held until exit, so a second agent can't take over the socket.
        let _lock = take_lock(&root)?;

        let socket = agent::socket_path(&root);
        let listener = bind(&socket)?;
        let api_socket = agent::api_socket_path(&root);
        let api_listener = bind(&api_socket)?;

        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
            .map_err(|e| format!("can't watch for SIGTERM: {e}"))?;

        if host.qemu_x86_64.is_none() {
            eprintln!("{PROGRAM}: QEMU is not installed; VMs can't start until it is");
        }
        eprintln!("{PROGRAM}: listening on {}", socket.display());
        eprintln!("{PROGRAM}: REST API on {}", api_socket.display());
        let server = Server::new(Engine::new(host));
        let api = {
            let (server, stop) = (Arc::clone(&server), Arc::clone(&stop));
            std::thread::Builder::new()
                .name("agent-api".into())
                .spawn(move || server.serve_api(&api_listener, &stop))
                .map_err(|e| format!("can't start the REST API: {e}"))?
        };
        server.serve(&listener, &stop);
        let _ = api.join();

        let running = server.engine().running_count();
        if running > 0 {
            eprintln!("{PROGRAM}: stopping; asking {running} VM(s) to shut down");
        }
        server.engine().shut_down_all(SHUTDOWN_GRACE);
        let _ = std::fs::remove_file(&socket);
        let _ = std::fs::remove_file(&api_socket);
        eprintln!("{PROGRAM}: stopped");
        Ok(())
    }

    /// Listens on `socket`, replacing a stale one, open to this user only.
    fn bind(socket: &std::path::Path) -> Result<UnixListener, String> {
        match std::fs::remove_file(socket) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", socket.display())),
        }
        let listener =
            UnixListener::bind(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("{}: {e}", socket.display()))?;
        Ok(listener)
    }

    fn take_lock(root: &std::path::Path) -> Result<File, String> {
        let path = agent::lock_path(root);
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        match lock.try_lock() {
            Ok(()) => Ok(lock),
            Err(TryLockError::WouldBlock) => Err("another host agent is already running".into()),
            Err(TryLockError::Error(e)) => Err(format!("{}: {e}", path.display())),
        }
    }
}
