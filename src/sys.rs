//! Everything that talks to the kernel.
use crate::jobs::Proc;
use std::collections::HashMap;
use std::ffi::{c_void, CStr};
use std::mem::{size_of, zeroed};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

/// The volume of the swap files.
const SWAP_VOLUME: &CStr = c"/System/Volumes/VM";
const PROC_PIDCOALITIONINFO: i32 = 20; // private flavor; without it only app grouping is lost

extern "C" {
    fn mach_host_self() -> libc::mach_port_t;
}

/// Seconds since the first call; does not advance while the machine sleeps.
pub fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// # Safety
/// `T` must be the plain C type the kernel stores under `name`.
unsafe fn sysctl<T: Copy>(name: &CStr) -> Option<T> {
    let (mut value, mut len) = (zeroed::<T>(), size_of::<T>());
    let r = libc::sysctlbyname(name.as_ptr(), (&raw mut value).cast(), &mut len, std::ptr::null_mut(), 0);
    (r == 0 && len == size_of::<T>()).then_some(value)
}

pub fn ram_bytes() -> Option<u64> {
    // SAFETY: hw.memsize is a u64.
    unsafe { sysctl(c"hw.memsize") }
}

/// Free space for everyone, without what macOS could free by itself.
fn free_bytes(path: &CStr) -> Option<u64> {
    // SAFETY: the path ends with a zero, and statfs fills exactly one struct.
    unsafe {
        let mut fs: libc::statfs = zeroed();
        (libc::statfs(path.as_ptr(), &mut fs) == 0).then(|| fs.f_bavail * u64::from(fs.f_bsize))
    }
}

#[derive(Clone, Copy)]
pub struct Counters {
    pub t: f64,
    pub in_bytes: f64,
    pub out_bytes: f64,
    pub swap_gb: f64,
    /// What can still be written to swap: free space in the swap files and on their volume.
    pub room_gb: Option<f64>,
    /// Percent of memory the kernel considers available.
    pub level: i32,
}

impl Counters {
    /// Seconds passed, MB/s read from and written to swap.
    pub fn swap_rates_since(&self, last: &Counters) -> (f64, f64, f64) {
        let dt = self.t - last.t;
        let mb = |now: f64, then: f64| (now - then).max(0.0) / dt / 1e6;
        (dt, mb(self.in_bytes, last.in_bytes), mb(self.out_bytes, last.out_bytes))
    }
}

impl std::fmt::Display for Counters {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "level={} swap={:.1}GB ", self.level, self.swap_gb)?;
        match self.room_gb {
            Some(room_gb) => write!(f, "room={room_gb:.1}GB"),
            None => write!(f, "room=?"),
        }
    }
}

pub struct Kernel {
    host: libc::mach_port_t,
    page: f64,
    /// Paths by pid and start time; most processes live long.
    paths: HashMap<(i32, u64), Rc<str>>,
}

impl Kernel {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Kernel {
        // SAFETY: neither call takes pointers.
        unsafe {
            Kernel { host: mach_host_self(), page: libc::sysconf(libc::_SC_PAGESIZE) as f64, paths: HashMap::new() }
        }
    }

    pub fn counters(&self) -> Option<Counters> {
        // SAFETY: the count tells the kernel the exact size of `vm`; both sysctls have the C types given.
        unsafe {
            let mut vm: libc::vm_statistics64 = zeroed();
            let mut n = (size_of::<libc::vm_statistics64>() / size_of::<i32>()) as u32;
            if libc::host_statistics64(self.host, libc::HOST_VM_INFO64, (&raw mut vm).cast(), &mut n) != 0 {
                return None;
            }
            let swap: libc::xsw_usage = sysctl(c"vm.swapusage")?;
            Some(Counters {
                t: now(),
                in_bytes: vm.swapins as f64 * self.page,
                out_bytes: vm.swapouts as f64 * self.page,
                swap_gb: swap.xsu_used as f64 / crate::GB,
                room_gb: free_bytes(SWAP_VOLUME).map(|free| (swap.xsu_avail + free) as f64 / crate::GB),
                level: sysctl(c"kern.memorystatus_level")?,
            })
        }
    }

    /// All processes we may look at: everything as root, otherwise only our own.
    pub fn processes(&mut self) -> Vec<Proc> {
        let mut pids = vec![0i32; 8192];
        // SAFETY: the size given is the size of the buffer in bytes.
        let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * 4) as i32) };
        pids.truncate(n.max(0) as usize);
        let mut paths = HashMap::with_capacity(pids.len());
        let procs = pids.into_iter().filter(|&pid| pid > 1).filter_map(|pid| {
            let info = bsd_info(pid)?;
            let start = start_time(&info);
            // SAFETY: V4 fills exactly a rusage_info_v4.
            let usage = unsafe {
                let mut u: libc::rusage_info_v4 = zeroed();
                (libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut u).cast()) == 0).then_some(u)?
            };
            let path = self.paths.get(&(pid, start)).cloned().unwrap_or_else(|| path_of(pid).into());
            paths.insert((pid, start), path.clone());
            Some(Proc {
                pid,
                ppid: info.pbi_ppid as i32,
                pgid: info.pbi_pgid as i32,
                uid: info.pbi_uid,
                start,
                tty: info.e_tdev != u32::MAX, // NODEV
                coalition: pid_info::<[u64; 5]>(pid, PROC_PIDCOALITIONINFO).map_or(0, |c| c[0]),
                footprint: usage.ri_phys_footprint,
                path,
            })
        });
        let procs = procs.collect();
        self.paths = paths;
        procs
    }
}

/// `T` must consist of plain integers only (every caller passes such a type).
fn pid_info<T: Copy>(pid: i32, flavor: i32) -> Option<T> {
    // SAFETY: the kernel writes at most size_of::<T>() bytes, and any bytes are valid integers.
    unsafe {
        let mut value: T = zeroed();
        let n = libc::proc_pidinfo(pid, flavor, 0, (&raw mut value).cast::<c_void>(), size_of::<T>() as i32);
        (n == size_of::<T>() as i32).then_some(value)
    }
}

fn bsd_info(pid: i32) -> Option<libc::proc_bsdinfo> {
    pid_info::<libc::proc_bsdinfo>(pid, libc::PROC_PIDTBSDINFO).filter(|i| i.pbi_status != libc::SZOMB)
}

fn start_time(i: &libc::proc_bsdinfo) -> u64 {
    i.pbi_start_tvsec * 1_000_000 + i.pbi_start_tvusec
}

fn path_of(pid: i32) -> String {
    let mut buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the size given is the size of the buffer.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    String::from_utf8_lossy(&buf[..n.max(0) as usize]).into_owned()
}

/// SIGKILL, unless the pid now belongs to another process than the one we measured.
pub fn kill(p: &Proc) -> bool {
    // SAFETY: takes no pointers. pid is > 1, so this never addresses a group or everything.
    p.pid > 1
        && bsd_info(p.pid).is_some_and(|i| start_time(&i) == p.start)
        && unsafe { libc::kill(p.pid, libc::SIGKILL) == 0 }
}

pub fn is_root() -> bool {
    // SAFETY: takes no pointers.
    unsafe { libc::geteuid() == 0 }
}

pub fn raise_priority() {
    // SAFETY: takes no pointers. Failing without root is fine.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, -20) };
}

pub fn local_time() -> String {
    let mut buf = [0u8; 32];
    // SAFETY: all pointers are to live locals, and strftime gets the real buffer size.
    let n = unsafe {
        let (t, mut tm) = (libc::time(std::ptr::null_mut()), zeroed());
        libc::localtime_r(&t, &mut tm);
        libc::strftime(buf.as_mut_ptr().cast(), buf.len(), c"%F %T".as_ptr(), &tm)
    };
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_room_for_swap_is_read_and_shown() {
        let mut c = Kernel::new().counters().unwrap();
        assert!(c.room_gb.unwrap() > 0.0);
        (c.level, c.swap_gb, c.room_gb) = (22, 4.06, Some(0.94));
        assert_eq!(c.to_string(), "level=22 swap=4.1GB room=0.9GB");
    }

    #[test]
    fn unknown_free_space_is_no_error() {
        assert_eq!(free_bytes(c"/no/such/volume"), None);
        let c = Counters { t: 0.0, in_bytes: 0.0, out_bytes: 0.0, swap_gb: 4.0, room_gb: None, level: 22 };
        assert_eq!(c.to_string(), "level=22 swap=4.0GB room=?");
    }
}
