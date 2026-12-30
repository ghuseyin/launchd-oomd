//! The log: standard output, or with `--log` a file that never outgrows two times `MAX_BYTES`.
use launchd_oomd::sys;
use std::fs::{metadata, rename, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// About a month of regular lines. One older file is kept, with the extension `old`.
const MAX_BYTES: u64 = 5_000_000;
static FILE: OnceLock<PathBuf> = OnceLock::new();

pub fn write_to(file: PathBuf) {
    let _ = FILE.set(file);
}

/// Log one line. A full disk or a closed log must never stop the guard, so errors are ignored on purpose.
pub fn say(text: String) {
    let clean: String = text.chars().map(|c| if c.is_control() { '?' } else { c }).collect();
    let line = format!("{} {clean}\n", sys::local_time());
    let _ = match FILE.get() {
        Some(file) => append(file, &line),
        None => io::stdout().write_all(line.as_bytes()),
    };
}

fn append(file: &Path, line: &str) -> io::Result<()> {
    if metadata(file).is_ok_and(|m| m.len() >= MAX_BYTES) {
        rename(file, file.with_extension("old"))?;
    }
    OpenOptions::new().create(true).append(true).open(file)?.write_all(line.as_bytes())
}
