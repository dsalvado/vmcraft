//! Plain error messages (M9.4): a known error is shown as what happened, why and what
//! to do, with **Fix** where there is a command for it; the error's own text is the
//! detail, behind a toggle.
//!
//! The words come from `vm_core::problems`, shared with the CLI and the agent's API.
//! A failed command's message reaches the window as a note; [`toast`] turns a known
//! one into a card with Fix and Details, and [`ProblemView`] is the dialog Details
//! opens. Its Help opens the user guide's section on the problem (M9.11).

use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Gap, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::Text;
use craft::ui::layout_components::Stack;
use craft::ui::runtime::toast::{Toast, ToastAction, ToastKind};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use egui::Ui;
use vm_core::problems::Problem;

use crate::dialogs::Outcome;

/// The dialog's width.
const WIDTH: f32 = 520.0;
/// The detail's height before it scrolls.
const DETAIL_HEIGHT: f32 = 200.0;
/// The most of an error's text kept: errors can quote long logs.
const MAX_DETAIL: usize = 8 * 1024;
/// How long a problem's card stays, in seconds.
const CARD_SECONDS: f32 = 30.0;

/// What a problem's card or dialog asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Run the fix's command.
    Fix(&'static str),
    /// Show the dialog with the detail.
    Details,
    /// Nothing more.
    Close,
}

/// The card for `problem`: what happened as the title, why, what to do, then Fix
/// (when there is one) and Details.
pub fn toast(problem: &Problem) -> Toast {
    let mut card = Toast::new(problem.why)
        .title(problem.what)
        .lines([format!("What to do: {}", problem.todo)])
        .tone(Tone::Warn)
        .kind(ToastKind::Decision)
        .timeout(Some(CARD_SECONDS));
    if let Some(fix) = problem.fix {
        card = card.action(ToastAction::new(fix.label));
    }
    card.action(ToastAction::new("Details…"))
}

/// What the card's action at `index` means.
pub fn card_action(problem: &Problem, index: usize) -> Next {
    match (problem.fix, index) {
        (Some(fix), 0) => Next::Fix(fix.command),
        (Some(_), 1) | (None, 0) => Next::Details,
        _ => Next::Close,
    }
}

/// The dialog Details opens.
#[derive(Debug, Clone)]
pub struct ProblemView {
    problem: &'static Problem,
    detail: String,
    show_detail: bool,
    open: bool,
    to_copy: Option<String>,
    to_help: Option<String>,
}

impl ProblemView {
    pub fn new(problem: &'static Problem, detail: &str) -> Self {
        Self {
            problem,
            detail: detail.chars().take(MAX_DETAIL).collect(),
            show_detail: false,
            open: true,
            to_copy: None,
            to_help: None,
        }
    }

    /// The text Copy Details asked for, once.
    pub fn take_copy(&mut self) -> Option<String> {
        self.to_copy.take()
    }

    /// The guide's page Help asked for, once.
    pub fn take_help(&mut self) -> Option<String> {
        self.to_help.take()
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Result<Outcome, String>> {
        let problem = self.problem;
        let mut open = self.open;
        let mut buttons = Vec::new();
        if let Some(fix) = problem.fix {
            buttons.push(FooterButton::new(fix.label, DialogRole::Accept));
        }
        buttons.push(FooterButton::new("Help", DialogRole::Other));
        buttons.push(FooterButton::new("Copy Details", DialogRole::Other));
        buttons.push(FooterButton::new("Close", DialogRole::Cancel));
        let mut toggle = false;
        let shown = Dialog::new(problem.what)
            .opened(Bind::bound(&mut open))
            .buttons(buttons)
            .show(ui, |ui, _| {
                ui.set_width(WIDTH);
                ui.set_max_width(WIDTH);
                Stack::new().gap(Gap::Stack).fill_width().show(ui, |ui, _| {
                    Text::new(problem.why).show(ui);
                    Text::new("What to do").role(TypeRole::Label).show(ui);
                    Text::new(problem.todo).show(ui);
                    let label = if self.show_detail {
                        "Hide Details"
                    } else {
                        "Show Details"
                    };
                    toggle = Button::new(label).show(ui).clicked();
                    if self.show_detail {
                        egui::ScrollArea::vertical()
                            .max_height(DETAIL_HEIGHT)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                Text::new(self.detail.clone()).role(TypeRole::Mono).show(ui);
                            });
                    }
                });
            });
        if toggle {
            self.show_detail = !self.show_detail;
        }
        self.open = open;
        let fix = problem.fix.map(|fix| fix.command);
        // Help and Copy Details come after Fix, when there is one.
        let first = usize::from(fix.is_some());
        let picked = shown.output.picked.map(|index| match (fix, index) {
            (Some(command), 0) => Some(Next::Fix(command)),
            _ if index == first => {
                // A footer button closes the dialog; Help keeps it open.
                self.to_help = Some(problem.help());
                self.open = true;
                None
            }
            _ if index == first + 1 => {
                // Copying keeps it open too.
                self.to_copy = Some(self.copied());
                self.open = true;
                None
            }
            _ => Some(Next::Close),
        });
        match (picked, shown.output.closed) {
            (Some(Some(next)), _) => Some(Ok(Outcome::Problem(next))),
            (Some(None), _) => None,
            (None, Some(_)) => Some(Ok(Outcome::Problem(Next::Close))),
            (None, None) => None,
        }
    }

    /// What Copy Details puts on the clipboard: the plain words, then the detail.
    fn copied(&self) -> String {
        format!(
            "{}\n{}\nWhat to do: {}\n\nDetails:\n{}",
            self.problem.what, self.problem.why, self.problem.todo, self.detail
        )
    }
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

    #[test]
    fn card_actions_are_fix_then_details() {
        let with_fix = vm_core::problems::explain("QEMU did not answer in time").unwrap();
        assert_eq!(card_action(with_fix, 0), Next::Fix("vm.log"));
        assert_eq!(card_action(with_fix, 1), Next::Details);
        let card = toast(with_fix);
        assert_eq!(card.actions.len(), 2);
        let without = vm_core::problems::explain("Too many open files (os error 24)").unwrap();
        assert_eq!(card_action(without, 0), Next::Details);
        assert_eq!(toast(without).actions.len(), 1);
    }

    #[test]
    fn the_detail_is_bounded_and_copied_with_the_words() {
        let problem = vm_core::problems::explain("the connection to QEMU closed").unwrap();
        let view = ProblemView::new(problem, &"x".repeat(100_000));
        assert_eq!(view.detail.len(), MAX_DETAIL);
        assert!(view.copied().starts_with(problem.what));
    }
}
