//! Real processes, no memory pressure.
mod common;
use common::Sandbox;
use launchd_oomd::jobs::{kill_job, Key};
use launchd_oomd::sys;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

const SMALL: &str = "0.01 1 0 idle 20";

#[test]
fn a_whole_job_dies_including_the_child_that_left_the_group() {
    let s = Sandbox::new("escape");
    let mut job = s.spawn("job", &format!("{SMALL} 4 escape"));
    let mut other = s.spawn("neighbour", &format!("{SMALL} 2"));
    std::thread::sleep(Duration::from_millis(700));
    let key = Key::Group(job.id() as i32);
    let table = s.table(&[]);
    let in_group = s.running().iter().filter(|p| Key::Group(p.pgid) == key).count();
    assert_eq!((in_group, s.count("job"), s.count("neighbour")), (3, 4, 2), "one of four has left the group");

    assert_eq!(kill_job(key, &table, || s.table(&[]), sys::kill), 4);
    let _ = job.wait();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!((s.count("job"), s.count("neighbour")), (0, 2));
    other.kill().unwrap();
    let _ = other.wait();
}

#[test]
fn a_recycled_pid_is_not_killed() {
    let s = Sandbox::new("recycled");
    let mut child = s.spawn("job", SMALL);
    std::thread::sleep(Duration::from_millis(300));
    let mut old = s.running().remove(0);
    old.start -= 1;
    assert!(!sys::kill(&old));
    assert_eq!(s.count("job"), 1);
    child.kill().unwrap();
    let _ = child.wait();
}

#[test]
fn a_full_log_file_is_replaced() {
    let s = Sandbox::new("log");
    let log = s.0.join("x.log");
    std::fs::File::create(&log).unwrap().set_len(5_000_000).unwrap();
    let mut guard = Command::new(env!("CARGO_BIN_EXE_launchd-oomd")).arg("--log").arg(&log).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let _ = guard.kill();
    let _ = guard.wait();
    assert_eq!(std::fs::metadata(s.0.join("x.old")).unwrap().len(), 5_000_000);
    assert!(std::fs::read_to_string(&log).unwrap().contains(" started "));
}

#[test]
fn the_guard_survives_when_its_log_cannot_be_written() {
    let mut guard =
        Command::new(env!("CARGO_BIN_EXE_launchd-oomd")).arg("--trace").stdout(Stdio::piped()).spawn().unwrap();
    let mut first = String::new();
    BufReader::new(guard.stdout.take().unwrap()).read_line(&mut first).unwrap(); // the pipe closes here
    assert!(first.contains("mode=log-only"), "{first}");
    std::thread::sleep(Duration::from_secs(3)); // at least one failing write
    let ended = guard.try_wait().unwrap();
    let _ = guard.kill();
    let _ = guard.wait();
    assert_eq!(ended, None);
}
