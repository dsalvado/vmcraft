//! The host agent hearing USB devices plugged in and out (the kernel's uevents,
//! [`usb::uevent`]) and passing them to the engine ([`engine::usb_attach`]): a device a
//! running VM's rule connects automatically goes to that VM, and one unplugged is taken
//! away from the VM that had it. The engine's lock is held only for each event.
//!
//! A device just plugged in is passed on only once the kernel is done with it (each of
//! its interfaces has a driver, [`usb::settled`]) or [`SETTLE`] has passed: a driver
//! that binds after QEMU opened the device (a module still loading, seen with
//! usb-storage in M6.9's nested test) would let the host use it while the VM does.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::Server;

/// How often `stop` is looked at.
const TICK: Duration = Duration::from_millis(500);

/// How often a device just plugged in is looked at again while it settles.
const SETTLE_TICK: Duration = Duration::from_millis(100);

/// The longest a device just plugged in is waited for: an interface no driver wants
/// never settles.
pub const SETTLE: Duration = Duration::from_secs(5);

/// Devices plugged in and not yet passed on, with when they were heard; at most this
/// many (the oldest are passed on first).
const MAX_SETTLING: usize = 32;

/// Hears USB devices come and go until `stop` is set, reporting through `log`.
#[cfg(target_os = "linux")]
pub fn watch(server: &Arc<Server>, stop: &AtomicBool, log: &mut dyn FnMut(String)) {
    use usb::uevent::{Action, Listener};
    let listener = match Listener::open() {
        Ok(listener) => listener,
        Err(error) => {
            log(format!(
                "USB devices plugged in won't be connected to VMs automatically: {error}"
            ));
            return;
        }
    };
    let sysfs = server.engine().host.sysfs.clone();
    let mut settling: Vec<(String, Instant)> = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        let wait = if settling.is_empty() {
            TICK
        } else {
            SETTLE_TICK
        };
        let event = match listener.next(wait) {
            Ok(event) => event,
            Err(error) => {
                log(format!("stopped hearing USB devices: {error}"));
                return;
            }
        };
        if let Some(event) = event {
            match event.action {
                Action::Add => {
                    settling.retain(|(port, _)| *port != event.port);
                    if settling.len() >= MAX_SETTLING {
                        settling.remove(0);
                    }
                    settling.push((event.port, Instant::now()));
                }
                Action::Remove => {
                    settling.retain(|(port, _)| *port != event.port);
                    let lines = {
                        let mut engine = server.engine();
                        engine::usb_attach::unplugged(
                            &mut engine,
                            &event.port,
                            event.bus,
                            event.address,
                        )
                    };
                    report(log, &lines, "unplugged from", &event.port);
                }
            }
        }
        let (ready, waiting): (Vec<_>, Vec<_>) = settling
            .drain(..)
            .partition(|(port, heard)| heard.elapsed() >= SETTLE || usb::settled(&sysfs, port));
        settling = waiting;
        for (port, _) in ready {
            let lines = {
                let mut engine = server.engine();
                engine::usb_attach::plugged(&mut engine, &port)
            };
            report(log, &lines, "plugged in at", &port);
        }
    }
}

/// Logs what the engine did with a device, or that it was heard when nothing was done.
#[cfg(target_os = "linux")]
fn report(log: &mut dyn FnMut(String), lines: &[String], what: &str, port: &str) {
    if lines.is_empty() {
        log(format!("a USB device was {what} port {port}"));
    }
    for line in lines {
        log(line.clone());
    }
}

#[cfg(not(target_os = "linux"))]
pub fn watch(_server: &Arc<Server>, _stop: &AtomicBool, _log: &mut dyn FnMut(String)) {}
