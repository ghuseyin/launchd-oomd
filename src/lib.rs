//! launchd-oomd: a small userspace OOM killer for macOS, modelled on the behaviour of systemd-oomd.
//! `trigger` decides when, `jobs` decides whom; both are pure. Only `sys` talks to the kernel.
#[cfg(not(target_os = "macos"))]
compile_error!("launchd-oomd only works on macOS");

pub mod jobs;
pub mod sys;
pub mod trigger;

pub const GB: f64 = 1e9;
