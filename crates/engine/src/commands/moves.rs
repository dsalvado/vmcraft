//! Moving a VM to another host (M7.3): `vm.move` writes it as a package and marks it
//! moved away here ([`crate::move_out`]); `vm.move-back` takes the move back. Moving
//! in (M7.4), and import from (M7.5) and export to (M7.6) other programs' OVAs.

use std::path::Path;

use bundle::Bundle;
use serde_json::{Map, Value, json};

use super::vm::{ELSEWHERE, open_repaired, vm_id};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;
use crate::jobs::Outcome;
use crate::move_out::{Linked, plan};
use crate::{compat, export_ova, import_ovf, import_vmx, move_in};

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const MOVE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "folder",
        ParamKind::Path,
        "The folder the package goes to (a USB drive, a network share, a synced folder), absolute. The package is named after the VM.",
    ),
    ParamSpec::with_default(
        "linked",
        ParamKind::Choice(&["flatten", "template"]),
        "flatten",
        "For a linked clone: flatten copies what it uses of its template into its own disks, so it stands alone; template brings the template along, imported first on the other host.",
    ),
    ParamSpec::with_default(
        "discard-state",
        ParamKind::Bool,
        "false",
        "For a suspended VM: throw away its saved state (another host's QEMU can't load it), as after a power cut. Without it, a suspended VM isn't moved.",
    ),
];

/// Commands that still run on a VM that moved away: they read it, take the move back,
/// or take it off the library.
pub const ON_MOVED: &[&str] = &[
    "vm.move-back",
    "library.remove",
    "vm.open",
    "vm.delete",
    "vm.open-folder",
    "library.favorite",
];

const MOVE_IN_PARAMS: &[ParamSpec] = &[
    ParamSpec::required(
        "package",
        ParamKind::Path,
        "The package (.vmcraftpkg) another host wrote with vm.move.",
    ),
    ParamSpec::optional(
        "folder",
        ParamKind::Path,
        "The folder the VM goes to (made when missing); by default the folder new VMs go to.",
    ),
    ParamSpec::optional(
        "networks",
        ParamKind::Text { max_len: 4096 },
        "What each network the VM's adapters name becomes here, as name=action pairs separated by commas: keep (the network of that name here), create (made here from the package's definition), to:<network> (another network here) or disconnect. A network left out keeps the one of its name here when it has the same mode, else is made from the package's definition; vm.compatibility with the package says what each becomes.",
    ),
    ParamSpec::optional(
        "cpu-model",
        ParamKind::Choice(&["host", "x86-64-v2", "x86-64-v3", "x86-64-v4"]),
        "The processor model the VM gets here: host (this computer's own) or a baseline x86-64 level, which stays the same on every computer. By default the VM keeps its own. vm.compatibility with the package names the highest baseline this computer runs whole. The VM's snapshots keep theirs.",
    ),
    ParamSpec::with_default(
        "replace",
        ParamKind::Bool,
        "false",
        "When the VM moved away from here earlier and its old copy is still in the library: replace that copy (its folder is deleted, its passwords in the keyring kept). Without it, the move-in is refused.",
    ),
    ParamSpec::with_default(
        "as-regular",
        ParamKind::Bool,
        "false",
        "Bring an isolated VM in as Regular, its isolation settings kept to switch back to (vm.isolation), for a computer that can't give them or that it shouldn't hold cores on. Its snapshots keep theirs.",
    ),
];

const OVF_SOURCE: ParamSpec = ParamSpec::required(
    "source",
    ParamKind::Path,
    "The OVA file, or the OVF descriptor (.ovf) with its disks and manifest beside it, as other VM software exports them.",
);

const OVF_DEVICES: ParamSpec = ParamSpec::with_default(
    "devices",
    ParamKind::Choice(&["compatible", "virtio"]),
    "compatible",
    "compatible gives the VM devices its guest has drivers for already (SATA disks, NVMe kept; e1000e adapters for Windows); virtio gives the faster virtio devices, for guests with virtio drivers (a Linux guest made for clouds, whose kernel has no SATA driver, needs them). A Windows VM can switch to virtio later, once vmcraft's guest tools are in.",
);

const OVF_GUEST: ParamSpec = ParamSpec::optional(
    "guest",
    ParamKind::Choice(&["linux", "windows", "bsd", "other"]),
    "The guest OS family, when the package doesn't say or says wrongly.",
);

const OVF_KEEP_MACS: ParamSpec = ParamSpec::with_default(
    "keep-macs",
    ParamKind::Bool,
    "false",
    "Keep the adapters' MAC addresses from the package. Off, they get new ones, so the original and the copy can share a network.",
);

const OVF_NAME: ParamSpec = ParamSpec::optional(
    "name",
    ParamKind::Text { max_len: 100 },
    "The VM's name; by default the package's.",
);

const IMPORT_OVF_PARAMS: &[ParamSpec] = &[
    OVF_SOURCE,
    ParamSpec::optional(
        "folder",
        ParamKind::Path,
        "The folder the VM goes to (made when missing); by default the folder new VMs go to.",
    ),
    OVF_DEVICES,
    OVF_GUEST,
    OVF_KEEP_MACS,
    OVF_NAME,
];

const VMX_SOURCE: ParamSpec = ParamSpec::required(
    "source",
    ParamKind::Path,
    "The VM's .vmx file, or the folder holding it and its disks, as other VM software keeps a VM. Shut the VM down there first.",
);

const IMPORT_VMX_PARAMS: &[ParamSpec] = &[
    VMX_SOURCE,
    ParamSpec::optional(
        "folder",
        ParamKind::Path,
        "The folder the VM goes to (made when missing, outside the VM's own folder); by default the folder new VMs go to.",
    ),
    VMX_DEVICES,
    OVF_GUEST,
    OVF_KEEP_MACS,
    OVF_NAME,
];

const VMX_DEVICES: ParamSpec = ParamSpec::with_default(
    "devices",
    ParamKind::Choice(&["compatible", "virtio"]),
    "compatible",
    "compatible gives the VM devices its guest has drivers for already: a Windows guest keeps its disk controller (paravirtual SCSI, LSI SAS, NVMe or SATA) and adapter models (vmxnet3, e1000, e1000e); Linux and BSD guests get SATA disks (NVMe kept) and virtio-net. virtio gives the faster virtio devices, for guests with virtio drivers. A Windows VM can switch its adapters to virtio later, once the guest tools are in.",
);

const VMX_INFO_PARAMS: &[ParamSpec] =
    &[VMX_SOURCE, VMX_DEVICES, OVF_GUEST, OVF_KEEP_MACS, OVF_NAME];

const OVF_INFO_PARAMS: &[ParamSpec] =
    &[OVF_SOURCE, OVF_DEVICES, OVF_GUEST, OVF_KEEP_MACS, OVF_NAME];

const EXPORT_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "folder",
        ParamKind::Path,
        "The folder the OVA goes to, absolute. It is named after the VM.",
    ),
];

const COMPATIBILITY_PARAMS: &[ParamSpec] = &[
    ParamSpec::optional(
        "bundle",
        ParamKind::Path,
        "A VM in the library: what this computer gives it.",
    ),
    ParamSpec::optional(
        "package",
        ParamKind::Path,
        "A package to move in: described from its header, without unpacking it.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.move-in",
            label: "Move In from Another Host",
            description: "Moves in a VM another host wrote as a package (vm.move): unpacks it with every checksum verified, makes or maps the networks its adapters name, brings in its template when it came along (or uses the one here), and adds it to the library. MAC addresses travel unchanged. Runs as a job (job.list follows it); cancelled or failed, it leaves nothing behind. The result lists what this computer gives the VM, as vm.compatibility does.",
            shortcut: None,
            params: MOVE_IN_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(move_in),
        },
        Command {
            id: "vm.import-ovf",
            label: "Import OVA or OVF",
            description: "Imports a VM another program exported as an OVA or OVF: its processors, memory, firmware, disks, CD/DVD drive and network adapters become a vmcraft VM, every device it leaves out named in the result's rows. Every file is checked against the package's manifest when it has one; each VMDK disk is checked to be one sparse file and converted to qcow2. Adapters start on the VM's own NAT. Runs as a job (job.list follows it); cancelled or failed, it leaves nothing behind. vm.ovf-info says what the import makes before it runs.",
            shortcut: None,
            params: IMPORT_OVF_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(import_ovf),
        },
        Command {
            id: "vm.ovf-info",
            label: "Describe OVA or OVF",
            description: "Says what importing an OVA or OVF (vm.import-ovf) makes, part by part, from its descriptor alone: name, guest OS, processors, memory, disks and adapters, and each device left out. Nothing is unpacked or changed.",
            shortcut: None,
            params: OVF_INFO_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(ovf_info),
        },
        Command {
            id: "vm.import-vmx",
            label: "Import .vmx Folder",
            description: "Imports a shut-down VM that other VM software keeps in a folder with a .vmx file: its processors, memory, firmware, disks, CD/DVD drive and network adapters become a VM here, every device left out named in the result's rows. Each disk may be split into several files or based on snapshots; every file it reads must be in the VM's folder, and it is converted to qcow2 as the guest sees it now (the snapshots stay behind). Encrypted, suspended and running VMs are refused, with why. Adapters start on the VM's own NAT. The original is only read. Runs as a job (job.list follows it); cancelled or failed, it leaves nothing behind. vm.vmx-info says what the import makes before it runs.",
            shortcut: None,
            params: IMPORT_VMX_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(import_vmx),
        },
        Command {
            id: "vm.vmx-info",
            label: "Describe .vmx Folder",
            description: "Says what importing a .vmx folder (vm.import-vmx) makes, part by part: name, guest OS, processors, memory, disks and adapters, and each device left out. Every disk is checked; nothing is copied or changed.",
            shortcut: None,
            params: VMX_INFO_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(vmx_info),
        },
        Command {
            id: "vm.export-ovf",
            label: "Export to OVA",
            description: "Writes the shut-down VM as an OVA (<name>.ova) for other VM software: an OVF 1.0 descriptor, each disk as a stream-optimized VMDK written as the VM is now (its snapshots merged in; the VM keeps them), and a SHA-256 manifest. Every disk and the CD/DVD drive go on a SATA controller and the adapters become E1000 on a NAT network, MAC addresses kept; the result's rows say what was written and what stays with this VM (TPM, shared folders, USB devices). Runs as a job (job.list follows it); cancelled or failed, it leaves nothing behind.",
            shortcut: None,
            params: EXPORT_PARAMS,
            enabled: when_shut_down,
            implementation: Implementation::Ready(export_ovf),
        },
        Command {
            id: "vm.compatibility",
            label: "Compatibility",
            description: "Says what this computer gives a VM, need by need (architecture, machine version, firmware, TPM, processor model, clipboard, USB devices, shared folders, network speed, networks, saved memory, and each isolation setting: dedicated cores, memory near its cores, huge pages, cache share, CPU weight and limit, disk limits, SR-IOV): ok, note, off (the VM runs without it) or blocks (it can't start), each with the reason. Give bundle for a VM here, or package for one to move in: then also its template, its networks and what each becomes here, and any copy of it already here.",
            shortcut: None,
            params: COMPATIBILITY_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(compatibility),
        },
        Command {
            id: "vm.move",
            label: "Move to Another Host",
            description: "Writes the shut-down VM, snapshots included, as one checksummed package (<name>.vmcraftpkg) in a folder you choose, for importing on another host. A linked clone is flattened or brings its template. Runs as a job (job.list follows it). The VM stays here, marked moved away: it can't start or change, so two copies never run with one MAC address, until you take the move back (vm.move-back) or remove it from the library and delete its folder.",
            shortcut: None,
            params: MOVE_PARAMS,
            enabled: when_shut_down,
            implementation: Implementation::Ready(move_vm),
        },
        Command {
            id: "vm.move-back",
            label: "Take Move Back",
            description: "Makes a VM that moved away this host's again, so it starts and changes here. Only if the other host doesn't run it: both copies have the same MAC addresses. The package is kept.",
            shortcut: None,
            params: &[BUNDLE],
            enabled: when_moved,
            implementation: Implementation::Ready(move_back),
        },
    ]
}

/// Refuses a command on a VM that moved away, unless it only reads it or is one of
/// [`ON_MOVED`].
pub fn moved_away(id: &str, arguments: &Map<String, Value>) -> Result<(), String> {
    if id.starts_with("job.") || super::READS_ONLY.contains(&id) || ON_MOVED.contains(&id) {
        return Ok(());
    }
    let Some(bundle) = arguments.get("bundle").and_then(Value::as_str) else {
        return Ok(());
    };
    if bundle::is_moved_away(Path::new(bundle)) {
        return Err(MOVED.into());
    }
    Ok(())
}

/// Why a VM that moved away can't be used.
pub const MOVED: &str = "The VM has moved to another host. Take the move back to use it here, or remove it from the library.";

fn when_shut_down(engine: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match vm_id(arguments) {
        Some(id) if engine.is_running(&id) => Err("Shut the VM down first.".into()),
        Some(id) if engine.is_running_elsewhere(&id) => Err(ELSEWHERE.into()),
        _ => Ok(()),
    }
}

fn when_moved(_: &Engine, arguments: &Map<String, Value>) -> Result<(), String> {
    match arguments.get("bundle").and_then(Value::as_str) {
        Some(bundle) if !bundle::is_moved_away(Path::new(bundle)) => {
            Err("The VM hasn't moved away.".into())
        }
        _ => Ok(()),
    }
}

fn move_vm(engine: &mut Engine, params: &Params) -> Output {
    let (bundle, _) = open_repaired(engine, params)?;
    if let Some(why) = crate::encryption::blocker(bundle.spec()) {
        return Err(CommandError::Disabled(why.into()));
    }
    let folder = params
        .path("folder")
        .ok_or_else(|| CommandError::Failed("folder is required".into()))?;
    let linked = match params.text("linked") {
        Some("template") => Linked::BringTemplate,
        _ => Linked::Flatten,
    };
    let discard = params.flag("discard-state").unwrap_or(false);
    let plan = plan(
        &bundle,
        &folder,
        linked,
        discard,
        &engine.host.library,
        &engine.host.networks,
        engine.host.qemu_img.as_deref(),
        package::Origin {
            qemu: engine.host.qemu_version,
            cpu: logging::host::Facts::read().cpu,
            memory_saved_by: None,
        },
    )
    .map_err(CommandError::Disabled)?;
    let package = plan.destination.clone();
    let label = format!("Moving {}", plan.name());
    let job = engine
        .jobs()
        .start(
            "vm.move",
            label,
            Some(bundle.root()),
            Box::new(move |ticket| {
                let written = plan.run(ticket)?;
                Ok(Outcome::Finish(written.finish()))
            }),
        )
        .map_err(CommandError::Disabled)?;
    Ok(json!({"job": job.id(), "package": package}))
}

fn move_back(_: &mut Engine, params: &Params) -> Output {
    let path = params
        .path("bundle")
        .ok_or_else(|| CommandError::Failed("bundle is required".into()))?;
    let bundle = Bundle::open(&path).map_err(CommandError::failed)?;
    let Some(moved) = bundle.moved_away().map_err(CommandError::failed)? else {
        return Err(CommandError::Disabled("The VM hasn't moved away.".into()));
    };
    bundle.clear_moved_away().map_err(CommandError::failed)?;
    log::info!("VM {}: the move was taken back", bundle.spec().name);
    Ok(json!({"moved_back": true, "package": moved.package}))
}

fn move_in(engine: &mut Engine, params: &Params) -> Output {
    let package = params
        .path("package")
        .ok_or_else(|| CommandError::Failed("package is required".into()))?;
    let folder = params
        .path("folder")
        .unwrap_or_else(|| engine.host.vm_folder.clone());
    let actions = match params.text("networks") {
        Some(text) => move_in::parse_actions(text)
            .map_err(|why| CommandError::BadArguments(vec![format!("networks: {why}")]))?,
        None => Default::default(),
    };
    let replace = params.flag("replace").unwrap_or(false);
    let cpu_model = params.text("cpu-model").map(str::to_owned);
    let as_regular = params.flag("as-regular").unwrap_or(false);
    let plan = move_in::plan(
        &engine.host,
        &package,
        &folder,
        actions,
        replace,
        cpu_model,
        as_regular,
    )
    .map_err(CommandError::Disabled)?;
    let label = format!("Moving in {}", plan.name());
    let job = engine
        .jobs()
        .start(
            "vm.move-in",
            label,
            None,
            Box::new(move |ticket| {
                let unpacked = plan.run(ticket)?;
                Ok(Outcome::Finish(unpacked.finish()))
            }),
        )
        .map_err(CommandError::Disabled)?;
    Ok(json!({"job": job.id()}))
}

fn ovf_choices(params: &Params) -> import_ovf::Choices {
    import_ovf::Choices {
        devices: params
            .text("devices")
            .and_then(import_ovf::Devices::parse)
            .unwrap_or(import_ovf::Devices::Compatible),
        guest: params.text("guest").map(|g| match g {
            "windows" => spec::GuestFamily::Windows,
            "bsd" => spec::GuestFamily::Bsd,
            "other" => spec::GuestFamily::Other,
            _ => spec::GuestFamily::Linux,
        }),
        keep_macs: params.flag("keep-macs").unwrap_or(false),
        name: params.text("name").map(str::to_owned),
    }
}

fn import_ovf(engine: &mut Engine, params: &Params) -> Output {
    let source = params
        .path("source")
        .ok_or_else(|| CommandError::Failed("source is required".into()))?;
    let folder = params
        .path("folder")
        .unwrap_or_else(|| engine.host.vm_folder.clone());
    let machine = super::vm::chosen_machine(&engine.host, None)?;
    let plan = import_ovf::plan(
        &engine.host,
        &source,
        &folder,
        &ovf_choices(params),
        crate::host::version_text(machine),
    )
    .map_err(CommandError::Disabled)?;
    let label = format!("Importing {}", plan.name());
    let job = engine
        .jobs()
        .start(
            "vm.import-ovf",
            label,
            None,
            Box::new(move |ticket| {
                let built = plan.run(ticket)?;
                Ok(Outcome::Finish(built.finish()))
            }),
        )
        .map_err(CommandError::Disabled)?;
    Ok(json!({"job": job.id()}))
}

fn import_vmx(engine: &mut Engine, params: &Params) -> Output {
    let source = params
        .path("source")
        .ok_or_else(|| CommandError::Failed("source is required".into()))?;
    let folder = params
        .path("folder")
        .unwrap_or_else(|| engine.host.vm_folder.clone());
    let machine = super::vm::chosen_machine(&engine.host, None)?;
    let plan = import_vmx::plan(
        &engine.host,
        &source,
        &folder,
        &ovf_choices(params),
        crate::host::version_text(machine),
    )
    .map_err(CommandError::Disabled)?;
    let label = format!("Importing {}", plan.name());
    let job = engine
        .jobs()
        .start(
            "vm.import-vmx",
            label,
            None,
            Box::new(move |ticket| {
                let built = plan.run(ticket)?;
                Ok(Outcome::Finish(built.finish()))
            }),
        )
        .map_err(CommandError::Disabled)?;
    Ok(json!({"job": job.id()}))
}

fn vmx_info(_: &mut Engine, params: &Params) -> Output {
    let source = params
        .path("source")
        .ok_or_else(|| CommandError::Failed("source is required".into()))?;
    import_vmx::describe(&source, &ovf_choices(params)).map_err(CommandError::Disabled)
}

fn export_ovf(engine: &mut Engine, params: &Params) -> Output {
    let (bundle, _) = open_repaired(engine, params)?;
    if let Some(why) = crate::encryption::blocker(bundle.spec()) {
        return Err(CommandError::Disabled(why.into()));
    }
    let folder = params
        .path("folder")
        .ok_or_else(|| CommandError::Failed("folder is required".into()))?;
    let plan = export_ova::plan(
        &bundle,
        &folder,
        &engine.host.library,
        engine.host.qemu_img.as_deref(),
    )
    .map_err(CommandError::Disabled)?;
    let ova = plan.destination.clone();
    let rows = plan.rows.clone();
    let label = format!("Exporting {}", plan.name());
    let job = engine
        .jobs()
        .start(
            "vm.export-ovf",
            label,
            Some(bundle.root()),
            Box::new(move |ticket| Ok(Outcome::Done(plan.run(ticket)?))),
        )
        .map_err(CommandError::Disabled)?;
    Ok(json!({"job": job.id(), "ova": ova, "rows": rows}))
}

fn ovf_info(_: &mut Engine, params: &Params) -> Output {
    let source = params
        .path("source")
        .ok_or_else(|| CommandError::Failed("source is required".into()))?;
    import_ovf::describe(&source, &ovf_choices(params)).map_err(CommandError::Disabled)
}

fn compatibility(engine: &mut Engine, params: &Params) -> Output {
    match (params.path("bundle"), params.path("package")) {
        (Some(path), None) => {
            let bundle = Bundle::open(&path).map_err(CommandError::failed)?;
            let spec = bundle.spec();
            let networks =
                net::Networks::load(&engine.host.networks).map_err(CommandError::failed)?;
            let facts = compat::Facts {
                origin_cpu: None,
                memory_saved_by: bundle
                    .snapshots()
                    .map_err(CommandError::failed)?
                    .snapshots()
                    .iter()
                    .filter(|s| s.memory)
                    .filter_map(|s| s.qemu)
                    .max(),
                suspended_by: bundle
                    .suspended()
                    .map_err(CommandError::failed)?
                    .map(|info| info.qemu),
                read_only_shares: move_in::read_only_shares(&engine.host, spec),
            };
            let rows = compat::check(&engine.host, spec, Some(&networks), &facts);
            Ok(json!({"starts": compat::starts(&rows), "rows": rows}))
        }
        (None, Some(package)) => {
            move_in::describe(&engine.host, &package).map_err(CommandError::Disabled)
        }
        _ => Err(CommandError::BadArguments(vec![
            "give bundle or package, not both".into(),
        ])),
    }
}
