//! What a computer gives a VM, as the VM page and the Move In and Import OVA forms
//! show it (M7.7): a banner with the verdict over the console, and a list grouped by
//! what matters, the needs that are met folded into one line.
//!
//! The rows come from `vm.compatibility`, `vm.ovf-info` or a package's description:
//! each an item, a state (`ok`, `note`, `off` or `blocks`) and a reason.

use craft::theme::variant::Tone;
use craft::theme::variant::{Emphasis, Variant};
use craft::ui::buttons::Button;
use craft::ui::contract::{Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::Stack;
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use craft::ui::sections::Section;
use craft::ui::style::TypeRole;
use egui::Ui;
use serde_json::Value;

/// Most rows read from one answer; the engine sends a dozen or so.
const MAX_ROWS: usize = 64;
/// Longest text kept from one field of a row.
const MAX_TEXT: usize = 1000;

/// How a need is met here, as the engine says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ok,
    Note,
    Off,
    Blocks,
}

impl State {
    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "ok" => State::Ok,
            "note" => State::Note,
            "off" => State::Off,
            "blocks" => State::Blocks,
            _ => return None,
        })
    }
}

/// One need and how it is met.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub item: String,
    pub state: State,
    pub detail: String,
}

/// The needs in `answer["rows"]`; rows that can't be read are left out.
pub fn needs(answer: &Value) -> Vec<Need> {
    let text = |row: &Value, key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .map(|t| t.chars().take(MAX_TEXT).collect::<String>())
    };
    answer
        .get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_ROWS)
        .filter_map(|row| {
            Some(Need {
                item: text(row, "item")?,
                state: State::parse(row.get("state").and_then(Value::as_str)?)?,
                detail: text(row, "detail").unwrap_or_default(),
            })
        })
        .collect()
}

fn count(needs: &[Need], state: State) -> usize {
    needs.iter().filter(|need| need.state == state).count()
}

/// Whether a VM with these needs starts here.
pub fn starts(needs: &[Need]) -> bool {
    count(needs, State::Blocks) == 0
}

/// The banner's title and the line under it.
pub fn verdict(needs: &[Need], subject: &str) -> (String, String) {
    let blocks = count(needs, State::Blocks);
    let off = count(needs, State::Off);
    let notes = count(needs, State::Note);
    let left_out = match off {
        0 => None,
        1 => Some("1 thing left out".to_owned()),
        n => Some(format!("{n} things left out")),
    };
    let noted = match notes {
        0 => None,
        1 => Some("1 note".to_owned()),
        n => Some(format!("{n} notes")),
    };
    if blocks > 0 {
        let first = if blocks == 1 {
            "One need isn't met here".to_owned()
        } else {
            format!("{blocks} needs aren't met here")
        };
        let sub = match left_out {
            Some(left_out) => format!("{first}, and {left_out}."),
            None => format!("{first}."),
        };
        return (format!("{subject} can't start on this computer"), sub);
    }
    let parts: Vec<String> = left_out.into_iter().chain(noted).collect();
    let sub = if parts.is_empty() {
        match needs.len() {
            0 => "Nothing to check.".to_owned(),
            1 => "Its one need is met.".to_owned(),
            n => format!("All {n} of its needs are met."),
        }
    } else {
        format!("Starts, with {}.", parts.join(" and "))
    };
    (format!("{subject} runs on this computer"), sub)
}

/// The verdict as a bar across the column, in the tone of the answer: good, or bad when the VM can't
/// start.
pub fn banner(ui: &mut Ui, needs: &[Need], subject: &str) {
    let (title, sub) = verdict(needs, subject);
    let tone = if starts(needs) { Tone::Good } else { Tone::Bad };
    let _ = Notice::new(tone, sub)
        .layout(NoticeLayout::Bar)
        .title(title)
        .show(ui);
}

/// A command a row's reason points to, with its label: the fix where there is one.
fn fix(need: &Need) -> Option<(&'static str, &'static str)> {
    match (need.item.as_str(), need.state) {
        ("Machine version", State::Note) if need.detail.contains("Upgrade Machine Version") => {
            Some(("vm.upgrade-machine", "Upgrade Machine Version"))
        }
        ("Processor model", State::Note) => Some(("vm.settings", "Choose a processor model")),
        _ => None,
    }
}

/// What the grouped list asks the window to do.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Shown {
    /// A row's fix was pressed: the command to fire.
    pub fire: Option<&'static str>,
}

/// The needs grouped by what matters: what blocks the start, what the VM runs
/// without, what is worth knowing (each with its reason and fix), then the needs met,
/// on one line until `expanded`. `fixes` offers the rows' fixes (a VM in the library
/// has them; a package or OVA doesn't yet).
pub fn grouped(ui: &mut Ui, needs: &[Need], expanded: &mut bool, fixes: bool) -> Shown {
    let mut shown = Shown::default();
    let groups = [
        (State::Blocks, "Blocks the start", Tone::Bad),
        (State::Off, "Runs without", Tone::Warn),
        (State::Note, "Worth knowing", Tone::Info),
    ];
    Stack::new().gap(Gap::Stack).fill_width().show(ui, |ui, _| {
        for (state, title, tone) in groups {
            let rows: Vec<&Need> = needs.iter().filter(|n| n.state == state).collect();
            if rows.is_empty() {
                continue;
            }
            Stack::new().gap(Gap::Item).fill_width().show(ui, |ui, _| {
                Text::new(title).role(TypeRole::Label).tone(tone).show(ui);
                for need in &rows {
                    let fix = fix(need).filter(|_| fixes);
                    let mut notice = Notice::new(tone, need.detail.clone())
                        .layout(NoticeLayout::Card)
                        .title(need.item.clone());
                    if let Some((_, label)) = fix {
                        notice = notice.action(NoticeAction::new(label));
                    }
                    let out = notice.show(ui);
                    if out.action.is_some() {
                        shown.fire = fix.map(|(id, _)| id);
                    }
                }
            });
        }
        let met: Vec<&Need> = needs.iter().filter(|n| n.state == State::Ok).collect();
        if !met.is_empty() {
            Stack::new().gap(Gap::Item).fill_width().show(ui, |ui, _| {
                Text::new(format!("Met here ({})", met.len()))
                    .role(TypeRole::Label)
                    .tone(Tone::Good)
                    .show(ui);
                if *expanded {
                    for need in &met {
                        Text::new(format!("{}: {}", need.item, need.detail)).show(ui);
                    }
                } else {
                    let names: Vec<&str> = met.iter().map(|n| n.item.as_str()).collect();
                    Text::new(names.join(" · ")).shade(Shade::Muted).show(ui);
                }
                let label = if *expanded {
                    "Hide details"
                } else {
                    "Show details"
                };
                if Button::new(label)
                    .variant(Variant::look(Emphasis::Ghost, Tone::Accent))
                    .show(ui)
                    .clicked()
                {
                    *expanded = !*expanded;
                }
            });
        }
    });
    shown
}

/// The VM page's section: the grouped list under its heading.
pub fn section(ui: &mut Ui, needs: &[Need], expanded: &mut bool) -> Shown {
    let mut shown = Shown::default();
    Section::new("Compatibility")
        .id_salt("summary-compatibility")
        .show(ui, |ui, _| {
            shown = grouped(ui, needs, expanded, true);
        });
    shown
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;
    use serde_json::json;

    fn rows(states: &[&str]) -> Vec<Need> {
        let rows: Vec<Value> = states
            .iter()
            .enumerate()
            .map(|(at, state)| json!({"item": format!("Need {at}"), "state": state, "detail": "Why."}))
            .collect();
        needs(&json!({ "rows": rows }))
    }

    #[test]
    fn rows_are_read_and_bad_ones_left_out() {
        let read = needs(&json!({"rows": [
            {"item": "TPM", "state": "ok", "detail": "swtpm is installed."},
            {"item": "Odd", "state": "maybe", "detail": "?"},
            {"state": "ok"},
            "text",
        ]}));
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].item, "TPM");
        assert_eq!(read[0].state, State::Ok);
        assert!(needs(&Value::Null).is_empty());
    }

    #[test]
    fn the_verdict_says_whether_it_starts_and_counts_the_rest() {
        let (title, sub) = verdict(&rows(&["ok", "ok"]), "This VM");
        assert_eq!(title, "This VM runs on this computer");
        assert_eq!(sub, "All 2 of its needs are met.");

        let (_, sub) = verdict(&rows(&["ok", "off", "note", "note"]), "This VM");
        assert_eq!(sub, "Starts, with 1 thing left out and 2 notes.");

        let blocked = rows(&["blocks", "blocks", "off"]);
        assert!(!starts(&blocked));
        let (title, sub) = verdict(&blocked, "Web server");
        assert_eq!(title, "Web server can't start on this computer");
        assert_eq!(sub, "2 needs aren't met here, and 1 thing left out.");

        let (_, sub) = verdict(&rows(&["blocks"]), "It");
        assert_eq!(sub, "One need isn't met here.");
    }

    #[test]
    fn fixes_are_offered_only_where_the_reason_has_one() {
        let need = |item: &str, state, detail: &str| Need {
            item: item.into(),
            state,
            detail: detail.into(),
        };
        assert_eq!(
            fix(&need(
                "Machine version",
                State::Note,
                "deprecated. Upgrade Machine Version moves it"
            )),
            Some(("vm.upgrade-machine", "Upgrade Machine Version"))
        );
        assert_eq!(
            fix(&need("Machine version", State::Blocks, "too new")),
            None
        );
        assert_eq!(fix(&need("TPM", State::Blocks, "no swtpm")), None);
    }
}
