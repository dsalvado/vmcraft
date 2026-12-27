//! The command-line front end. It has no actions of its own: it parses the command
//! line, runs the engine command (in the host agent when one is running, otherwise in
//! this process), and prints the result.
//!
//! Exit codes: 0 done, 1 the command failed, 2 the command line is wrong, 3 the command
//! can't run now (disabled, or not implemented yet).

#[cfg(unix)]
mod args;
#[cfg(unix)]
mod help;
#[cfg(unix)]
mod render;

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
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use engine::Engine;
    use engine::commands::{CommandError, Implementation, Registry};
    use engine::host::{self, Host};
    use serde_json::{Map, Value};

    use crate::args::{self, Invocation};
    use crate::help::{self, PROGRAM};
    use crate::render;

    const FAILED: u8 = 1;
    const USAGE: u8 = 2;
    const UNAVAILABLE: u8 = 3;

    /// How often a foreground VM is checked.
    const POLL: Duration = Duration::from_millis(200);
    /// How long a guest gets to shut down after Ctrl+C before it is powered off.
    const SHUTDOWN_GRACE: Duration = Duration::from_secs(120);
    /// How often `vm power-on-connect` asks whether the guest answers, and for how long.
    const CONNECT_EVERY: Duration = Duration::from_secs(2);
    const CONNECT_WAIT: Duration = Duration::from_secs(300);

    pub fn main() -> ExitCode {
        let mut words = Vec::new();
        for arg in std::env::args_os().skip(1) {
            match arg.into_string() {
                Ok(word) => words.push(word),
                Err(_) => return usage_error("arguments must be valid UTF-8"),
            }
        }
        let cwd = match std::env::current_dir() {
            Ok(cwd) => cwd,
            Err(e) => return usage_error(&format!("can't read the current folder: {e}")),
        };
        let registry = Registry::default();
        let line = match args::parse(&registry, &words, &cwd) {
            Ok(line) => line,
            Err(problem) => return usage_error(&problem),
        };
        match line.invocation {
            Invocation::Help(None) => print!("{}", help::overview(&registry)),
            Invocation::Help(Some(id)) => {
                if let Some(command) = registry.get(id) {
                    print!("{}", help::command(command));
                }
            }
            Invocation::Version => println!("{PROGRAM} {}", env!("CARGO_PKG_VERSION")),
            Invocation::Commands if line.json => print_json(&registry.describe()),
            Invocation::Commands => list(&registry),
            Invocation::Run { id, arguments } => {
                // Only runs log: help and listings leave no file behind.
                let _log = logging::start(
                    logging::Program {
                        name: env!("CARGO_BIN_NAME"),
                        version: env!("CARGO_PKG_VERSION"),
                        stderr: false,
                    },
                    logging::folder().as_deref(),
                );
                return run(&registry, id, &arguments, line.json);
            }
        }
        ExitCode::SUCCESS
    }

    fn usage_error(problem: &str) -> ExitCode {
        eprintln!("{PROGRAM}: {problem}\nRun `{PROGRAM} help` for usage.");
        ExitCode::from(USAGE)
    }

    fn print_json(value: &Value) {
        println!(
            "{}",
            serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        );
    }

    fn print_result(value: &Value, json: bool) {
        if json {
            print_json(value);
        } else {
            print!("{}", render::human(value));
        }
    }

    fn list(registry: &Registry) {
        let width = registry
            .commands()
            .iter()
            .map(|c| c.id.len())
            .max()
            .unwrap_or(0);
        for command in registry.commands() {
            let planned = match command.implementation {
                Implementation::Planned(m) => format!(" (planned for {m})"),
                Implementation::Ready(_) => String::new(),
            };
            println!("{:width$}  {}{planned}", command.id, command.label);
        }
    }

    fn exit_code(error: &CommandError) -> ExitCode {
        ExitCode::from(match error {
            CommandError::Unknown(_) | CommandError::BadArguments(_) => USAGE,
            CommandError::Disabled(_) | CommandError::NotImplemented { .. } => UNAVAILABLE,
            CommandError::Failed(_) => FAILED,
        })
    }

    /// Runs the command in the host agent when one is running, so VMs outlive this
    /// process; otherwise runs it here.
    fn run(registry: &Registry, id: &str, arguments: &Map<String, Value>, json: bool) -> ExitCode {
        let socket = agent::socket_path(&host::default_runtime_root());
        let mut client = match agent::Client::connect(&socket) {
            Ok(client) => client,
            Err(e) if e.is_absent() => return run_here(registry, id, arguments, json),
            Err(e) => {
                eprintln!("{PROGRAM}: {e}");
                return ExitCode::from(FAILED);
            }
        };
        match client.run(id, arguments) {
            Ok(value) => {
                print_result(&value, json);
                if id == "vm.power-on-connect" {
                    let signals = watch_signals();
                    return wait_for_connect(
                        &mut || client.run("vm.connect", arguments),
                        &signals,
                        json,
                    );
                }
                if id == "vm.power-on" {
                    eprintln!("The VM runs in the background; `{PROGRAM} vm shut-down` stops it.");
                }
                if let Some(job) = value.get("job").and_then(Value::as_u64) {
                    eprintln!(
                        "Job {job} runs in the host agent; `{PROGRAM} job list` follows it and `{PROGRAM} job cancel --id {job}` stops it."
                    );
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("{PROGRAM}: {error}");
                explain(&error);
                exit_code(&error)
            }
        }
    }

    /// The plain words for a known error, under the error itself (M9.4).
    fn explain(error: &CommandError) {
        if let Some(problem) = vm_core::problems::explain(&error.to_string()) {
            eprintln!(
                "\n{}\n{}\nWhat to do: {}\nHelp: {}",
                problem.what,
                problem.why,
                problem.todo,
                problem.help()
            );
        }
    }

    fn run_here(
        registry: &Registry,
        id: &str,
        arguments: &Map<String, Value>,
        json: bool,
    ) -> ExitCode {
        let mut engine = Engine::new(Host::detect());
        // Without the host agent, a VM lives as long as this process, so `vm power-on`
        // stays in the foreground. Signals are watched from before the start, so an
        // early Ctrl+C is not lost.
        let connect = id == "vm.power-on-connect";
        let signals = (id == "vm.power-on" || connect).then(watch_signals);
        match registry.run(&mut engine, id, arguments) {
            Ok(value) => {
                print_result(&value, json);
                if let Some(job) = value.get("job").and_then(Value::as_u64) {
                    // A job lives as long as this process: wait for it.
                    return wait_for_job(&mut engine, job, json);
                }
                if let (true, Some(signals)) = (connect, &signals) {
                    let code = wait_for_connect(
                        &mut || registry.run(&mut engine, "vm.connect", arguments),
                        signals,
                        json,
                    );
                    if code != ExitCode::SUCCESS {
                        eprintln!("{PROGRAM}: the VM still runs, in the foreground");
                    }
                }
                match signals {
                    Some(signals) => foreground(registry, &mut engine, arguments, &signals),
                    None => ExitCode::SUCCESS,
                }
            }
            Err(error) => {
                eprintln!("{PROGRAM}: {error}");
                explain(&error);
                exit_code(&error)
            }
        }
    }

    /// Power On and Connect: asks `vm.connect` until the guest answers, saying what it
    /// waits for, then prints how to connect. Ctrl+C stops waiting; the VM runs on.
    fn wait_for_connect(
        ask: &mut dyn FnMut() -> Result<Value, CommandError>,
        signals: &AtomicUsize,
        json: bool,
    ) -> ExitCode {
        let started = Instant::now();
        let mut said = String::new();
        loop {
            match ask() {
                Ok(answer) if answer.get("ready").and_then(Value::as_bool) == Some(true) => {
                    print_result(&answer, json);
                    return ExitCode::SUCCESS;
                }
                Ok(answer) => {
                    let hint = answer
                        .get("hint")
                        .and_then(Value::as_str)
                        .unwrap_or("Waiting for the guest to answer.")
                        .to_owned();
                    if started.elapsed() >= CONNECT_WAIT {
                        eprintln!(
                            "{PROGRAM}: the guest didn't answer in {} minutes: {hint}
`{PROGRAM} vm connect` tries again.",
                            CONNECT_WAIT.as_secs() / 60
                        );
                        return ExitCode::from(FAILED);
                    }
                    if hint != said {
                        eprintln!("{hint}");
                        said = hint;
                    }
                }
                Err(error) => {
                    eprintln!("{PROGRAM}: {error}");
                    explain(&error);
                    return exit_code(&error);
                }
            }
            let next = Instant::now() + CONNECT_EVERY;
            while Instant::now() < next {
                if signals.load(Ordering::SeqCst) > 0 {
                    eprintln!("{PROGRAM}: stopped waiting; `{PROGRAM} vm connect` connects later");
                    return ExitCode::from(FAILED);
                }
                std::thread::sleep(POLL);
            }
        }
    }

    /// Waits for job `id`, run in this process, showing its phase; Ctrl+C cancels it.
    fn wait_for_job(engine: &mut Engine, id: u64, json: bool) -> ExitCode {
        use engine::jobs::State;
        let Some(job) = engine.jobs().get(id) else {
            return ExitCode::SUCCESS;
        };
        let signals = watch_signals();
        let mut said = String::new();
        loop {
            if signals.load(Ordering::SeqCst) > 0 {
                job.cancel();
            }
            engine.settle_jobs();
            match job.state() {
                State::Running { phase, done, total } => {
                    let line = match total.filter(|&t| t > 0) {
                        Some(total) => format!("{phase}: {}%", done.saturating_mul(100) / total),
                        None => phase,
                    };
                    if line != said {
                        eprintln!("{line}");
                        said = line;
                    }
                }
                State::Finishing => {}
                State::Done(result) => {
                    print_result(&result, json);
                    return ExitCode::SUCCESS;
                }
                State::Failed(why) => {
                    eprintln!("{PROGRAM}: {why}");
                    explain(&CommandError::Failed(why));
                    return ExitCode::from(FAILED);
                }
                State::Cancelled => {
                    eprintln!("{PROGRAM}: cancelled");
                    return ExitCode::from(FAILED);
                }
            }
            std::thread::sleep(POLL);
        }
    }

    /// Counts Ctrl+C, SIGTERM and SIGHUP.
    fn watch_signals() -> Arc<AtomicUsize> {
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        if let Err(e) = ctrlc::set_handler(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }) {
            eprintln!(
                "{PROGRAM}: can't watch for Ctrl+C ({e}); the VM stops when the guest shuts down"
            );
        }
        count
    }

    /// Waits for the guest to stop. The first signal asks it to shut down; a second
    /// one, or the guest still running after [`SHUTDOWN_GRACE`], powers it off.
    fn foreground(
        registry: &Registry,
        engine: &mut Engine,
        arguments: &Map<String, Value>,
        signals: &AtomicUsize,
    ) -> ExitCode {
        eprintln!(
            "The VM is running in the foreground, because the host agent (vmcraft-agent) is \
             not running.\nPress Ctrl+C to shut it down; press it again to power it off."
        );
        let mut handled = 0;
        let mut shutdown_asked: Option<Instant> = None;
        loop {
            std::thread::sleep(POLL);
            engine.reap_exited();
            if engine.running_count() == 0 {
                eprintln!("The VM has stopped.");
                return ExitCode::SUCCESS;
            }
            let seen = signals.load(Ordering::SeqCst);
            let overdue = shutdown_asked.is_some_and(|t| t.elapsed() >= SHUTDOWN_GRACE);
            if seen == handled && !overdue {
                continue;
            }
            handled = seen;
            if shutdown_asked.is_none() {
                match registry.run(engine, "vm.shut-down", arguments) {
                    Ok(_) => {
                        eprintln!(
                            "Asked the guest to shut down. It is powered off if still running in {} s; press Ctrl+C again to power it off now.",
                            SHUTDOWN_GRACE.as_secs()
                        );
                        shutdown_asked = Some(Instant::now());
                        continue;
                    }
                    Err(e) => eprintln!("{PROGRAM}: couldn't ask the guest to shut down ({e})"),
                }
            }
            return power_off(registry, engine, arguments);
        }
    }

    fn power_off(
        registry: &Registry,
        engine: &mut Engine,
        arguments: &Map<String, Value>,
    ) -> ExitCode {
        eprintln!("Powering the VM off.");
        match registry.run(engine, "vm.power-off", arguments) {
            Ok(_) => ExitCode::SUCCESS,
            // It stopped by itself in the meantime.
            Err(CommandError::Disabled(_)) if engine.running_count() == 0 => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{PROGRAM}: {error}");
                explain(&error);
                exit_code(&error)
            }
        }
    }
}
