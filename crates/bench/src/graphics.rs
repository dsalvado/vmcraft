//! 3D graphics in a Linux guest: what the host's GPU gives it, and what copying the
//! frames to the console costs.
//!
//! One throwaway VM draws a turning cube on its whole 1920 × 1080 screen as fast as it
//! can (kmscube, installed in it from its distribution), first with 3D graphics off (the
//! guest's CPU draws, as before) and then on (the host's GPU draws). The cube is almost
//! free to draw, so with a GPU what is left is the price of moving frames:
//!
//! - `unwatched`: with no console open, QEMU copies each frame from the GPU and stops
//!   there;
//! - `console`: with the console reading them, as the window does. The frames the
//!   console got a second, and the CPU time QEMU and the console used, are taken too.

use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use console::Console;
use serde_json::{Map, Value, json};

use crate::run::{Lab, USER, USER_HZ, command, cpu_ticks, lab_host, made_with, now, round1};

/// The guest screen's size while measuring.
const SIZE: (u32, u32) = (1920, 1080);
/// How long the cube turns each time, in seconds.
const SECONDS: u32 = 10;
/// Changed parts closer together than this are one frame.
const SAME_FRAME: Duration = Duration::from_millis(8);
const INSTALL: Duration = Duration::from_secs(900);
const DRAWING: Duration = Duration::from_secs(120);

/// What the check runs with.
#[derive(Debug, Clone)]
pub struct Options {
    /// A Linux cloud image with cloud-init whose kernel has virtio-gpu (Debian's
    /// "generic", Ubuntu's server image; not Debian's "genericcloud").
    pub image: PathBuf,
    /// Where the results file goes.
    pub out: PathBuf,
}

/// Runs the check and returns the results file written.
pub fn run(options: &Options) -> Result<PathBuf, String> {
    let image = fs::canonicalize(&options.image)
        .map_err(|e| format!("{}: {e}", options.image.display()))?;
    fs::create_dir_all(&options.out).map_err(|e| format!("{}: {e}", options.out.display()))?;
    let dir = tempfile::TempDir::new().map_err(|e| e.to_string())?;
    let host = lab_host(dir.path());
    let node = host.graphics_3d.clone()?;
    let mut report = made_with(&host, &image);
    let mut lab = Lab::new(host);
    let created = lab.run(
        "vm.create",
        json!({"folder": dir.path().join("vms"), "name": "Bench 3D",
               "disk-image": image, "disk-gib": 12, "memory-mib": 4096, "cpus": 4,
               "cloud-init": true, "guest-user": USER}),
    )?;
    let vm = PathBuf::from(
        created
            .get("bundle")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let mut results = Map::new();
    let measured = [("cpu", false), ("gpu", true)]
        .into_iter()
        .try_for_each(|(name, on)| {
            eprintln!("bench: 3D graphics {}", if on { "on" } else { "off" });
            lab.run("vm.graphics-3d", json!({"bundle": vm, "on": on}))?;
            measure(&mut lab, &vm, name, &mut results)
        });
    let _ = lab.run("vm.power-off", json!({"bundle": vm}));
    measured?;

    let when = now();
    report.insert("version".into(), json!(1));
    report.insert("when".into(), json!(when));
    report.insert("render_node".into(), json!(node));
    report.insert("size".into(), json!([SIZE.0, SIZE.1]));
    report.insert("results".into(), Value::Object(results));
    let file = options.out.join(format!("graphics-{when}.json"));
    let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    fs::write(&file, text + "\n").map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

/// Boots the VM and measures it; every name gets `name` in front.
fn measure(
    lab: &mut Lab,
    vm: &Path,
    name: &str,
    results: &mut Map<String, Value>,
) -> Result<(), String> {
    let mut serial = lab.boot(vm, &mut Map::new(), None)?;
    command(
        &mut serial,
        "cloud-init status --wait >/dev/null; command -v kmscube || (sudo apt-get update -q && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q kmscube) >/tmp/install.log 2>&1",
        INSTALL,
    )?;
    let mut keep = |what: &str, value: Value| results.insert(format!("{name}_{what}"), value);
    let shown = lab.run("vm.console", json!({"bundle": vm}))?;
    let display = shown.get("display").and_then(Value::as_str).unwrap_or("");
    let counted = Counted::open(lab, vm, display == "dbus")?;
    counted.resize()?;
    let id = bundle::Bundle::open(vm)
        .map_err(|e| e.to_string())?
        .spec()
        .id;
    let qemu = lab.engine.qemu_pid(&id).ok_or("QEMU isn't running")?;
    let before = (
        counted.frames.load(Ordering::Relaxed),
        cpu_ticks(qemu)?,
        cpu_ticks(std::process::id())?,
    );
    let cube = turn_cube(&mut serial)?;
    let cpu = |after: u64, before: u64| {
        json!(round1(
            after.saturating_sub(before) as f64 / USER_HZ / f64::from(SECONDS) * 100.0
        ))
    };
    let frames = counted
        .frames
        .load(Ordering::Relaxed)
        .saturating_sub(before.0);
    keep("renderer", json!(cube.renderer));
    keep("console_fps", json!(cube.fps));
    keep(
        "console_shown_fps",
        json!(round1(frames as f64 / f64::from(SECONDS))),
    );
    keep("console_qemu_cpu_pct", cpu(cpu_ticks(qemu)?, before.1));
    keep(
        "console_reader_cpu_pct",
        cpu(cpu_ticks(std::process::id())?, before.2),
    );
    drop(counted);
    keep("unwatched_fps", json!(turn_cube(&mut serial)?.fps));
    // Powered off, not shut down: what the first boot set up must be on the disk.
    command(&mut serial, "sync", DRAWING)?;
    lab.run("vm.power-off", json!({"bundle": vm}))?;
    Ok(())
}

/// What kmscube said.
#[derive(Debug, PartialEq)]
struct Cube {
    renderer: String,
    /// Frames a second, over the whole run.
    fps: f64,
}

/// Turns the cube in the guest for [`SECONDS`].
fn turn_cube(serial: &mut UnixStream) -> Result<Cube, String> {
    let (width, height) = SIZE;
    // kmscube stops when its input has something to read, so it gets one that hasn't.
    // The guest's first card may be the firmware's plain framebuffer.
    let line = format!(
        "card=$(ls -d /sys/class/drm/card*-Virtual-1 | head -1 | xargs -r basename | cut -d- -f1); sleep {} | sudo timeout {SECONDS} stdbuf -oL kmscube -D /dev/dri/$card -v {width}x{height} 2>&1 | cut -c1-200 | grep -v extensions",
        SECONDS + 1
    );
    let printed = command(serial, &line, DRAWING)?;
    cube(&printed).ok_or_else(|| format!("kmscube gave no frame rate:\n{printed}"))
}

/// Reads kmscube's `renderer: "…"` and its last `Rendered 128 frames in 1.0 sec (128.0
/// fps)`, which covers the whole run.
fn cube(printed: &str) -> Option<Cube> {
    let renderer = printed
        .lines()
        .find_map(|line| line.trim().strip_prefix("renderer:"))?
        .trim()
        .trim_matches('"')
        .to_owned();
    let last = printed.lines().rfind(|line| line.contains(" fps)"))?;
    let fps: f64 = last
        .rsplit_once('(')?
        .1
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    fps.is_finite().then(|| Cube {
        renderer,
        fps: round1(fps),
    })
}

/// A console whose frames are taken and counted as they come.
struct Counted {
    console: Arc<Console>,
    frames: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Counted {
    fn open(lab: &mut Lab, vm: &Path, dbus: bool) -> Result<Self, String> {
        let (notify, changes) = crate::typing::notifier();
        let console = if dbus {
            let stream = lab.engine.open_display(vm).map_err(|e| e.to_string())?;
            Console::connect(stream, notify)
        } else {
            let stream = lab.engine.open_vnc(vm).map_err(|e| e.to_string())?;
            Console::connect_vnc(stream, notify)
        };
        let console = Arc::new(console.map_err(|e| format!("the console: {e}"))?);
        let frames = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let (console, frames, stop) =
                (Arc::clone(&console), Arc::clone(&frames), Arc::clone(&stop));
            move || {
                // One frame comes as several changed parts, moments apart.
                let mut last: Option<Instant> = None;
                while !stop.load(Ordering::Relaxed) {
                    if changes.recv_timeout(Duration::from_millis(100)).is_ok()
                        && console
                            .with_screen(|screen| screen.take_changed())
                            .is_some()
                    {
                        if last.is_none_or(|last| last.elapsed() > SAME_FRAME) {
                            frames.fetch_add(1, Ordering::Relaxed);
                        }
                        last = Some(Instant::now());
                    }
                }
            }
        });
        Ok(Counted {
            console,
            frames,
            stop,
            thread: Some(thread),
        })
    }

    /// Asks the guest for a screen of [`SIZE`] and gives it a moment to follow.
    fn resize(&self) -> Result<(), String> {
        self.console.resize(console::Room {
            width: SIZE.0,
            height: SIZE.1,
            width_mm: 508,
            height_mm: 286,
        });
        let end = Instant::now() + Duration::from_secs(20);
        while self.console.with_screen(|screen| screen.resizes) != Some(true) {
            if Instant::now() > end {
                return Err("the guest's screen can't be resized".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_secs(3));
        Ok(())
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_rate_is_the_last_kmscube_printed() {
        let printed = "  renderer: \"virgl (LLVMPIPE)\"\r\nRendered 255 frames in 2.0 sec (127.5 fps)\r\nRendered 510 frames in 4.1 sec (124.39 fps)\r\n";
        assert_eq!(
            cube(printed),
            Some(Cube {
                renderer: "virgl (LLVMPIPE)".into(),
                fps: 124.4
            })
        );
        assert_eq!(cube("failed to open the card"), None);
        assert_eq!(cube("renderer: \"x\"\n(nan fps)"), None);
    }
}
