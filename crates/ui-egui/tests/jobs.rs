//! Jobs in the status bar, over a real engine: progress, Cancel, and a message when a
//! job ends.

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use craft::ui::testing::Fixture;
use egui::Vec2;
use engine::Engine;
use engine::commands::Registry;
use engine::jobs::{Jobs, Outcome, Ticket};
use serde_json::{Map, Value, json};
use ui_egui::backend::Backend;
use ui_egui::jobs::JobRow;
use ui_egui::{BuildInfo, Vmcraft};

struct Local {
    engine: Engine,
    registry: Registry,
}

impl Backend for Local {
    fn describe(&mut self) -> Result<Value, String> {
        Ok(self.registry.describe())
    }
    fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        self.registry
            .run(&mut self.engine, id, arguments)
            .map_err(|e| e.to_string())
    }
    fn place(&self) -> String {
        "this test".into()
    }
}

/// A window over an engine, and that engine's jobs to start work in.
fn window() -> (Rc<RefCell<Vmcraft>>, Jobs) {
    let engine = Engine::for_tests();
    let jobs = engine.jobs().clone();
    let backend = Local {
        engine,
        registry: Registry::default(),
    };
    let app = Vmcraft::new(Box::new(backend), BuildInfo::UNKNOWN, false);
    (Rc::new(RefCell::new(app)), jobs)
}

fn shows(fixture: &Fixture, words: &str) -> bool {
    fixture.texts().iter().any(|t| t.text.contains(words))
}

/// Moves the clock past the next look at the jobs, and draws.
fn later(fixture: &mut Fixture) {
    fixture.advance(1.0).idle(4);
}

fn wait_for(mut ready: impl FnMut() -> bool) {
    for _ in 0..500 {
        if ready() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out");
}

#[test]
fn a_running_job_shows_its_progress_and_its_end() {
    let (app, jobs) = window();
    let mut fixture = Fixture::new({
        let app = Rc::clone(&app);
        move |ui| app.borrow_mut().ui(ui)
    });
    fixture.room(Vec2::new(1400.0, 800.0)).idle(4);
    assert!(app.borrow().jobs().is_empty());

    let (go, wait) = mpsc::channel::<()>();
    let job = jobs
        .start(
            "vm.move",
            "Moving Debian",
            None,
            Box::new(move |ticket: &Ticket| {
                ticket.phase("Copying disk0.qcow2", Some(200));
                ticket.progress(90);
                wait.recv().unwrap();
                Ok(Outcome::Done(json!({"note": "It is in /media/backup."})))
            }),
        )
        .unwrap();
    wait_for(|| matches!(job.state(), engine::jobs::State::Running { done: 90, .. }));

    // A job started elsewhere is seen at the next idle look.
    later(&mut fixture);
    fixture.advance(5.0).idle(4);
    assert_eq!(
        app.borrow().jobs(),
        [JobRow {
            id: job.id(),
            label: "Moving Debian".into(),
            state: "running".into(),
            phase: "Copying disk0.qcow2".into(),
            done: 90,
            total: Some(200),
        }]
    );
    assert!(shows(&fixture, "Moving Debian: Copying disk0.qcow2, 45%"));
    assert!(fixture.by_label("Cancel").is_some());

    go.send(()).unwrap();
    wait_for(|| job.state().finished());
    later(&mut fixture);
    assert!(app.borrow().jobs().is_empty());
    assert!(
        shows(&fixture, "Moving Debian is done. It is in /media/backup."),
        "the end is told"
    );
    assert!(fixture.by_label("Cancel").is_none());
}

#[test]
fn cancel_in_the_status_bar_stops_the_job() {
    let (app, jobs) = window();
    let job = jobs
        .start(
            "vm.move",
            "Moving Debian",
            None,
            Box::new(|ticket: &Ticket| {
                ticket.phase("Writing the package", None);
                while !ticket.cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(Outcome::Done(Value::Null))
            }),
        )
        .unwrap();
    let mut fixture = Fixture::new({
        let app = Rc::clone(&app);
        move |ui| app.borrow_mut().ui(ui)
    });
    fixture.room(Vec2::new(1400.0, 800.0)).idle(4);
    later(&mut fixture);
    assert!(shows(&fixture, "Moving Debian: Writing the package"));

    let cancel = fixture.by_label("Cancel").unwrap();
    fixture.click(&cancel).idle(4);
    assert_eq!(job.state(), engine::jobs::State::Cancelled);
    later(&mut fixture);
    assert!(shows(&fixture, "Moving Debian was cancelled."));
    assert!(app.borrow().jobs().is_empty());
    wait_for(|| jobs.idle());
}

#[test]
fn jobs_that_ended_before_the_window_looked_are_not_told() {
    let (app, jobs) = window();
    let failed = jobs
        .start(
            "vm.move",
            "Moving Old",
            None,
            Box::new(|_: &Ticket| Err("full".into())),
        )
        .unwrap();
    wait_for(|| failed.state().finished());
    let mut fixture = Fixture::new({
        let app = Rc::clone(&app);
        move |ui| app.borrow_mut().ui(ui)
    });
    fixture.room(Vec2::new(1400.0, 800.0)).idle(4);
    later(&mut fixture);
    assert!(!shows(&fixture, "Moving Old"));

    // One it saw fail is told, with why.
    let (go, wait) = mpsc::channel::<()>();
    jobs.start(
        "vm.move",
        "Moving New",
        None,
        Box::new(move |_: &Ticket| {
            wait.recv().unwrap();
            Err("the folder is full".into())
        }),
    )
    .unwrap();
    fixture.advance(5.0).idle(4);
    assert!(shows(&fixture, "Moving New"));
    go.send(()).unwrap();
    wait_for(|| jobs.all().iter().all(|job| job.state().finished()));
    later(&mut fixture);
    assert!(shows(&fixture, "Moving New failed: the folder is full"));
}

#[test]
fn the_status_bar_counts_jobs_beyond_three() {
    let (app, jobs) = window();
    for n in 0..5 {
        jobs.start(
            "test.wait",
            format!("Job {n}"),
            None,
            Box::new(|ticket: &Ticket| {
                while !ticket.cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(Outcome::Done(Value::Null))
            }),
        )
        .unwrap();
    }
    let mut fixture = Fixture::new(move |ui| app.borrow_mut().ui(ui));
    fixture.room(Vec2::new(1600.0, 800.0)).idle(4);
    later(&mut fixture);
    assert!(shows(&fixture, "Job 2"));
    assert!(!shows(&fixture, "Job 3"));
    assert!(shows(&fixture, "and 2 more"));
    jobs.cancel_all(Duration::from_secs(5));
}

#[test]
fn rows_read_from_hostile_replies_stay_sane() {
    let row = JobRow {
        id: 1,
        label: "Moving".into(),
        state: "running".into(),
        phase: String::new(),
        done: u64::MAX,
        total: Some(3),
    };
    assert_eq!(row.percent(), Some(100));
    assert_eq!(row.line(), "Moving, 100%");
    let none = JobRow {
        total: Some(0),
        ..row.clone()
    };
    assert_eq!(none.percent(), None);
    assert_eq!(none.line(), "Moving");
}
