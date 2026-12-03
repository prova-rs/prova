//! The conduct lease (docs/design/verifiers.md#conduct-lease-survives-prova-death).
//!
//! A conduct's right to run is leased from the run, and the lease is enforced by something that
//! survives prova's worst death: cleanup code cannot be the mechanism, because the deaths that
//! matter most (SIGKILL, OOM, a panic, CI's SIGTERM) run no destructors. On unix the holder is a
//! **reaper sidecar** — `prova reap`, the same static binary — spawned lazily with the first
//! conduct: it reads `+<pgid>` / `-<pgid>` registrations on its stdin, and the kernel closes that
//! pipe when prova dies *however it dies*; EOF is the trigger to sweep every still-registered
//! process group and exit. While prova lives, controlled kills (`killpg`) deregister on the way
//! out, so the reaper's steady state is an empty set and a clean exit.
//!
//! The reaper spawns into its own process group so the terminal's Ctrl-C cannot kill the janitor
//! before it sweeps — which is how interrupt behavior gets STRONGER than the shared-group
//! accident it replaces. `prova start` opts the whole invocation out
//! (docs/design/verifiers.md#detached-topologies-hold-no-lease): outliving the invocation is that
//! verb's purpose. Windows has no reaper yet — job objects are the windows lane's business — so
//! leases are a unix fact and Windows keeps direct-child kills, stated in the claim.

use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Detached provisioning (`prova start`) calls this once, before any factory runs: nothing this
/// invocation spawns takes a lease, because surviving the invocation is the point.
pub fn set_detached() {
    ENABLED.store(false, Ordering::Relaxed);
}

#[cfg(unix)]
mod imp {
    use std::io::Write;
    use std::sync::{Mutex, OnceLock};

    /// The reaper's stdin, if the sidecar could be spawned. `None` (spawn failed, no exe path)
    /// degrades to no lease — today's behavior, never an error a conduct pays for.
    static REAPER: OnceLock<Option<Mutex<std::process::ChildStdin>>> = OnceLock::new();

    fn spawn_reaper() -> Option<Mutex<std::process::ChildStdin>> {
        use std::os::unix::process::CommandExt;
        let exe = crate::current_exe().ok()?;
        let mut child = std::process::Command::new(exe)
            .arg("reap")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        // Deliberately never waited on: it must outlive every conduct and exits on OUR death.
        // While we live it runs; when we die it sweeps, exits, and reparents — no zombie of ours.
        std::mem::forget(child);
        Some(Mutex::new(stdin))
    }

    fn reaper() -> Option<&'static Mutex<std::process::ChildStdin>> {
        REAPER.get_or_init(spawn_reaper).as_ref()
    }

    pub(super) fn send(line: &str) -> bool {
        let Some(tx) = reaper() else { return false };
        let mut tx = tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        writeln!(tx, "{line}").and_then(|()| tx.flush()).is_ok()
    }
}

/// RAII lease for one conduct's process group. Registered at spawn, deregistered on drop (the
/// controlled paths: completion, or a kill this process performed itself). If prova dies while
/// the lease is live, no drop runs — which is exactly when the reaper's registration matters.
pub struct Lease {
    #[cfg_attr(not(unix), allow(dead_code))]
    pid: Option<u32>,
}

impl Lease {
    /// Lease the group led by `pid` (a child spawned with `process_group(0)`, so its pid IS its
    /// pgid). No-ops — returning an inert guard — when detached, on non-unix, or if the reaper
    /// could not spawn.
    pub fn register(pid: Option<u32>) -> Lease {
        #[cfg(unix)]
        if ENABLED.load(Ordering::Relaxed) {
            if let Some(p) = pid {
                if imp::send(&format!("+{p}")) {
                    return Lease { pid: Some(p) };
                }
            }
        }
        let _ = pid;
        Lease { pid: None }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(p) = self.pid {
            imp::send(&format!("-{p}"));
        }
    }
}

/// Kill the whole process group led by `pid` (spawned with `process_group(0)`), then let the
/// caller reap the direct child. Non-unix: the direct-child kill the caller already performs is
/// all there is.
pub(crate) fn kill_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(p) = pid {
        // SAFETY: killpg with SIGKILL on a group we created; an already-gone group is ESRCH,
        // which is fine — the caller's child-kill reaps whatever remains.
        unsafe {
            libc::killpg(p as i32, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// One process found still in a conduct's group after its leader exited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Left {
    pub pid: i32,
    pub argv: String,
}

/// What a conduct's process group holds once its leader has exited (docs/design/verifiers.md#conduct-process-group-reaping).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Census {
    /// Nothing is left: the conduct ended whole.
    Empty,
    /// Processes outlived the leader, each by pid and argv.
    Left(Vec<Left>),
    /// The group couldn't be listed: never read as empty.
    Unread(String),
}

/// How long the group's leftovers have, after TERM, before KILL.
pub(crate) const GRACE: std::time::Duration = std::time::Duration::from_secs(2);
/// The bound on one listing of the host's processes.
const LIST_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);
/// How often the group is looked at again within the grace.
const LOOK_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// The group `pgid`'s live members, by one look. A signal 0 to the group answers whether any member lives at all, so
/// an empty group costs one call; only a populated one is listed, through `ps`, bounded by `LIST_WITHIN`. A zombie is
/// no member: it has exited and only waits for its new parent to reap it. Nor is one already exiting (`ps` stat flag
/// `E`, its args listed in parentheses): it has left, and only the kernel's teardown remains.
pub(crate) async fn census(pgid: u32) -> Census {
    #[cfg(unix)]
    {
        let Ok(group) = i32::try_from(pgid) else { return Census::Unread(format!("pgid {pgid} is out of range")) };
        // SAFETY: signal 0 delivers nothing; it only asks whether the group has a member.
        let probed = unsafe { libc::killpg(group, 0) };
        if probed != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return Census::Empty;
        }
        let mut ps = tokio::process::Command::new("ps");
        ps.args(["-A", "-o", "pid=,pgid=,stat=,args="]).stdin(std::process::Stdio::null()).kill_on_drop(true);
        let listed = match tokio::time::timeout(LIST_WITHIN, ps.output()).await {
            Ok(Ok(out)) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
            Ok(Ok(out)) => return Census::Unread(format!("ps exited {}", out.status)),
            Ok(Err(e)) => return Census::Unread(format!("ps couldn't run: {e}")),
            Err(_) => return Census::Unread(format!("ps didn't answer within {LIST_WITHIN:?}")),
        };
        let left = members(&listed, group);
        if left.is_empty() {
            Census::Empty
        } else {
            Census::Left(left)
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
        Census::Empty
    }
}

/// The live members of `group` in a `ps -o pid=,pgid=,stat=,args=` listing.
fn members(listed: &str, group: i32) -> Vec<Left> {
    listed
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse::<i32>().ok()?;
            let pgid = words.next()?.parse::<i32>().ok()?;
            let stat = words.next()?;
            (pgid == group && !stat.starts_with('Z') && !stat.contains('E'))
                .then(|| Left { pid, argv: words.collect::<Vec<_>>().join(" ") })
        })
        .collect()
}

/// End the conduct whose leader `pgid` has exited: take the group's census, and when anything is left, TERM each
/// listed member, look again until `grace` passes, then KILL each member the last look lists. Only a pid a look
/// listed is ever signalled, and each look is fresh. Returns the first look: what outlived the leader.
pub(crate) async fn settle(pgid: Option<u32>, grace: std::time::Duration) -> Census {
    let Some(pgid) = pgid else { return Census::Empty };
    let first = census(pgid).await;
    let Census::Left(left) = &first else { return first };
    signal(left, Sig::Term);
    let until = tokio::time::Instant::now() + grace;
    loop {
        tokio::time::sleep(LOOK_EVERY.min(until.saturating_duration_since(tokio::time::Instant::now()))).await;
        match census(pgid).await {
            Census::Empty => break,
            Census::Left(still) if tokio::time::Instant::now() >= until => {
                signal(&still, Sig::Kill);
                break;
            }
            Census::Unread(_) if tokio::time::Instant::now() >= until => break,
            _ => {}
        }
    }
    first
}

#[derive(Clone, Copy)]
enum Sig {
    Term,
    Kill,
}

fn signal(left: &[Left], sig: Sig) {
    #[cfg(unix)]
    for l in left {
        let sig = match sig {
            Sig::Term => libc::SIGTERM,
            Sig::Kill => libc::SIGKILL,
        };
        // SAFETY: a pid the census just listed in this conduct's own group; ESRCH if it has gone since.
        unsafe {
            libc::kill(l.pid, sig);
        }
    }
    #[cfg(not(unix))]
    let _ = (left, sig);
}

/// The sentence a red carries for a group that outlived its leader, or couldn't be listed.
pub(crate) fn said(census: &Census) -> Option<String> {
    match census {
        Census::Empty => None,
        Census::Left(left) => Some(format!(
            "{} process(es) outlived it in its group, killed now: {}",
            left.len(),
            left.iter().map(|l| format!("pid {} `{}`", l.pid, l.argv)).collect::<Vec<_>>().join(", ")
        )),
        Census::Unread(why) => {
            Some(format!("its group couldn't be listed after it exited ({why}), so it isn't known empty"))
        }
    }
}

/// The sidecar's own loop (`prova reap`): read registrations until stdin closes — which the
/// kernel does when the spawning prova dies, however it dies — then sweep what is still leased.
pub fn reaper_main() -> i32 {
    #[cfg(unix)]
    {
        use std::io::BufRead;
        let mut live: std::collections::HashSet<i32> = std::collections::HashSet::new();
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let line = line.trim();
            if let Some(p) = line.strip_prefix('+') {
                if let Ok(p) = p.parse::<i32>() {
                    live.insert(p);
                }
            } else if let Some(p) = line.strip_prefix('-') {
                if let Ok(p) = p.parse::<i32>() {
                    live.remove(&p);
                }
            }
        }
        for pgid in live {
            // SAFETY: sweeping groups the (now dead) holder leased; ESRCH for the already-gone.
            unsafe {
                libc::killpg(pgid, libc::SIGKILL);
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A listing's members are the group's live processes only: another group's never, a zombie never (it has exited and
    /// waits only for its new parent's reap), one already exiting never (stat flag `E`: a sweep's nested prova, listed
    /// as `(prova)`, was named a leftover and its conduct red), and an argv keeps its words. Red with the zombie, the
    /// exiting process or the group unfiltered.
    #[test]
    fn a_groups_members_are_its_live_processes_by_pid_and_argv() {
        let listed = "  101   100 S    sleep 300\n  102   100 Z    (sh)\n  103   999 S    other one\n  104   100 R+   fabricd run --instance x\n  105   100 UE   (prova)\n  106   100 ?E   (cargo)\n";
        let got = members(listed, 100);
        assert_eq!(
            got,
            vec![
                Left { pid: 101, argv: "sleep 300".to_owned() },
                Left { pid: 104, argv: "fabricd run --instance x".to_owned() },
            ]
        );
        assert!(members(listed, 555).is_empty(), "a group with no line is empty");
    }

    /// The red's sentence names each leftover by pid and argv, and an unread listing is said as unread, never as empty.
    #[test]
    fn a_census_is_said_by_pid_and_argv_and_an_unread_one_is_never_empty() {
        assert_eq!(said(&Census::Empty), None);
        let left = Census::Left(vec![Left { pid: 7, argv: "sleep 9".to_owned() }]);
        let why = said(&left).expect("said");
        assert!(why.contains("pid 7 `sleep 9`") && why.contains("1 process(es) outlived it"), "{why}");
        let unread = said(&Census::Unread("ps didn't answer within 10s".to_owned())).expect("said");
        assert!(unread.contains("isn't known empty"), "{unread}");
    }
}
