//! The host agent hearing USB devices plugged in and out (the kernel's uevents,
//! [`usb::uevent`]) and passing them to the engine ([`engine::usb_attach`]): a device a
//! running VM's rule connects automatically goes to that VM, and one unplugged is taken
//! away from the VM that had it. The engine's lock is held only for each event.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::Server;

/// How often `stop` is looked at.
const TICK: Duration = Duration::from_millis(500);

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
    while !stop.load(Ordering::SeqCst) {
        let event = match listener.next(TICK) {
            Ok(Some(event)) => event,
            Ok(None) => continue,
            Err(error) => {
                log(format!("stopped hearing USB devices: {error}"));
                return;
            }
        };
        let lines = {
            let mut engine = server.engine();
            match event.action {
                Action::Add => engine::usb_attach::plugged(&mut engine, &event.port),
                Action::Remove => engine::usb_attach::unplugged(
                    &mut engine,
                    &event.port,
                    event.bus,
                    event.address,
                ),
            }
        };
        for line in lines {
            log(line);
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn watch(_server: &Arc<Server>, _stop: &AtomicBool, _log: &mut dyn FnMut(String)) {}
