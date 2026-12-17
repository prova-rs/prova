//! How much CPU a conduct has done: the idle clock's second half of the evidence.

/// Cumulative CPU consumed by `pid`, in opaque monotonic ticks — units are irrelevant, only
/// increase matters: the question is "did the child do WORK since the last look", never "how
/// much". Native readers only (procfs, libproc): shelling out to `ps` would trade a guess about
/// output cadence for a guess about ps dialects — the same disease, one tool over. `None` — the
/// process is gone, or a platform with no reader — degrades supervision to bytes-only.
#[cfg(target_os = "linux")]
fn child_cpu_ticks(pid: u32) -> Option<u64> {
    // /proc/<pid>/stat, split from the LAST ')' so a comm with spaces or parens cannot shift
    // the fields: the tokens after it start at state (field 3); utime/stime are fields 14/15.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    let mut fields = rest.split_whitespace();
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    Some(utime.saturating_add(stime))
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
    Some(info.ri_user_time.saturating_add(info.ri_system_time))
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

/// The CPU of the conduct's whole process group: the child leads it (`isolate_group`), and the work
/// is often a grandchild's while the child only waits (`cargo build` on a silent rustc, `sh -c` on
/// a step before its `echo`). Each live member's own time, summed. Off the platforms that list a
/// group, the child's own.
pub(super) fn tree_cpu_ticks(pid: u32) -> Option<u64> {
    let own = child_cpu_ticks(pid)?;
    let Ok(pgid) = i32::try_from(pid) else { return Some(own) };
    let others = crate::leaves::group_pids(pgid)
        .into_iter()
        .filter(|p| *p != pgid)
        .filter_map(|p| u32::try_from(p).ok().and_then(child_cpu_ticks))
        .fold(0u64, u64::saturating_add);
    Some(own.saturating_add(others))
}

/// One idle-window verdict: did the child accrue CPU since the last look? Updates the watermark
/// on progress. `false` also covers "no reader on this platform" and "process gone" — both
/// degrade to bytes-only supervision, the stricter posture.
pub(super) fn cpu_advanced(pid: Option<u32>, last: &mut Option<u64>) -> bool {
    let now = pid.and_then(tree_cpu_ticks);
    match (now, *last) {
        (Some(now), Some(prev)) if now > prev => {
            *last = Some(now);
            true
        }
        _ => false,
    }
}
