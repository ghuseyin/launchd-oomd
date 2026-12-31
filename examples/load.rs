//! Memory load for the tests: load GB GB_PER_S START_S hot|idle END_S [PROCESSES] [escape|scatter]
//! hot = keep reading everything, idle = fill once.
//! `escape`: the last process detaches into a session of its own; `scatter`: all but the first do.
//! It ends by itself after END_S and deliberately outlives its parent, so that only a kill can explain its absence.
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let n = |i: usize| a[i].parse::<f64>().expect("number");
    let (gb, rate, start, hot, end) = (n(1), n(2), n(3), a[4] == "hot", n(5));
    let more: u32 = a.get(6).map_or(1, |s| s.parse().expect("count"));
    let detaches = |i| match a.get(7).map(String::as_str) {
        Some("escape") => i == more - 1,
        Some("scatter") => true,
        _ => false,
    };
    let _children: Vec<_> = (1..more)
        .map(|i| {
            let mut c = Command::new(&a[0]);
            c.args(&a[1..6]);
            if detaches(i) {
                // SAFETY: setsid is async-signal-safe.
                unsafe {
                    c.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) })
                };
            }
            c.spawn().expect("spawn")
        })
        .collect();
    let (t0, mut tick, mut read) = (Instant::now(), Instant::now(), 0u64);
    let (max, mut chunks, mut at) = ((gb * 1000.0) as usize, Vec::<Vec<u8>>::new(), 0);
    while t0.elapsed().as_secs_f64() < end {
        let el = t0.elapsed().as_secs_f64() - start;
        if el > 0.0 && chunks.len() < max && (chunks.len() as f64) < el * rate * 1000.0 {
            let mut c = vec![0u8; 1_000_000];
            // SAFETY: the length given is the length of the buffer. Random data does not compress.
            unsafe { libc::arc4random_buf(c.as_mut_ptr().cast(), c.len()) };
            chunks.push(c);
        } else if hot && !chunks.is_empty() {
            for _ in 0..64 {
                at = (at + 1) % chunks.len();
                std::hint::black_box(chunks[at].iter().step_by(16384).map(|&b| b as u64).sum::<u64>());
                read += chunks[at].len() as u64;
            }
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
        if hot && tick.elapsed().as_secs() >= 1 {
            let speed = read as f64 / 1e9 / tick.elapsed().as_secs_f64();
            // Not println: a full disk must not end the load.
            if let Err(e) = writeln!(std::io::stdout(), "{:.0} {speed:.2}", t0.elapsed().as_secs_f64()) {
                eprintln!("load: {e}");
            }
            (tick, read) = (Instant::now(), 0);
        }
    }
}
