//! How much CPU a conduct has done: the idle clock's second half of the evidence.

/// Cumulative CPU consumed by `pid` and the children it has reaped, in opaque monotonic ticks — units
/// are irrelevant, only increase matters: the question is "did the child do WORK since the last look",
/// never "how much". A reaped child's time counts because work done in short-lived children (a shell
/// loop running `date`, a build running one tool after another) lands there, not in the parent's own
/// time, and sums over a live process only ever grow. Native readers only (procfs, libproc): shelling out to `ps` would trade a guess about
/// output cadence for a guess about ps dialects — the same disease, one tool over. `None` — the
/// process is gone, or a platform with no reader — degrades supervision to bytes-only.
#[cfg(target_os = "linux")]
fn child_cpu_ticks(pid: u32) -> Option<u64> {
    // /proc/<pid>/stat, split from the LAST ')' so a comm with spaces or parens cannot shift
    // the fields: the tokens after it start at state (field 3); utime/stime are fields 14/15, and
    // cutime/cstime (its reaped children's) 16/17.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    let mut fields = rest.split_whitespace();
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    let cutime: u64 = fields.next()?.parse().ok()?;
    let cstime: u64 = fields.next()?.parse().ok()?;
    Some(utime.saturating_add(stime).saturating_add(cutime).saturating_add(cstime))
}

#[cfg(target_os = "macos")]
fn child_cpu_ticks(pid: u32) -> Option<u64> {
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the V2 flavor fills exactly the rusage_info_v2 layout; the double cast is the
    // API's own calling convention (rusage_info_t is a void*).
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid as libc::c_int,
            libc::RUSAGE_INFO_V2,
            &mut info as *mut libc::rusage_info_v2 as *mut libc::rusage_info_t,
        )
    };
    if rc != 0 {
        return None;
    }
    Some(
        info.ri_user_time
            .saturating_add(info.ri_system_time)
            .saturating_add(info.ri_child_user_time)
            .saturating_add(info.ri_child_system_time),
    )
}

#[cfg(windows)]
fn child_cpu_ticks(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: a query-only handle, closed on every path; GetProcessTimes fills four FILETIMEs.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut creation: FILETIME = std::mem::zeroed();
        let mut exit: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let ticks = |ft: FILETIME| ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
        Some(ticks(kernel).saturating_add(ticks(user)))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn child_cpu_ticks(_pid: u32) -> Option<u64> {
    None
}

/// What each member of the conduct's process group has run, by pid: the child leads the group
/// (`isolate_group`), and the work is often a grandchild's while the child only waits (`cargo build`
/// on a silent rustc, `sh -c` on a step before its `echo`). Off the platforms that list a group, the
/// child alone. `None` when the child is gone or no reader exists.
pub(super) type GroupCpu = Option<std::collections::HashMap<u32, u64>>;

pub(super) fn group_cpu(pid: u32) -> GroupCpu {
    let mut by_pid = std::collections::HashMap::from([(pid, child_cpu_ticks(pid)?)]);
    let Ok(pgid) = i32::try_from(pid) else { return Some(by_pid) };
    for member in crate::leaves::group_pids(pgid).into_iter().filter_map(|p| u32::try_from(p).ok()) {
        if let Some(ticks) = child_cpu_ticks(member) {
            by_pid.entry(member).or_insert(ticks);
        }
    }
    Some(by_pid)
}

/// One idle-window verdict: did the group do work since the last look? Judged per member, never by a
/// sum: a member that exits takes its whole lifetime's CPU out of any sum, so the next busy one would
/// have to out-run it before anything counted. Work is a member whose ticks rose since its own last
/// look, or a new member that has run at all. The look always moves to now, so an exit lowers
/// nothing. `false` also covers "no reader on this platform" and "process gone": both degrade to
/// bytes-only supervision, the stricter posture.
pub(super) fn cpu_advanced(pid: Option<u32>, last: &mut GroupCpu) -> bool {
    let now = pid.and_then(group_cpu);
    let advanced = match (&now, &*last) {
        (Some(now), Some(prev)) => now.iter().any(|(p, t)| prev.get(p).map_or(*t > 0, |old| t > old)),
        _ => false,
    };
    if now.is_some() {
        *last = now;
    }
    advanced
}
