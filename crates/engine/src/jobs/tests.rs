#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::mpsc;

use serde_json::Map;

use super::*;
use crate::Engine;
use crate::commands::{Availability, CommandError, Registry};

/// Waits up to five seconds for `ready`.
fn wait_for(mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < until, "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn arguments(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect()
}

#[test]
fn a_job_reports_its_phase_and_progress_then_its_result() {
    let jobs = Jobs::default();
    let (go, wait) = mpsc::channel::<()>();
    let (reached, at) = mpsc::channel::<()>();
    let job = jobs
        .start(
            "test.copy",
            "Copying things",
            None,
            Box::new(move |ticket| {
                ticket.phase("Copying disk0.qcow2", Some(100));
                assert!(ticket.progress(40));
                reached.send(()).unwrap();
                wait.recv().unwrap();
                Ok(Outcome::Done(json!({"copied": 100})))
            }),
        )
        .unwrap();
    assert_eq!(job.id(), 1);
    at.recv().unwrap();
    assert_eq!(
        job.state(),
        State::Running {
            phase: "Copying disk0.qcow2".into(),
            done: 40,
            total: Some(100)
        }
    );
    let report = job.to_json();
    assert_eq!(report["state"], "running");
    assert_eq!(report["phase"], "Copying disk0.qcow2");
    assert_eq!(report["done"], 40);
    assert_eq!(report["total"], 100);
    assert_eq!(report["label"], "Copying things");
    assert_eq!(report["command"], "test.copy");

    go.send(()).unwrap();
    wait_for(|| job.state().finished());
    assert_eq!(job.state(), State::Done(json!({"copied": 100})));
    assert_eq!(job.to_json()["result"]["copied"], 100);
    wait_for(|| jobs.idle());
}

#[test]
fn failed_work_says_why() {
    let jobs = Jobs::default();
    let job = jobs
        .start(
            "test.fail",
            "Failing",
            None,
            Box::new(|_| Err("the disk is full".into())),
        )
        .unwrap();
    wait_for(|| job.state().finished());
    assert_eq!(job.state(), State::Failed("the disk is full".into()));
    assert_eq!(job.to_json()["why"], "the disk is full");
}

#[test]
fn a_cancelled_job_stops_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let partial = dir.path().join("partial");
    let made = partial.clone();
    let jobs = Jobs::default();
    let (reached, at) = mpsc::channel::<()>();
    let job = jobs
        .start(
            "test.write",
            "Writing",
            None,
            Box::new(move |ticket| {
                std::fs::write(&made, b"half").unwrap();
                ticket.phase("Writing", None);
                reached.send(()).unwrap();
                let mut done = 0;
                while ticket.progress(done) {
                    done += 1;
                    std::thread::sleep(Duration::from_millis(1));
                }
                std::fs::remove_file(&made).unwrap();
                Ok(Outcome::Done(json!("never reported")))
            }),
        )
        .unwrap();
    at.recv().unwrap();
    job.cancel();
    assert_eq!(job.state(), State::Cancelled);
    wait_for(|| jobs.idle());
    assert_eq!(job.state(), State::Cancelled);
    assert!(!partial.exists());
    // Cancelling again, or a finished job, changes nothing.
    job.cancel();
    assert_eq!(job.state(), State::Cancelled);
}

#[test]
fn a_last_step_runs_under_the_engine_at_the_next_command() {
    let mut engine = Engine::for_tests();
    let registry = Registry::default();
    let job = engine
        .jobs()
        .start(
            "test.import",
            "Importing",
            None,
            Box::new(|_| {
                Ok(Outcome::Finish(Box::new(|engine: &mut Engine| {
                    Ok(json!({"running": engine.running_count()}))
                })))
            }),
        )
        .unwrap();
    wait_for(|| job.state() == State::Finishing);
    assert_eq!(job.to_json()["state"], "running");
    assert_eq!(job.to_json()["phase"], "Finishing");

    let listed = registry.run(&mut engine, "job.list", &Map::new()).unwrap();
    assert_eq!(listed["jobs"][0]["state"], "done");
    assert_eq!(listed["jobs"][0]["result"], json!({"running": 0}));

    let failing = engine
        .jobs()
        .start(
            "test.import",
            "Importing",
            None,
            Box::new(|_| {
                Ok(Outcome::Finish(Box::new(|_: &mut Engine| {
                    Err("no room".into())
                })))
            }),
        )
        .unwrap();
    wait_for(|| failing.state() == State::Finishing);
    engine.reap_exited();
    assert_eq!(failing.state(), State::Failed("no room".into()));
}

#[test]
fn a_job_cancelled_before_its_last_step_never_takes_it() {
    let mut engine = Engine::for_tests();
    let (ran, told) = mpsc::channel::<()>();
    let job = engine
        .jobs()
        .start(
            "test.import",
            "Importing",
            None,
            Box::new(move |_| {
                Ok(Outcome::Finish(Box::new(move |_: &mut Engine| {
                    ran.send(()).unwrap();
                    Ok(Value::Null)
                })))
            }),
        )
        .unwrap();
    wait_for(|| job.state() == State::Finishing);
    job.cancel();
    engine.settle_jobs();
    assert_eq!(job.state(), State::Cancelled);
    assert!(told.try_recv().is_err());
}

#[test]
fn commands_changing_a_vm_wait_for_its_job() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Debian.vmcraft");
    std::fs::create_dir(&bundle).unwrap();
    // Named another way, it is still the same VM.
    let other_name = dir.path().join(".").join("Debian.vmcraft");

    let mut engine = Engine::for_tests();
    let registry = Registry::default();
    let (go, wait) = mpsc::channel::<()>();
    let job = engine
        .jobs()
        .start(
            "vm.move",
            "Moving Debian",
            Some(&bundle),
            Box::new(move |_| {
                wait.recv().unwrap();
                Ok(Outcome::Done(Value::Null))
            }),
        )
        .unwrap();

    let named = arguments(&[("bundle", json!(other_name))]);
    for id in ["vm.power-on", "vm.clone", "snapshot.delete", "vm.displays"] {
        match registry.availability(&engine, id, &named) {
            Availability::Disabled(reason) => {
                assert!(
                    reason.contains("Moving Debian is in progress"),
                    "{id}: {reason}"
                );
            }
            other => panic!("{id} is {other:?}"),
        }
    }
    let error = registry
        .run(&mut engine, "vm.power-on", &named)
        .unwrap_err();
    assert!(
        matches!(&error, CommandError::Disabled(reason) if reason.contains("Moving Debian")),
        "{error}"
    );
    for id in crate::commands::READS_ONLY {
        if let Availability::Disabled(reason) = registry.availability(&engine, id, &named) {
            assert!(!reason.contains("in progress"), "{id}: {reason}");
        }
    }
    // Another VM, and commands naming no VM, aren't held up.
    let elsewhere = arguments(&[("bundle", json!(dir.path().join("Other.vmcraft")))]);
    assert!(!matches!(
        registry.availability(&engine, "vm.power-on", &elsewhere),
        Availability::Disabled(reason) if reason.contains("in progress")
    ));
    registry.run(&mut engine, "job.list", &Map::new()).unwrap();

    // One job a VM at a time.
    let error = engine
        .jobs()
        .start(
            "vm.move",
            "Moving again",
            Some(&other_name),
            Box::new(|_| Ok(Outcome::Done(Value::Null))),
        )
        .unwrap_err();
    assert!(error.contains("Moving Debian is still running"), "{error}");

    go.send(()).unwrap();
    wait_for(|| job.state().finished());
    assert!(engine.jobs().busy(&bundle).is_none());
    assert!(!matches!(
        registry.availability(&engine, "vm.power-on", &named),
        Availability::Disabled(reason) if reason.contains("in progress")
    ));
}

#[test]
fn job_commands_cancel_and_dismiss() {
    let mut engine = Engine::for_tests();
    let registry = Registry::default();
    let job = engine
        .jobs()
        .start(
            "test.wait",
            "Waiting",
            None,
            Box::new(|ticket| {
                while !ticket.cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(Outcome::Done(Value::Null))
            }),
        )
        .unwrap();
    let id = json!(job.id());

    let error = registry
        .run(
            &mut engine,
            "job.dismiss",
            &arguments(&[("id", id.clone())]),
        )
        .unwrap_err();
    assert!(error.to_string().contains("still running"), "{error}");

    let cancelled = registry
        .run(&mut engine, "job.cancel", &arguments(&[("id", id.clone())]))
        .unwrap();
    assert_eq!(cancelled["state"], "cancelled");
    wait_for(|| engine.jobs().idle());

    registry
        .run(
            &mut engine,
            "job.dismiss",
            &arguments(&[("id", id.clone())]),
        )
        .unwrap();
    let listed = registry.run(&mut engine, "job.list", &Map::new()).unwrap();
    assert_eq!(listed["jobs"], json!([]));

    for command in ["job.cancel", "job.dismiss"] {
        let error = registry
            .run(&mut engine, command, &arguments(&[("id", id.clone())]))
            .unwrap_err();
        assert!(error.to_string().contains("there is no job"), "{error}");
        assert!(
            registry
                .run(&mut engine, command, &arguments(&[("id", json!(0))]))
                .is_err()
        );
        assert!(
            registry
                .run(&mut engine, command, &arguments(&[("id", json!("1"))]))
                .is_err()
        );
    }
}

#[test]
fn only_the_latest_finished_jobs_are_kept() {
    let jobs = Jobs::default();
    for _ in 0..KEEP_FINISHED + 5 {
        let job = jobs
            .start(
                "test.quick",
                "Quick",
                None,
                Box::new(|_| Ok(Outcome::Done(Value::Null))),
            )
            .unwrap();
        wait_for(|| job.state().finished());
    }
    let (go, wait) = mpsc::channel::<()>();
    let running = jobs
        .start(
            "test.slow",
            "Slow",
            None,
            Box::new(move |_| {
                wait.recv().unwrap();
                Ok(Outcome::Done(Value::Null))
            }),
        )
        .unwrap();
    let all = jobs.all();
    assert_eq!(all.len(), KEEP_FINISHED + 1);
    assert_eq!(all.last().unwrap().id(), running.id());
    // The oldest went first.
    assert_eq!(all[0].id(), 6);
    go.send(()).unwrap();
}

#[test]
fn only_so_many_jobs_run_at_once() {
    let jobs = Jobs::default();
    for _ in 0..MAX_RUNNING {
        jobs.start(
            "test.wait",
            "Waiting",
            None,
            Box::new(|ticket| {
                while !ticket.cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(Outcome::Done(Value::Null))
            }),
        )
        .unwrap();
    }
    let error = jobs
        .start(
            "test.one-more",
            "One more",
            None,
            Box::new(|_| Ok(Outcome::Done(Value::Null))),
        )
        .unwrap_err();
    assert!(error.contains("jobs are running already"), "{error}");
    jobs.cancel_all(Duration::from_secs(5));
    assert!(jobs.idle());
    assert!(jobs.all().iter().all(|job| job.state() == State::Cancelled));
}

#[test]
fn shutting_the_engine_down_cancels_its_jobs() {
    let mut engine = Engine::for_tests();
    let job = engine
        .jobs()
        .start(
            "test.wait",
            "Waiting",
            None,
            Box::new(|ticket| {
                while !ticket.cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(Outcome::Done(Value::Null))
            }),
        )
        .unwrap();
    engine.shut_down_all(Duration::from_secs(1));
    assert_eq!(job.state(), State::Cancelled);
    assert!(engine.jobs().idle());
}
