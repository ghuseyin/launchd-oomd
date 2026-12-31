//! Command line options; the defaults are meant to be enough.
use launchd_oomd::jobs::Rules;
use launchd_oomd::trigger::Limits;
use regex_lite::Regex;
use std::path::PathBuf;

pub const USAGE: &str = "usage: launchd-oomd [--kill] [--apps] [--omit REGEX]... [--omit-file FILE] [--min-gb N]
                [--ceiling-gb N] [--stall-sec N] [--delay-sec N] [--log FILE] [--trace] [--status]
Without --kill it only logs what it would do.";

pub struct Options {
    pub kill: bool,
    pub trace: bool,
    pub status: bool,
    pub log: Option<PathBuf>,
    pub delay_sec: f64,
    pub limits: Limits,
    pub rules: Rules,
    /// What was wrong with the omit file. It must not stop the guard, but somebody has to be told.
    pub warnings: Vec<String>,
}

impl Options {
    pub fn parse(mut args: impl Iterator<Item = String>, ram_gb: f64) -> Result<Options, String> {
        let mut o = Options {
            kill: false,
            trace: false,
            status: false,
            log: None,
            delay_sec: 15.0,
            limits: Limits { stall_mb: 80.0, stall_sec: 10.0, ceiling_gb: ram_gb * 0.85 },
            rules: Rules { min_gb: ram_gb * 0.10, ..Default::default() },
            warnings: vec![],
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
                "--omit-file" => o.omit_file(&value()?)?,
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

    fn omit_file(&mut self, file: &str) -> Result<(), String> {
        // As a service we run in another folder than the shell that installs us.
        if !file.starts_with('/') {
            return Err(format!("--omit-file needs a path that starts with /: {file}"));
        }
        match std::fs::read(file) {
            Ok(text) => {
                let (omit, bad) = omit_lines(&text);
                self.rules.omit.extend(omit);
                self.warnings.extend(bad.into_iter().map(|bad| format!("{file} {bad}")));
            }
            Err(e) => self.warnings.push(format!("{file} was not read: {e}")),
        }
        Ok(())
    }
}

/// One regex per line; blank lines and comments do not count (an empty regex would match everything).
/// Also returns what is wrong with the lines that cannot be used.
fn omit_lines(text: &[u8]) -> (Vec<Regex>, Vec<String>) {
    let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text); // some editors mark UTF-8 like this
    let (mut omit, mut bad) = (vec![], vec![]);
    for (i, line) in text.split(|&b| b == b'\n').map(<[u8]>::trim_ascii).enumerate() {
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        let regex = std::str::from_utf8(line).map_err(|e| e.to_string());
        match regex.and_then(|line| Regex::new(line).map_err(|e| e.to_string())) {
            Ok(regex) => omit.push(regex),
            Err(e) => bad.push(format!("line {} is ignored: {}: {e}", i + 1, String::from_utf8_lossy(line))),
        }
    }
    (omit, bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Options {
        Options::parse(args.iter().map(|s| s.to_string()), 16.0).unwrap_or_else(|e| panic!("{e}"))
    }
    fn patterns(omit: &[Regex]) -> Vec<&str> {
        omit.iter().map(Regex::as_str).collect()
    }

    #[test]
    fn a_bad_line_in_the_omit_file_is_reported_and_the_others_count() {
        let (omit, bad) = omit_lines(b"# comment (\n\n  /a b$ \r\n\t\n(\n  # indented\n/c$");
        assert_eq!(patterns(&omit), ["/a b$", "/c$"]);
        assert_eq!(bad.len(), 1);
        assert!(bad[0].starts_with("line 5 is ignored: (: "), "{}", bad[0]);
    }

    /// Such a pattern would count as loaded and never match.
    #[test]
    fn a_pattern_in_another_encoding_is_reported() {
        let (omit, bad) = omit_lines(b"\xef\xbb\xbf/a$\n/caf\xe9$\n# caf\xe9\n/caf\xc3\xa9$");
        assert_eq!(patterns(&omit), ["/a$", "/caf\u{e9}$"]);
        assert_eq!(bad.len(), 1);
        assert!(bad[0].starts_with("line 2 is ignored: "), "{}", bad[0]);
    }

    #[test]
    fn the_omit_file_adds_to_the_omit_options() {
        let file = std::env::temp_dir().join(format!("launchd-oomd-omit-{}", std::process::id()));
        std::fs::write(&file, b"/b$\n# \xff is not UTF-8\n").unwrap();
        let o = parse(&["--omit", "/a$", "--omit-file", file.to_str().unwrap(), "--omit", "/c$"]);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(patterns(&o.rules.omit), ["/a$", "/b$", "/c$"]);
        assert!(o.warnings.is_empty(), "{:?}", o.warnings);
    }

    #[test]
    fn a_relative_omit_file_is_an_error() {
        let e = Options::parse(["--omit-file", "my.omit"].map(String::from).into_iter(), 16.0).err();
        assert_eq!(e.unwrap(), "--omit-file needs a path that starts with /: my.omit");
    }

    #[test]
    fn a_missing_omit_file_is_only_a_warning() {
        let o = parse(&["--omit-file", "/nonexistent/omit", "--omit", "/a$"]);
        assert_eq!(patterns(&o.rules.omit), ["/a$"]);
        assert!(o.warnings[0].starts_with("/nonexistent/omit was not read: "), "{:?}", o.warnings);
    }
}
