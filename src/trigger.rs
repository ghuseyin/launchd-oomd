//! When to act: a pure function of the counters, so recordings can be replayed in tests.
use std::collections::VecDeque;

/// Leaves room for short dips: a stall of 10 s is found within 15 s.
const WINDOW: f64 = 1.5;

/// Growth counts from this long before the trouble began; shorter dips do not end an episode.
pub const LEAD_SEC: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// Memory is read back from swap while still being written to it, for most of the last seconds.
    Stall,
    /// Swap is nearly as large as RAM, memory is low and swap is still being written.
    Ceiling,
    /// Swap can hardly grow any more, memory is low and swap is still being written.
    Room,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub stall_mb: f64,
    /// So much stalled time within `WINDOW` times this long.
    pub stall_sec: f64,
    pub ceiling_gb: f64,
    /// Less room than this for swap, in its files and on the disk, is as bad as the ceiling.
    pub room_gb: f64,
}

#[derive(Default)]
pub struct Trigger {
    /// Recent stalled samples: when they ended, seconds, MB written.
    stalled: VecDeque<(f64, f64, f64)>,
    out_mb: f64,
    /// Start and last sign of the whole episode, dips included.
    episode: Option<(f64, f64)>,
}

impl Trigger {
    /// Feed the swap rates (MB/s) of the `dt` seconds ending at `t`.
    pub fn rates(&mut self, limits: &Limits, t: f64, dt: f64, in_mb: f64, out_mb: f64) {
        self.out_mb = out_mb;
        while self.stalled.front().is_some_and(|s| s.0 - s.1 < t - limits.stall_sec * WINDOW) {
            self.stalled.pop_front();
        }
        if in_mb < limits.stall_mb {
            return;
        }
        self.stalled.push_back((t, dt, out_mb * dt));
        self.episode = match self.episode {
            Some((began, last)) if t - last <= LEAD_SEC + dt => Some((began, t)),
            _ => Some((t - dt, t)),
        };
    }

    /// `room_gb`: what can still be written to swap, if known.
    pub fn check(&self, limits: &Limits, swap_gb: f64, room_gb: Option<f64>, level: i32) -> Option<Reason> {
        if level < 50 && self.out_mb >= limits.stall_mb {
            if swap_gb >= limits.ceiling_gb {
                return Some(Reason::Ceiling);
            }
            if room_gb.is_some_and(|gb| gb < limits.room_gb) {
                return Some(Reason::Room);
            }
        }
        let (held, written_mb) = (self.held(), self.stalled.iter().map(|s| s.2).sum::<f64>());
        // Without the write condition we would shoot bystanders reading their pages back after the culprit left.
        (held > 0.0 && held >= limits.stall_sec && written_mb / held >= limits.stall_mb).then_some(Reason::Stall)
    }

    /// Stalled seconds in the window.
    pub fn held(&self) -> f64 {
        self.stalled.iter().map(|s| s.1).sum()
    }

    /// The moment from which growth is held against a job.
    pub fn growth_since(&self, t: f64) -> f64 {
        match self.episode {
            Some((began, last)) if t - last <= LEAD_SEC => began - LEAD_SEC,
            _ => t - LEAD_SEC,
        }
    }

    /// After a decision the clock restarts and the write rate must be measured again, but the episode goes on.
    pub fn restart(&mut self) {
        self.stalled.clear();
        self.out_mb = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const L: Limits = Limits { stall_mb: 80.0, stall_sec: 10.0, ceiling_gb: 14.6, room_gb: 1.0 };
    const PLENTY: Option<f64> = Some(100.0);

    /// Real memory pressure recorded on a 16 GB Mac, `slow-disk-*` on a virtual one with 7 GB; `missed`: a stall we do not
    /// see. Columns: run, t, dt, pages in/s, pages out/s, level, swap GB.
    #[test]
    fn recorded_pressure_gives_the_same_decisions() {
        [PLENTY, None].into_iter().for_each(replay_recordings);
    }

    fn replay_recordings(room: Option<f64>) {
        let (mut got, mut run, mut last_t) = (Vec::<(String, String)>::new(), String::new(), 0.0);
        let mut trigger = Trigger::default();
        for line in include_str!("../tests/recorded.txt").lines() {
            let f: Vec<&str> = line.split(' ').collect();
            let n = |i: usize| f[i].parse::<f64>().unwrap();
            let (t, mb) = (n(1), |i| n(i) * 16384.0 / 1e6);
            if f[0] != run || t < last_t {
                (run, trigger) = (f[0].into(), Trigger::default());
                got.push((run.clone(), "none".into()));
            }
            last_t = t;
            trigger.rates(&L, t, n(2), mb(3), mb(4));
            let result = &mut got.last_mut().unwrap().1;
            if let (Some(reason), "none") = (trigger.check(&L, n(6), room, n(5) as i32), result.as_str()) {
                *result = format!("{} {t:.0}", format!("{reason:?}").to_lowercase());
            }
        }
        let got: Vec<String> = got.into_iter().map(|(r, w)| format!("{r} {w}")).collect();
        assert_eq!(got, include_str!("../tests/recorded.expected").lines().collect::<Vec<_>>());
    }

    fn after(sec: u32, in_mb: f64, out_mb: f64, swap: f64, level: i32) -> Option<Reason> {
        let mut trigger = Trigger::default();
        (1..=sec).for_each(|t| trigger.rates(&L, t.into(), 1.0, in_mb, out_mb));
        trigger.check(&L, swap, PLENTY, level)
    }

    #[test]
    fn reading_back_after_the_culprit_left_is_no_stall() {
        assert_eq!(after(30, 500.0, 5.0, 8.0, 40), None);
        assert_eq!(after(30, 500.0, 100.0, 8.0, 40), Some(Reason::Stall));
    }

    /// Seen live: 30 s of real stall, but the read rate fell below the limit for a second now and then.
    #[test]
    fn short_dips_do_not_hide_a_stall_but_bursts_are_none() {
        let fires_at = |is_high: fn(u32) -> bool| {
            let mut trigger = Trigger::default();
            (1..=60).find(|&t| {
                trigger.rates(&L, t.into(), 1.0, if is_high(t) { 300.0 } else { 40.0 }, 300.0);
                trigger.check(&L, 8.0, PLENTY, 40).is_some()
            })
        };
        assert_eq!(fires_at(|_| true), Some(10));
        assert_eq!(fires_at(|t| t % 4 != 0), Some(13));
        assert_eq!(fires_at(|t| t % 15 < 7), None);
    }

    #[test]
    fn full_swap_alone_is_no_reason() {
        assert_eq!(after(1, 0.0, 300.0, 15.0, 80), None, "memory is available");
        assert_eq!(after(1, 0.0, 0.0, 15.0, 30), None, "nothing is being written");
        assert_eq!(after(1, 0.0, 300.0, 15.0, 30), Some(Reason::Ceiling));
    }

    /// The kill may have stopped the writing: what was measured before it says nothing about the jobs that are left.
    #[test]
    fn ceiling_after_restart_needs_a_fresh_write_rate() {
        let mut t = Trigger::default();
        t.rates(&L, 1.0, 1.0, 0.0, 300.0);
        assert_eq!(t.check(&L, 15.0, PLENTY, 30), Some(Reason::Ceiling));
        t.restart();
        assert_eq!(t.check(&L, 15.0, PLENTY, 30), None, "nothing was measured since the kill");
        t.rates(&L, 3.0, 1.0, 0.0, 10.0);
        assert_eq!(t.check(&L, 15.0, PLENTY, 30), None, "the writing has stopped");
        t.rates(&L, 4.0, 1.0, 0.0, 300.0);
        assert_eq!(t.check(&L, 15.0, PLENTY, 30), Some(Reason::Ceiling), "a second leak is still stopped");
    }

    /// Checked every 250 ms like in the guard: seconds until a decision, and the room left then.
    fn leak_with_room(room_gb: f64, mb_per_sec: f64) -> Option<(Reason, f64, f64)> {
        let (mut trigger, mut written_before) = (Trigger::default(), 0.0);
        (1..=240).find_map(|tick| {
            let t = f64::from(tick) / 4.0;
            let written = (t * mb_per_sec / 1e3).min(room_gb);
            if tick % 4 == 0 {
                trigger.rates(&L, t, 1.0, 0.0, (written - written_before) * 1e3);
                written_before = written;
            }
            let left = room_gb - written;
            trigger.check(&L, written, Some(left), 10).map(|reason| (reason, t, left))
        })
    }

    #[test]
    fn a_leak_is_stopped_before_the_room_for_swap_ends() {
        for (room, speed) in [(5.0, 1000.0), (5.0, 300.0), (5.0, 2400.0), (14.0, 1000.0)] {
            let (reason, _, left) = leak_with_room(room, speed).expect("no decision");
            assert_eq!(reason, Reason::Room);
            // 0.25 GB is the smallest swap file: with less on the disk none can be added.
            assert!(left > 0.25, "{room} GB at {speed} MB/s: only {left} GB left");
        }
        assert_eq!(leak_with_room(100.0, 1000.0).map(|d| (d.0, d.1)), Some((Reason::Ceiling, 14.75)));
        assert_eq!(leak_with_room(0.0, 1000.0), None, "known limit: nothing can be written");
    }

    #[test]
    fn little_room_alone_is_no_reason() {
        let decision = |out_mb, room, level| {
            let mut t = Trigger::default();
            t.rates(&L, 1.0, 1.0, 0.0, out_mb);
            t.check(&L, 4.0, room, level)
        };
        assert_eq!(decision(300.0, Some(0.5), 80), None, "memory is available");
        assert_eq!(decision(0.0, Some(0.5), 30), None, "nothing is being written");
        assert_eq!(decision(300.0, Some(1.5), 30), None, "there is room");
        assert_eq!(decision(300.0, None, 30), None, "the room is unknown");
        assert_eq!(decision(300.0, Some(0.5), 30), Some(Reason::Room));
    }
}
