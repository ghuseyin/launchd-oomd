//! Real memory pressure: about 20 GB of load on a 16 GB Mac, less or more on others, bounded and self-ending.
//! Slow, so only on request:
//!     cargo test --release --test live -- --ignored --test-threads=1 [NAME]
//! launchd-oomd kills for real here, but can only see the load programs.
mod common;
use common::Sandbox;
use launchd_oomd::sys;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// The loads are written for this much memory.
const WRITTEN_FOR: f64 = 16.0 * (1u64 << 30) as f64;

fn ram_factor() -> f64 {
    sys::ram_bytes().unwrap() as f64 / WRITTEN_FOR
}

/// Size and speed of a load follow the memory of the machine; the times stay.
fn scaled(load: &str, factor: f64) -> String {
    let (gb, rest) = load.split_once(' ').unwrap();
    let (rate, rest) = rest.split_once(' ').unwrap();
    let scale = |n: &str| n.parse::<f64>().unwrap() * factor;
    format!("{} {} {rest}", scale(gb), scale(rate))
}

#[test]
fn loads_follow_the_memory_of_the_machine() {
    assert_eq!(scaled("2.2 .35 12 hot END 3 escape", 1.0), "2.2 0.35 12 hot END 3 escape");
    assert_eq!(scaled("12 4 0 hot END", 0.5), "6 2 0 hot END");
}

/// Holds space on the disk so that only so much room is left for swap. Never on a Mac that is in use.
struct FullDisk(#[allow(dead_code)] File);

impl FullDisk {
    fn with_room(gb: f64) -> Option<FullDisk> {
        if std::env::var_os("LIVE_ON_CI").is_none() {
            println!("skipped: fills the disk, only for a throwaway Mac");
            return None;
        }
        let room = || sys::Kernel::new().counters().unwrap().room_gb.unwrap();
        let path = std::env::temp_dir().join(format!("launchd-oomd-full-disk-{}", std::process::id()));
        let file = File::create(&path).unwrap();
        std::fs::remove_file(&path).unwrap(); // the space is free again as soon as the file is closed, also after a crash
        let (at_first, mut size, mut step) = (room(), 0, 16_000_000_000);
        // In steps: APFS refuses a large file although the disk has more free space than that.
        while step >= 16_000_000 {
            let mut space = libc::fstore_t {
                fst_flags: libc::F_ALLOCATEALL,
                fst_posmode: libc::F_PEOFPOSMODE,
                fst_offset: 0,
                fst_length: step,
                fst_bytesalloc: 0,
            };
            // The file stays empty: a larger size would make macOS write zeros for minutes.
            // SAFETY: the file is open, and the kernel reads and writes exactly one fstore_t.
            let fits = room() - step as f64 / launchd_oomd::GB >= gb
                && unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PREALLOCATE, &raw mut space) } == 0;
            if fits {
                size += step;
                assert!((size as f64) < (at_first + 10.0) * launchd_oomd::GB, "the file takes no space");
            } else {
                step /= 2;
            }
        }
        println!("room for swap: {at_first:.1} GB, now {:.2} GB", room());
        assert!((room() - gb).abs() < 0.3);
        Some(FullDisk(file))
    }
}

fn run(name: &str, sec: u64, options: &[&str], jobs: &[(&str, &str)]) -> Vec<usize> {
    run_logged(name, sec, options, jobs).0
}

/// Runs the jobs for `sec` seconds next to a killing launchd-oomd and returns how many processes of each are left,
/// and the log.
fn run_logged(name: &str, sec: u64, options: &[&str], jobs: &[(&str, &str)]) -> (Vec<usize>, String) {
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
        .stdout(File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut children: Vec<Child> = jobs
        .iter()
        .map(|(n, args)| s.spawn(n, &scaled(args, ram_factor()).replace("END", &(sec + 5).to_string())))
        .collect();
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
    let log = std::fs::read_to_string(&log).unwrap();
    for (i, l) in log.lines().filter(|l| !l.contains(" trace ") || l.contains("held=1")).enumerate() {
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
    (left, log)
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
        &["--ceiling-gb", &(6.0 * ram_factor()).to_string()],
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

/// Idle, so that nothing is read back and no stall is seen; no process alone is large enough for the kernel's own kill.
/// Long, because on a slow virtual Mac it can take 35 s until the memory is full and swap is written at all.
#[test]
#[ignore = "real memory pressure, fills the disk"]
fn full_disk_scattered_leak_dies() {
    let Some(_disk) = FullDisk::with_room(2.0) else { return };
    let jobs = [("healthy", "2.3 1.5 0 hot END 2"), ("leak", "1.6 .12 3 idle END 10 scatter")];
    let (left, log) = run_logged("full-disk-leak", 90, &[], &jobs);
    println!("{log}");
    assert_eq!(left, [2, 0]);
    assert!(log.contains(", Room: "), "killed for another reason");
}

/// The room is below the limit from the start.
#[test]
#[ignore = "real memory pressure, fills the disk"]
fn full_disk_healthy_load_is_left_alone() {
    let Some(_disk) = FullDisk::with_room(0.7) else { return };
    let jobs = [("busy", "2.2 1.5 0 hot END 3"), ("cold", "5 2 0 idle END")];
    let (left, log) = run_logged("full-disk-healthy", 14, &[], &jobs);
    println!("{log}");
    assert_eq!(left, [3, 1]);
}
