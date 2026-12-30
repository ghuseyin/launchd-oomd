//! A private folder with copies of the load program; everything started from it is killed at the end.
#![allow(dead_code)] // each test file uses a part of it
use launchd_oomd::{
    jobs::{Proc, Rules, Table},
    sys,
};
use regex_lite::{escape, Regex};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

pub struct Sandbox(pub PathBuf);

impl Sandbox {
    pub fn new(name: &str) -> Sandbox {
        let dir =
            std::env::temp_dir().canonicalize().unwrap().join(format!("launchd-oomd-{name}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Sandbox(dir)
    }
    /// Start the load program under this name, in a process group of its own.
    pub fn spawn(&self, name: &str, args: &str) -> Child {
        let built = Path::new(env!("CARGO_BIN_EXE_launchd-oomd")).with_file_name("examples").join("load");
        std::fs::copy(built, self.0.join(name)).expect("run through cargo test, it builds the load program");
        let out = std::fs::File::create(self.0.join(format!("{name}.out"))).unwrap();
        Command::new(self.0.join(name)).args(args.split(' ')).stdout(out).process_group(0).spawn().unwrap()
    }
    pub fn only(&self) -> String {
        format!("^{}/", escape(self.0.to_str().unwrap()))
    }
    pub fn table(&self, omit: &[&str]) -> Table {
        let omit = omit.iter().map(|o| Regex::new(o).unwrap()).collect();
        Table::new(
            sys::Kernel::new().processes(),
            &Rules { omit, only: Some(Regex::new(&self.only()).unwrap()), ..Default::default() },
        )
    }
    pub fn running(&self) -> Vec<Proc> {
        sys::Kernel::new().processes().into_iter().filter(|p| Path::new(&*p.path).starts_with(&self.0)).collect()
    }
    pub fn count(&self, name: &str) -> usize {
        self.running().iter().filter(|p| p.path.ends_with(&format!("/{name}"))).count()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        self.running().iter().for_each(|p| {
            sys::kill(p);
        });
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
