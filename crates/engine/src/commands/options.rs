//! Settings › Options (UI.8): the guest OS and firmware of a shut-down VM, and the
//! options of how vmcraft treats a VM (power on and off, automatic snapshots, drag
//! and drop, the guest's clock), with what the engine does about them: after a VM
//! stops, and on its periodic look at the running VMs ([`tick`]).

use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bundle::Bundle;
use serde_json::{Map, Value, json};
use spec::{AutoSnapshots, Firmware, GuestFamily, PowerOffAction};

use super::vm::{ELSEWHERE, open};
use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;

const BUNDLE: ParamSpec = ParamSpec::required("bundle", ParamKind::Path, "The VM's bundle folder.");

const GUEST_OS_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "family",
        ParamKind::Choice(&["linux", "windows", "bsd", "other"]),
        "The guest OS's family.",
    ),
    ParamSpec::optional(
        "variant",
        ParamKind::Text { max_len: 64 },
        "Which OS, as the catalog names it (catalog.list), such as ubuntu-24.04. Left out: none.",
    ),
];

const FIRMWARE_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "firmware",
        ParamKind::Choice(&["bios", "uefi", "uefi-secure-boot"]),
        "BIOS, UEFI, or UEFI with Secure Boot (Microsoft's keys).",
    ),
];

const POWER_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "full-screen",
        ParamKind::Bool,
        "Show the console full screen after powering the VM on.",
    ),
    ParamSpec::optional(
        "close-tab",
        ParamKind::Bool,
        "Close the VM's tab after it powers off or suspends.",
    ),
];

const POWER_OFF_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "action",
        ParamKind::Choice(&["power-off", "revert", "snapshot", "ask"]),
        "Just power off; revert to the current snapshot; take a snapshot; or have the window ask.",
    ),
];

const AUTO_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required(
        "every-hours",
        ParamKind::Integer {
            min: 0,
            max: spec::MAX_AUTO_SNAPSHOT_HOURS as u64,
        },
        "Hours between automatic snapshots while the VM runs; 0 turns them off.",
    ),
    ParamSpec::optional(
        "keep",
        ParamKind::Integer {
            min: 1,
            max: spec::MAX_AUTO_SNAPSHOTS_KEPT as u64,
        },
        "How many automatic snapshots to keep, the newest; older ones are deleted. Default 3.",
    ),
];

const ON_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::required("on", ParamKind::Bool, "On or off."),
];

const AUTOLOGIN_PARAMS: &[ParamSpec] = &[
    BUNDLE,
    ParamSpec::optional(
        "account",
        ParamKind::Text {
            max_len: spec::MAX_ACCOUNT_CHARS,
        },
        "The Windows account to log on as. Left out: automatic logon is turned off.",
    ),
    ParamSpec::optional(
        "password",
        ParamKind::Text { max_len: 127 },
        "The account's password, kept in your keyring. Left out: the one kept for this VM's autologin, or its unattended install's.",
    ),
];

/// How long to wait for the guest agent to answer.
const AGENT_WAIT: Duration = Duration::from_secs(10);

/// The name every automatic snapshot's name starts with.
pub const AUTO_PREFIX: &str = "Automatic snapshot";
/// The name of a snapshot taken when the VM powered off.
const POWER_OFF_NAME: &str = "At power off";
/// How often the engine looks at the running VMs' options.
const TICK: Duration = Duration::from_secs(30);
/// How often a running VM's clock is set when Synchronize Time is on.
pub const CLOCK_EVERY: Duration = Duration::from_secs(10 * 60);

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "vm.set-guest-os",
            label: "Change Guest OS",
            description: "Changes the guest OS the shut-down VM is set up for, and so the devices and tuning it starts with (a Windows guest gets Hyper-V enlightenments, for example).",
            shortcut: None,
            params: GUEST_OS_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(set_guest_os),
        },
        Command {
            id: "vm.set-firmware",
            label: "Change Firmware",
            description: "Switches the shut-down VM between BIOS and UEFI, and Secure Boot on or off. The UEFI variables (boot entries, Secure Boot keys) start afresh, and a guest installed for the other firmware may no longer boot.",
            shortcut: None,
            params: FIRMWARE_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(set_firmware),
        },
        Command {
            id: "vm.power-options",
            label: "Power Options",
            description: "Whether the window shows the console full screen after powering the VM on, and closes its tab after it powers off or suspends. Can be changed while the VM runs.",
            shortcut: None,
            params: POWER_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(power_options),
        },
        Command {
            id: "vm.snapshot-on-power-off",
            label: "When Powering Off",
            description: "What happens when the VM powers off (also when the guest shuts itself down): nothing more, revert to its current snapshot, take a snapshot, or the window asks.",
            shortcut: None,
            params: POWER_OFF_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(on_power_off),
        },
        Command {
            id: "vm.auto-snapshots",
            label: "Automatic Snapshots",
            description: "Takes a snapshot (disks only) every so many hours while the VM runs here, and keeps the newest few; older automatic snapshots are deleted once the VM's state no longer builds on them. 0 hours turns it off.",
            shortcut: None,
            params: AUTO_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(auto_snapshots),
        },
        Command {
            id: "vm.drag-and-drop",
            label: "Drag and Drop",
            description: "Turns copying files dropped on the console into the guest on or off for this VM.",
            shortcut: None,
            params: ON_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(drag_and_drop),
        },
        Command {
            id: "vm.time-sync",
            label: "Synchronize Time",
            description: "Sets the guest's clock from this computer's through the guest agent, at each start and resume and every ten minutes while it runs.",
            shortcut: None,
            params: ON_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(time_sync),
        },
        Command {
            id: "vm.autologin",
            label: "Autologin",
            description: "Logs on to the running Windows guest automatically at each start, as an account of its own, or turns that off. Set inside Windows through the guest agent (the password as Windows' own LSA secret, never in plain text); on this computer the password is kept only in your keyring.",
            shortcut: None,
            params: AUTOLOGIN_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(autologin),
        },
    ]
}

/// Opens the VM for a change of its hardware: shut down here and elsewhere, and not
/// suspended (its saved state needs the hardware it was saved with).
pub(super) fn open_shut_down(engine: &Engine, params: &Params) -> Result<Bundle, CommandError> {
    let bundle = open(params)?;
    let id = bundle.spec().id;
    if engine.is_running(&id) {
        return Err(CommandError::Disabled("Shut the VM down first.".into()));
    }
    if engine.is_running_elsewhere(&id) {
        return Err(CommandError::Disabled(ELSEWHERE.into()));
    }
    if bundle.suspended().map_err(CommandError::failed)?.is_some() {
        return Err(CommandError::Disabled(
            "The VM is suspended: its saved state needs the hardware it has. Resume and shut it down, or discard the saved state, first.".into(),
        ));
    }
    Ok(bundle)
}

/// Saves the spec `change` makes.
fn change(bundle: &mut Bundle, change: impl FnOnce(&mut spec::VmSpec)) -> Result<(), CommandError> {
    let _lock = bundle.lock().map_err(CommandError::failed)?;
    let mut spec = bundle.spec().clone();
    change(&mut spec);
    spec.validate()
        .map_err(|e| CommandError::BadArguments(vec![e.to_string()]))?;
    bundle.save_spec(spec).map_err(CommandError::failed)
}

fn set_guest_os(engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open_shut_down(engine, params)?;
    let family = match params.text("family") {
        Some("windows") => GuestFamily::Windows,
        Some("bsd") => GuestFamily::Bsd,
        Some("other") => GuestFamily::Other,
        _ => GuestFamily::Linux,
    };
    let variant = params.text("variant").map(str::to_owned);
    change(&mut bundle, |spec| {
        spec.guest.family = family;
        spec.guest.variant = variant.clone();
    })?;
    Ok(json!({"guest": bundle.spec().guest}))
}

fn set_firmware(engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open_shut_down(engine, params)?;
    let firmware = match params.text("firmware") {
        Some("bios") => Firmware::Bios {},
        Some("uefi-secure-boot") => Firmware::Uefi { secure_boot: true },
        _ => Firmware::Uefi { secure_boot: false },
    };
    if bundle.spec().firmware == firmware {
        return Ok(json!({"firmware": params.text("firmware"), "changed": false}));
    }
    let old_vars = bundle.uefi_vars_path();
    change(&mut bundle, |spec| spec.firmware = firmware)?;
    // The variables were made for the other firmware: the next start makes them afresh
    // from the right template (with or without Microsoft's keys).
    if let Some(vars) = old_vars
        && let Err(e) = std::fs::remove_file(&vars)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(CommandError::Failed(format!("{}: {e}", vars.display())));
    }
    log::info!(
        "VM {} now starts with {}",
        bundle.spec().id,
        params.text("firmware").unwrap_or_default()
    );
    Ok(json!({"firmware": params.text("firmware"), "changed": true}))
}

fn power_options(_engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let full_screen = params.flag("full-screen");
    let close_tab = params.flag("close-tab");
    change(&mut bundle, |spec| {
        if let Some(on) = full_screen {
            spec.options.full_screen_on_power_on = on;
        }
        if let Some(on) = close_tab {
            spec.options.close_on_power_off = on;
        }
    })?;
    let options = &bundle.spec().options;
    Ok(json!({
        "full_screen": options.full_screen_on_power_on,
        "close_tab": options.close_on_power_off,
    }))
}

fn on_power_off(_engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let action = match params.text("action") {
        Some("revert") => PowerOffAction::Revert,
        Some("snapshot") => PowerOffAction::Snapshot,
        Some("ask") => PowerOffAction::Ask,
        _ => PowerOffAction::PowerOff,
    };
    if action == PowerOffAction::Snapshot
        && let Some(why) = crate::encryption::blocker(bundle.spec())
    {
        return Err(CommandError::Disabled(why.into()));
    }
    change(&mut bundle, |spec| spec.options.on_power_off = action)?;
    Ok(json!({"action": action.as_str()}))
}

fn auto_snapshots(_engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let every = params.integer("every-hours").unwrap_or(0);
    let keep = params.integer("keep").unwrap_or(3);
    let auto = match (u32::try_from(every), u32::try_from(keep)) {
        (Ok(0), _) => None,
        (Ok(every_hours), Ok(keep)) => Some(AutoSnapshots { every_hours, keep }),
        _ => return Err(CommandError::BadArguments(vec!["out of range".into()])),
    };
    if auto.is_some()
        && let Some(why) = crate::encryption::blocker(bundle.spec())
    {
        return Err(CommandError::Disabled(why.into()));
    }
    change(&mut bundle, |spec| spec.options.auto_snapshots = auto)?;
    Ok(json!({"auto_snapshots": auto}))
}

fn drag_and_drop(_engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let on = params.flag("on").unwrap_or(true);
    change(&mut bundle, |spec| spec.options.no_drag_and_drop = !on)?;
    Ok(json!({"on": on}))
}

fn time_sync(engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let on = params.flag("on").unwrap_or(false);
    change(&mut bundle, |spec| spec.options.time_sync = on)?;
    // A running VM's clock is set now.
    let id = bundle.spec().id;
    if on && let Some(vm) = engine.running_mut(&id) {
        vm.sync_clock();
        engine.clock_set(id);
    }
    Ok(json!({"on": on}))
}

fn autologin(engine: &mut Engine, params: &Params) -> Output {
    let mut bundle = open(params)?;
    let spec = bundle.spec().clone();
    if spec.guest.family != GuestFamily::Windows {
        return Err(CommandError::Disabled(
            "Autologin is for Windows guests.".into(),
        ));
    }
    let account = params
        .text("account")
        .map(str::trim)
        .filter(|a| !a.is_empty());
    if let Some(account) = account {
        spec::check_account(account)
            .map_err(|e| CommandError::BadArguments(vec![e.to_string()]))?;
    }
    let secret = crate::autologin::secret_name(&spec.id);
    let store = engine.host.secrets.store().map_err(CommandError::failed)?;
    let password = match (account, params.text("password")) {
        (None, _) => None,
        (Some(_), Some(given)) => Some(zeroize::Zeroizing::new(given.to_owned())),
        (Some(account), None) => {
            let kept = if spec.options.autologin.as_deref() == Some(account) {
                store.get(&secret).map_err(CommandError::failed)?
            } else {
                None
            };
            let installed = || -> Result<_, CommandError> {
                let user = crate::windows_install::state(&bundle)
                    .map_err(CommandError::failed)?
                    .map(|state| state.user);
                if user.as_deref() != Some(account) {
                    return Ok(None);
                }
                crate::windows_install::password(&engine.host, &spec).map_err(CommandError::failed)
            };
            let found = match kept {
                Some(kept) => Some(kept),
                None => installed()?,
            };
            Some(found.ok_or_else(|| {
                CommandError::BadArguments(vec![
                    "Give the account's password: none is kept for it.".into(),
                ])
            })?)
        }
    };
    let Some(vm) = engine.running_mut(&spec.id) else {
        return Err(CommandError::Disabled(
            "Start the VM first: autologin is set inside Windows, through its guest agent.".into(),
        ));
    };
    let mut agent = vm.guest_agent(AGENT_WAIT).map_err(|e| {
        CommandError::Failed(format!(
            "The guest agent didn't answer ({e}): wait until Windows has started, with the guest tools installed."
        ))
    })?;
    let input = crate::autologin::input(account.zip(password.as_deref().map(String::as_str)));
    crate::autologin::apply(&mut agent, &input).map_err(CommandError::Failed)?;
    match (account, &password) {
        (Some(_), Some(password)) => store
            .set(
                &secret,
                &format!(
                    "{} autologin: {}",
                    vm_core::branding::DISPLAY_NAME,
                    spec.name
                ),
                password,
            )
            .map_err(CommandError::failed)?,
        _ => store.remove(&secret).map_err(CommandError::failed)?,
    }
    let account = account.map(str::to_owned);
    change(&mut bundle, |spec| spec.options.autologin = account.clone())?;
    Ok(json!({"account": account}))
}

/// Seconds since 1970.
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Runs snapshot command `run` on the VM at `root` with `extra` arguments, as the
/// engine's own housekeeping: what it says is logged, never shown.
fn snapshot_command(
    engine: &mut Engine,
    root: &Path,
    specs: &[ParamSpec],
    run: fn(&mut Engine, &Params) -> Output,
    extra: Value,
) -> Output {
    let mut arguments = Map::new();
    arguments.insert("bundle".into(), json!(root));
    if let Value::Object(extra) = extra {
        arguments.extend(extra);
    }
    let params = Params::check(specs, &arguments).map_err(CommandError::BadArguments)?;
    run(engine, &params)
}

/// After the VM at `root` stopped (powered off, or its guest shut down): what its
/// options ask for. Failures are logged; the VM is off either way.
pub(crate) fn after_stop(engine: &mut Engine, root: &Path) {
    let Ok(bundle) = Bundle::open(root) else {
        return;
    };
    let options = bundle.spec().options.clone();
    let id = bundle.spec().id;
    drop(bundle);
    let done = match options.on_power_off {
        PowerOffAction::PowerOff | PowerOffAction::Ask => Ok(Value::Null),
        PowerOffAction::Revert => {
            let has_current = Bundle::open(root)
                .ok()
                .and_then(|b| b.snapshots().ok())
                .and_then(|tree| tree.current())
                .is_some();
            if has_current {
                snapshot_command(
                    engine,
                    root,
                    &[BUNDLE],
                    super::snapshot::revert_current,
                    Value::Null,
                )
            } else {
                Ok(Value::Null)
            }
        }
        PowerOffAction::Snapshot => snapshot_command(
            engine,
            root,
            super::snapshot::TAKE_PARAMS,
            super::snapshot::take,
            json!({"name": format!("{POWER_OFF_NAME} {}", stamp(now_secs()))}),
        ),
    };
    match done {
        Ok(Value::Null) => {}
        Ok(_) => log::info!(
            "VM {id} powered off: {} done",
            options.on_power_off.as_str()
        ),
        Err(e) => log::warn!(
            "VM {id} powered off, but {} failed: {e}",
            options.on_power_off.as_str()
        ),
    }
    if let Some(auto) = options.auto_snapshots {
        prune(engine, root, auto.keep);
    }
}

/// The time `secs` (since 1970, UTC) as "2026-12-17 14:05 UTC", for snapshot names.
pub fn stamp(secs: u64) -> String {
    let days = secs / 86_400;
    let (hour, minute) = ((secs % 86_400) / 3600, (secs % 3600) / 60);
    // Days to a civil date (Howard Hinnant's published algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// Deletes the oldest automatic snapshots of the VM at `root` past the newest `keep`.
/// A snapshot a running VM's state builds on can't go yet; it goes at a later try.
fn prune(engine: &mut Engine, root: &Path, keep: u32) {
    let Some(tree) = Bundle::open(root).ok().and_then(|b| b.snapshots().ok()) else {
        return;
    };
    let mut automatic: Vec<_> = tree
        .snapshots()
        .iter()
        .filter(|s| s.name.starts_with(AUTO_PREFIX))
        .map(|s| (s.created, s.id))
        .collect();
    automatic.sort();
    let excess = automatic.len().saturating_sub(keep as usize);
    for (_, id) in automatic.into_iter().take(excess) {
        let deleted = snapshot_command(
            engine,
            root,
            super::snapshot::SNAPSHOT_PARAMS,
            super::snapshot::delete_snapshot,
            json!({"snapshot": id.to_string()}),
        );
        if let Err(e) = deleted {
            log::debug!("automatic snapshot {id} kept for now: {e}");
        }
    }
}

/// The engine's periodic look at its running VMs, at most every 30 seconds: automatic
/// snapshots that are due, and clocks to set.
pub(crate) fn tick(engine: &mut Engine) {
    if !engine.tick_due(TICK) {
        return;
    }
    let roots: Vec<(uuid::Uuid, std::path::PathBuf)> = engine.running_roots();
    for (id, root) in roots {
        let Ok(bundle) = Bundle::open(&root) else {
            continue;
        };
        let options = bundle.spec().options.clone();
        if options.time_sync && engine.clock_due(id, CLOCK_EVERY) {
            if let Some(vm) = engine.running_mut(&id) {
                vm.sync_clock();
            }
            engine.clock_set(id);
        }
        if let Some(auto) = options.auto_snapshots {
            auto_snapshot(engine, &bundle, auto);
        }
    }
}

/// Takes the VM's automatic snapshot if one is due: `every_hours` after the newest
/// automatic one, or after the run started.
fn auto_snapshot(engine: &mut Engine, bundle: &Bundle, auto: AutoSnapshots) {
    let newest = bundle
        .snapshots()
        .ok()
        .and_then(|tree| {
            tree.snapshots()
                .iter()
                .filter(|s| s.name.starts_with(AUTO_PREFIX))
                .map(|s| s.created)
                .max()
        })
        .unwrap_or(0);
    // The run started when its log was made (the log is new at each start).
    let started = std::fs::metadata(bundle.logs_dir().join(crate::vm_log::FILE))
        .and_then(|m| m.created())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let now = now_secs();
    if !auto_due(newest, started, now, auto.every_hours) {
        return;
    }
    let root = bundle.root().to_owned();
    let id = bundle.spec().id;
    let taken = snapshot_command(
        engine,
        &root,
        super::snapshot::TAKE_PARAMS,
        super::snapshot::take,
        json!({"name": format!("{AUTO_PREFIX} {}", stamp(now)), "memory": false}),
    );
    match taken {
        Ok(_) => log::info!("Took VM {id}'s automatic snapshot"),
        Err(e) => log::warn!("VM {id}'s automatic snapshot failed: {e}"),
    }
    prune(engine, &root, auto.keep);
}

/// Whether an automatic snapshot is due at `now`: `every_hours` after the newest
/// automatic one (`newest`) or the run's start (`started`), whichever is later; never
/// when neither is known. Times are seconds since 1970.
fn auto_due(newest: u64, started: u64, now: u64, every_hours: u32) -> bool {
    let since = newest.max(started.min(now));
    since != 0 && now >= since.saturating_add(u64::from(every_hours) * 3600)
}

/// When the engine's periodic look last ran, for [`tick`].
#[derive(Debug, Default)]
pub struct Housekeeping {
    last_tick: Option<Instant>,
    clocks: std::collections::HashMap<uuid::Uuid, Instant>,
}

impl Housekeeping {
    /// Whether `every` has passed since the last tick; if so, this is the tick.
    pub fn tick_due(&mut self, every: Duration) -> bool {
        let due = self.last_tick.is_none_or(|last| last.elapsed() >= every);
        if due {
            self.last_tick = Some(Instant::now());
        }
        due
    }

    /// Whether VM `id`'s clock was last set `every` ago or more (or never).
    pub fn clock_due(&self, id: uuid::Uuid, every: Duration) -> bool {
        self.clocks
            .get(&id)
            .is_none_or(|last| last.elapsed() >= every)
    }

    pub fn clock_set(&mut self, id: uuid::Uuid) {
        self.clocks.insert(id, Instant::now());
    }

    pub fn forget(&mut self, id: &uuid::Uuid) {
        self.clocks.remove(id);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn stamps_are_civil_dates_in_utc() {
        assert_eq!(stamp(0), "1970-01-01 00:00 UTC");
        // 17 Dec 2026, 14:05 UTC.
        assert_eq!(stamp(1_797_516_300), "2026-12-17 14:05 UTC");
        assert_eq!(stamp(951_782_400), "2000-02-29 00:00 UTC");
    }

    #[test]
    fn automatic_snapshots_come_every_so_many_hours_of_running() {
        let hour = 3600;
        let start = 1_797_516_300;
        assert!(
            !auto_due(0, start, start + hour - 1, 1),
            "not before the hour"
        );
        assert!(auto_due(0, start, start + hour, 1));
        // After an automatic snapshot, the next one is counted from it.
        assert!(!auto_due(start + 2 * hour, start, start + 3 * hour - 1, 1));
        assert!(auto_due(start + 2 * hour, start, start + 3 * hour, 1));
        // An older snapshot from an earlier run counts from this run's start.
        assert!(!auto_due(start - 10 * hour, start, start + 5 * hour, 6));
        assert!(!auto_due(0, 0, start, 1), "nothing known: never");
    }

    #[test]
    fn the_tick_and_the_clocks_keep_their_pace() {
        let mut keeping = Housekeeping::default();
        assert!(keeping.tick_due(Duration::from_secs(30)));
        assert!(!keeping.tick_due(Duration::from_secs(30)));
        assert!(keeping.tick_due(Duration::ZERO));
        let id = uuid::Uuid::from_u128(7);
        assert!(keeping.clock_due(id, CLOCK_EVERY));
        keeping.clock_set(id);
        assert!(!keeping.clock_due(id, CLOCK_EVERY));
        keeping.forget(&id);
        assert!(keeping.clock_due(id, CLOCK_EVERY));
    }
}
