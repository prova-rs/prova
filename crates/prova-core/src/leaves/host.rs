//! This user's live processes, read from the kernel (never a `ps` dialect): [`super::Proc`] for each.

use super::Proc;
use std::io;

#[cfg(target_os = "macos")]
mod imp {
    use super::{io, Proc};
    use std::ffi::c_void;

    /// `struct proc_uniqidentifierinfo` (sys/proc_info.h), which libc doesn't carry.
    #[repr(C)]
    #[derive(Default)]
    struct Unique {
        uuid: [u8; 16],
        id: u64,
        parent: u64,
        version: i32,
        parent_version: u32,
        reserved: [u64; 2],
    }
    const PROC_PIDUNIQIDENTIFIERINFO: i32 = 17;
    const SZOMB: u32 = 5;
    /// ARG_MAX: the most a process's arguments and environment come to.
    const ARGS_MAX: usize = 1 << 20;

    /// One `proc_pidinfo` answer, whole or not at all.
    fn info<T: Default>(pid: i32, flavor: i32) -> Option<T> {
        let mut out = T::default();
        let size = i32::try_from(std::mem::size_of::<T>()).ok()?;
        // SAFETY: `out` is `size` writable bytes of a plain C struct, and the kernel writes at most that.
        let got = unsafe { libc::proc_pidinfo(pid, flavor, 0, std::ptr::from_mut(&mut out).cast::<c_void>(), size) };
        (got == size).then_some(out)
    }

    fn bsd(pid: i32) -> Option<libc::proc_bsdinfo> {
        // SAFETY: proc_bsdinfo is integers and byte arrays, for which all zeroes is a value.
        let mut out: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = i32::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
        // SAFETY: as in `info`.
        let got = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, std::ptr::from_mut(&mut out).cast::<c_void>(), size)
        };
        (got == size).then_some(out)
    }

    /// Every pid. The kernel says a refusal as 0 with errno, never a negative, and a host always has processes, so
    /// nothing is an error.
    fn pids() -> io::Result<Vec<i32>> {
        let mut room = 4096;
        loop {
            let mut pids = vec![0i32; room];
            let bytes = i32::try_from(room * std::mem::size_of::<i32>()).map_err(io::Error::other)?;
            // SAFETY: `pids` is `bytes` writable bytes.
            let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), bytes) };
            let n = usize::try_from(n).unwrap_or(0);
            if n == 0 {
                return Err(io::Error::last_os_error());
            }
            if n < room {
                pids.truncate(n);
                pids.retain(|p| *p > 0);
                return Ok(pids);
            }
            room *= 2;
        }
    }

    /// `KERN_PROCARGS2`: argc, the program's path, its arguments, then its environment.
    /// Read into `buf`, one for a whole listing.
    fn args(pid: i32, buf: &mut [u8]) -> Option<&[u8]> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut size = buf.len();
        // SAFETY: `mib` is three ints and `buf` is `size` writable bytes; the kernel sets `size` to what it wrote.
        let rc = unsafe {
            libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast::<c_void>(), &raw mut size, std::ptr::null_mut(), 0)
        };
        buf.get(..size).filter(|_| rc == 0)
    }

    /// The command line and the [`super::super::MARKS_ENV`] in a `KERN_PROCARGS2` answer.
    pub(in crate::leaves) fn read_args(buf: &[u8]) -> Option<(String, Option<String>)> {
        let argc = usize::try_from(i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?)).ok()?;
        let rest = buf.get(4..)?;
        let path_ends = rest.iter().position(|b| *b == 0)?;
        let words_at = path_ends + rest.get(path_ends..)?.iter().position(|b| *b != 0)?;
        let mut words = rest.get(words_at..)?.split(|b| *b == 0).map(String::from_utf8_lossy);
        let command = words.by_ref().take(argc).collect::<Vec<_>>().join(" ");
        Some((command, super::marks_in(words.map(|w| w.into_owned()))))
    }

    fn unique(pid: i32) -> Option<Unique> {
        info::<Unique>(pid, PROC_PIDUNIQIDENTIFIERINFO)
    }

    pub(super) fn processes() -> io::Result<Vec<Proc>> {
        // SAFETY: geteuid takes nothing and cannot fail.
        let me = unsafe { libc::geteuid() };
        let mut out = Vec::new();
        let mut buf = vec![0u8; ARGS_MAX];
        for pid in pids()? {
            // One that can't be read is another user's, or ended since the listing.
            let Some(b) = bsd(pid).filter(|b| b.pbi_uid == me && b.pbi_status != SZOMB) else { continue };
            let Some(unique) = unique(pid) else { continue };
            let (command, marks) = args(pid, &mut buf).and_then(read_args).unwrap_or_default();
            out.push(Proc {
                pid,
                id: unique.id,
                parent: Some(unique.parent),
                group: i32::try_from(b.pbi_pgid).unwrap_or(0),
                command,
                marks,
            });
        }
        Ok(out)
    }

    pub(super) fn id_of(pid: i32) -> Option<u64> {
        unique(pid).map(|u| u.id)
    }

    /// The host's boot, as the seconds of `kern.boottime`: the same for every process of one boot.
    pub(super) fn boot() -> Option<u64> {
        let mut tv = libc::timeval { tv_sec: 0, tv_usec: 0 };
        let mut size = std::mem::size_of::<libc::timeval>();
        let mut mib = [libc::CTL_KERN, libc::KERN_BOOTTIME];
        // SAFETY: `mib` is two ints and `tv` is `size` writable bytes of a plain C struct.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                2,
                std::ptr::from_mut(&mut tv).cast::<c_void>(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        (rc == 0 && size == std::mem::size_of::<libc::timeval>()).then(|| u64::try_from(tv.tv_sec).ok()).flatten()
    }

    pub(super) fn in_group(pgid: i32) -> Vec<(i32, u64)> {
        let mut pids = [0i32; 1024];
        let bytes = i32::try_from(std::mem::size_of_val(&pids)).unwrap_or(0);
        // SAFETY: `pids` is `bytes` writable bytes.
        let n = unsafe { libc::proc_listpgrppids(pgid, pids.as_mut_ptr().cast::<c_void>(), bytes) };
        let n = usize::try_from(n).unwrap_or(0).min(pids.len());
        pids.iter().take(n).filter_map(|p| Some((*p, id_of(*p)?))).collect()
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{io, Proc};

    /// `/proc/<pid>/stat` past the command's name, which may itself hold spaces and brackets: state, ppid, pgrp, ..,
    /// starttime.
    pub(in crate::leaves) fn read_stat(stat: &str) -> Option<(char, i32, u64)> {
        let fields: Vec<&str> = stat.get(stat.rfind(')')? + 1..)?.split_whitespace().collect();
        Some((fields.first()?.chars().next()?, fields.get(2)?.parse().ok()?, fields.get(19)?.parse().ok()?))
    }

    /// A pid and the tick it started in: another given the same pid starts later.
    fn id(pid: i32, started: u64) -> u64 {
        (started << 22) | (u64::from(pid.unsigned_abs()) & 0x3f_ffff)
    }

    pub(super) fn processes() -> io::Result<Vec<Proc>> {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid takes nothing and cannot fail.
        let me = unsafe { libc::geteuid() };
        let mut out = Vec::new();
        for entry in std::fs::read_dir("/proc")? {
            let entry = entry?;
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
            // One that can't be read is another user's, or ended since the listing.
            if !entry.metadata().is_ok_and(|m| m.uid() == me) {
                continue;
            }
            let dir = entry.path();
            let Some((state, group, started)) =
                std::fs::read_to_string(dir.join("stat")).ok().and_then(|s| read_stat(&s))
            else {
                continue;
            };
            if state == 'Z' {
                continue;
            }
            let words = |file: &str| -> Vec<String> {
                let bytes = std::fs::read(dir.join(file)).unwrap_or_default();
                bytes.split(|b| *b == 0).filter(|w| !w.is_empty()).map(|w| String::from_utf8_lossy(w).into()).collect()
            };
            out.push(Proc {
                pid,
                id: id(pid, started),
                // Linux keeps no parent past a reparent; it hides no environment either, so the mark covers it.
                parent: None,
                group,
                command: words("cmdline").join(" "),
                marks: super::marks_in(words("environ").into_iter()),
            });
        }
        Ok(out)
    }

    fn stat(pid: i32) -> Option<(char, i32, u64)> {
        read_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    pub(super) fn id_of(pid: i32) -> Option<u64> {
        stat(pid).map(|(_, _, started)| id(pid, started))
    }

    /// The host's boot, as `/proc/stat`'s `btime`: the same for every process of one boot.
    pub(super) fn boot() -> Option<u64> {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        stat.lines().find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok())
    }

    /// From each `stat` alone: asked once for every command a run starts.
    pub(super) fn in_group(pgid: i32) -> Vec<(i32, u64)> {
        let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
        entries
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse::<i32>().ok())
            .filter_map(|pid| {
                let (state, group, started) = stat(pid)?;
                (group == pgid && state != 'Z').then(|| (pid, id(pid, started)))
            })
            .collect()
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod imp {
    use super::{io, Proc};

    pub(super) fn processes() -> io::Result<Vec<Proc>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "prova reads a run's leftovers on macOS and Linux only"))
    }

    pub(super) fn id_of(_pid: i32) -> Option<u64> {
        None
    }

    pub(super) fn in_group(_pgid: i32) -> Vec<(i32, u64)> {
        Vec::new()
    }

    pub(super) fn boot() -> Option<u64> {
        None
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn marks_in(mut env: impl Iterator<Item = String>) -> Option<String> {
    env.find_map(|w| Some(w.strip_prefix(super::MARKS_ENV)?.strip_prefix('=')?.to_string()))
}

/// This user's live processes, or why they couldn't be read.
pub(super) fn processes() -> io::Result<Vec<Proc>> {
    imp::processes()
}

/// The [`Proc::id`] of `pid`, while it is there to be read.
pub(super) fn id_of(pid: i32) -> Option<u64> {
    imp::id_of(pid)
}

/// The pid and the [`Proc::id`] of each process in the group `pgid`.
pub(super) fn in_group(pgid: i32) -> Vec<(i32, u64)> {
    imp::in_group(pgid)
}

/// The host's boot: what tells a record of this boot from one of the boot before. `None` where it can't be read.
pub(super) fn boot() -> Option<u64> {
    imp::boot()
}

/// Send `signal` to `pid` only while it is the process `id` names: a pid given to another since is never signalled
/// (rule 16). Whether it was sent. The check and the send are two calls, so a process that ends between them leaves its
/// pid unsent to; only one whose pid is given out again within that instant could be reached, which the kernel's
/// slow reuse of pids makes no matter.
#[cfg(unix)]
pub(super) fn signal(pid: i32, id: u64, signal: i32) -> bool {
    if pid <= 1 || id_of(pid) != Some(id) {
        return false;
    }
    // SAFETY: kill takes a pid and a signal, and touches no memory of ours.
    unsafe { libc::kill(pid, signal) == 0 }
}

#[cfg(all(test, target_os = "macos"))]
pub(super) use imp::read_args;
#[cfg(all(test, target_os = "linux"))]
pub(super) use imp::read_stat;
