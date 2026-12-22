//! Closing the window while VMs run: the question it asks first, and what each answer
//! does with the VMs.

use crate::dialogs::{Choose, Outcome};

/// What to do with the running VMs before the window closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseHow {
    /// They go on without the window.
    Leave,
    /// Each is suspended, then the window closes.
    Suspend,
    /// Each guest is asked to shut down; the window closes once all have.
    ShutDown,
    /// Each is turned off at once, then the window closes.
    PowerOff,
    /// The window stays open after all.
    Stay,
}

/// Where the window is on its way to closing.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Closing {
    /// Not closing.
    #[default]
    No,
    /// Closes once no VM runs here; when that was last looked at, on the window's clock.
    Waiting { looked: Option<f64> },
    /// Closes at the next frame with no dialog open.
    Now,
}

/// How often a closing window looks whether its VMs have stopped.
pub const LOOK_EVERY: f64 = 1.0;

/// The most names a message lists.
const MAX_NAMES: usize = 3;

/// The running VMs in words: "Alpine", "Alpine and Debian", "Alpine, Debian, Arch and 2
/// more".
pub fn names(vms: &[String]) -> String {
    let shown: Vec<&str> = vms.iter().take(MAX_NAMES).map(String::as_str).collect();
    let more = vms.len().saturating_sub(shown.len());
    if more > 0 {
        return format!("{} and {more} more", shown.join(", "));
    }
    match shown.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The question for the running VMs named `vms`. `outlive`: they can go on without the
/// window. `waiting`: they were asked to shut down and haven't yet.
pub fn question(vms: &[String], outlive: bool, waiting: bool) -> Choose {
    let one = vms.len() == 1;
    let (is, it, they) = if one {
        ("is", "it", "it goes")
    } else {
        ("are", "them", "they go")
    };
    let mut message = format!("{} {is} still running", names(vms));
    message.push_str(if waiting {
        ", after being asked to shut down."
    } else {
        "."
    });
    message.push(' ');
    if outlive {
        message.push_str(&format!(
            "In the background, {they} on without this window; open vmcraft again to get back to {it}."
        ));
    } else {
        message.push_str(&format!(
            "vmcraft's background service isn't running, so {they} off with this window."
        ));
    }
    let answer = |label: &str, how| (label.to_owned(), Outcome::CloseWindow(how));
    let mut answers = Vec::new();
    if outlive {
        answers.push(answer("Run in Background", CloseHow::Leave));
    }
    if waiting {
        answers.push(("Keep Waiting".to_owned(), Outcome::Closed));
        answers.push(answer("Power Off", CloseHow::PowerOff));
        answers.push(answer("Don't Close", CloseHow::Stay));
    } else {
        answers.push(answer("Suspend", CloseHow::Suspend));
        answers.push(answer("Shut Down", CloseHow::ShutDown));
        answers.push(("Cancel".to_owned(), Outcome::Closed));
    }
    Choose::new("Close the Window?".into(), message, answers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vms(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn labels(question: &Choose) -> Vec<&str> {
        question.answers.iter().map(|(l, _)| l.as_str()).collect()
    }

    #[test]
    fn names_stay_short() {
        assert_eq!(names(&vms(&["A"])), "A");
        assert_eq!(names(&vms(&["A", "B"])), "A and B");
        assert_eq!(names(&vms(&["A", "B", "C"])), "A, B and C");
        assert_eq!(
            names(&vms(&["A", "B", "C", "D", "E"])),
            "A, B, C and 2 more"
        );
        assert_eq!(names(&[]), "");
    }

    #[test]
    fn the_background_is_offered_only_where_vms_outlive_the_window() {
        let with_agent = question(&vms(&["A"]), true, false);
        assert_eq!(
            labels(&with_agent),
            ["Run in Background", "Suspend", "Shut Down", "Cancel"]
        );
        assert!(with_agent.message.starts_with("A is still running. "));
        let alone = question(&vms(&["A", "B"]), false, false);
        assert_eq!(labels(&alone), ["Suspend", "Shut Down", "Cancel"]);
        assert!(alone.message.contains("they go off with this window"));
    }

    #[test]
    fn a_guest_that_ignores_the_request_can_be_powered_off() {
        assert_eq!(
            labels(&question(&vms(&["A"]), false, true)),
            ["Keep Waiting", "Power Off", "Don't Close"]
        );
    }
}
