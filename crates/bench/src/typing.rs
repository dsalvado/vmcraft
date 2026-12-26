//! Console input to frame (M9.7): how long a key typed in the console takes to show.
//!
//! The console is opened as the window opens it (the `console` crate, on QEMU's D-Bus
//! display, or on its VNC server where there is none), on the guest's text console at
//! its login prompt. A key is typed (`a`, then Backspace, in turn, so the prompt ends
//! as it began) and the time until the console's picture changes is taken, once the
//! screen has been quiet for a moment; a wake-up counts only when pixels changed. The
//! cursor's blinking is turned off first in the guest, so only the typing changes the
//! picture.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use console::{Console, Input};

/// How many keys are timed; the result is their median.
pub const TRIES: usize = 20;
/// How long the picture must stay unchanged before a key is typed.
const QUIET: Duration = Duration::from_millis(300);
/// The longest wait for quiet; a screen that never settles is measured anyway.
const SETTLE: Duration = Duration::from_secs(3);
/// The longest a key may take to show before it counts as missed.
const MISSED: Duration = Duration::from_secs(5);
/// QEMU's key numbers: `a` and Backspace.
const KEY_A: u32 = 0x1e;
const BACKSPACE: u32 = 0x0e;

/// A console's screen changes, each as the time it was heard.
pub type Changes = mpsc::Receiver<Instant>;

/// A notifier for [`Console::connect`] and the receiver of what it hears.
pub fn notifier() -> (impl Fn() + Send + Sync + 'static, Changes) {
    let (sender, changes) = mpsc::channel();
    (
        move || {
            let _ = sender.send(Instant::now());
        },
        changes,
    )
}

/// The median time, in milliseconds, from typing a key to the console's picture
/// changing, over [`TRIES`] keys.
pub fn key_to_frame(console: &Console, changes: &Changes) -> Result<f64, String> {
    first_picture(console)?;
    let mut times = Vec::new();
    let mut missed = 0;
    for turn in 0..TRIES {
        settle(console, changes);
        let qnum = if turn % 2 == 0 { KEY_A } else { BACKSPACE };
        let typed = Instant::now();
        console.send(Input::Key { qnum, down: true });
        console.send(Input::Key { qnum, down: false });
        match drawn(console, changes, typed + MISSED) {
            Some(heard) => times.push(heard.saturating_duration_since(typed).as_secs_f64() * 1e3),
            None => missed += 1,
        }
    }
    if let Some(why) = console.with_screen(|screen| screen.closed.clone()) {
        return Err(format!("the console closed: {why}"));
    }
    if missed > TRIES / 4 {
        return Err(format!(
            "{missed} of {TRIES} keys never showed on the console"
        ));
    }
    median(&mut times).ok_or_else(|| "no key showed on the console".into())
}

/// When the picture next changed, by `deadline`. The console also wakes its front end
/// for things that change no pixels (input sent, a partial message read), so a wake-up
/// counts only when the screen holds a changed part.
fn drawn(console: &Console, changes: &Changes, deadline: Instant) -> Option<Instant> {
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        let heard = changes.recv_timeout(left).ok()?;
        if console
            .with_screen(|screen| screen.take_changed())
            .is_some()
        {
            return Some(heard);
        }
    }
}

/// Waits for the console's first picture.
fn first_picture(console: &Console) -> Result<(), String> {
    let end = Instant::now() + Duration::from_secs(20);
    while console.with_screen(|screen| screen.frame.width == 0) {
        if Instant::now() > end {
            return Err("the console showed no picture".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Waits until the picture hasn't changed for [`QUIET`] (at most [`SETTLE`]), and
/// forgets the changes so far.
fn settle(console: &Console, changes: &Changes) {
    let end = Instant::now() + SETTLE;
    while changes.recv_timeout(QUIET).is_ok() && Instant::now() < end {}
    while changes.try_recv().is_ok() {}
    console.with_screen(|screen| screen.take_changed());
}

/// The median of `values`, rounded to a tenth.
pub fn median(values: &mut [f64]) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    let value = if values.len() % 2 == 1 {
        *values.get(middle)?
    } else {
        (values.get(middle.checked_sub(1)?)? + values.get(middle)?) / 2.0
    };
    Some((value * 10.0).round() / 10.0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn medians_of_odd_and_even_counts() {
        assert_eq!(median(&mut [30.0, 10.0, 20.0]), Some(20.0));
        assert_eq!(median(&mut [10.0, 40.0, 20.0, 30.0]), Some(25.0));
        assert_eq!(median(&mut [12.34]), Some(12.3));
        assert_eq!(median(&mut []), None);
    }

    #[test]
    fn the_notifier_stamps_each_change() {
        let (notify, changes) = notifier();
        let before = Instant::now();
        notify();
        notify();
        let first = changes.try_recv().unwrap();
        assert!(first >= before);
        assert!(changes.try_recv().is_ok());
        assert!(changes.try_recv().is_err());
    }
}
