#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::test_agent::{Stream, agent};

const QUICK: Pace = Pace {
    retry: Duration::from_millis(1),
    limit: Duration::from_millis(200),
};

/// The fake guest: how many connections fail first, and what `guest-set-time` says.
struct Guest {
    down_for: usize,
    connections: usize,
    refuse: bool,
    set: Vec<i64>,
}

fn guest(down_for: usize, refuse: bool) -> Arc<Mutex<Guest>> {
    Arc::new(Mutex::new(Guest {
        down_for,
        connections: 0,
        refuse,
        set: Vec::new(),
    }))
}

fn connector(
    guest: &Arc<Mutex<Guest>>,
) -> impl Fn() -> Result<GuestAgent<Stream>, GaError> + Send + 'static {
    let guest = Arc::clone(guest);
    move || {
        {
            let mut g = guest.lock().unwrap();
            g.connections += 1;
            if g.connections <= g.down_for {
                return Err(GaError::NoAnswer);
            }
        }
        let guest = Arc::clone(&guest);
        Ok(agent(move |name, args| {
            assert_eq!(name, "guest-set-time");
            let mut g = guest.lock().unwrap();
            if g.refuse {
                json!({"error": {"class": "GenericError",
                                 "desc": "Command guest-set-time has been disabled\u{7}"}})
            } else {
                g.set.push(args["time"].as_i64().unwrap());
                json!({"return": {}})
            }
        }))
    }
}

fn wait(sync: &ClockSync) -> State {
    let end = Instant::now() + Duration::from_secs(10);
    while sync.state() == State::Setting {
        assert!(Instant::now() < end, "never finished");
        std::thread::sleep(Duration::from_millis(2));
    }
    sync.state()
}

#[test]
fn the_guest_gets_the_hosts_time() {
    let g = guest(0, false);
    let before = now_ns().unwrap();
    let sync = ClockSync::start(connector(&g), || true, QUICK);
    assert_eq!(wait(&sync), State::Set);
    let after = now_ns().unwrap();
    let set = g.lock().unwrap().set.clone();
    assert_eq!(set.len(), 1);
    assert!(before <= set[0] && set[0] <= after);
    assert_eq!(sync.to_json(), json!({"state": "set"}));
}

#[test]
fn an_agent_still_waking_is_tried_again() {
    let g = guest(3, false);
    let sync = ClockSync::start(connector(&g), || true, QUICK);
    assert_eq!(wait(&sync), State::Set);
    assert_eq!(g.lock().unwrap().connections, 4);
}

#[test]
fn failures_say_why_and_stop() {
    // Refused: once, not again.
    let g = guest(0, true);
    let sync = ClockSync::start(connector(&g), || true, QUICK);
    let State::Failed(why) = wait(&sync) else {
        panic!("refused")
    };
    assert!(why.contains("disabled") && !why.contains('\u{7}'), "{why}");
    assert_eq!(g.lock().unwrap().connections, 1);
    let said = sync.to_json();
    assert_eq!(said["state"], "failed");
    assert!(said["why"].as_str().unwrap().contains("may be behind"));

    // No agent at all: gives up at the limit.
    let g = guest(usize::MAX, false);
    let sync = ClockSync::start(connector(&g), || true, QUICK);
    let State::Failed(why) = wait(&sync) else {
        panic!("no agent")
    };
    assert!(why.contains("did not answer"), "{why}");
}

#[test]
fn a_vm_that_stops_ends_the_attempts() {
    let g = guest(usize::MAX, false);
    let slow = Pace {
        retry: Duration::from_millis(1),
        limit: Duration::from_secs(60),
    };
    let sync = ClockSync::start(connector(&g), || false, slow);
    assert_eq!(wait(&sync), State::Failed("the VM stopped".into()));
    assert_eq!(g.lock().unwrap().connections, 1);
}
