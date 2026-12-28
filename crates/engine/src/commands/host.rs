//! Commands about this host.

use serde_json::{Map, Value, json};
use vm_core::branding::NETWORK_HELPER;

use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;

const VIRTIO_WIN_PARAMS: &[ParamSpec] = &[ParamSpec::optional(
    "path",
    ParamKind::Path,
    "The virtio-win ISO to give Windows guests, absolute. Leave it out to go back to the one installed on this host.",
)];

const FIRST_RUN_PARAMS: &[ParamSpec] = &[ParamSpec::optional(
    "done",
    ParamKind::Bool,
    "false to show the first-run screen again at the next launch. Default true.",
)];

const HUGE_PAGES_PARAMS: &[ParamSpec] = &[ParamSpec::required(
    "mib",
    ParamKind::Integer {
        min: 0,
        max: 64 * 1024 * 1024,
    },
    "The most memory, in MiB, isolated VMs may hold in huge pages reserved for them. 0 lets no more be reserved; pages already reserved stay until their VMs stop.",
)];

const HOST_CORES_PARAMS: &[ParamSpec] = &[ParamSpec::required(
    "enabled",
    ParamKind::Bool,
    "Whether to keep this computer's own programs off the cores isolated VMs hold while they run.",
)];

const SR_IOV_PARAMS: &[ParamSpec] = &[
    ParamSpec::required(
        "adapter",
        ParamKind::Text { max_len: 15 },
        "The host adapter, as host.adapters lists it; VMs must be allowed onto it for bridged networks first (a bridged network on it, started once, asks).",
    ),
    ParamSpec::required(
        "count",
        ParamKind::Integer { min: 0, max: 4096 },
        "How many virtual functions to turn on, up to what the adapter has (host.isolation says); 0 turns them off. Only while no VM uses one.",
    ),
];

const USB_ID_PARAMS: &[ParamSpec] = &[
    ParamSpec::required(
        "vendor",
        ParamKind::Text { max_len: 4 },
        "The device's vendor id, four hex digits (as host.usb lists it).",
    ),
    ParamSpec::required(
        "product",
        ParamKind::Text { max_len: 4 },
        "The device's product id, four hex digits.",
    ),
    ParamSpec::optional(
        "serial",
        ParamKind::Text { max_len: 126 },
        "Its serial number, to allow only that one device; leave it out for every device with these ids.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "host.info",
            label: "Host Information",
            description: "Lists what this host offers (QEMU, swtpm, virtiofsd for shared folders, KVM and UEFI firmware) and the New VM form's defaults: the folder new VMs go in, and the cloud-init account name.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(info),
        },
        Command {
            id: "host.readiness",
            label: "Check This Computer",
            description: "Checks everything VMs need on this computer: KVM access, QEMU and its disk tools, UEFI firmware, free space where new VMs go, the network helper, swtpm and its AppArmor rules, virtio-win, virtiofsd, the background service and the IOMMU. Each item is required, recommended or optional, ok, low or missing, with what it is needed for and how to fix it: by the system setup (host.setup), a package to install, a command to run, or something only you can do. ready is true when nothing required is missing. Changes nothing.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(readiness),
        },
        Command {
            id: "host.first-run-done",
            label: "Done Setting Up",
            description: "Records that the first-run screen was seen, so the desktop app no longer opens it at launch (it still does while something required is missing); with done false, it opens again at the next launch. Kept in the host settings.",
            shortcut: None,
            params: FIRST_RUN_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(first_run_done),
        },
        Command {
            id: "host.isolation",
            label: "Isolation on This Host",
            description: "Says which isolation features this host has (dedicated cores, memory near its cores, huge pages, cache and bandwidth shares, CPU weight, disk limits, SR-IOV, keeping host programs off VMs' cores): each available, needing a setup step (which it names) or not on this computer, with what the host has: cores and threads, NUMA nodes, huge page pools, resctrl, cgroup controllers, IOMMU and SR-IOV adapters; and what the helper allows: MiB of huge pages, whether VMs may have cache shares (with their groups), whether the host's own programs are kept off VMs' cores, and the virtual functions of adapters VMs are bridged onto (on, free, and which VM holds each). Changes nothing.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(isolation),
        },
        Command {
            id: "host.allow-huge-pages",
            label: "Allow Huge Pages",
            description: "Sets how much memory isolated VMs may hold in huge pages that are reserved for them as they start and given back when they stop. Asks for an administrator's password. Starting a VM that needs more asks too.",
            shortcut: None,
            params: HUGE_PAGES_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(allow_huge_pages),
        },
        Command {
            id: "host.keep-host-off-cores",
            label: "Keep Host Programs Off VMs' Cores",
            description: "Turns on or off keeping this computer's own programs (its services and every user's session) off the cores isolated VMs hold while they run: each such VM moves to a systemd scope of its own, and the rest of the computer is limited to the other cores until the last one stops. Off by default; asks for an administrator's password. Turning it off gives every core back at once.",
            shortcut: None,
            params: HOST_CORES_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(keep_host_off_cores),
        },
        Command {
            id: "host.sr-iov-enable",
            label: "Turn On Virtual Functions",
            description: "Turns on a number of SR-IOV virtual functions of a network adapter VMs are bridged onto, kept after each restart of this computer; 0 turns them off. Then each VM adapter on a bridged network on that adapter set to SR-IOV gets one of its own as the VM starts, with its MAC address, bypassing this computer's network stack (the guest needs a driver for the card's virtual functions). Asks for an administrator's password. The vfio-pci driver must be loaded.",
            shortcut: None,
            params: SR_IOV_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(sr_iov_enable),
        },
        Command {
            id: "host.virtio-win",
            label: "Choose virtio-win ISO",
            description: "Chooses the virtio-win ISO (drivers, guest agent and spice-vdagent for Windows guests) this host offers its VMs, after checking it is one; without a path, goes back to the one installed on this host. Says which is used, or why there is none.",
            shortcut: None,
            params: VIRTIO_WIN_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(virtio_win),
        },
        Command {
            id: "host.setup-status",
            label: "System Components",
            description: "Says whether the system components (the network helper, its service and its permissions) are installed, and explains each one.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(setup_status),
        },
        Command {
            id: "host.setup",
            label: "Install System Components",
            description: "Installs the system components that need root once: the network helper, its service and its permissions. Asks for an administrator's password.",
            shortcut: None,
            params: &[],
            enabled: when_setup_possible,
            implementation: Implementation::Ready(setup),
        },
        Command {
            id: "host.adapters",
            label: "Host Adapters",
            description: "Lists this computer's physical network adapters, which bridged networks can be on: whether each can carry bridged VMs (Wi-Fi and non-Ethernet adapters can't) and which has the default route.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(adapters),
        },
        Command {
            id: "host.usb",
            label: "USB Devices",
            description: "Lists this computer's USB devices (hubs left out), read from the system: each one's name, vendor and product ids, serial number, speed, kinds (storage, input, audio, camera, ...), port, the library VMs with a rule for it, the running VM that has it, and whether an administrator allowed it for VMs.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(usb_devices),
        },
        Command {
            id: "host.usb-allow",
            label: "Allow USB Device for VMs",
            description: "Lets VMs be given USB devices with these vendor and product ids (and this serial number, if given), kept by the system helper. Asks for an administrator's password; after that, giving such a device to a VM asks nothing.",
            shortcut: None,
            params: USB_ID_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(usb_allow),
        },
        Command {
            id: "host.usb-forget",
            label: "Stop Allowing USB Device",
            description: "Stops VMs being given USB devices with these ids (and serial number, if given). Devices VMs already have stay with them until detached. Asks for an administrator's password.",
            shortcut: None,
            params: USB_ID_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(usb_forget),
        },
        Command {
            id: "host.add",
            label: "Add a Host",
            description: "Adds another host's agent by its address and fingerprint, to manage its VMs here.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Planned("after v1.0"),
        },
    ]
}

/// The library's VMs with USB rules: (name, bundle, rules).
fn usb_rules(engine: &Engine) -> Vec<(String, std::path::PathBuf, Vec<spec::UsbRule>)> {
    crate::library::Library::load(&engine.host.library)
        .map(|library| {
            library
                .entries()
                .iter()
                .filter_map(|entry| {
                    let bundle = bundle::Bundle::open(&entry.bundle).ok()?;
                    let spec = bundle.spec();
                    (spec.id == entry.id && !spec.usb.is_empty())
                        .then(|| (spec.name.clone(), entry.bundle.clone(), spec.usb.clone()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn usb_id(params: &Params) -> Result<netd::UsbId, CommandError> {
    let id = netd::UsbId {
        vendor: params.text("vendor").unwrap_or_default().to_owned(),
        product: params.text("product").unwrap_or_default().to_owned(),
        serial: params.text("serial").map(str::to_owned),
    };
    if id.is_valid() {
        Ok(id.normalized())
    } else {
        Err(CommandError::BadArguments(vec![
            "vendor and product are four hex digits each, and a serial number is printable ASCII without spaces".into(),
        ]))
    }
}

fn usb_allow(engine: &mut Engine, params: &Params) -> Output {
    let id = usb_id(params)?;
    crate::usb_access::allow(&engine.host.netd_socket, &id).map_err(CommandError::failed)?;
    usb_allowed_list(engine)
}

fn usb_forget(engine: &mut Engine, params: &Params) -> Output {
    let id = usb_id(params)?;
    crate::usb_access::forget(&engine.host.netd_socket, &id).map_err(CommandError::failed)?;
    usb_allowed_list(engine)
}

fn usb_allowed_list(engine: &Engine) -> Output {
    let allowed =
        crate::usb_access::allowed(&engine.host.netd_socket).map_err(CommandError::failed)?;
    Ok(json!({ "allowed": allowed }))
}

fn usb_devices(engine: &mut Engine, _params: &Params) -> Output {
    let rules = usb_rules(engine);
    // Which devices VMs may be given, when the helper can say.
    let allowed = crate::usb_access::allowed(&engine.host.netd_socket);
    let devices: Vec<Value> = usb::list(&engine.host.sysfs)
        .iter()
        .map(|device| {
            let wanted: Vec<Value> = rules
                .iter()
                .flat_map(|(vm, bundle, rules)| {
                    rules
                        .iter()
                        .filter(|rule| {
                            rule.matches(&device.vendor, &device.product, device.serial.as_deref())
                        })
                        .map(move |rule| {
                            json!({"vm": vm, "bundle": bundle, "auto_connect": rule.auto_connect,
                                   "label": rule.label})
                        })
                })
                .collect();
            json!({
                "name": device.display_name(),
                "port": device.port,
                "vendor": device.vendor,
                "product": device.product,
                "manufacturer": device.manufacturer,
                "product_name": device.product_name,
                "serial": device.serial,
                "speed": device.speed_name(),
                "speed_mbps": device.speed_mbps,
                "kinds": device.kinds,
                "rules": wanted,
                "vm": crate::usb_attach::holder_named(engine, &device.port)
                    .map(|(id, name)| json!({"id": id, "name": name})),
                "allowed": allowed.as_ref().ok().map(|ids| ids.iter().any(|id| id.matches(device))),
            })
        })
        .collect();
    Ok(match allowed {
        Ok(ids) => json!({"devices": devices, "allowed": ids}),
        Err(problem) => json!({"devices": devices, "allowed_unknown": problem.to_string()}),
    })
}

fn info(engine: &mut Engine, _params: &Params) -> Output {
    let host = &engine.host;
    let facts = logging::host::Facts::read();
    Ok(json!({
        // The New VM wizard's processor and memory pages offer up to these.
        "threads": facts.threads,
        "memory_mib": facts.memory.map(|bytes| bytes / (1024 * 1024)),
        "qemu_x86_64": host.qemu_x86_64,
        "qemu_aarch64": host.qemu_aarch64,
        "qemu_img": host.qemu_img,
        "qemu_version": host.qemu_version.map(|(major, minor)| format!("{major}.{minor}")),
        "machine_versions": host
            .machine_choices()
            .into_iter()
            .map(crate::host::version_text)
            .collect::<Vec<_>>(),
        "deprecated_machines": host
            .deprecated_machines
            .iter()
            .copied()
            .map(crate::host::version_text)
            .collect::<Vec<_>>(),
        "swtpm": host.swtpm,
        "virtiofsd": host.virtiofsd,
        "kvm": host.kvm,
        "vhost_net": host.vhost_net,
        "cpu_baselines": host.cpu_baselines,
        "best_baseline": host.best_baseline(),
        "huge_pages": {
            "memory": crate::host::huge_pages(std::path::Path::new("/sys/kernel/mm/transparent_hugepage/enabled")),
            "shared_memory": crate::host::huge_pages(std::path::Path::new("/sys/kernel/mm/transparent_hugepage/shmem_enabled")),
        },
        "dbus_display": host.dbus_display,
        "audio": host.audio.as_str(),
        "firmware": host.firmware.iter().map(|f| json!({
            "name": f.name,
            "description": f.description,
            "secure_boot": f.has("secure-boot"),
            "microsoft_keys": f.has("enrolled-keys"),
        })).collect::<Vec<_>>(),
        "running_vms": engine.running_count(),
        "vm_folder": host.vm_folder,
        "guest_user": crate::cloud_init::default_guest_user(),
        "virtio_win": virtio_win_report(&host.virtio_win),
        "isolation": crate::isolation::host_report(host),
    }))
}

fn readiness(engine: &mut Engine, _params: &Params) -> Output {
    use crate::readiness::{Fix, Probe, check, ready};
    let items = check(&engine.host, &Probe::read(&engine.host));
    let by_setup: Vec<&str> = items
        .iter()
        .filter(|item| item.fix == Some(Fix::Setup))
        .map(|item| item.id)
        .collect();
    let possible = when_setup_possible(engine, &Map::new());
    let first_run_done = crate::guest_tools::HostSettings::load(&engine.host.settings)
        .is_ok_and(|settings| settings.first_run_done);
    Ok(json!({
        "ready": ready(&items),
        "first_run_done": first_run_done,
        "items": items,
        // What one host.setup fixes, and whether it can run here.
        "setup_fixes": by_setup,
        "can_set_up": possible.is_ok(),
        "why_not": possible.err(),
    }))
}

fn first_run_done(engine: &mut Engine, params: &Params) -> Output {
    use crate::guest_tools::HostSettings;
    let done = params.flag("done").unwrap_or(true);
    let path = &engine.host.settings;
    // A damaged settings file is replaced, rather than leaving the screen stuck; one
    // from a newer version is kept.
    let mut settings = HostSettings::load_to_change(path).map_err(CommandError::Failed)?;
    settings.first_run_done = done;
    settings.save(path).map_err(CommandError::Failed)?;
    Ok(json!({ "first_run_done": done }))
}

fn isolation(engine: &mut Engine, _params: &Params) -> Output {
    let mut report = crate::isolation::host_report(&engine.host);
    if let Some(object) = report.as_object_mut() {
        object.insert(
            "huge_pages_allowance".into(),
            match crate::isolation::pages::status(&engine.host.netd_socket) {
                Ok(status) => status,
                Err(why) => json!({"unknown": why}),
            },
        );
        object.insert(
            "host_cores".into(),
            match crate::isolation::host_cores::status(&engine.host.netd_socket) {
                Ok(status) => status,
                Err(why) => json!({"unknown": why}),
            },
        );
        object.insert(
            "cache_shares".into(),
            match crate::isolation::cache::status(&engine.host.netd_socket) {
                Ok(status) => status,
                Err(why) => json!({"unknown": why}),
            },
        );
        object.insert(
            "virtual_functions".into(),
            match crate::isolation::sr_iov::status(&engine.host.netd_socket) {
                Ok(status) => status,
                Err(why) => json!({"unknown": why}),
            },
        );
    }
    Ok(report)
}

fn sr_iov_enable(engine: &mut Engine, params: &Params) -> Output {
    let adapter = params.text("adapter").unwrap_or_default();
    if !netd::names::is_adapter_name(adapter) {
        return Err(CommandError::BadArguments(vec![format!(
            "adapter: {adapter:?} is not a network adapter's name"
        )]));
    }
    let count = params
        .integer("count")
        .and_then(|count| u32::try_from(count).ok())
        .unwrap_or(0);
    crate::isolation::sr_iov::enable(&engine.host.netd_socket, adapter, count)
        .map_err(CommandError::Failed)
}

fn keep_host_off_cores(engine: &mut Engine, params: &Params) -> Output {
    let enabled = params.flag("enabled").unwrap_or(false);
    crate::isolation::host_cores::enable(&engine.host.netd_socket, enabled)
        .map_err(CommandError::Failed)
}

fn allow_huge_pages(engine: &mut Engine, params: &Params) -> Output {
    let mib = params.integer("mib").unwrap_or(0);
    crate::isolation::pages::allow(&engine.host.netd_socket, mib).map_err(CommandError::Failed)
}

/// The virtio-win ISO found, or why there is none.
fn virtio_win_report(found: &Result<crate::guest_tools::VirtioWin, String>) -> Value {
    match found {
        Ok(iso) => iso.to_json(),
        Err(why) => json!({"missing": why}),
    }
}

/// Chooses the virtio-win ISO, or goes back to the host's own.
fn virtio_win(engine: &mut Engine, params: &Params) -> Output {
    use crate::guest_tools::{HostSettings, inspect};
    let chosen = params.path("path");
    if let Some(path) = &chosen {
        if !path.is_absolute() {
            return Err(CommandError::BadArguments(vec![
                "path must be absolute".into(),
            ]));
        }
        inspect(path).map_err(|why| {
            CommandError::Failed(format!("{} can't be used: {why}.", path.display()))
        })?;
    }
    let host = &mut engine.host;
    // A damaged settings file is replaced, rather than leaving the choice stuck; one
    // from a newer version is kept.
    let mut settings =
        HostSettings::load_to_change(&host.settings).map_err(CommandError::Failed)?;
    settings.virtio_win = chosen;
    settings
        .save(&host.settings)
        .map_err(CommandError::Failed)?;
    host.find_virtio_win();
    Ok(virtio_win_report(&host.virtio_win))
}

/// What the setup installs, each with what it is for: shown before the password is
/// asked for.
pub const SETUP_ITEMS: &[(&str, &str, &str)] = &[
    (
        "network-helper",
        "Network helper",
        "A small program, copied to /opt/vmcraft/bin. It is the only part that runs as root, and it does only this: make and remove its own network bridges; make network connections for your VMs (taps, and macvtaps on the adapters an administrator allows for bridging); share this computer's connection with its NAT networks, through its own firewall table; open the USB devices an administrator allows; and, for isolated VMs, within what an administrator allows, reserve huge pages, make cache and bandwidth groups, keep this computer's programs off their cores, and give them virtual functions of network adapters (SR-IOV).",
    ),
    (
        "service",
        "System service",
        "Starts the network helper with the computer (vmcraft-netd.service), with only three privileges (network administration; giving a device to a user, and letting that user's VM lock its memory, for SR-IOV) and a read-only view of the rest of the system but for what it changes: IP forwarding, huge page pools, resctrl and PCI devices.",
    ),
    (
        "permissions",
        "Permissions",
        "A polkit policy: connecting your VMs to networks needs no password, while changing this computer's virtual networks asks for an administrator's password, remembered for a few minutes.",
    ),
    (
        "shared-network",
        "Shared network",
        "A network of its own that new VMs join (a bridge sharing this computer's connection), much faster than the NAT inside each VM. VMs on it see each other and this computer; nothing outside reaches them unless you forward a port. It turns on IP forwarding.",
    ),
    (
        "tpm-rules",
        "TPM rules",
        "Where AppArmor confines swtpm (the program that gives VMs their TPM), a few lines added to its profile's local additions (/etc/apparmor.d/local/usr.bin.swtpm), so it may make its socket in your runtime folder and keep a VM's TPM in the VM's folder, wherever you keep VMs. Only files you own; anything else in that file stays.",
    ),
];

fn when_setup_possible(engine: &Engine, _: &Map<String, Value>) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("The system components are for Linux hosts.".into());
    }
    if engine.host.netd_program.is_none() {
        return Err(format!(
            "The network helper ({NETWORK_HELPER}) wasn't found beside vmcraft; reinstall vmcraft."
        ));
    }
    if engine.host.pkexec.is_none() {
        return Err("polkit's pkexec isn't installed, so the setup can't ask for an administrator's password.".into());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn adapters(_engine: &mut Engine, _params: &Params) -> Output {
    use std::io::Read;

    let sysfs = netd::system::Interfaces::new("/sys");
    let mut routes = String::new();
    let _ = std::fs::File::open("/proc/net/route")
        .and_then(|file| file.take(256 * 1024).read_to_string(&mut routes));
    let default = crate::bridges::default_route_adapter(&routes);
    let adapters: Vec<Value> = sysfs
        .physical()
        .into_iter()
        .map(|name| {
            let problem = sysfs.uplink_problem(&name);
            json!({
                "default_route": default.as_deref() == Some(name.as_str()),
                "usable": problem.is_none(),
                "problem": problem,
                "name": name,
            })
        })
        .collect();
    Ok(json!({"adapters": adapters}))
}

#[cfg(not(target_os = "linux"))]
fn adapters(_engine: &mut Engine, _params: &Params) -> Output {
    Ok(json!({"adapters": [], "note": "Bridged networks are for Linux hosts for now."}))
}

fn setup_status(engine: &mut Engine, _params: &Params) -> Output {
    let items: Vec<Value> = SETUP_ITEMS
        .iter()
        .map(|(id, title, explanation)| json!({"id": id, "title": title, "explanation": explanation}))
        .collect();
    let possible = when_setup_possible(engine, &Map::new());
    Ok(json!({
        "network_helper": helper_status(&engine.host.netd_socket),
        "tpm_rules_missing": engine.host.swtpm_rules_missing,
        "can_set_up": possible.is_ok(),
        "why_not": possible.err(),
        "items": items,
    }))
}

#[cfg(target_os = "linux")]
fn helper_status(socket: &std::path::Path) -> Value {
    let answer =
        netd::Client::connect(socket).and_then(|mut client| client.call(&netd::Request::Hello));
    match answer {
        Ok(hello) => json!({"running": true, "version": hello.get("version")}),
        Err(problem) => json!({"running": false, "problem": problem.to_string()}),
    }
}

#[cfg(not(target_os = "linux"))]
fn helper_status(_socket: &std::path::Path) -> Value {
    json!({"running": false, "problem": "the network helper is for Linux hosts"})
}

/// pkexec's exit status when the password wasn't given or the user isn't allowed.
const PKEXEC_REFUSED: i32 = 126;

#[cfg(unix)]
fn setup(engine: &mut Engine, _params: &Params) -> Output {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command as Process, Stdio};

    let host = &engine.host;
    when_setup_possible(engine, &Map::new()).map_err(CommandError::Disabled)?;
    let (Some(program), Some(pkexec)) = (&host.netd_program, &host.pkexec) else {
        return Err(CommandError::Disabled("Setup isn't possible here.".into()));
    };
    // Root can't read inside an AppImage's mount, so the installer runs from a copy in
    // this user's private runtime folder.
    let folder = host.runtime_root.join("setup");
    for dir in [&host.runtime_root, &folder] {
        crate::host::ensure_private_dir(dir)
            .map_err(|e| CommandError::failed(format!("{}: {e}", dir.display())))?;
    }
    let copy = folder.join(NETWORK_HELPER);
    std::fs::copy(program, &copy)
        .and_then(|_| std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o700)))
        .map_err(|e| CommandError::failed(format!("{}: {e}", copy.display())))?;
    // The shared network new VMs join is made with the same password.
    #[cfg(target_os = "linux")]
    let shared = crate::default_network::plan(host);
    let mut installer = Process::new(pkexec);
    installer.arg(&copy).arg("install");
    #[cfg(target_os = "linux")]
    if let Some((network, subnet)) = shared.as_ref().and_then(|n| Some((n, n.subnet?))) {
        installer
            .arg("--shared-nat")
            .arg(net::interfaces::bridge(&network.name))
            .arg(format!("{}/{}", subnet.host(), subnet.prefix()));
    }
    let output = installer.stdin(Stdio::null()).output();
    let _ = std::fs::remove_file(&copy);
    let output = output.map_err(|e| CommandError::failed(format!("can't run pkexec: {e}")))?;
    if output.status.success() {
        let installed: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_owned)
            .collect();
        let mut result = json!({"installed": true, "steps": installed});
        // VMs run without it, so a problem with it is told, not fatal.
        #[cfg(target_os = "linux")]
        if let Some(network) = &shared
            && let Err(why) = crate::default_network::adopt(host, network)
            && let Some(object) = result.as_object_mut()
        {
            log::warn!("the shared network isn't set up: {why}");
            object.insert(
                "warning".into(),
                json!(format!(
                    "The fast shared network couldn't be set up ({why}), so new VMs get their own NAT."
                )),
            );
        }
        return Ok(result);
    }
    if output.status.code() == Some(PKEXEC_REFUSED) {
        return Err(CommandError::Failed(
            "The administrator's password wasn't given, so nothing was installed.".into(),
        ));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let why: String = stderr.trim().chars().take(2000).collect();
    Err(CommandError::Failed(format!("The setup failed: {why}")))
}

#[cfg(not(unix))]
fn setup(_engine: &mut Engine, _params: &Params) -> Output {
    Err(CommandError::Disabled(
        "The system components are for Linux hosts.".into(),
    ))
}
