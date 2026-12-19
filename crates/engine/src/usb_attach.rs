//! Giving running VMs the host's USB devices, and taking them back.
//!
//! A device is opened by the network helper ([`crate::usb_access`]) and handed to QEMU
//! as a `usb-host` device on the VM's USB controller
//! ([`crate::launcher::RunningVm::attach_usb`]). One VM has a device at a time.
//!
//! A VM's rules ([`spec::UsbRule`]) with `auto_connect` connect matching devices when
//! the VM starts ([`auto_connect`]) and whenever one is plugged in while it runs
//! ([`plugged`], from the kernel's uevents, [`usb::uevent`]); the first running VM, by
//! name, whose rule matches gets it. A device unplugged is taken away from its VM
//! ([`unplugged`]). Only devices an administrator allowed can be opened; others give a
//! warning saying how to allow them.

use spec::UsbRule;
use uuid::Uuid;

use crate::Engine;
use crate::launcher::AttachedUsb;

/// The running VM (of this engine's) that has the device at `port`.
pub fn holder(engine: &Engine, port: &str) -> Option<Uuid> {
    engine.running_ids().into_iter().find(|id| {
        engine
            .running(id)
            .is_some_and(|vm| vm.usb().iter().any(|u| u.port == port))
    })
}

/// The running VM that has the device at `port`, with its name.
pub fn holder_named(engine: &Engine, port: &str) -> Option<(Uuid, String)> {
    holder(engine, port).map(|id| (id, name_of(engine, &id)))
}

/// Why running VM `id` can't save its memory now: it has host USB devices, whose state
/// is in the host's hardware, outside the VM.
pub fn memory_blocker(engine: &Engine, id: &Uuid) -> Option<String> {
    let names: Vec<String> = engine
        .running(id)?
        .usb()
        .iter()
        .map(|u| u.name.clone())
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "The VM has USB devices of this computer ({}), whose state is in the devices themselves, outside the VM. Disconnect them first.",
            names.join(", ")
        )
    })
}

/// The name of running VM `id`, from its bundle, or its id.
fn name_of(engine: &Engine, id: &Uuid) -> String {
    running_vms(engine)
        .into_iter()
        .find(|(vm, _, _)| vm == id)
        .map_or_else(|| id.to_string(), |(_, name, _)| name)
}

/// This engine's running VMs with their names and USB rules, by name.
fn running_vms(engine: &Engine) -> Vec<(Uuid, String, Vec<UsbRule>)> {
    let running = engine.running_ids();
    let Ok(library) = crate::library::Library::load(&engine.host.library) else {
        return Vec::new();
    };
    let mut vms: Vec<(Uuid, String, Vec<UsbRule>)> = library
        .entries()
        .iter()
        .filter(|entry| running.contains(&entry.id))
        .filter_map(|entry| {
            let bundle = bundle::Bundle::open(&entry.bundle).ok()?;
            let spec = bundle.spec();
            (spec.id == entry.id).then(|| (spec.id, spec.name.clone(), spec.usb.clone()))
        })
        .collect();
    vms.sort_by(|a, b| {
        a.1.to_lowercase()
            .cmp(&b.1.to_lowercase())
            .then(a.0.cmp(&b.0))
    });
    vms
}

/// Gives running VM `id` the device at `port`.
pub fn attach(engine: &mut Engine, id: &Uuid, port: &str) -> Result<AttachedUsb, String> {
    if !engine.is_running(id) {
        return Err("The VM is not running.".into());
    }
    match holder(engine, port) {
        Some(other) if other == *id => {
            return Err(format!("The VM already has the USB device at port {port}."));
        }
        Some(other) => {
            return Err(format!(
                "{} has the USB device at port {port}; disconnect it there first.",
                name_of(engine, &other)
            ));
        }
        None => {}
    }
    if !engine.host.usb_host {
        return Err(
            "This computer's QEMU was built without host USB support (its usb-host device needs libusb), so USB devices can't be connected to VMs. Distributions' QEMU packages have it.".into(),
        );
    }
    let device = usb::at(&engine.host.sysfs, port)
        .ok_or_else(|| format!("There's no USB device a VM can be given at port {port}."))?;
    let opened =
        crate::usb_access::open(&engine.host.netd_socket, port).map_err(|e| e.to_string())?;
    if (opened.bus, opened.address) != (device.bus, device.address) {
        return Err(format!(
            "The USB device at port {port} changed while it was opened; try again."
        ));
    }
    let vm = engine
        .running_mut(id)
        .ok_or_else(|| "The VM is not running.".to_owned())?;
    vm.attach_usb(opened, &device)
        .cloned()
        .map_err(|e| e.to_string())
}

/// Takes the device at `port` away from running VM `id`.
pub fn detach(engine: &mut Engine, id: &Uuid, port: &str) -> Result<AttachedUsb, String> {
    let vm = engine
        .running_mut(id)
        .ok_or_else(|| "The VM is not running.".to_owned())?;
    vm.detach_usb(port)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("The VM doesn't have the USB device at port {port}."))
}

/// Connects the devices plugged in now that `rules` connect automatically to running VM
/// `id`, unless another VM has them. Returns a warning for each that couldn't be.
pub fn auto_connect(engine: &mut Engine, id: &Uuid, rules: &[UsbRule]) -> Vec<String> {
    if !rules.iter().any(|r| r.auto_connect) {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    for device in usb::list(&engine.host.sysfs) {
        let wanted = rules.iter().any(|rule| {
            rule.auto_connect
                && rule.matches(&device.vendor, &device.product, device.serial.as_deref())
        });
        if !wanted || holder(engine, &device.port).is_some() {
            continue;
        }
        if let Err(why) = attach(engine, id, &device.port) {
            warnings.push(not_connected(&device, &why));
        }
    }
    warnings
}

fn not_connected(device: &usb::Device, why: &str) -> String {
    format!(
        "the USB device {} ({}:{}) wasn't connected: {why}",
        device.display_name(),
        device.vendor,
        device.product
    )
}

/// A device was plugged in at `port`: the first running VM, by name, with a rule that
/// connects it automatically gets it. Returns what happened, for the log.
pub fn plugged(engine: &mut Engine, port: &str) -> Vec<String> {
    let Some(device) = usb::at(&engine.host.sysfs, port) else {
        return Vec::new();
    };
    if holder(engine, port).is_some() {
        return Vec::new();
    }
    let wanting = running_vms(engine).into_iter().find(|(_, _, rules)| {
        rules.iter().any(|rule| {
            rule.auto_connect
                && rule.matches(&device.vendor, &device.product, device.serial.as_deref())
        })
    });
    let Some((id, name, _)) = wanting else {
        return Vec::new();
    };
    match attach(engine, &id, port) {
        Ok(attached) => vec![format!(
            "connected the USB device {} to {name}",
            attached.name
        )],
        Err(why) => vec![format!("{name}: {}", not_connected(&device, &why))],
    }
}

/// The device at `port` (bus `bus`, address `address`) was unplugged: the VM that had
/// it lets it go. Returns what happened, for the log.
pub fn unplugged(engine: &mut Engine, port: &str, bus: u16, address: u16) -> Vec<String> {
    let Some(id) = holder(engine, port) else {
        return Vec::new();
    };
    let same = engine.running(&id).is_some_and(|vm| {
        vm.usb()
            .iter()
            .any(|u| u.port == port && u.bus == bus && u.address == address)
    });
    if !same {
        return Vec::new();
    }
    let name = name_of(engine, &id);
    match detach(engine, &id, port) {
        Ok(attached) => vec![format!(
            "the USB device {} was unplugged from {name}",
            attached.name
        )],
        Err(why) => vec![format!("{name}: an unplugged USB device: {why}")],
    }
}
