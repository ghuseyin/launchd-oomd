//! The loop: read counters, ask the trigger, kill one job, wait for the effect.
use crate::blackbox::BlackBox;
use crate::log::say;
use crate::options::Options;
use launchd_oomd::jobs::{kill_job, History, Job, Table};
use launchd_oomd::sys::{self, Counters, Kernel};
use launchd_oomd::trigger::{Reason, Trigger};
use launchd_oomd::GB;
use std::thread::sleep;
use std::time::Duration;

/// The ceiling is checked this often: a fast leak fills 2 GB per second.
const TICK: Duration = Duration::from_millis(250);
/// Swap rates and job sizes need no more than this; an idle machine is scanned even less.
const SAMPLE_SEC: f64 = 1.0;
const IDLE_SCAN_SEC: f64 = 5.0;
const COMFORTABLE_LEVEL: i32 = 70;

pub struct Guard {
    options: Options,
    kernel: Kernel,
    trigger: Trigger,
    history: History,
    sampled: Option<Counters>,
    scanned: f64,
    quiet_until: f64,
    minute: Minute,
    before: BlackBox,
}

impl Guard {
    pub fn new(options: Options, kernel: Kernel) -> Guard {
        Guard {
            options,
            kernel,
            trigger: Trigger::default(),
            history: History::default(),
            sampled: None,
            scanned: f64::MIN,
            quiet_until: 0.0,
            minute: Minute::new(sys::now()),
            before: BlackBox::default(),
        }
    }

    pub fn run(mut self) -> ! {
        let o = &self.options;
        // Before the start line: whoever finds that one in the log also finds these.
        o.warnings.iter().for_each(|w| say(format!("warning: {w}")));
        say(format!(
            "started pid={} mode={} ceiling={:.1}GB min={:.1}GB apps={} omit={} root={}",
            std::process::id(),
            if o.kill { "KILL" } else { "log-only" },
            o.limits.ceiling_gb,
            o.rules.min_gb,
            o.rules.apps,
            o.rules.omit.len(),
            sys::is_root()
        ));
        loop {
            sleep(TICK);
            if let Some(counters) = self.kernel.counters() {
                self.tick(counters);
            }
        }
    }

    fn tick(&mut self, now: Counters) {
        self.minute.tick(&now);
        if self.sampled.as_ref().is_none_or(|last| now.t - last.t >= SAMPLE_SEC) {
            self.sample(&now);
        }
        if now.t < self.quiet_until {
            return;
        }
        if let Some(reason) = self.trigger.check(&self.options.limits, now.swap_gb, now.level) {
            self.act(reason, &now);
        }
    }

    fn sample(&mut self, now: &Counters) {
        if let Some(last) = &self.sampled {
            let (dt, in_mb, out_mb) = now.swap_rates_since(last);
            self.trigger.rates(&self.options.limits, now.t, dt, in_mb, out_mb);
            self.minute.rates(in_mb, out_mb);
            self.before.record(now.t, in_mb, out_mb, now.level, now.swap_gb);
            if self.options.trace {
                let held = self.trigger.held();
                say(format!("trace in={in_mb:.0} out={out_mb:.0} {now} held={held:.0}s"));
            }
        }
        let scan_every = if now.level < COMFORTABLE_LEVEL { SAMPLE_SEC } else { IDLE_SCAN_SEC };
        if now.t - self.scanned >= scan_every {
            let table = Table::new(self.kernel.processes(), &self.options.rules);
            self.history.remember(now.t, &table);
            self.scanned = now.t;
        }
        if now.t - self.minute.began >= 60.0 {
            say(format!("ok {now} | {}", self.minute));
            self.minute = Minute::new(now.t);
        }
        self.sampled = Some(*now);
    }

    fn act(&mut self, reason: Reason, now: &Counters) {
        let rules = &self.options.rules;
        let mut table = Table::new(self.kernel.processes(), rules);
        self.history.fill_growth(self.trigger.growth_since(now.t), &mut table);
        let victim = table.victim(rules, Job::score);
        let mut rescan = || {
            sleep(Duration::from_millis(50));
            Table::new(self.kernel.processes(), rules)
        };
        // Kill first, log second.
        let killed = match victim {
            Some(job) if self.options.kill => kill_job(job.key, &table, &mut rescan, sys::kill),
            _ => 0,
        };
        let verdict = match (victim, self.options.kill, killed) {
            (None, ..) => "NO-VICTIM".into(),
            (_, false, _) => "WOULD-KILL".into(),
            (_, true, 0) => "KILL-FAILED".into(),
            (_, true, n) => format!("KILLED {n} processes"),
        };
        say(format!(
            "{verdict}, {reason:?}: {} | {now} | biggest: {} | fastest growing: {}",
            table.describe(victim),
            table.describe(table.victim(rules, Job::gb)),
            table.describe(table.victim(rules, |job| job.growth_gb)),
        ));
        self.before.take_lines(now.t).into_iter().for_each(say);
        let largest: Vec<String> = table.largest(5).into_iter().map(|job| table.describe(Some(job))).collect();
        let kept = table.largest_kept().map_or("-".into(), |p| format!("{} {:.1}GB", p.path, p.footprint as f64 / GB));
        say(format!("  largest jobs: {} | largest never killed: {kept}", largest.join(", ")));
        match victim {
            Some(job) if reason == Reason::Ceiling && killed > 0 => self.wait_for_memory(now.swap_gb, job.gb()),
            _ => self.quiet_until = sys::now() + self.options.delay_sec,
        }
        self.trigger.restart();
        self.sampled = None;
    }

    /// After a ceiling kill the usual delay could be too long to look away: only wait until the memory is back.
    fn wait_for_memory(&self, swap_gb: f64, killed_gb: f64) {
        sleep(Duration::from_secs(1));
        let is_back = |c: Counters| c.level >= 50 || swap_gb - c.swap_gb > killed_gb * 0.3;
        for _ in 0..36 {
            if self.kernel.counters().is_some_and(is_back) {
                return;
            }
            sleep(TICK);
        }
    }
}

/// Extremes of the last minute, for the regular log line.
struct Minute {
    began: f64,
    last_tick: f64,
    slowest_tick: f64,
    level: i32,
    swap_gb: f64,
    in_mb: f64,
    out_mb: f64,
}

impl Minute {
    fn new(t: f64) -> Minute {
        Minute { began: t, last_tick: t, slowest_tick: 0.0, level: 100, swap_gb: 0.0, in_mb: 0.0, out_mb: 0.0 }
    }

    fn tick(&mut self, now: &Counters) {
        self.slowest_tick = self.slowest_tick.max(now.t - self.last_tick);
        self.last_tick = now.t;
        self.level = self.level.min(now.level);
        self.swap_gb = self.swap_gb.max(now.swap_gb);
    }

    fn rates(&mut self, in_mb: f64, out_mb: f64) {
        self.in_mb = self.in_mb.max(in_mb);
        self.out_mb = self.out_mb.max(out_mb);
    }
}

impl std::fmt::Display for Minute {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "last minute: min level={} max swap={:.1}GB ", self.level, self.swap_gb)?;
        write!(f, "in={:.0}MB/s out={:.0}MB/s slowest tick={:.1}s", self.in_mb, self.out_mb, self.slowest_tick)
    }
}
