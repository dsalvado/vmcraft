//! Moving a VM in from another host (M7.4): a package ([`package`]) unpacked, verified
//! and placed in a folder of the library.
//!
//! [`describe`] reads only the package's header: the VM, its template, the networks its
//! adapters name and what this host does about each, and [`crate::compat`]'s rows for
//! its settings. [`plan`] runs under the engine and decides everything that can be
//! decided before unpacking: where the VM goes, what each network becomes, whether a
//! template comes along or is here already, and whether a copy of the VM that moved
//! away from here is replaced. [`Plan::run`] unpacks on a job's thread, every checksum
//! verified, and opens what it unpacked as bundles. Its last step, [`Unpacked::finish`],
//! runs under the engine: it makes the networks the package defines, points the
//! adapters (now and in every snapshot) at their networks here, places the template and
//! the VM, and adds them to the library. A move-in cancelled or failed at any step
//! leaves nothing behind. MAC addresses and everything else in the spec travel
//! unchanged.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use bundle::{Bundle, SPEC_FILE, snapshots::snapshot_folder};
use net::{Mode, Network, Networks};
use package::{Header, Part};
use serde_json::{Value, json};
use spec::{NetworkAttachment, VmSpec};
use uuid::Uuid;

use crate::compat::{self, Facts, Row};
use crate::host::Host;
use crate::jobs::Ticket;
use crate::library::{Entry, Library};
use crate::linked::{CloneRecord, recorded_clones, save_clones};

/// `to:nat`: the VM's own NAT, which needs nothing of this computer. No network can have
/// the name ([`net::RESERVED_NAMES`]).
const OWN_NAT: &str = "nat";

/// What one of the package's networks becomes here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// The network of the same name here.
    Keep,
    /// Made here from the package's definition.
    Create,
    /// Another network here, or the VM's own NAT ([`OWN_NAT`]).
    To(String),
    /// The adapters on it are disconnected.
    Disconnect,
}

impl Action {
    /// `keep`, `create`, `disconnect` or `to:<network>`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "keep" => Some(Self::Keep),
            "create" => Some(Self::Create),
            "disconnect" => Some(Self::Disconnect),
            _ => text
                .strip_prefix("to:")
                .filter(|name| spec::is_network_name(name))
                .map(|name| Self::To(name.to_owned())),
        }
    }

    fn word(&self) -> String {
        match self {
            Self::Keep => "keep".into(),
            Self::Create => "create".into(),
            Self::To(name) => format!("to:{name}"),
            Self::Disconnect => "disconnect".into(),
        }
    }
}

/// Parses `name=action,name=action` ([`Action::parse`]).
pub fn parse_actions(text: &str) -> Result<BTreeMap<String, Action>, String> {
    let mut actions = BTreeMap::new();
    for pair in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, action) = pair
            .split_once('=')
            .ok_or_else(|| format!("{pair:?} isn't name=action"))?;
        let action = Action::parse(action.trim())
            .ok_or_else(|| format!("{action:?} isn't keep, create, disconnect or to:<network>"))?;
        if actions.insert(name.trim().to_owned(), action).is_some() {
            return Err(format!("the network {name} is given twice"));
        }
    }
    Ok(actions)
}

/// The networks the adapters of `spec` name, with the mode each expects.
fn named(spec: &VmSpec) -> BTreeMap<String, Option<Mode>> {
    spec.nics
        .iter()
        .filter_map(|nic| {
            nic.network
                .network()
                .map(|name| (name.to_owned(), compat::mode_of(&nic.network)))
        })
        .collect()
}

/// What a network becomes when the caller didn't say: the network of that name here
/// when its mode is the one expected, else made here when the package defines it.
fn default_action(
    name: &str,
    expected: Option<Mode>,
    defined: Option<&Network>,
    here: &Networks,
) -> Result<Action, String> {
    match here.get(name) {
        Some(network) if expected.is_none_or(|mode| mode == network.mode) => Ok(Action::Keep),
        Some(network) => Err(format!(
            "The network {name} is {} here, not {} as on the other computer: choose another network for it, or disconnect it.",
            network.mode.as_str(),
            expected.map_or("the same", Mode::as_str)
        )),
        None if defined.is_some() => Ok(Action::Create),
        None => Err(format!(
            "The network {name} isn't on this computer, and the package doesn't define it: choose a network for it, or disconnect it."
        )),
    }
}

/// Checks `action` for the network `name`; the error says what is wrong.
fn check_action(
    name: &str,
    action: &Action,
    defined: Option<&Network>,
    here: &Networks,
) -> Result<(), String> {
    match action {
        Action::Keep if here.get(name).is_none() => Err(format!(
            "There is no network {name} here to keep: create it, choose another, or disconnect it."
        )),
        Action::Create if here.get(name).is_some() => Err(format!(
            "A network {name} is here already: keep it, or choose another."
        )),
        Action::Create if defined.is_none() => Err(format!(
            "The package doesn't define the network {name}, so it can't be made here: choose another, or disconnect it."
        )),
        Action::To(target) if target != OWN_NAT && here.get(target).is_none() => {
            Err(format!("There is no network {target} here."))
        }
        _ => Ok(()),
    }
}

/// The network a package defines, made for this host: a bridged network's host adapter
/// is dropped when this computer has none of that name, so vmcraft picks the adapter
/// with the default route.
fn for_this_host(network: &Network, sysfs: &Path) -> (Network, bool) {
    let mut network = network.clone();
    let dropped = network
        .host_adapter
        .as_ref()
        .is_some_and(|adapter| !sysfs.join("class/net").join(adapter).exists());
    if dropped {
        network.host_adapter = None;
    }
    (network, dropped)
}

/// What a network's adapters are attached to once it is decided.
fn attachment(name: &str, action: &Action, here: &Networks) -> Option<NetworkAttachment> {
    let target = match action {
        Action::To(own) if own == OWN_NAT => {
            return Some(NetworkAttachment::Nat {
                forwards: Vec::new(),
            });
        }
        Action::Keep | Action::Create => name,
        Action::To(target) => target.as_str(),
        Action::Disconnect => return Some(NetworkAttachment::Disconnected {}),
    };
    let network = target.to_owned();
    Some(match here.get(target)?.mode {
        Mode::Nat => NetworkAttachment::NatNetwork {
            network,
            forwards: Vec::new(),
        },
        Mode::HostOnly => NetworkAttachment::HostOnly { network },
        Mode::Private => NetworkAttachment::Private { network },
        Mode::Bridged => NetworkAttachment::Bridged { network },
    })
}

/// The spec in a package's header, read as this version reads specs.
fn header_spec(header: &Header) -> Result<VmSpec, String> {
    let value = header
        .spec
        .as_ref()
        .ok_or("The package was made before packages described their VM; it can still be moved in, but can't be checked first.")?;
    let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
    VmSpec::from_json(&text).map_err(|e| format!("The VM's settings can't be read: {e}"))
}

/// The VM with the package's VM's id already in the library, and whether it moved away.
fn already_here(library: &Path, id: Uuid) -> Result<Option<(PathBuf, bool)>, String> {
    let entries = Library::load(library).map_err(|e| e.to_string())?;
    Ok(entries
        .entries()
        .iter()
        .filter(|entry| entry.id == id)
        .find_map(|entry| {
            Bundle::open(&entry.bundle)
                .ok()
                .filter(|bundle| bundle.spec().id == id)
                .map(|bundle| {
                    (
                        bundle.root().to_owned(),
                        bundle::is_moved_away(bundle.root()),
                    )
                })
        }))
}

/// Describes the package at `path` from its header alone: the VM, the template, each
/// network and what it becomes here, the copy already here, and the compatibility rows.
pub fn describe(host: &Host, path: &Path) -> Result<Value, String> {
    let header = package::peek(path).map_err(|e| e.to_string())?;
    let here = Networks::load(&host.networks).map_err(|e| e.to_string())?;
    let spec = header_spec(&header);
    let origin = header.origin.clone().unwrap_or_default();
    let rows = match &spec {
        Ok(spec) => compat::check(
            host,
            spec,
            None,
            &Facts {
                origin_cpu: origin.cpu.clone(),
                memory_saved_by: origin.memory_saved_by,
                suspended_by: None,
                read_only_shares: read_only_shares(host, spec),
            },
        ),
        Err(why) => vec![Row {
            item: "Settings",
            state: compat::State::Blocks,
            detail: why.clone(),
        }],
    };
    let mut networks = Vec::new();
    let expected = spec.as_ref().map(named).unwrap_or_default();
    let mut names: BTreeSet<String> = header.networks.iter().map(|n| n.name.clone()).collect();
    names.extend(expected.keys().cloned());
    for name in &names {
        let defined = header.networks.iter().find(|n| n.name == *name);
        let wanted = expected.get(name).copied().flatten();
        let (default, problem) =
            match default_action(name, wanted.or(defined.map(|n| n.mode)), defined, &here) {
                Ok(action) => (Some(action.word()), None),
                Err(why) => (None, Some(why)),
            };
        networks.push(json!({
            "name": name,
            "mode": wanted.or(defined.map(|n| n.mode)).map(Mode::as_str),
            "defined": defined.is_some(),
            "here": here.get(name).map(|n| n.mode.as_str()),
            "default": default,
            "problem": problem,
        }));
    }
    let template = header.template.as_ref().map(|item| {
        json!({
            "id": item.id,
            "name": item.name,
            "here": crate::linked::find(&host.library, item.id).is_ok(),
        })
    });
    let copy = already_here(&host.library, header.vm.id)?
        .map(|(bundle, moved)| json!({"bundle": bundle, "moved_away": moved}));
    Ok(json!({
        "vm": {"id": header.vm.id, "name": header.vm.name},
        "template": template,
        "files": header.files,
        "bytes": header.bytes,
        "origin": {"qemu": origin.qemu.map(crate::host::version_text), "cpu": origin.cpu},
        "networks": networks,
        "already_here": copy,
        "cpu_model": spec.as_ref().ok().map(|s| s.cpu.model.clone()),
        "best_baseline": host.best_baseline(),
        "rows": rows,
        "starts": compat::starts(&rows),
    }))
}

/// Whether virtiofsd here shares read-only, asked only when the VM has a read-only folder.
pub fn read_only_shares(host: &Host, spec: &VmSpec) -> Option<bool> {
    let program = host.virtiofsd.as_deref()?;
    spec.shared_folders
        .iter()
        .any(|f| f.read_only)
        .then(|| crate::launcher::virtiofsd_offers_read_only(program))
}

/// A move-in worked out under the engine, ready to run.
#[derive(Debug)]
pub struct Plan {
    package: PathBuf,
    /// The folder the VM (and its template) go to.
    folder: PathBuf,
    staging: PathBuf,
    header: Header,
    /// What each network the package names becomes.
    actions: BTreeMap<String, Action>,
    /// The package's template is here already, at this bundle.
    template_here: Option<PathBuf>,
    /// The copy of the VM that moved away from here, to be replaced.
    replace: Option<PathBuf>,
    /// The processor model the VM gets here, when asked.
    cpu_model: Option<String>,
    /// The VM comes in as Regular, its isolation settings kept to switch back to.
    as_regular: bool,
}

/// Checks that the package at `package` can move into `folder` (made when missing) and
/// works it out: `asked` says what some networks become (the rest get
/// [`default_action`]), and `replace` lets a copy of the VM that moved away from here be
/// replaced. Errors are sentences for the user.
pub fn plan(
    host: &Host,
    package: &Path,
    folder: &Path,
    asked: BTreeMap<String, Action>,
    replace: bool,
    cpu_model: Option<String>,
    as_regular: bool,
) -> Result<Plan, String> {
    let header = package::peek(package).map_err(|e| e.to_string())?;
    let spec = match header_spec(&header) {
        Ok(spec) => Some(spec),
        // A package from before headers carried the spec: checked once unpacked.
        Err(_) if header.spec.is_none() => None,
        Err(why) => return Err(why),
    };
    if cpu_model.as_deref().is_some_and(|m| m != "host") && header.vm.arch != spec::Arch::X86_64 {
        return Err("Baseline processor models are x86-64 levels; this VM isn't x86-64.".into());
    }
    if spec.as_ref().is_some_and(|s| s.id != header.vm.id) {
        return Err("The package is damaged: its header describes another VM.".into());
    }

    let replace = match already_here(&host.library, header.vm.id)? {
        None => None,
        Some((bundle, true)) if replace => Some(bundle),
        Some((bundle, true)) => {
            return Err(format!(
                "This VM moved away from here earlier, and its old copy is still in the library ({}). Replace the old copy with the package's, or take the move back instead.",
                bundle.display()
            ));
        }
        Some((bundle, false)) => {
            return Err(format!(
                "This VM is in the library already ({}). Two copies would share their MAC addresses: remove or delete that one first.",
                bundle.display()
            ));
        }
    };

    // Each network the package names, decided now; checked again at the last step.
    let here = Networks::load(&host.networks).map_err(|e| e.to_string())?;
    let expected = spec.as_ref().map(named).unwrap_or_default();
    let mut names: BTreeSet<String> = header.networks.iter().map(|n| n.name.clone()).collect();
    names.extend(expected.keys().cloned());
    if let Some(unknown) = asked.keys().find(|name| !names.contains(*name)) {
        return Err(format!(
            "The package's VM isn't on a network named {unknown}."
        ));
    }
    let mut actions = BTreeMap::new();
    let mut trial = here.clone();
    for name in &names {
        let defined = header.networks.iter().find(|n| n.name == *name);
        let mode = expected
            .get(name)
            .copied()
            .flatten()
            .or(defined.map(|n| n.mode));
        let action = match asked.get(name) {
            Some(action) => action.clone(),
            None => default_action(name, mode, defined, &here)?,
        };
        check_action(name, &action, defined, &here)?;
        if let (Action::Create, Some(defined)) = (&action, defined) {
            let (network, _) = for_this_host(defined, &host.sysfs);
            trial.add(network).map_err(|e| {
                format!("The network {name} can't be made here ({e}): choose another network for it, or disconnect it.")
            })?;
        }
        actions.insert(name.clone(), action);
    }

    let template_here = match &header.template {
        Some(item) => crate::linked::find(&host.library, item.id)
            .ok()
            .map(|bundle| bundle.root().to_owned()),
        None => None,
    };
    if header.template.is_none()
        && let Some(spec) = &spec
        && let Some(disk) = spec.disks.iter().find_map(|d| d.base.as_ref())
        && crate::linked::find(&host.library, disk.template).is_err()
    {
        return Err("The VM is a linked clone, and its template is neither in the package nor here: move it again, flattened or with its template.".into());
    }

    fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    if !folder.is_dir() {
        return Err(format!("{} isn't a folder.", folder.display()));
    }
    let staging = folder.join(format!(".moving-in-{}", Uuid::new_v4().simple()));
    Ok(Plan {
        package: package.to_owned(),
        folder: folder.to_owned(),
        staging,
        header,
        actions,
        template_here,
        replace,
        cpu_model,
        as_regular,
    })
}

/// Removes the staging folder however the move-in ends.
#[derive(Debug)]
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What the work hands its last step.
#[derive(Debug)]
pub struct Unpacked {
    staging: Staging,
    folder: PathBuf,
    header: Header,
    actions: BTreeMap<String, Action>,
    template_here: Option<PathBuf>,
    replace: Option<PathBuf>,
    cpu_model: Option<String>,
    as_regular: bool,
}

impl Plan {
    /// The VM's name, for the job's label.
    pub fn name(&self) -> &str {
        &self.header.vm.name
    }

    /// Unpacks and verifies the package, reporting through `ticket`. On failure or
    /// cancel, nothing is left behind.
    pub fn run(self, ticket: &Ticket) -> Result<Unpacked, String> {
        if ticket.cancelled() {
            return Err("cancelled".into());
        }
        ticket.phase("Unpacking and checking", Some(self.header.bytes));
        let unpacked = package::extract(&self.package, &self.staging, &mut |done| {
            ticket.progress(done)
        })
        .map_err(|e| e.to_string())?;
        let staging = Staging(self.staging);
        if unpacked.header != self.header {
            return Err("The package changed while it was being moved in.".into());
        }
        let vm = Bundle::open(&staging.0.join(Part::Vm.folder())).map_err(|e| e.to_string())?;
        if vm.spec().id != self.header.vm.id || vm.spec().arch != self.header.vm.arch {
            return Err("The package is damaged: its header describes another VM.".into());
        }
        if let Some(item) = &self.header.template {
            let template = Bundle::open(&staging.0.join(Part::Template.folder()))
                .map_err(|e| format!("The template: {e}"))?;
            if template.spec().id != item.id || !template.spec().template {
                return Err(
                    "The package is damaged: its template isn't the one its header names.".into(),
                );
            }
            template
                .verify_files()
                .map_err(|e| format!("The template: {e}"))?;
        }
        if ticket.cancelled() {
            return Err("cancelled".into());
        }
        Ok(Unpacked {
            staging,
            folder: self.folder,
            header: self.header,
            actions: self.actions,
            template_here: self.template_here,
            replace: self.replace,
            cpu_model: self.cpu_model,
            as_regular: self.as_regular,
        })
    }
}

/// `<folder>/<name>.vmcraft`, or `<name> 2.vmcraft` and so on when taken.
pub(crate) fn free_folder(folder: &Path, name: &str) -> Result<PathBuf, String> {
    for n in 1..100 {
        let candidate = if n == 1 {
            bundle::folder_name_for(name)
        } else {
            bundle::folder_name_for(&format!("{name} {n}"))
        };
        let path = folder.join(candidate);
        if path.symlink_metadata().is_err() {
            return Ok(path);
        }
    }
    Err(format!(
        "{} holds too many VMs named {name}.",
        folder.display()
    ))
}

/// Points the adapters of `spec` at their networks here; true when it changed.
fn remap(spec: &mut VmSpec, attachments: &BTreeMap<String, NetworkAttachment>) -> bool {
    let mut changed = false;
    for nic in &mut spec.nics {
        let Some(name) = nic.network.network() else {
            continue;
        };
        if let Some(attachment) = attachments.get(name) {
            // Its port forwards stay where the new network has them too.
            let attachment = attachment.clone().keeping_forwards(&nic.network);
            if attachment != nic.network {
                nic.network = attachment;
                changed = true;
            }
        }
    }
    changed
}

/// Moves `from` to `to`, a new path; nothing is replaced.
pub(crate) fn place(from: &Path, to: &Path) -> Result<(), String> {
    if to.symlink_metadata().is_ok() {
        return Err(format!("{} exists already.", to.display()));
    }
    fs::rename(from, to).map_err(|e| format!("{}: {e}", to.display()))
}

impl Unpacked {
    /// The last step, under the engine: networks, template, VM, library. Dropped
    /// without running (a cancelled job), it removes what was unpacked.
    pub fn finish(self) -> crate::jobs::Finish {
        Box::new(move |engine: &mut crate::Engine| self.settle(engine))
    }

    fn settle(self, engine: &mut crate::Engine) -> Result<Value, String> {
        let host = &engine.host;
        let id = self.header.vm.id;
        // Checked again: the library may have changed while the package was unpacked.
        match already_here(&host.library, id)? {
            None => {}
            Some((bundle, true)) if self.replace.as_deref() == Some(bundle.as_path()) => {}
            Some((bundle, _)) => {
                return Err(format!(
                    "A copy of this VM came into the library while the package was unpacked ({}); nothing was moved in.",
                    bundle.display()
                ));
            }
        }
        if let Some(old) = &self.replace
            && (engine.is_running(&id) || engine.is_running_elsewhere(&id))
        {
            return Err(format!(
                "The old copy ({}) is running; nothing was moved in.",
                old.display()
            ));
        }

        // The networks: made, then each adapter pointed at its network here.
        let mut created = Vec::new();
        let mut adapters_dropped = Vec::new();
        let creating: Vec<Network> = self
            .actions
            .iter()
            .filter(|(_, action)| **action == Action::Create)
            .filter_map(|(name, _)| self.header.networks.iter().find(|n| n.name == *name))
            .map(|network| {
                let (made, dropped) = for_this_host(network, &host.sysfs);
                if dropped {
                    adapters_dropped.push(made.name.clone());
                }
                made
            })
            .collect();
        let here = Networks::update(&host.networks, |networks| {
            for network in &creating {
                if networks.get(&network.name).is_none() {
                    networks.add(network.clone())?;
                    created.push(network.name.clone());
                }
            }
            Ok(networks.clone())
        })
        .map_err(|e| format!("The networks couldn't be made: {e}"))?;
        let mut attachments = BTreeMap::new();
        for (name, action) in &self.actions {
            let attachment = attachment(name, action, &here)
                .ok_or_else(|| format!("The network {name} is no longer here."))?;
            attachments.insert(name.clone(), attachment);
        }

        let vm_staged = self.staging.0.join(Part::Vm.folder());
        let mut vm = Bundle::open(&vm_staged).map_err(|e| e.to_string())?;
        for (name, expected) in named(vm.spec()) {
            if let std::collections::btree_map::Entry::Vacant(slot) = attachments.entry(name) {
                // Named only in the bundle, not in the header: decided the default way.
                let action = default_action(slot.key(), expected, None, &here)?;
                if let Some(attachment) = attachment(slot.key(), &action, &here) {
                    slot.insert(attachment);
                }
            }
        }
        let mut spec = vm.spec().clone();
        let mut changed = remap(&mut spec, &attachments);
        if let Some(model) = &self.cpu_model
            && *model != spec.cpu.model
        {
            spec.cpu.model.clone_from(model);
            changed = true;
        }
        if self.as_regular && spec.isolation.preset() != spec::Preset::Regular {
            spec.isolation.to_regular();
            changed = true;
        }
        if changed {
            vm.save_spec(spec).map_err(|e| e.to_string())?;
        }
        let tree = vm.snapshots().map_err(|e| e.to_string())?;
        for snapshot in tree.snapshots() {
            let mut frozen = vm.snapshot_spec(snapshot.id).map_err(|e| e.to_string())?;
            if remap(&mut frozen, &attachments) {
                let path = snapshot_folder(snapshot.id)
                    .map(|folder| vm_staged.join(folder.as_str()).join(SPEC_FILE))
                    .ok_or("a snapshot's folder name is invalid")?;
                let mut text = frozen.to_json().map_err(|e| e.to_string())?;
                text.push('\n');
                fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }

        // The template, then the VM.
        let mut library = Library::load(&host.library).map_err(|e| e.to_string())?;
        let mut placed_template = None;
        let template_root = match (&self.header.template, &self.template_here) {
            (Some(_), Some(here)) => Some(here.clone()),
            (Some(item), None) => {
                let to = free_folder(&self.folder, &item.name)?;
                place(&self.staging.0.join(Part::Template.folder()), &to)?;
                placed_template = Some(to.clone());
                Some(to)
            }
            (None, _) => None,
        };
        // The old copy steps aside, so the VM can take its folder name.
        let aside = match &self.replace {
            Some(old) => {
                let real = fs::symlink_metadata(old).is_ok_and(|m| m.is_dir());
                if !real {
                    return Err(format!(
                        "The old copy ({}) isn't a folder; nothing was moved in.",
                        old.display()
                    ));
                }
                let name = old
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("the old copy's folder has no name")?;
                let aside = old.with_file_name(format!(".{name}.replaced"));
                place(old, &aside)?;
                Some((old.clone(), aside))
            }
            None => None,
        };
        let to = match free_folder(&self.folder, &self.header.vm.name)
            .and_then(|to| place(&vm_staged, &to).map(|()| to))
        {
            Ok(to) => to,
            Err(why) => {
                if let Some((old, aside)) = &aside {
                    let _ = fs::rename(aside, old);
                }
                if let Some(template) = &placed_template {
                    let _ = fs::rename(template, self.staging.0.join(Part::Template.folder()));
                }
                return Err(why);
            }
        };
        let bundle = Bundle::open(&to).map_err(|e| e.to_string())?;

        if let Some(template) = &placed_template {
            let opened = Bundle::open(template).map_err(|e| e.to_string())?;
            library.add(entry(&opened)).map_err(|e| e.to_string())?;
        }
        if let Some((old, aside)) = &aside {
            let canonical = fs::canonicalize(old).unwrap_or_else(|_| old.clone());
            library.remove(old);
            library.remove(&canonical);
            let _ = fs::remove_dir_all(aside);
        }
        library.add(entry(&bundle)).map_err(|e| e.to_string())?;
        library.save(&host.library).map_err(|e| e.to_string())?;

        let mut warnings = Vec::new();
        if let Some(root) = &template_root {
            match record_clone(root, id, bundle.root()) {
                Ok(()) => {}
                Err(why) => warnings.push(format!(
                    "The template didn't record its new linked clone ({why}); it may be deleted while the clone needs it."
                )),
            }
        }
        if let Err(e) = crate::linked::full_chains(&bundle, &host.library) {
            warnings.push(format!("The VM's disks can't be found whole: {e}"));
        }
        for name in &adapters_dropped {
            warnings.push(format!(
                "The bridged network {name} used a host adapter this computer doesn't have: it now uses the one with the default route."
            ));
        }
        let rows = compat::check(
            host,
            bundle.spec(),
            Some(&here),
            &Facts {
                origin_cpu: self.header.origin.as_ref().and_then(|o| o.cpu.clone()),
                memory_saved_by: self.header.origin.as_ref().and_then(|o| o.memory_saved_by),
                suspended_by: None,
                read_only_shares: read_only_shares(host, bundle.spec()),
            },
        );
        log::info!(
            "VM {} moved in to {}",
            bundle.spec().name,
            bundle.root().display()
        );
        let networks: Vec<Value> = self
            .actions
            .iter()
            .map(|(name, action)| json!({"name": name, "action": action.word()}))
            .collect();
        Ok(json!({
            "bundle": bundle.root(),
            "id": id,
            "name": bundle.spec().name,
            "template": template_root,
            "template_added": placed_template.is_some(),
            "replaced": self.replace,
            "networks": networks,
            "created_networks": created,
            "rows": rows,
            "starts": compat::starts(&rows),
            "warnings": warnings,
        }))
    }
}

pub(crate) fn entry(bundle: &Bundle) -> Entry {
    Entry {
        bundle: fs::canonicalize(bundle.root()).unwrap_or_else(|_| bundle.root().to_owned()),
        id: bundle.spec().id,
        name: bundle.spec().name.clone(),
        favorite: false,
    }
}

/// Adds the clone `id` at `clone` to the template's record (or moves its entry there).
fn record_clone(template: &Path, id: Uuid, clone: &Path) -> Result<(), String> {
    let template = Bundle::open(template).map_err(|e| e.to_string())?;
    let _lock = template.lock().map_err(|e| e.to_string())?;
    let mut clones = recorded_clones(&template).map_err(|e| e.to_string())?;
    clones.retain(|record| record.id != id);
    clones.push(CloneRecord {
        id,
        bundle: clone.to_owned(),
    });
    save_clones(&template, clones).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
