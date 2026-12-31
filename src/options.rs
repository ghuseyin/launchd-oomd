//! Command line options; the defaults are meant to be enough.
use launchd_oomd::jobs::Rules;
use launchd_oomd::trigger::Limits;
use regex_lite::Regex;
use std::path::PathBuf;

pub const USAGE: &str = "usage: launchd-oomd [--kill] [--apps] [--omit REGEX]... [--min-gb N] [--ceiling-gb N]
                [--stall-sec N] [--delay-sec N] [--log FILE] [--trace] [--status]
Without --kill it only logs what it would do.";

pub struct Options {
    pub kill: bool,
    pub trace: bool,
    pub status: bool,
    pub log: Option<PathBuf>,
    pub delay_sec: f64,
    pub limits: Limits,
    pub rules: Rules,
}

impl Options {
    pub fn parse(mut args: impl Iterator<Item = String>, ram_gb: f64) -> Result<Options, String> {
        let mut o = Options {
            kill: false,
            trace: false,
            status: false,
            log: None,
            delay_sec: 15.0,
            limits: Limits { stall_mb: 80.0, stall_sec: 10.0, ceiling_gb: ram_gb * 0.85, room_gb: 1.0 },
            rules: Rules { min_gb: ram_gb * 0.10, ..Default::default() },
        };
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or(format!("{arg} needs a value"));
            let number = |s: String| {
                s.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).ok_or(format!("not a number: {s}"))
            };
            let regex = |s: String| Regex::new(&s).map_err(|e| format!("{s}: {e}"));
            match arg.as_str() {
                "--kill" => o.kill = true,
                "--apps" => o.rules.apps = true,
                "--trace" => o.trace = true,
                "--status" => o.status = true,
                "--log" => o.log = Some(value()?.into()),
                "--omit" => o.rules.omit.push(regex(value()?)?),
                "--only" => o.rules.only = Some(regex(value()?)?), // for tests
                "--min-gb" => o.rules.min_gb = number(value()?)?,
                "--ceiling-gb" => o.limits.ceiling_gb = number(value()?)?,
                "--stall-sec" => o.limits.stall_sec = number(value()?)?,
                "--delay-sec" => o.delay_sec = number(value()?)?,
                _ => return Err(format!("unknown option {arg}")),
            }
        }
        Ok(o)
    }
}
