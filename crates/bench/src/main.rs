//! vmcraft's speed checks (PERF.6).
//!
//! - `bench run --image <cloud image> --out <folder> [--repeat <n>] [--host-only]`: each
//!   of n throwaway VMs (5 by default), made and started as vmcraft makes them, runs
//!   the guest script (`guest.py`): CPU, disk
//!   (direct I/O), network to the host over the VM's own NAT (and a host-only network
//!   with `--host-only`), with QEMU's start time and its CPU use while the guest idles.
//!   The medians, with each measurement's range, go to `<folder>/run-<time>.json`,
//!   with what they were made with.
//! - `bench compare <before.json> <after.json> [--again <run.json>] [--threshold 3]`: a
//!   Markdown report of every measurement, marking drops (median worse by more than the
//!   threshold, ranges apart, above a floor for small values). With `--again`, a second
//!   run of the same check, only drops both runs show count. It always exits 0: a drop
//!   opens an issue (the nightly workflow), it never fails a build.
//! - `bench serve [<address:port>]`: the network checks' host end alone, for running
//!   `guest.py` by hand in a guest of other VM software on the same computer.
//! - `bench script`: prints `guest.py`.

mod compare;
mod run;
mod serve;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match go(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("bench: {why}");
            ExitCode::FAILURE
        }
    }
}

const USAGE: &str = "usage: bench run --image <cloud image> --out <folder> [--repeat <n>] [--host-only]\n       bench compare <before.json> <after.json> [--again <run.json>] [--threshold <percent>]\n       bench serve [<address:port>]\n       bench script";

fn go(args: &[String]) -> Result<(), String> {
    let (command, rest) = args.split_first().ok_or(USAGE)?;
    match command.as_str() {
        "run" => {
            let mut image = None;
            let mut out = None;
            let mut host_only = false;
            let mut repeat = 5;
            let mut words = rest.iter();
            while let Some(word) = words.next() {
                match word.as_str() {
                    "--image" => image = words.next().map(PathBuf::from),
                    "--out" => out = words.next().map(PathBuf::from),
                    "--host-only" => host_only = true,
                    "--repeat" => {
                        repeat = words
                            .next()
                            .and_then(|n| n.parse::<usize>().ok())
                            .filter(|n| (1..=50).contains(n))
                            .ok_or(USAGE)?;
                    }
                    _ => return Err(USAGE.into()),
                }
            }
            let options = run::Options {
                image: image.ok_or(USAGE)?,
                out: out.ok_or(USAGE)?,
                host_only,
                repeat,
            };
            let file = run::run(&options)?;
            println!("{}", file.display());
            Ok(())
        }
        "compare" => {
            let [before, after, extra @ ..] = rest else {
                return Err(USAGE.into());
            };
            let mut threshold = 3.0;
            let mut again = None;
            let mut words = extra.iter();
            while let Some(word) = words.next() {
                match word.as_str() {
                    "--threshold" => {
                        threshold = words
                            .next()
                            .and_then(|v| v.parse::<f64>().ok())
                            .filter(|v| v.is_finite() && *v >= 0.0)
                            .ok_or(USAGE)?;
                    }
                    "--again" => again = Some(words.next().ok_or(USAGE)?),
                    _ => return Err(USAGE.into()),
                }
            }
            let read = |path: &String| -> Result<serde_json::Value, String> {
                let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
                serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))
            };
            let again = again.map(read).transpose()?;
            print!(
                "{}",
                compare::report(&read(before)?, &read(after)?, again.as_ref(), threshold)
            );
            Ok(())
        }
        "serve" => {
            let address = rest.first().map_or("0.0.0.0:5201", String::as_str);
            let bound = serve::start(address.parse().map_err(|_| USAGE.to_owned())?)
                .map_err(|e| e.to_string())?;
            println!("serving the network checks on {bound}; Ctrl+C stops");
            loop {
                std::thread::park();
            }
        }
        "script" => {
            print!("{}", run::GUEST_SCRIPT);
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}
