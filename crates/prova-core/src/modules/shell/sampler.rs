//! `shell.run{ sample = … }`: a process that lives too long under a conduct leaves its stacks
//! and open files behind before anything kills it.
//!
//! Flake class F (evidence lost): nextest kills a hung test at its slow-timeout and keeps only
//! "has been running for over 60 seconds", so a stall that never reproduces leaves nothing to
//! read. A conduct that names what is worth sampling (`matching`, a plain substring of the
//! command line, e.g. nextest's `/deps/` test binaries) and when (`after`) gets one sample per
//! process, written to `into`, while the process is still alive to be read.
//!
//! The tree walk and the due decision are pure ([`descendants`], [`Watch::due`]); the host part
//! is one `ps` per look and one sampler run per due process, off the conduct's own task.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often the conduct's tree is looked at: half of `after`, between 200 ms and 5 s. A process
/// is first seen at most this late, so its age reads at most this short.
pub(crate) fn look_every(after: Duration) -> Duration {
    (after / 2).clamp(Duration::from_millis(200), Duration::from_secs(5))
}

/// What a conduct asked to sample.
#[derive(Clone, Debug)]
pub(crate) struct SampleOpts {
    pub after: Duration,
    pub matching: String,
    pub into: PathBuf,
}

/// One row of a process listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Proc {
    pub pid: u32,
    pub ppid: u32,
    /// How long it has run, as `ps` says (`etime`, whole seconds).
    pub age: Duration,
    pub command: String,
}

/// `ps -A -o pid=,ppid=,etime=,command=` read into rows; a line that is not
/// `pid ppid etime command` is skipped.
pub(crate) fn parse_ps(text: &str) -> Vec<Proc> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid = parts.next()?.parse().ok()?;
            let ppid = parts.next()?.parse().ok()?;
            let age = parse_etime(parts.next()?)?;
            let command = parts.collect::<Vec<_>>().join(" ");
            (!command.is_empty()).then_some(Proc { pid, ppid, age, command })
        })
        .collect()
}

/// `ps`'s elapsed time, `[[dd-]hh:]mm:ss`.
fn parse_etime(text: &str) -> Option<Duration> {
    let (days, clock) = match text.split_once('-') {
        Some((d, rest)) => (d.parse::<u64>().ok()?, rest),
        None => (0, text),
    };
    let fields: Vec<u64> = clock.split(':').map(|f| f.parse().ok()).collect::<Option<_>>()?;
    let (h, m, s) = match fields[..] {
        [m, s] => (0, m, s),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    Some(Duration::from_secs(((days * 24 + h) * 60 + m) * 60 + s))
}

/// Every process below `root` in `rows` (not `root` itself), at any depth.
pub(crate) fn descendants(rows: &[Proc], root: u32) -> Vec<Proc> {
    let mut below = Vec::new();
    let mut frontier = vec![root];
    let mut visited = HashSet::from([root]);
    while let Some(parent) = frontier.pop() {
        for p in rows.iter().filter(|p| p.ppid == parent) {
            if visited.insert(p.pid) {
                frontier.push(p.pid);
                below.push(p.clone());
            }
        }
    }
    below
}

/// How much younger than the held start a process may read before it is a new one: `ps` reports
/// `etime` in whole seconds, and a look's own `now` trails the listing it reads.
pub(crate) const RESTART_SLACK: Duration = Duration::from_secs(2);

/// When each matching process started (now less the age `ps` gives at first sight, so one look at a
/// process already past `after` is enough, however slow the looks), and which were sampled. Keyed by pid AND command,
/// so a recycled pid running something else is a new process; and one running the SAME command (a retried test) is
/// told by its age: younger than the start we hold, past [`RESTART_SLACK`], it started again, so its clock restarts
/// and it may be sampled again.
#[derive(Default)]
pub(crate) struct Watch {
    seen: HashMap<(u32, String), Instant>,
    sampled: HashSet<(u32, String)>,
}

impl Watch {
    /// The processes of `below` that match and have now lived past `after`, each returned once.
    /// Forgets processes no longer listed.
    pub(crate) fn due(&mut self, below: &[Proc], opts: &SampleOpts, now: Instant) -> Vec<Proc> {
        let live: HashSet<(u32, String)> = below.iter().map(|p| (p.pid, p.command.clone())).collect();
        self.seen.retain(|k, _| live.contains(k));
        self.sampled.retain(|k| live.contains(k));
        let mut due = Vec::new();
        for p in below.iter().filter(|p| p.command.contains(&opts.matching)) {
            let key = (p.pid, p.command.clone());
            let started = now.checked_sub(p.age).unwrap_or(now);
            let first = *self
                .seen
                .entry(key.clone())
                .and_modify(|held| {
                    if now.duration_since(*held) > p.age + RESTART_SLACK {
                        // The same pid and command, but younger than the process we held: a new one.
                        *held = started;
                        self.sampled.remove(&key);
                    }
                })
                .or_insert(started);
            if now.duration_since(first) >= opts.after && self.sampled.insert(key) {
                due.push(p.clone());
            }
        }
        due
    }
}

/// How long the look before a kill may take. It is its own bound, past the one that fired: a conduct
/// killed for its bound lives this much longer at most, and only so the error can say where it was.
pub(crate) const AT_KILL_WITHIN: Duration = Duration::from_secs(5);
/// How many processes of the killed tree are read: the child, then its descendants as `ps` walks them.
const AT_KILL_MOST: usize = 4;
/// How many lines of a stack report each process keeps.
const FRAMES: usize = 24;
/// How wide a kept stack line may be (`sample` prints load addresses after each frame).
const LINE_WIDTH: usize = 160;

/// Where the tree at and below `root` was when a bound fired, read before the kill: each process's
/// `ps` state and wait channel, and its stack (macOS `sample` for one second, Linux
/// `/proc/<pid>/stack`). Evidence only: what can't be read is said as unread, with why. The look
/// is bounded by [`AT_KILL_WITHIN`] as one bound that each part keeps to on its own, so a part
/// past it is said unread while what came back in time is kept: the cheap `ps` state of each
/// process survives a slow stack (seen: `sample` on a loaded host took the whole bound, and the
/// one timeout around everything dropped the state lines with it). The bound is a wait on the
/// system's [`prova_clock::Clock`], never a direct read of the time.
pub(crate) async fn at_kill(root: Option<u32>) -> Seen {
    use futures::FutureExt as _;
    let Some(root) = root else { return Seen { text: "unread: the child had no pid".into(), stalled: false } };
    look_before_kill(root, prova_clock::Clock::system().sleep_async(AT_KILL_WITHIN).map(|_| ()), stack).await
}

/// Where a killed tree was ([`at_kill`]): the words it is said in, and whether its root was stalled on the host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    /// Each process's state and stack, as the error says them.
    pub text: String,
    /// The root sat in an uninterruptible wait and gave up no stack ([`stalled`]).
    pub stalled: bool,
}

/// Whether a process the look read was stalled on the host, never running its own code: its `ps` state is an
/// uninterruptible wait (`U` on macOS, `D` on Linux) and its stack couldn't be read. Pure. A state unread, any other
/// state, or a stack read is not a stall: the process is the product's to judge (github-extension's gate afbef79df274
/// and horai's 02c22f098960, each a binary in state UN for 30 s that `sample` couldn't read).
pub(crate) fn stalled(state: Option<&(String, String)>, stack: &str) -> bool {
    let waiting = state.is_some_and(|(stat, _)| stat.starts_with('U') || stat.starts_with('D'));
    waiting && stack.starts_with("stack unread")
}

/// `part`, or `None` once `bound` has passed first. A part ready together with the bound is kept.
async fn within<T, B>(bound: B, part: impl std::future::Future<Output = T>) -> Option<T>
where
    B: std::future::Future<Output = ()> + Unpin,
{
    match futures::future::select(std::pin::pin!(part), bound).await {
        futures::future::Either::Left((done, _)) => Some(done),
        futures::future::Either::Right(_) => None,
    }
}

async fn look_before_kill<F, Fut, B>(root: u32, bound: B, stack_of: F) -> Seen
where
    F: Fn(u32) -> Fut,
    Fut: std::future::Future<Output = String>,
    B: std::future::Future<Output = ()>,
{
    use futures::FutureExt as _;
    let bound = Box::pin(bound).shared();
    let passed = |what: &str| format!("{what} unread: the look passed its own {AT_KILL_WITHIN:?} bound");
    let Some(rows) = within(bound.clone(), list()).await else {
        return Seen { text: passed("the tree"), stalled: false };
    };
    let mut pids = vec![root];
    pids.extend(descendants(&rows, root).iter().map(|p| p.pid));
    let more = pids.len().saturating_sub(AT_KILL_MOST);
    pids.truncate(AT_KILL_MOST);
    // None: the bound passed before `ps` answered, said as such on each line, never as an unknown state.
    let states = within(bound.clone(), states(&pids)).await;
    let stacks = futures::future::join_all(pids.iter().map(|&pid| {
        let read = stack_of(pid);
        let bound = bound.clone();
        async move { within(bound, read).await.unwrap_or_else(|| passed("stack")) }
    }))
    .await;
    let stalled = stacks.first().is_some_and(|stack| stalled(states.as_ref().and_then(|s| s.get(&root)), stack));
    let mut text = String::new();
    for (pid, stack) in pids.iter().zip(stacks) {
        let command = rows.iter().find(|p| p.pid == *pid).map_or("(not listed)", |p| p.command.as_str());
        text.push_str(&format!("pid {pid} {}: {}\n", state_of(states.as_ref(), *pid), clip(command)));
        for line in stack.lines() {
            text.push_str("  ");
            text.push_str(line);
            text.push('\n');
        }
    }
    if more > 0 {
        text.push_str(&format!("({more} more processes below, not read)\n"));
    }
    Seen { text, stalled }
}

/// One process's state as the look says it: its `ps` state and wait channel, or why they are unread.
/// `None`: the look's bound passed before `ps` answered, said as passed, never as an unknown state.
fn state_of(states: Option<&HashMap<u32, (String, String)>>, pid: u32) -> String {
    match states.map(|states| states.get(&pid)) {
        None => format!("state unread: the look passed its own {AT_KILL_WITHIN:?} bound"),
        Some(Some((stat, wchan))) => format!("state {stat} wchan {wchan}"),
        Some(None) => "state unread: ps did not list it".into(),
    }
}

/// `ps -o pid=,stat=,wchan=` read into each pid's state and wait channel.
pub(crate) fn parse_states(text: &str) -> HashMap<u32, (String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid = parts.next()?.parse().ok()?;
            let stat = parts.next()?.to_string();
            Some((pid, (stat, parts.next().unwrap_or("-").to_string())))
        })
        .collect()
}

async fn states(pids: &[u32]) -> HashMap<u32, (String, String)> {
    let list = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    // kill_on_drop: a `ps` still running when the look's bound passes is killed, never left on a loaded host.
    let mut ps = tokio::process::Command::new("/bin/ps");
    ps.args(["-o", "pid=,stat=,wchan=", "-p", &list]).kill_on_drop(true);
    match ps.output().await {
        Ok(out) => parse_states(&String::from_utf8_lossy(&out.stdout)),
        Err(_) => HashMap::new(),
    }
}

/// The kept part of a macOS `sample` report: the first [`FRAMES`] lines of its call graph, then
/// its top-of-stack summary (each thread's innermost frames). `None` when the report has no call graph.
pub(crate) fn call_graph(report: &str) -> Option<String> {
    let section = |title: &str| -> Vec<&str> {
        report.lines().skip_while(|l| !l.starts_with(title)).skip(1).take_while(|l| !l.trim().is_empty()).collect()
    };
    let graph = section("Call graph:");
    if graph.is_empty() {
        return None;
    }
    let mut kept = vec!["Call graph:".to_string()];
    kept.extend(graph.iter().take(FRAMES).map(|l| clip(l.trim_end())));
    if graph.len() > FRAMES {
        kept.push(format!("    … {} more lines", graph.len() - FRAMES));
    }
    let top = section("Sort by top of stack");
    if !top.is_empty() {
        kept.push("Top of stack:".into());
        kept.extend(top.iter().take(FRAMES).map(|l| clip(l.trim_end())));
    }
    Some(kept.join("\n"))
}

fn clip(line: &str) -> String {
    match line.char_indices().nth(LINE_WIDTH) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_string(),
    }
}

/// A file removed when dropped, so a look cut short by its bound leaves nothing behind.
struct Removed(PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// One process's stack, or why it is unread.
async fn stack(pid: u32) -> String {
    if cfg!(target_os = "macos") {
        // `-file`: `sample` otherwise leaves its report in /tmp; `-mayDie`: the process is killed next.
        let report = Removed(std::env::temp_dir().join(format!("prova-at-kill-{}-{pid}.txt", std::process::id())));
        let out = tokio::process::Command::new("/usr/bin/sample")
            .arg(pid.to_string())
            .args(["1", "-mayDie", "-file"])
            .arg(&report.0)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await;
        match out {
            Ok(out) if out.status.success() => {
                match std::fs::read_to_string(&report.0).ok().as_deref().and_then(call_graph) {
                    Some(kept) => kept,
                    None => "stack unread: sample wrote no call graph".into(),
                }
            }
            Ok(out) => format!("stack unread: {}", last_line(&out.stderr)),
            Err(e) => format!("stack unread: /usr/bin/sample could not run: {e}"),
        }
    } else if cfg!(target_os = "linux") {
        match tokio::fs::read_to_string(format!("/proc/{pid}/stack")).await {
            Ok(text) if !text.trim().is_empty() => {
                let lines: Vec<String> = text.lines().take(FRAMES).map(clip).collect();
                format!("kernel stack:\n{}", lines.join("\n"))
            }
            Ok(_) => "stack unread: /proc stack is empty".into(),
            Err(e) => format!("stack unread: /proc/{pid}/stack: {e}"),
        }
    } else {
        "stack unread: no stack reader on this platform".into()
    }
}

fn last_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    clip(text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no reason given").trim())
}

/// The conduct's process listing, or nothing when `ps` cannot be read (sampling is evidence,
/// never a reason to fail the conduct).
pub(crate) async fn list() -> Vec<Proc> {
    // kill_on_drop: a listing cut short by the look's bound takes its `ps` with it.
    let mut ps = tokio::process::Command::new("/bin/ps");
    ps.args(["-A", "-o", "pid=,ppid=,etime=,command="]).kill_on_drop(true);
    match ps.output().await {
        Ok(out) if out.status.success() => parse_ps(&String::from_utf8_lossy(&out.stdout)),
        _ => Vec::new(),
    }
}

/// A conduct's sampling: what it asked for, what it has seen, and when it looks next.
pub(crate) struct Sampling {
    opts: Option<SampleOpts>,
    watch: Watch,
    every: Duration,
    next: tokio::time::Instant,
}

impl Sampling {
    pub(crate) fn new(opts: Option<SampleOpts>) -> Self {
        let every = look_every(opts.as_ref().map_or(Duration::MAX, |o| o.after));
        Sampling { opts, watch: Watch::default(), every, next: tokio::time::Instant::now() + every }
    }

    /// When the next look is due.
    pub(crate) fn at(&self) -> tokio::time::Instant {
        self.next
    }

    /// Whether this conduct samples at all (it asked to, and its child has a pid to walk from).
    pub(crate) fn armed(&self, root: Option<u32>) -> bool {
        self.opts.is_some() && root.is_some()
    }

    /// One look at the tree below `root`: every process now due is sampled.
    pub(crate) async fn look(&mut self, root: Option<u32>) {
        self.next += self.every;
        let (Some(opts), Some(root)) = (&self.opts, root) else { return };
        for p in self.watch.due(&descendants(&list().await, root), opts, Instant::now()) {
            sample(p, opts);
        }
    }
}

/// Sample `p` into `opts.into` on a blocking thread; says where on stderr.
pub(crate) fn sample(p: Proc, opts: &SampleOpts) {
    let into = opts.into.clone();
    let after = opts.after;
    tokio::task::spawn_blocking(move || {
        let path = into.join(format!("{}-{}.txt", p.pid, short_name(&p.command)));
        match write_sample(&p, after, &path) {
            Ok(()) => crate::errln!(
                "prova: sampled pid {} past {}s, its stacks and open files: {}",
                p.pid,
                after.as_secs(),
                path.display()
            ),
            Err(e) => crate::errln!("prova: could not sample pid {} into {}: {e}", p.pid, path.display()),
        }
    });
}

/// A file-name-safe stem from a command line: the program's base name and its first argument
/// (nextest passes the test name first), at most 100 characters.
fn short_name(command: &str) -> String {
    let mut words = command.split_whitespace();
    let program = words.next().unwrap_or("proc").rsplit('/').next().unwrap_or("proc");
    let first = words.next().unwrap_or("");
    format!("{program}-{first}")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' })
        .take(100)
        .collect()
}

fn write_sample(p: &Proc, after: Duration, path: &std::path::Path) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::File::create(path)?;
    writeln!(file, "# pid {} (parent {}), alive past {}s\n# {}\n", p.pid, p.ppid, after.as_secs(), p.command)?;
    for (title, argv) in stack_tools(p.pid) {
        writeln!(file, "## {title}")?;
        match std::process::Command::new(&argv[0]).args(&argv[1..]).stdin(std::process::Stdio::null()).output() {
            Ok(out) => {
                file.write_all(&out.stdout)?;
                file.write_all(&out.stderr)?;
            }
            Err(e) => writeln!(file, "({} could not run: {e})", argv[0])?,
        }
        writeln!(file)?;
    }
    Ok(())
}

/// The stack sampler for this platform, then the open files.
fn stack_tools(pid: u32) -> Vec<(&'static str, Vec<String>)> {
    let pid = pid.to_string();
    let mut tools: Vec<(&'static str, Vec<String>)> = Vec::new();
    if cfg!(target_os = "macos") {
        tools.push(("stacks (sample, 2 s)", vec!["/usr/bin/sample".into(), pid.clone(), "2".into()]));
    } else {
        tools.push((
            "stacks (gdb)",
            vec!["gdb".into(), "-p".into(), pid.clone(), "-batch".into(), "-ex".into(), "thread apply all bt".into()],
        ));
    }
    tools.push(("open files (lsof)", vec!["lsof".into(), "-p".into(), pid]));
    tools
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(after: u64) -> SampleOpts {
        SampleOpts { after: Duration::from_secs(after), matching: "/deps/".into(), into: PathBuf::from("/tmp") }
    }

    /// A stack slower than the look's bound costs only that stack: each process's `ps` state is
    /// kept. Red when one timeout wrapped the whole look (the state lines went with the stack).
    /// The bound passes by an event, once the stacks are being read, never by the time: a 3 s
    /// deadline on the wall clock passed before `ps` answered on a loaded host (sweep of 323c5adf).
    #[tokio::test]
    async fn a_stack_past_the_bound_keeps_each_process_state() {
        let me = std::process::id();
        let passes = std::sync::Arc::new(tokio::sync::Notify::new());
        let bound = {
            let passes = passes.clone();
            async move { passes.notified().await }
        };
        let slow = |_pid: u32| {
            let passes = passes.clone();
            async move {
                passes.notify_one();
                futures::future::pending::<()>().await;
                String::from("never")
            }
        };
        let seen = look_before_kill(me, bound, slow).await;
        assert!(!seen.stalled, "this test's own process runs: {seen:?}");
        let seen = seen.text;
        let first = seen.lines().next().unwrap_or_default();
        assert!(first.starts_with(&format!("pid {me} state ")), "the state line is kept: {seen}");
        assert!(!first.contains("state unread"), "and read by ps: {seen}");
        assert!(seen.contains("stack unread: the look passed its own 5s bound"), "the stack says why: {seen}");
        assert!(!seen.contains("never"), "{seen}");
    }

    /// A state the look's bound passed before `ps` answered read `state ? wchan ?`,
    /// as if `ps` had said so. It is said as passed, and a pid `ps` didn't list is said as that.
    /// A process in an uninterruptible wait whose stack the look couldn't read is the host's stall; any other state, a
    /// state unread or a stack read is the process's own (horai's gate 02c22f098960: `describe-cli` in UN for 30 s).
    #[test]
    fn a_stall_is_an_uninterruptible_wait_with_no_stack() {
        let unread = "stack unread: the look passed its own 5s bound";
        let state = |s: &str| (s.to_string(), "-".to_string());
        assert!(stalled(Some(&state("UN")), unread), "macOS's U");
        assert!(stalled(Some(&state("D+")), "stack unread: /proc stack is empty"), "Linux's D");
        assert!(!stalled(Some(&state("UN")), "Call graph:\n  main"), "a stack read is its own");
        assert!(!stalled(Some(&state("S+")), unread), "asleep is its own");
        assert!(!stalled(Some(&state("R")), unread), "running is its own");
        assert!(!stalled(None, unread), "a state unread is no stall");
    }

    #[test]
    fn a_state_unread_says_why() {
        let read = HashMap::from([(7, ("S".to_string(), "-".to_string()))]);
        assert_eq!(state_of(Some(&read), 7), "state S wchan -");
        assert_eq!(state_of(Some(&read), 8), "state unread: ps did not list it");
        assert_eq!(state_of(None, 7), "state unread: the look passed its own 5s bound");
    }

    #[test]
    fn a_listing_reads_into_rows_and_the_tree_below_a_root_is_walked_at_any_depth() {
        let rows = parse_ps(
            "  1     0 06-11:49:54 /sbin/launchd\n 10     1 01:02:03 cargo nextest run\n 11    10 00:05 cargo-nextest nextest run\n \
             12    11 00:04 /w/target/debug/deps/a-1f tests::slow --exact\n 13    12 00:00 sleep 300\n 14     1 00:01 other\nnot a row\n\
             15     1 soon x\n",
        );
        assert_eq!(rows.len(), 6, "the malformed lines are skipped, a bad elapsed time among them");
        assert_eq!(
            rows[0].age,
            Duration::from_secs(((6 * 24 + 11) * 60 + 49) * 60 + 54),
            "days, hours, minutes, seconds"
        );
        assert_eq!(rows[1].age, Duration::from_secs(3723));
        assert_eq!(rows[3].age, Duration::from_secs(4));
        let below: Vec<u32> = descendants(&rows, 10).iter().map(|p| p.pid).collect();
        assert_eq!(below.iter().copied().collect::<HashSet<_>>(), HashSet::from([11, 12, 13]));
        assert_eq!(rows[3].command, "/w/target/debug/deps/a-1f tests::slow --exact");
    }

    #[test]
    fn a_matching_process_is_due_once_past_its_age_and_a_recycled_pid_is_new() {
        let t0 = Instant::now();
        let test = Proc { pid: 12, ppid: 11, age: Duration::ZERO, command: "/t/deps/a tests::slow".into() };
        let nextest = Proc { pid: 11, ppid: 10, age: Duration::ZERO, command: "cargo-nextest run".into() };
        let mut w = Watch::default();
        let o = opts(150);
        // `ps` reads each process's age as it grows: `aged` is that listing `s` seconds on.
        let aged = |p: &Proc, s: u64| Proc { age: Duration::from_secs(s), ..p.clone() };
        let both = |s: u64| [aged(&nextest, s), aged(&test, s)];
        assert!(w.due(&both(0), &o, t0).is_empty(), "first seen: not yet due");
        assert!(w.due(&both(149), &o, t0 + Duration::from_secs(149)).is_empty());
        let due = w.due(&both(150), &o, t0 + Duration::from_secs(150));
        assert_eq!(due, vec![aged(&test, 150)], "only the matching process, once it is old enough");
        assert!(w.due(&both(300), &o, t0 + Duration::from_secs(300)).is_empty(), "never twice");
        let recycled = Proc { pid: 12, ppid: 11, age: Duration::ZERO, command: "/t/deps/a tests::other".into() };
        let at = t0 + Duration::from_secs(301);
        assert!(w.due(std::slice::from_ref(&recycled), &o, at).is_empty(), "a recycled pid starts its own clock");
        assert_eq!(w.due(&[aged(&recycled, 150)], &o, at + Duration::from_secs(150)), vec![aged(&recycled, 150)]);
    }

    #[test]
    fn a_process_first_seen_already_past_its_age_is_due_at_that_look() {
        // The coverage conduct's suite slowed every look: a 3 s conduct was seen once, and a clock
        // that started at first sight never reached `after` before it exited.
        let t0 = Instant::now() + Duration::from_secs(10);
        let old = Proc { pid: 21, ppid: 20, age: Duration::from_secs(2), command: "/t/deps/b tests::stall".into() };
        let young = Proc { pid: 22, ppid: 20, age: Duration::ZERO, command: "/t/deps/c tests::quick".into() };
        let mut w = Watch::default();
        let due = w.due(&[old.clone(), young.clone()], &opts(1), t0);
        assert_eq!(due, vec![old], "the old one at once; the young one keeps its own clock");
        assert_eq!(w.due(std::slice::from_ref(&young), &opts(1), t0 + Duration::from_secs(1)), vec![young]);
    }

    #[test]
    fn a_recycled_pid_running_the_same_command_is_a_new_process() {
        // E's review of e2c23df: a retried test can come back under the pid it had, between two looks.
        let t0 = Instant::now() + Duration::from_secs(60);
        let cmd = "/t/deps/b tests::retried";
        let first = Proc { pid: 31, ppid: 30, age: Duration::from_secs(2), command: cmd.into() };
        let mut w = Watch::default();
        assert_eq!(w.due(std::slice::from_ref(&first), &opts(1), t0), vec![first.clone()]);
        // Ten seconds later the same pid and command reads 0 s old: it started again.
        let again = Proc { age: Duration::ZERO, ..first.clone() };
        let later = t0 + Duration::from_secs(10);
        assert_eq!(
            w.due(std::slice::from_ref(&again), &opts(1), later),
            vec![],
            "not due at once: its clock restarted"
        );
        let aged = Proc { age: Duration::from_secs(1), ..first.clone() };
        assert_eq!(
            w.due(std::slice::from_ref(&aged), &opts(1), later + Duration::from_secs(1)),
            vec![aged],
            "and sampled again once past `after`"
        );
        // The same process, read a second short by etime's rounding, is not new.
        let steady = Proc { age: Duration::from_secs(11), ..first };
        assert_eq!(w.due(std::slice::from_ref(&steady), &opts(1), later + Duration::from_secs(3)), vec![]);
    }

    /// Real bytes: `sample <pid> 1` of a python3 asleep in `time.sleep`, its header cut short.
    const SAMPLED: &str = "Analysis of sampling python3 (pid 37307) every 1 millisecond
Process:         python3.13 [37307]
Report Version:  7
Analysis Tool:   /usr/bin/sample
----

Call graph:
    867 Thread_1186362901   DispatchQueue_1: com.apple.main-thread  (serial)
      867 start  (in dyld) + 6652  [0x195908d7c]
        867 Py_BytesMain  (in libpython3.13.dylib) + 60  [0x104e35ac8]
          867 time_sleep  (in libpython3.13.dylib) + 308  [0x104ec419c]
            867 nanosleep  (in libsystem_c.dylib) + 220  [0x195a03054]
              867 __semwait_signal  (in libsystem_kernel.dylib) + 8  [0x19599b308]

Total number in stack (recursive counted multiple, when >=5):

Sort by top of stack, same collapsed (when >= 5):
        __semwait_signal  (in libsystem_kernel.dylib)        867

Binary Images:
       0x1041e8000 -        0x1041ebfff +python3.13 (0) <0CFE34CE-CF0F-3D31-A653-20DB80D326B8> /Volumes/*/python3.13
";

    #[test]
    fn a_sample_report_keeps_its_call_graph_and_top_of_stack_and_nothing_else() {
        let kept = call_graph(SAMPLED).expect("a call graph");
        let lines: Vec<&str> = kept.lines().collect();
        assert_eq!(lines[0], "Call graph:");
        assert_eq!(lines[1], "    867 Thread_1186362901   DispatchQueue_1: com.apple.main-thread  (serial)");
        assert_eq!(lines[6], "              867 __semwait_signal  (in libsystem_kernel.dylib) + 8  [0x19599b308]");
        assert_eq!(lines[7], "Top of stack:");
        assert_eq!(lines[8], "        __semwait_signal  (in libsystem_kernel.dylib)        867");
        assert_eq!(lines.len(), 9, "the header, the totals and the binary images are left out");
        assert_eq!(call_graph("sample cannot examine process 1 (launchd)"), None);
    }

    #[test]
    fn a_long_call_graph_keeps_its_first_frames_and_says_how_many_more() {
        let deep: String = (0..30).map(|i| format!("{}{i} frame\n", " ".repeat(4 + i))).collect();
        let kept = call_graph(&format!("Call graph:\n{deep}\n")).expect("a call graph");
        assert_eq!(kept.lines().count(), 1 + FRAMES + 1);
        assert!(kept.ends_with("    … 6 more lines"), "{kept}");
        let wide = format!("Call graph:\n{}\n", "x".repeat(400));
        assert_eq!(
            call_graph(&wide).expect("a call graph").lines().nth(1).map(|l| l.chars().count()),
            Some(LINE_WIDTH + 1)
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_refused_stack_sample_is_said_as_unread_with_why() {
        // launchd: `sample` is refused it without root, the same refusal a protected process gives.
        let said = stack(1).await;
        assert!(said.starts_with("stack unread: "), "{said}");
        assert!(said.contains("privileges"), "the refusal's own words: {said}");
    }

    #[test]
    fn a_state_listing_reads_each_pid_state_and_wait_channel() {
        let states = parse_states("37307 SN   -\n  412 S+   pipe_read\nnot a row\n");
        assert_eq!(states.get(&37307), Some(&("SN".to_string(), "-".to_string())));
        assert_eq!(states.get(&412), Some(&("S+".to_string(), "pipe_read".to_string())));
        assert_eq!(states.len(), 1 + 1);
    }

    #[test]
    fn a_sample_file_is_named_by_pid_program_and_first_argument() {
        assert_eq!(short_name("/w/target/debug/deps/cos_daemon-1f2e tests::a b"), "cos_daemon-1f2e-tests__a");
        assert_eq!(short_name(""), "proc-");
    }
}
