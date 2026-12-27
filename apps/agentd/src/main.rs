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
            ["--install-service"] => return service(true),
            ["--remove-service"] => return service(false),
            ["--print-package-unit"] => {
                return match agent::service::package_unit(SHUTDOWN_GRACE) {
                    Ok(text) => {
                        print!("{text}");
                        ExitCode::SUCCESS
                    }
                    Err(problem) => {
                        eprintln!("{PROGRAM}: {problem}");
                        ExitCode::FAILURE
                    }
                };
            }
            ["-h" | "--help"] => {
                println!(
                    "{PROGRAM}: runs your virtual machines in the background.\n\n\
                     Usage: {PROGRAM}\n\n\
                     Serves the control channel that vmcraft-cli and the desktop app use, on\n\
                     $XDG_RUNTIME_DIR/vmcraft/agent.sock, and a local REST API on api.sock\n\
                     beside it (try: curl --unix-socket .../api.sock http://localhost/v1).\n\n\
                     VMs set to start with the host (vm.autostart) start when it does, in\n\
                     their order (host.autostart).\n\n\
                     SIGTERM or Ctrl+C asks every guest to shut down, and powers off any\n\
                     still running after {} s.\n\n\
                     Options:\n  \
                     --install-service  run the agent as a systemd user service from boot\n                     \
                     (enables lingering for your user), so VMs start with the\n                     \
                     computer and are shut down cleanly when it shuts down\n  \
                     --remove-service   stop and remove that service\n  \
                     --print-package-unit  print the user service a package installs\n  \
                     -V, --version      print the version",
                    SHUTDOWN_GRACE.as_secs()
                );
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("{PROGRAM}: unexpected arguments; see {PROGRAM} --help");
                return ExitCode::from(2);
            }
        }
        // Its records also go to standard error, so the journal has them.
        let _log = logging::start(
            logging::Program {
                name: PROGRAM,
                version: env!("CARGO_PKG_VERSION"),
                stderr: true,
            },
            logging::folder().as_deref(),
        );
        match run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(problem) => {
                log::error!("{problem}");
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
            log::warn!("QEMU is not installed; VMs can't start until it is");
        }
        log::info!("listening on {}", socket.display());
        log::info!("REST API on {}", api_socket.display());
        let server = Server::new(Engine::new(host));
        // VMs that start with the host start in the background, so the sockets serve
        // at once; the thread ends when they have started or the agent stops.
        let autostart = {
            let (server, stop) = (Arc::clone(&server), Arc::clone(&stop));
            std::thread::Builder::new()
                .name("agent-autostart".into())
                .spawn(move || {
                    agent::autostart::start_all(&server, &stop, &mut |line| {
                        log::info!("{line}");
                    });
                })
                .map_err(|e| format!("can't start VMs with the host: {e}"))?
        };
        // USB devices plugged in go to the running VMs whose rules connect them.
        let usb = {
            let (server, stop) = (Arc::clone(&server), Arc::clone(&stop));
            std::thread::Builder::new()
                .name("agent-usb".into())
                .spawn(move || {
                    agent::usb_watch::watch(&server, &stop, &mut |line| {
                        log::info!("{line}");
                    });
                })
                .map_err(|e| format!("can't watch USB devices: {e}"))?
        };
        let api = {
            let (server, stop) = (Arc::clone(&server), Arc::clone(&stop));
            std::thread::Builder::new()
                .name("agent-api".into())
                .spawn(move || server.serve_api(&api_listener, &stop))
                .map_err(|e| format!("can't start the REST API: {e}"))?
        };
        server.serve(&listener, &stop);
        let _ = api.join();
        // Before shutting down: nothing may start after the VMs are asked to stop.
        let _ = autostart.join();
        let _ = usb.join();

        let running = server.engine().running_count();
        if running > 0 {
            log::info!("stopping; asking {running} VM(s) to shut down");
        }
        server.engine().shut_down_all(SHUTDOWN_GRACE);
        let _ = std::fs::remove_file(&socket);
        let _ = std::fs::remove_file(&api_socket);
        log::info!("stopped");
        Ok(())
    }

    /// Installs (or removes) the systemd user service that runs this program from boot.
    fn service(install: bool) -> ExitCode {
        match if install {
            install_service()
        } else {
            remove_service()
        } {
            Ok(()) => ExitCode::SUCCESS,
            Err(problem) => {
                eprintln!("{PROGRAM}: {problem}");
                ExitCode::FAILURE
            }
        }
    }

    fn install_service() -> Result<(), String> {
        use agent::service;
        let config = service::config_home().ok_or("neither XDG_CONFIG_HOME nor HOME is set")?;
        let program =
            std::env::current_exe().map_err(|e| format!("can't find this program: {e}"))?;
        if program == service::packaged_program() && service::packaged_unit_path().is_file() {
            // The package's unit runs this program; a unit of the user's own (from an
            // AppImage, say) would hide it.
            if service::remove_unit(&config).map_err(|e| e.to_string())? {
                println!("removed your own unit, so the package's runs");
            }
            println!("using {}", service::packaged_unit_path().display());
        } else {
            // From an AppImage, the unit runs the image's file: the folder it's mounted
            // at changes each run. Its AppRun runs the agent for the agent's name.
            let (program, args) = match engine::host::appimage() {
                Some(image) => (image.file, vec![PROGRAM]),
                None => (program, Vec::new()),
            };
            let path = service::write_unit(&config, &program, &args, SHUTDOWN_GRACE)
                .map_err(|e| e.to_string())?;
            println!("wrote {}", path.display());
            if !args.is_empty() {
                println!(
                    "the service runs {}: if you move that file, run --install-service again",
                    program.display()
                );
            }
        }
        let unit = service::unit_name();
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--now", &unit])?;
        println!("enabled {unit}: the agent runs now and from each boot");
        println!(
            "if the agent was already running, it keeps its old settings (such as giving VMs \
             CPU weights) until it restarts: restart it when no VM runs with \
             systemctl --user restart {unit}"
        );
        // Without lingering, the user's services stop when they log out, and start only
        // when they log in.
        match run_program("loginctl", &["enable-linger"]) {
            Ok(()) => println!(
                "lingering is on: the agent runs from boot, without anyone logged in, and \
                 shuts the VMs down cleanly when the computer shuts down"
            ),
            Err(problem) => eprintln!(
                "{PROGRAM}: lingering couldn't be turned on ({problem}); the agent runs \
                 only while you are logged in, and stops (shutting the VMs down) when you log \
                 out. An administrator can run: loginctl enable-linger <user>"
            ),
        }
        Ok(())
    }

    fn remove_service() -> Result<(), String> {
        use agent::service;
        let config = service::config_home().ok_or("neither XDG_CONFIG_HOME nor HOME is set")?;
        let unit = service::unit_name();
        let enabled = config
            .join("systemd/user/default.target.wants")
            .join(&unit)
            .exists();
        if !service::unit_path(&config).exists() && !enabled {
            println!("{unit} is not installed");
            return Ok(());
        }
        // Stopping the service shuts the VMs it runs down first.
        systemctl(&["disable", "--now", &unit])?;
        service::remove_unit(&config).map_err(|e| e.to_string())?;
        systemctl(&["daemon-reload"])?;
        println!(
            "removed {unit}; lingering is left as it was (loginctl disable-linger turns it off)"
        );
        Ok(())
    }

    fn systemctl(args: &[&str]) -> Result<(), String> {
        let mut all = vec!["--user"];
        all.extend_from_slice(args);
        run_program("systemctl", &all)
    }

    /// Runs `program` with `args`, its output passed through; an error unless it succeeded.
    fn run_program(program: &str, args: &[&str]) -> Result<(), String> {
        let status = std::process::Command::new(program)
            .args(args)
            .status()
            .map_err(|e| format!("can't run {program}: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{program} {} failed ({status})", args.join(" ")))
        }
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
