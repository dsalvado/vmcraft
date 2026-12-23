//! Settings › Options › Resource isolation (M8.11): Regular or Isolated, each isolated
//! setting with what this computer has for it, the CPU weight and limit on shared
//! cores, and the memory isolated VMs may set aside in huge pages. Applied through
//! `vm.isolation` while the VM is shut down.

use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, Help};
use craft::ui::pickers::Select;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Map, Value, json};

use super::{NetworkSettings, run, text};
use crate::dialogs::Outcome;
use crate::look;

/// The largest CPU weight and limit the backend takes.
const MAX_WEIGHT: u32 = 10_000;
const MAX_LIMIT: u32 = 102_400;

/// The VM's isolation as it has it, and as the pane's fields say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsolationForm {
    /// `regular` or `isolated` (a partially isolated or custom VM shows as isolated).
    pub preset: String,
    pub dedicated_cores: bool,
    pub emulator_core: bool,
    pub numa_bind: bool,
    /// `off`, `2m` or `1g`.
    pub huge_pages: String,
    pub cache_share: bool,
    /// Empty: the host's default (100).
    pub cpu_weight: String,
    /// Empty: no cap.
    pub cpu_limit: String,
}

impl Default for IsolationForm {
    /// The Isolated preset's settings, preset Regular.
    fn default() -> Self {
        Self {
            preset: "regular".into(),
            dedicated_cores: true,
            emulator_core: true,
            numa_bind: true,
            huge_pages: "2m".into(),
            cache_share: true,
            cpu_weight: String::new(),
            cpu_limit: String::new(),
        }
    }
}

impl IsolationForm {
    /// Reads `vm.info`'s spec and preset. A Regular VM shows the settings it keeps to
    /// come back to, or the Isolated preset's.
    pub fn read(info: &Value) -> Self {
        let spec = info
            .pointer("/spec/isolation")
            .cloned()
            .unwrap_or(Value::Null);
        let preset = match info.get("isolation").and_then(Value::as_str) {
            Some("isolated" | "partially-isolated" | "custom") => "isolated",
            _ => "regular",
        };
        let number = |key: &str| {
            spec.get(key)
                .and_then(Value::as_u64)
                .filter(|n| *n > 0)
                .map(|n| n.to_string())
                .unwrap_or_default()
        };
        let (cpu_weight, cpu_limit) = (number("cpu_weight"), number("cpu_limit_percent"));
        let shown = match spec.get("saved") {
            Some(saved) if preset == "regular" && saved.is_object() => saved,
            _ if preset == "regular" => {
                return Self {
                    cpu_weight,
                    cpu_limit,
                    ..Self::default()
                };
            }
            _ => &spec,
        };
        let flag = |key: &str| shown.get(key).and_then(Value::as_bool) == Some(true);
        Self {
            preset: preset.into(),
            dedicated_cores: flag("dedicated_cores"),
            emulator_core: flag("emulator_core"),
            numa_bind: flag("numa_bind"),
            huge_pages: match shown.get("huge_pages").and_then(Value::as_str) {
                Some(size @ ("2m" | "1g")) => size.into(),
                _ => "off".into(),
            },
            cache_share: flag("cache_share"),
            cpu_weight,
            cpu_limit,
        }
    }

    fn isolated(&self) -> bool {
        self.preset == "isolated"
    }
}

/// One isolation feature of this computer, from `host.isolation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFeature {
    pub id: String,
    /// `available`, `needs-setup` or `not-here`.
    pub state: String,
    pub detail: String,
    pub setup: Option<String>,
}

/// What this computer has for isolation, from `host.isolation`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IsolationHost {
    pub features: Vec<HostFeature>,
    /// The MiB of huge pages isolated VMs may have reserved for them, and how many are.
    pub allowed_mib: Option<u64>,
    pub added_mib: Option<u64>,
    /// Read: else the pane says it couldn't be.
    pub read: bool,
}

impl IsolationHost {
    pub fn read(report: &Value) -> Self {
        let features = report
            .get("features")
            .and_then(Value::as_array)
            .map(|all| {
                all.iter()
                    .take(32)
                    .map(|f| HostFeature {
                        id: text(f, "id"),
                        state: text(f, "state"),
                        detail: text(f, "detail"),
                        setup: Some(text(f, "setup")).filter(|s| !s.is_empty()),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let allowance = report.get("huge_pages_allowance");
        let mib = |key: &str| allowance.and_then(|a| a.get(key)).and_then(Value::as_u64);
        Self {
            features,
            allowed_mib: mib("allowed_mib"),
            added_mib: mib("added_mib"),
            read: true,
        }
    }

    fn feature(&self, id: &str) -> Option<&HostFeature> {
        self.features.iter().find(|f| f.id == id)
    }

    /// Whether this computer can give `id` (unread: assume it can, the backend checks).
    pub fn has(&self, id: &str) -> bool {
        !self.read || self.feature(id).is_none_or(|f| f.state != "not-here")
    }

    /// What this computer has for `id`, or why it lacks it, with its setup step.
    fn words(&self, id: &str, what: &str) -> String {
        match self.feature(id) {
            Some(f) if f.state == "available" => format!("{what} {}", f.detail),
            Some(f) if f.state == "needs-setup" => match &f.setup {
                Some(step) => format!("Needs a setup step here: {} {step}", f.detail),
                None => format!("Needs a setup step here: {}", f.detail),
            },
            Some(f) => format!(
                "Not on this computer: {} Kept off, so the VM starts here.",
                f.detail
            ),
            None => what.to_owned(),
        }
    }
}

/// A whole number from 1 to `max` typed in `field`, empty for 0 (unset).
fn optional_number(field: &str, what: &str, max: u32) -> Result<u32, String> {
    let field = field.trim();
    if field.is_empty() {
        return Ok(0);
    }
    field
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=max).contains(n))
        .ok_or_else(|| format!("The {what} must be a whole number from 1 to {max}, or empty."))
}

impl NetworkSettings {
    /// Adds what `host.isolation` says this computer has.
    #[must_use]
    pub fn with_isolation_host(mut self, report: Result<Value, String>) -> Self {
        let host = match report {
            Ok(report) => IsolationHost::read(&report),
            Err(_) => IsolationHost::default(),
        };
        // A Regular VM's Isolated settings leave off what this computer can never give.
        if !self.isolation.isolated() {
            let wanted = &mut self.isolation_wanted;
            for (id, on) in [
                ("dedicated-cores", &mut wanted.dedicated_cores),
                ("cache-share", &mut wanted.cache_share),
                ("numa", &mut wanted.numa_bind),
            ] {
                if !host.has(id) {
                    *on = false;
                }
            }
            if !wanted.dedicated_cores {
                wanted.emulator_core = false;
                wanted.cache_share = false;
            }
            let pages = format!("huge-pages-{}", wanted.huge_pages);
            if wanted.huge_pages != "off" && !host.has(&pages) {
                wanted.huge_pages = "off".into();
            }
            self.isolation = IsolationForm {
                preset: self.isolation.preset.clone(),
                ..self.isolation_wanted.clone()
            };
        }
        self.isolation_host = host;
        self
    }

    /// The list's value for Resource isolation: the VM's preset as the backend names it.
    pub(super) fn isolation_value(&self) -> String {
        self.isolation_label.clone()
    }

    pub fn isolation_changed(&self) -> bool {
        let (now, wanted) = (&self.isolation, &self.isolation_wanted);
        if !wanted.isolated() && !now.isolated() {
            wanted.cpu_weight.trim() != now.cpu_weight || wanted.cpu_limit.trim() != now.cpu_limit
        } else {
            IsolationForm {
                cpu_weight: wanted.cpu_weight.trim().to_owned(),
                cpu_limit: wanted.cpu_limit.trim().to_owned(),
                ..wanted.clone()
            } != *now
        }
    }

    /// What the pane's Apply runs.
    pub fn set_isolation(&self) -> Result<Outcome, String> {
        let form = &self.isolation_wanted;
        let weight = optional_number(&form.cpu_weight, "CPU weight", MAX_WEIGHT)?;
        let dedicated = form.isolated() && form.dedicated_cores;
        let limit = if dedicated {
            0
        } else {
            optional_number(&form.cpu_limit, "CPU limit", MAX_LIMIT)?
        };
        let mut arguments = Map::new();
        arguments.insert("bundle".into(), json!(self.target.bundle));
        arguments.insert("preset".into(), json!(form.preset));
        arguments.insert("cpu-weight".into(), json!(weight));
        arguments.insert("cpu-limit-percent".into(), json!(limit));
        if form.isolated() {
            arguments.insert("dedicated-cores".into(), json!(form.dedicated_cores));
            arguments.insert(
                "emulator-core".into(),
                json!(form.dedicated_cores && form.emulator_core),
            );
            arguments.insert("numa-bind".into(), json!(form.numa_bind));
            arguments.insert("huge-pages".into(), json!(form.huge_pages));
            arguments.insert(
                "cache-share".into(),
                json!(form.dedicated_cores && form.cache_share),
            );
        }
        Ok(run("vm.isolation", Value::Object(arguments)))
    }

    /// What Allow runs: the memory isolated VMs may set aside in huge pages.
    pub fn allow_huge_pages(&self) -> Result<Outcome, String> {
        let mib = self
            .allowance_text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|mib| *mib <= 64 * 1024 * 1024)
            .ok_or("The memory to allow must be a whole number of MiB.")?;
        Ok(run("host.allow-huge-pages", json!({"mib": mib})))
    }

    /// The Resource isolation pane.
    pub(super) fn resources_section(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let changeable = self.locked.is_none();
        let mut answer = None;
        if let Some(why) = &self.locked {
            let held = self
                .isolation_held
                .as_ref()
                .map(|held| format!(" While it runs it holds {held}."))
                .unwrap_or_default();
            Text::new(format!("{why}{held}"))
                .shade(Shade::Muted)
                .show(ui);
        }
        let host = self.isolation_host.clone();
        let partially = self.isolation_label == "Partially isolated";
        look::section(ui, "How it shares this computer");
        let before = self.isolation_wanted.preset.clone();
        RadioGroup::new(
            "How it shares this computer",
            Bind::bound(&mut self.isolation_wanted.preset),
        )
        .show(ui, |ui, _| {
            Radio::new("regular".to_owned())
                .label("Regular")
                .detail("Shares processors and memory with other VMs and this computer's programs. Its isolated settings are kept for when you switch back.")
                .enabled(changeable)
                .show(ui);
            Radio::new("isolated".to_owned())
                .label(if partially {
                    "Isolated (partially, on this computer)"
                } else {
                    "Isolated"
                })
                .detail("Cores and memory of its own, so busy neighbours can't slow it.")
                .enabled(changeable)
                .show(ui);
        });
        if self.isolation_wanted.preset != before && self.isolation_wanted.isolated() {
            // Isolated asks for every setting this computer can give.
            let wanted = &mut self.isolation_wanted;
            wanted.dedicated_cores &= host.has("dedicated-cores");
            wanted.emulator_core &= wanted.dedicated_cores;
            wanted.cache_share &= wanted.dedicated_cores && host.has("cache-share");
        }
        let isolated = self.isolation_wanted.isolated();
        let editable = changeable && isolated;
        look::section(ui, "Isolated settings");
        if !isolated {
            Text::new(
                "Kept for when the VM is isolated again; they don't apply while it is Regular.",
            )
            .shade(Shade::Faint)
            .show(ui);
        }
        let wanted = &mut self.isolation_wanted;
        Checkbox::new(Bind::bound(&mut wanted.dedicated_cores))
            .label("Dedicated cores")
            .enabled(editable && host.has("dedicated-cores"))
            .show(ui);
        Text::new(host.words(
            "dedicated-cores",
            "Each of its processors on a core of its own while it runs.",
        ))
        .shade(Shade::Faint)
        .show(ui);
        if !wanted.dedicated_cores {
            wanted.emulator_core = false;
            wanted.cache_share = false;
        }
        Checkbox::new(Bind::bound(&mut wanted.emulator_core))
            .label("A core for QEMU's own work")
            .enabled(editable && wanted.dedicated_cores)
            .show(ui);
        Text::new("Devices and disks don't take its processors' time.")
            .shade(Shade::Faint)
            .show(ui);
        Checkbox::new(Bind::bound(&mut wanted.numa_bind))
            .label("Memory near its cores")
            .enabled(editable && host.has("numa"))
            .show(ui);
        Text::new(host.words("numa", "On the memory node of its cores."))
            .shade(Shade::Faint)
            .show(ui);
        let mut sizes = vec![Entry::new("off".to_owned(), "Off")];
        for (size, id, words) in [
            ("2m", "huge-pages-2m", "2 MiB pages"),
            ("1g", "huge-pages-1g", "1 GiB pages"),
        ] {
            if host.has(id) || wanted.huge_pages == size {
                sizes.push(Entry::new(size.to_owned(), words));
            }
        }
        Field::new("Huge pages")
            .help(Help::Text(
                "Its memory in large pages set aside at each start: fewer translation misses, and the memory is the VM's alone while it runs.".into(),
            ))
            .show(ui, |ui, _| {
                Select::new("Huge pages", Bind::bound(&mut wanted.huge_pages), &sizes)
                    .enabled(editable)
                    .show(ui)
            });
        if wanted.huge_pages != "off" {
            let id = format!("huge-pages-{}", wanted.huge_pages);
            Text::new(host.words(&id, "Set aside at each start."))
                .shade(Shade::Faint)
                .show(ui);
        }
        Checkbox::new(Bind::bound(&mut wanted.cache_share))
            .label("Cache and memory bandwidth")
            .enabled(editable && wanted.dedicated_cores && host.has("cache-share"))
            .show(ui);
        Text::new(host.words("cache-share", "A share in proportion to its cores."))
            .shade(Shade::Faint)
            .show(ui);
        look::section(ui, "Memory VMs may set aside");
        let allowed = match (host.allowed_mib, host.added_mib) {
            (Some(allowed), Some(added)) => format!(
                "Isolated VMs may have {allowed} MiB of huge pages set aside for them; {added} MiB are now."
            ),
            (Some(allowed), None) => {
                format!("Isolated VMs may have {allowed} MiB of huge pages set aside for them.")
            }
            _ => "The network helper didn't say how much memory VMs may set aside: install or start it from Edit › Preferences.".to_owned(),
        };
        Text::new(allowed).shade(Shade::Faint).show(ui);
        Field::new("Allow (MiB)")
            .help(Help::Text(
                "Changing it asks for an administrator's password. Starting a VM that needs more asks too.".into(),
            ))
            .show(ui, |ui, _| {
                TextField::new("Allow (MiB)", Bind::bound(&mut self.allowance_text))
                    .placeholder("4096")
                    .show(ui)
            });
        if Button::new("Allow…")
            .enabled(!self.allowance_text.trim().is_empty())
            .show(ui)
            .clicked()
        {
            answer = Some(self.allow_huge_pages());
        }
        look::section(ui, "On shared cores");
        let wanted = &mut self.isolation_wanted;
        Field::new("CPU weight")
            .help(Help::Text(
                "Against other VMs on the same cores: 200 gets twice the time of a VM at 100 when both are busy. Empty: 100.".into(),
            ))
            .show(ui, |ui, _| {
                TextField::new("CPU weight", Bind::bound(&mut wanted.cpu_weight))
                    .placeholder("100")
                    .enabled(changeable)
                    .show(ui)
            });
        let dedicated = isolated && wanted.dedicated_cores;
        Field::new("CPU limit (%)")
            .help(Help::Text(
                "The most CPU time it uses, in percent of one host CPU (250 is two and a half). Empty: no limit.".into(),
            ))
            .show(ui, |ui, _| {
                TextField::new("CPU limit (%)", Bind::bound(&mut wanted.cpu_limit))
                    .placeholder(if dedicated {
                        "Not with dedicated cores"
                    } else {
                        "No limit"
                    })
                    .enabled(changeable && !dedicated)
                    .show(ui)
            });
        Text::new(if dedicated {
            "Its own cores aren't shared, so the weight matters only where it still shares cores."
                .to_owned()
        } else {
            host.words("cpu-weight", "")
        })
        .shade(Shade::Faint)
        .show(ui);
        if Button::new("Apply")
            .enabled(changeable && self.isolation_changed())
            .show(ui)
            .clicked()
        {
            answer = Some(self.set_isolation());
        }
        answer
    }
}

/// What a running VM holds, in words, from `vm.info`'s `isolation_held`.
pub fn held_words(held: &Value) -> Option<String> {
    let cores = held.get("cores").and_then(Value::as_str);
    let emulator = held.get("emulator").and_then(Value::as_str);
    let pages = held.get("huge_pages");
    let mut parts = Vec::new();
    if let Some(cores) = cores {
        parts.push(format!("cores {cores}"));
    }
    if let Some(emulator) = emulator {
        parts.push(format!("QEMU's work on {emulator}"));
    }
    if let Some(pages) = pages.filter(|p| !p.is_null()) {
        let count = pages.get("count").and_then(Value::as_u64).unwrap_or(0);
        let size = pages.get("size_kib").and_then(Value::as_u64).unwrap_or(0);
        let mib = count.saturating_mul(size) / 1024;
        if mib > 0 {
            parts.push(format!(
                "{} of huge pages",
                crate::hardware::memory_words(mib)
            ));
        }
    }
    if held.get("cache_group").and_then(Value::as_bool) == Some(true) {
        parts.push("a cache share".to_owned());
    }
    match parts.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        [rest @ .., last] => Some(format!("{}, {last}", rest.join(", "))),
    }
}

#[cfg(test)]
mod tests;
