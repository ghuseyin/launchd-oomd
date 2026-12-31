//! The log: standard output, or with `--log` a file that never outgrows two times `MAX_BYTES`.
use launchd_oomd::sys;
use std::fs::{metadata, rename, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// About a month of regular lines. One older file is kept, with the extension `old`.
const MAX_BYTES: u64 = 5_000_000;
static FILE: OnceLock<PathBuf> = OnceLock::new();
/// Far more than a decision needs; with a log that stays closed the rest is dropped.
const MAX_WAITING: usize = 100_000;
static WAITING: Mutex<Vec<u8>> = Mutex::new(Vec::new());

pub fn write_to(file: PathBuf) {
    let _ = FILE.set(file);
}

/// Log one line. A full disk or a closed log must never stop the guard, so errors are ignored on purpose; what could
/// not be written is tried again with the next line. Swap can fill the disk just when a decision is logged.
pub fn say(text: String) {
    let clean: String = text.chars().map(|c| if c.is_control() { '?' } else { c }).collect();
    let line = format!("{} {clean}\n", sys::local_time());
    let Ok(mut waiting) = WAITING.lock() else { return };
    if waiting.len() + line.len() <= MAX_WAITING {
        waiting.extend(line.as_bytes());
    }
    let _ = open().and_then(|mut log| write_waiting(&mut waiting, &mut log));
}

fn open() -> io::Result<File> {
    let Some(file) = FILE.get() else {
        return Ok(io::stdout().as_fd().try_clone_to_owned()?.into()); // without the buffer of `Stdout`
    };
    if metadata(file).is_ok_and(|m| m.len() >= MAX_BYTES) {
        rename(file, file.with_extension("old"))?;
    }
    OpenOptions::new().create(true).append(true).open(file)
}

fn write_waiting(waiting: &mut Vec<u8>, log: &mut impl Write) -> io::Result<()> {
    while !waiting.is_empty() {
        let n = log.write(waiting)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        waiting.drain(..n);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Takes so many bytes, then the disk is full.
    struct Disk(usize, Vec<u8>);

    impl Write for Disk {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let n = bytes.len().min(self.0);
            if n == 0 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.0 -= n;
            self.1.extend(&bytes[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_line_cut_by_a_full_disk_is_completed_later() {
        let (mut waiting, mut disk) = (b"KILLED leak\n".to_vec(), Disk(4, vec![]));
        assert!(write_waiting(&mut waiting, &mut disk).is_err());
        assert_eq!(disk.1, b"KILL");
        waiting.extend(b"ok\n");
        assert!(write_waiting(&mut waiting, &mut disk).is_err(), "still full");
        disk.0 = 100;
        write_waiting(&mut waiting, &mut disk).unwrap();
        assert_eq!(disk.1, b"KILLED leak\nok\n");
        assert!(waiting.is_empty());
    }
}
