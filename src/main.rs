mod blackbox;
mod guard;
mod log;
mod options;

use guard::Guard;
use launchd_oomd::{jobs::Table, sys, sys::Kernel, GB};
use log::say;
use options::{Options, USAGE};

fn main() {
    let ram_gb = sys::ram_bytes().unwrap_or_else(|| fail("cannot read the size of memory")) as f64 / GB;
    let options = Options::parse(std::env::args().skip(1), ram_gb).unwrap_or_else(|e| fail(&format!("{e}\n{USAGE}")));
    if options.status {
        status(&options);
    } else {
        sys::raise_priority();
        options.log.clone().into_iter().for_each(log::write_to);
        Guard::new(options, Kernel::new()).run()
    }
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(2)
}

fn status(options: &Options) {
    let mut kernel = Kernel::new();
    let Some(c) = kernel.counters() else { fail("cannot read the memory counters") };
    let began = sys::now();
    let table = Table::new(kernel.processes(), &options.rules);
    let ms = (sys::now() - began) * 1e3;
    let (ceiling, min, count) = (options.limits.ceiling_gb, options.rules.min_gb, table.procs.len());
    let omit = options.rules.omit.len();
    say(format!("level={} swap={:.1}GB ceiling={ceiling:.1}GB min={min:.1}GB omit={omit}", c.level, c.swap_gb));
    options.warnings.iter().for_each(|w| say(format!("warning: {w}")));
    say(format!("{count} processes in {ms:.1}ms, biggest jobs:"));
    table.largest(12).into_iter().for_each(|job| say(format!("  {}", table.describe(Some(job)))));
}
