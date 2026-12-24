//! The Memory pane's slider and markers (UI.9): a slider on a doubling scale up to this
//! computer's memory, with marks at the guest OS's minimum and recommended memory and
//! at the most this computer should give, said again in a legend beneath it.

use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::display::{Shade, Text};
use craft::ui::value_drag::{Slider, SliderScale};
use egui::Ui;
use serde_json::Value;

/// The least memory a VM may have, as the spec says.
const MIN_MEMORY_MIB: u64 = 16;
/// The slider's top when this computer's memory is unknown: 128 GiB.
const UNKNOWN_TOP_MIB: u64 = 128 * 1024;
/// The spec's limit.
const MAX_MEMORY_MIB: u64 = 16 * 1024 * 1024;

/// `vm.info`'s `memory_guide`, in MiB; `None` where it says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MemoryGuide {
    pub minimum: Option<u64>,
    pub recommended: Option<u64>,
    pub host: Option<u64>,
    pub most_recommended: Option<u64>,
}

impl MemoryGuide {
    pub fn read(info: &Value) -> Self {
        let mib = |name: &str| {
            info.pointer(&format!("/memory_guide/{name}"))
                .and_then(Value::as_u64)
        };
        Self {
            minimum: mib("minimum_mib"),
            recommended: mib("recommended_mib"),
            host: mib("host_mib"),
            most_recommended: mib("most_recommended_mib"),
        }
    }

    /// The slider's top: this computer's memory, or 128 GiB when unknown.
    pub fn top(&self) -> u64 {
        self.host
            .unwrap_or(UNKNOWN_TOP_MIB)
            .clamp(MIN_MEMORY_MIB.saturating_mul(2), MAX_MEMORY_MIB)
    }

    /// The marks, in order: each value with its name.
    pub fn marks(&self) -> Vec<(u64, &'static str)> {
        let mut marks: Vec<(u64, &'static str)> = [
            (self.minimum, "Guest minimum"),
            (self.recommended, "Recommended"),
            (self.most_recommended, "Most for this computer"),
        ]
        .into_iter()
        .filter_map(|(mib, name)| mib.map(|mib| (mib, name)))
        .filter(|(mib, _)| (MIN_MEMORY_MIB..=self.top()).contains(mib))
        .collect();
        marks.sort_by_key(|(mib, _)| *mib);
        marks
    }

    /// The legend under the slider, such as "Guest minimum 4 GiB · Recommended 8 GiB".
    pub fn legend(&self) -> String {
        let mut parts: Vec<String> = self
            .marks()
            .iter()
            .map(|(mib, name)| format!("{name}: {}", size(*mib)))
            .collect();
        if self.most_recommended.is_some() {
            parts.push("past the most, this computer may start to swap".into());
        }
        parts.join(" · ")
    }

    /// Draws the slider over `text` (the Memory field's MiB): moving it writes the
    /// field, rounded to a multiple of 4 MiB.
    pub fn slider(&self, ui: &mut Ui, text: &mut String, changeable: bool) {
        let top = self.top() as f64;
        let bottom = MIN_MEMORY_MIB as f64;
        let typed = text.trim().parse::<u64>().ok();
        let mut value = typed.map_or(bottom, |mib| mib as f64).clamp(bottom, top);
        let before = value;
        let marks: Vec<(f64, String)> = self
            .marks()
            .into_iter()
            .map(|(mib, _)| (mib as f64, size(mib)))
            .collect();
        Slider::new(Bind::bound(&mut value), bottom..=top)
            .scale(SliderScale::Log)
            .marks_labelled(marks)
            .label("Memory")
            .sizing(craft::ui::contract::Sizing::FillWidth)
            .value_text(typed.map_or_else(String::new, size))
            .enabled(changeable)
            .show(ui);
        if value != before {
            let mib = ((value / 4.0).round() as u64).saturating_mul(4);
            *text = mib.clamp(MIN_MEMORY_MIB, self.top()).to_string();
        }
        let legend = self.legend();
        if !legend.is_empty() {
            Text::new(legend).shade(Shade::Faint).show(ui);
        }
    }
}

/// `mib` in GiB from 1 GiB up (to a tenth when not a whole number of them), else in MiB.
fn size(mib: u64) -> String {
    if mib >= 1024 && mib.is_multiple_of(1024) {
        format!("{} GiB", mib / 1024)
    } else if mib >= 1024 {
        format!("{}.{} GiB", mib / 1024, (mib % 1024) * 10 / 1024)
    } else {
        format!("{mib} MiB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn marks_and_legend_follow_the_guide() {
        let guide = MemoryGuide::read(&json!({"memory_guide": {
            "minimum_mib": 4096, "recommended_mib": 8192,
            "host_mib": 32768, "most_recommended_mib": 16384}}));
        assert_eq!(guide.top(), 32768);
        assert_eq!(
            guide.marks(),
            [
                (4096, "Guest minimum"),
                (8192, "Recommended"),
                (16384, "Most for this computer")
            ]
        );
        assert_eq!(
            guide.legend(),
            "Guest minimum: 4 GiB · Recommended: 8 GiB · Most for this computer: 16 GiB · past the most, this computer may start to swap"
        );
        let unknown = MemoryGuide::read(&Value::Null);
        assert!(unknown.marks().is_empty() && unknown.legend().is_empty());
        assert_eq!(unknown.top(), UNKNOWN_TOP_MIB);
        assert_eq!(size(1536), "1.5 GiB");
        assert_eq!(size(31926), "31.1 GiB");
        assert_eq!(size(512), "512 MiB");
    }
}
