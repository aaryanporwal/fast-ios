//! The only `unsafe` in the engine: libc calls into the kernel for process
//! info, memory and signals. macOS uses libproc and sysctl like the Swift
//! code did; Linux gets /proc fallbacks so tests run on Linux CI.
#![allow(unsafe_code)]

pub use libc::{SIGKILL, SIGTERM};

/// Sends `sig` to every process in group `pgid`. Errors are ignored: the
/// group may be gone already.
pub fn kill_group(pgid: i32, sig: i32) {
    if pgid > 0 {
        // SAFETY: killpg has no memory-safety preconditions.
        unsafe {
            libc::killpg(pgid, sig);
        }
    }
}

/// Sends `sig` to one process.
pub fn kill(pid: i32, sig: i32) -> bool {
    // SAFETY: kill has no memory-safety preconditions.
    pid > 0 && unsafe { libc::kill(pid, sig) } == 0
}

pub fn getpid() -> i32 {
    std::process::id() as i32
}

pub fn getppid() -> i32 {
    // SAFETY: getppid cannot fail.
    unsafe { libc::getppid() }
}

/// The real user id of this process (the `gui/<uid>` launchd domain).
pub fn getuid() -> u32 {
    // SAFETY: getuid cannot fail.
    unsafe { libc::getuid() }
}

/// Bytes an unprivileged process can still write on the volume holding
/// `path` (statvfs `f_bavail * f_frsize`); None when it cannot be read.
pub fn available_disk_bytes(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `c` is a valid NUL-terminated path and `s` points to writable
    // memory of the right size; statvfs initialises it on success.
    let rc = unsafe { libc::statvfs(c.as_ptr(), s.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    // SAFETY: statvfs returned 0, so `s` is initialised.
    let s = unsafe { s.assume_init() };
    // The field types differ between macOS and Linux.
    #[allow(clippy::unnecessary_cast)]
    let bytes = s.f_bavail as u64 * s.f_frsize as u64;
    Some(bytes)
}

/// pid, parent, short name and start time (seconds since 1970).
#[derive(Debug, Clone, PartialEq)]
pub struct ProcInfo {
    pub pid: i32,
    pub ppid: i32,
    pub name: String,
    pub start_time: f64,
}

#[cfg(target_os = "macos")]
mod imp {
    use super::ProcInfo;
    use std::ffi::c_void;
    use std::mem::{MaybeUninit, size_of};

    fn cstr(bytes: &[libc::c_char]) -> String {
        let b: Vec<u8> = bytes.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
        String::from_utf8_lossy(&b).into_owned()
    }

    pub fn proc_info(pid: i32) -> Option<ProcInfo> {
        if pid <= 0 {
            return None;
        }
        let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: the buffer is a zeroed proc_bsdinfo of exactly `size` bytes.
        let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr() as *mut c_void, size) };
        if n != size {
            return None;
        }
        // SAFETY: proc_pidinfo filled all `size` bytes.
        let info = unsafe { info.assume_init() };
        if info.pbi_pid as i32 != pid {
            return None;
        }
        Some(ProcInfo {
            pid,
            ppid: info.pbi_ppid as i32,
            name: cstr(&info.pbi_comm),
            start_time: info.pbi_start_tvsec as f64 + info.pbi_start_tvusec as f64 / 1_000_000.0,
        })
    }

    pub fn all_pids() -> Vec<i32> {
        // SAFETY: a null buffer asks for the needed size.
        let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if n <= 0 {
            return Vec::new();
        }
        // The table can grow between the two calls.
        let cap = n as usize + n as usize / 8 + 16;
        let mut pids = vec![0i32; cap];
        // SAFETY: the buffer holds `cap` i32s and we pass its size in bytes.
        let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr() as *mut c_void, (cap * size_of::<i32>()) as i32) };
        if got <= 0 {
            return Vec::new();
        }
        pids.truncate(got as usize);
        pids.retain(|&p| p > 0);
        pids
    }

    /// KERN_PROCARGS2: the executable path, arguments and environment,
    /// NULs replaced by spaces.
    pub fn arguments(pid: i32) -> Option<String> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut size: libc::size_t = 0;
        // SAFETY: a null buffer asks for the size.
        let rc = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) };
        if rc != 0 || size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size];
        // SAFETY: the buffer is `size` bytes.
        let rc = unsafe {
            libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr() as *mut c_void, &mut size, std::ptr::null_mut(), 0)
        };
        if rc != 0 {
            return None;
        }
        buf.truncate(size);
        for b in buf.iter_mut() {
            if *b == 0 {
                *b = b' ';
            }
        }
        Some(String::from_utf8_lossy(&buf).into_owned())
    }

    /// proc_pidpath: the executable's full path.
    pub fn executable_path(pid: i32) -> Option<String> {
        let mut buf = vec![0u8; 4096];
        // SAFETY: the buffer is 4096 bytes (PROC_PIDPATHINFO_MAXSIZE) and we pass its size.
        let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut c_void, buf.len() as u32) };
        if n <= 0 {
            return None;
        }
        buf.truncate(n as usize);
        Some(String::from_utf8_lossy(&buf).into_owned())
    }

    /// phys_footprint: `top`'s MEM column, Activity Monitor's Memory.
    pub fn footprint(pid: i32) -> Option<i64> {
        let mut info = MaybeUninit::<libc::rusage_info_v4>::zeroed();
        // SAFETY: proc_pid_rusage writes one rusage_info_v4 into the buffer.
        let rc =
            unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, info.as_mut_ptr() as *mut libc::rusage_info_t) };
        if rc != 0 {
            return None;
        }
        // SAFETY: rc == 0 means the struct was filled.
        Some(unsafe { info.assume_init() }.ri_phys_footprint as i64)
    }

    fn sysctl_u64(name: &str) -> Option<u64> {
        let cname = std::ffi::CString::new(name).ok()?;
        let mut v: u64 = 0;
        let mut size = size_of::<u64>();
        // SAFETY: v is 8 bytes; sysctlbyname writes at most `size` bytes.
        let rc = unsafe {
            libc::sysctlbyname(cname.as_ptr(), &mut v as *mut u64 as *mut c_void, &mut size, std::ptr::null_mut(), 0)
        };
        if rc != 0 {
            return None;
        }
        // 4-byte values land in the low bytes (little-endian).
        Some(if size == 4 { v & 0xffff_ffff } else { v })
    }

    /// (available MB, total MB, pressure level 1/2/4)
    #[allow(deprecated)]
    pub fn memory() -> (i64, i64, i32) {
        let page = sysctl_u64("hw.pagesize").unwrap_or(16384);
        let total = sysctl_u64("hw.memsize").unwrap_or(0);
        let level = sysctl_u64("kern.memorystatus_vm_pressure_level").unwrap_or(1) as i32;
        let mut stats = MaybeUninit::<libc::vm_statistics64>::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: stats is a vm_statistics64 and count is its size in integer_t units.
        let rc = unsafe {
            libc::host_statistics64(
                libc::mach_host_self(),
                libc::HOST_VM_INFO64,
                stats.as_mut_ptr() as *mut libc::integer_t,
                &mut count,
            )
        };
        let mut available = 0i64;
        if rc == libc::KERN_SUCCESS {
            // SAFETY: filled on success.
            let s = unsafe { stats.assume_init() };
            let pages =
                s.free_count as u64 + s.inactive_count as u64 + s.speculative_count as u64 + s.purgeable_count as u64;
            available = (pages * page / 1_048_576) as i64;
        }
        (available, (total / 1_048_576) as i64, level)
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::ProcInfo;

    fn clock_ticks() -> f64 {
        100.0
    }

    fn boot_time() -> f64 {
        std::fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|s| s.lines().find(|l| l.starts_with("btime ")).and_then(|l| l[6..].trim().parse().ok()))
            .unwrap_or(0.0)
    }

    pub fn proc_info(pid: i32) -> Option<ProcInfo> {
        if pid <= 0 {
            return None;
        }
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let open = stat.find('(')?;
        let close = stat.rfind(')')?;
        let name = stat[open + 1..close].to_string();
        let rest: Vec<&str> = stat[close + 2..].split(' ').collect();
        let ppid = rest.get(1)?.parse().ok()?;
        let start_ticks: f64 = rest.get(19)?.parse().ok()?;
        Some(ProcInfo { pid, ppid, name, start_time: boot_time() + start_ticks / clock_ticks() })
    }

    pub fn all_pids() -> Vec<i32> {
        std::fs::read_dir("/proc")
            .map(|d| d.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok()).collect())
            .unwrap_or_default()
    }

    pub fn arguments(pid: i32) -> Option<String> {
        std::fs::read(format!("/proc/{pid}/cmdline")).ok().map(|b| String::from_utf8_lossy(&b).replace('\0', " "))
    }

    pub fn executable_path(pid: i32) -> Option<String> {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok().map(|p| p.to_string_lossy().into_owned())
    }

    pub fn footprint(pid: i32) -> Option<i64> {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
        let kb: i64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }

    pub fn memory() -> (i64, i64, i32) {
        let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let get = |k: &str| -> i64 {
            info.lines()
                .find(|l| l.starts_with(k))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<i64>().ok())
                .unwrap_or(0)
        };
        (get("MemAvailable:") / 1024, get("MemTotal:") / 1024, 1)
    }
}

pub use imp::{all_pids, arguments, executable_path, footprint, memory, proc_info};

#[cfg(test)]
mod uid_disk_tests {
    #[test]
    fn uid_and_disk() {
        let _ = super::getuid();
        assert!(super::available_disk_bytes(std::path::Path::new("/")).is_some());
        assert!(super::available_disk_bytes(std::path::Path::new("/nonexistent/x")).is_none());
    }
}
