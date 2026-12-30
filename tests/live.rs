//! Real memory pressure: about 20 GB of load on a 16 GB Mac, bounded and self-ending. Slow, so only on request:
//!     cargo test --release --test live -- --ignored --test-threads=1 [NAME]
//! launchd-oomd kills for real here, but can only see the load programs.
mod common;
use common::Sandbox;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// Runs the jobs for `sec` seconds next to a killing launchd-oomd and returns how many processes of each are left.
fn run(name: &str, sec: u64, options: &[&str], jobs: &[(&str, &str)]) -> Vec<usize> {
    let ci = Command::new("ps").args(["-Ao", "comm="]).output().unwrap().stdout;
    assert!(
        std::env::var_os("LIVE_ON_CI").is_some() // a throwaway Mac that runs nothing else
            || !String::from_utf8_lossy(&ci).lines().any(|l| l.ends_with("/bin/Runner.Worker")),
        "real CI is running, not started"
    );
    let s = Sandbox::new(name);
    let log = s.0.join("log");
    let mut guard = Command::new(env!("CARGO_BIN_EXE_launchd-oomd"))
        .args(["--kill", "--trace", "--only", &s.only()])
        .args(options)
        .stdout(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut children: Vec<Child> =
        jobs.iter().map(|(n, args)| s.spawn(n, &args.replace("END", &(sec + 5).to_string()))).collect();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(sec) {
        std::thread::sleep(Duration::from_millis(500));
        children.iter_mut().for_each(|c| {
            let _ = c.try_wait();
        });
    }
    let left = jobs.iter().map(|(n, _)| s.count(n)).collect();
    let alive = guard.try_wait().unwrap().is_none();
    let _ = guard.kill();
    let _ = guard.wait();
    println!("== {name}");
    for (i, l) in std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter(|l| !l.contains(" trace ") || l.contains("held=1"))
        .enumerate()
    {
        if i < 20 {
            println!("   {}", &l[11..])
        }
    }
    for (n, _) in jobs {
        let speed: Vec<String> = std::fs::read_to_string(s.0.join(format!("{n}.out")))
            .unwrap()
            .lines()
            .step_by(4)
            .map(|l| l.replace(' ', "s:"))
            .collect();
        if !speed.is_empty() {
            println!("   {n} GB/s {}", speed.join(" "))
        }
    }
    drop(s);
    children.iter_mut().for_each(|c| {
        let _ = c.wait();
    });
    assert!(alive, "the guard itself died");
    std::thread::sleep(Duration::from_secs(3)); // let the memory settle for the next test
    left
}

#[test]
#[ignore = "real memory pressure"]
fn leak_with_an_escaped_child_dies_whole_and_next_to_bigger_bystanders() {
    let left = run(
        "escaped-leak",
        44,
        &[],
        &[("idle", "5 4 0 idle END"), ("healthy", "2.5 1.5 0 hot END 3"), ("leak", "2.2 .35 12 hot END 3 escape")],
    );
    assert_eq!(left, [1, 3, 0]);
}

/// Each process alone is below the minimum size of a victim.
#[test]
#[ignore = "real memory pressure"]
fn leak_scattered_over_detached_children_is_seen_as_one_job() {
    let left =
        run("scattered", 32, &[], &[("healthy", "2.3 1.5 0 hot END 2"), ("leak", "1.3 .15 3 hot END 10 scatter")]);
    assert_eq!(left, [2, 0]);
}

#[test]
#[ignore = "real memory pressure"]
fn old_hog_dies_not_the_young_job() {
    assert_eq!(run("old-hog", 30, &[], &[("old", "12 4 0 hot END"), ("young", "1.7 .4 7 hot END 2")]), [0, 2]);
}

#[test]
#[ignore = "real memory pressure"]
fn ceiling_stops_a_leak_that_causes_no_stall() {
    let left = run(
        "ceiling",
        28,
        &["--ceiling-gb", "6"],
        &[("healthy", "2.3 1.5 0 hot END 3"), ("leak", "2.6 .13 1 idle END 5")],
    );
    assert_eq!(left, [3, 0]);
}

#[test]
#[ignore = "real memory pressure"]
fn one_kill_is_enough_when_the_rest_fits() {
    let left = run(
        "overflow",
        34,
        &[],
        &[
            ("a", "3.7 1.2 0 hot END"),
            ("b", "3.7 1.2 0 hot END"),
            ("c", "3.7 1.2 0 hot END"),
            ("d", "3.7 1.2 0 hot END"),
        ],
    );
    assert_eq!(left.iter().sum::<usize>(), 3);
}

#[test]
#[ignore = "real memory pressure"]
fn healthy_load_is_left_alone() {
    assert_eq!(run("healthy", 14, &[], &[("busy", "2.2 1.5 0 hot END 3"), ("cold", "5 2 0 idle END")]), [3, 1]);
}
