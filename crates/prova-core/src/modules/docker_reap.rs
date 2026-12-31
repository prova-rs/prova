//! What prova left in the daemon, taken away by age and by a byte budget. A run that ends cleanly
//! takes away what it made (`:stop`, the `Drop` backstops); a run that was killed cannot, and on a
//! busy host what it left adds up (2026-12-31: 12,089 volumes, 1,722 built images and 60 GB of build
//! cache on one host's root disk). So a run that used the daemon ends with a pass over what carries
//! [`MADE_LABEL`]: at most one pass a host each [`EVERY`], taken by whichever run holds the machine
//! lock `docker-reap` first, and the rest go on without waiting.
//!
//! - **Only what prova made**, matched by its label, never by a name: other work shares the daemon.
//!   The one exception is the build cache, which carries no label: it is pruned only past
//!   [`CACHE_OLDER_THAN`] and only beyond [`CACHE_KEEP`], so recent cache, anyone's, stays.
//! - **Never what is in use**: a container that runs, an image a container (anyone's) was made from,
//!   a network with a container on it.
//! - **The decision is pure** ([`reaped`], [`due`]), handed the time; the host lists, removes, and
//!   bounds the whole pass by [`PASS_WITHIN`].
//! - **No volume is matched.** The daemon gives an anonymous volume no label of its container's, so
//!   none reads as prova's. A container prova removes takes its volumes with it (`v: true`), and so
//!   does every container this pass removes; a volume left by a container removed before that, or
//!   by hand, is never reaped here.
//! - **It runs before the run returns,** so once an hour a host's one run that takes the pass
//!   carries up to [`PASS_WITHIN`] more.

use std::collections::HashSet;
use std::time::Duration;

use prova_clock::{Clock, Wall};

use super::MADE_LABEL;

/// What a made thing is, which says how it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Container,
    Image,
    Network,
}

/// One thing prova made, as the daemon said it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Made {
    pub kind: Kind,
    pub id: String,
    /// When it was last made: a container's or network's creation, an image's last tag (a build that
    /// reuses its cache tags the same image again, and that is its use).
    pub at: Wall,
    /// What it holds on disk: an image's size, counting the layers it shares with others; nothing for
    /// a container or network.
    pub bytes: u64,
    pub in_use: bool,
}

/// How long and how much a host keeps.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Policy {
    /// Anything not in use and not made again for this long goes.
    pub older_than: Duration,
    /// Past this many bytes of made images, the unused ones go oldest first until it is under.
    pub image_budget: u64,
}

/// A host's policy: a day, and 20 GiB of images.
pub(crate) const POLICY: Policy = Policy { older_than: Duration::from_secs(24 * 3600), image_budget: 20 << 30 };

/// How often a host takes a pass.
pub(crate) const EVERY: Duration = Duration::from_secs(3600);

/// The build cache pruned is older than this ...
pub(crate) const CACHE_OLDER_THAN: Duration = Duration::from_secs(7 * 24 * 3600);

/// ... and only beyond this much of it.
pub(crate) const CACHE_KEEP: &str = "20GB";

/// The whole pass, listing and removing; past it the run goes on and the next pass takes the rest.
pub(crate) const PASS_WITHIN: Duration = Duration::from_secs(120);

/// One call to the daemon, inside [`PASS_WITHIN`].
const CALL_WITHIN: Duration = Duration::from_secs(30);

/// Whether a pass is due, given when the last began. A stamp from the future (a clock set back) is
/// due too, so a wrong stamp never stops passes for good. Pure.
pub(crate) fn due(last: Option<Wall>, now: Wall) -> bool {
    last.is_none_or(|last| now < last || now >= last.plus(EVERY))
}

/// What a pass removes from `made` at `now`, containers first, then images, then networks, so each
/// goes before what it was holding. Anything in use stays. Anything else made no later than
/// `older_than` ago goes; then, while the made images come to more than `image_budget`, the unused
/// ones that are left go, the oldest first. An image freed by a container this pass removes is the
/// next pass's. Pure.
pub(crate) fn reaped<'a>(made: &'a [Made], now: Wall, policy: &Policy) -> Vec<&'a Made> {
    let stale = |m: &Made| now >= m.at.plus(policy.older_than);
    let mut gone: Vec<&Made> = made.iter().filter(|m| !m.in_use && stale(m)).collect();
    let images = made.iter().filter(|m| m.kind == Kind::Image);
    let mut kept: u64 = images.clone().filter(|m| m.in_use || !stale(m)).map(|m| m.bytes).sum();
    let mut spare: Vec<&Made> = images.filter(|m| !m.in_use && !stale(m)).collect();
    spare.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    for image in spare {
        if kept <= policy.image_budget {
            break;
        }
        kept = kept.saturating_sub(image.bytes);
        gone.push(image);
    }
    gone.sort_by_key(|m| m.kind);
    gone
}

/// Whether this process has spoken to the daemon, so its run's end takes a pass.
static USED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Says this process used the daemon.
pub(crate) fn used() {
    USED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Where a host's last pass is stamped, beside the machine lock it holds.
fn stamp_path() -> std::path::PathBuf {
    crate::locks::lock_dir(true, None).join("docker-reap.stamp")
}

fn read_stamp(path: &std::path::Path) -> Option<Wall> {
    let nanos: i128 = std::fs::read_to_string(path).ok()?.trim().parse().ok()?;
    Some(Wall::from_wire_nanos(nanos))
}

/// Written whole: a temp file, synced, renamed over the stamp. A stamp lost to a crash costs one
/// early pass, no more.
fn write_stamp(path: &std::path::Path, at: Wall) -> std::io::Result<()> {
    use std::io::Write;
    let temp = path.with_extension(format!("stamp.{}", std::process::id()));
    let mut file = std::fs::File::create(&temp)?;
    file.write_all(at.unix_nanos().to_string().as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&temp, path)
}

/// At a run's end: when this process used the daemon, a pass is due and no other run holds the
/// pass, take it. Says what it removed, when it removed anything; a pass the daemon didn't answer in
/// time says so, and the next takes the rest.
pub(crate) async fn after_run(clock: &Clock) -> Option<String> {
    if !USED.swap(false, std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let _hold = crate::locks::try_hold("docker-reap", false, true, None).ok()??;
    let path = stamp_path();
    let now = clock.now_wall();
    if !due(read_stamp(&path), now) {
        return None;
    }
    // Stamped before the pass, so a pass that fails is not taken again by every run that follows.
    write_stamp(&path, now).ok()?;
    match tokio::time::timeout(PASS_WITHIN, pass(now)).await {
        Ok(said) => said,
        Err(_) => Some(format!(
            "prova: docker: the daemon didn't finish a reaping pass within {}s; the next pass takes the rest",
            PASS_WITHIN.as_secs()
        )),
    }
}

/// `fut` inside [`CALL_WITHIN`], its error or its passing as `None`.
async fn bounded<T, E>(fut: impl std::future::Future<Output = Result<T, E>>) -> Option<T> {
    tokio::time::timeout(CALL_WITHIN, fut).await.ok()?.ok()
}

/// An RFC 3339 time from the daemon, or none for its zero time or one that doesn't read.
fn wall_of(said: Option<&str>) -> Option<Wall> {
    let at = humantime::parse_rfc3339_weak(said?).ok()?;
    let since = at.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(Wall::from_wire_nanos(i128::try_from(since.as_nanos()).ok()?))
}

/// When an image was last made: its last tag, when the daemon said one later than its creation. Pure.
fn image_at(created: i64, tagged: Option<Wall>) -> Wall {
    tagged.map_or(secs(created), |t| t.max(secs(created)))
}

fn secs(at: i64) -> Wall {
    Wall::from_wire_nanos(i128::from(at) * 1_000_000_000)
}

/// Lists what prova made, decides, removes it, and prunes the old build cache.
async fn pass(now: Wall) -> Option<String> {
    use bollard::container::ListContainersOptions;
    use bollard::image::ListImagesOptions;
    use bollard::network::{InspectNetworkOptions, ListNetworksOptions};
    use std::collections::HashMap;

    let client = super::connect().await.ok()?;
    let label = || HashMap::from([("label".to_string(), vec![format!("{MADE_LABEL}=1")])]);
    let mut made = Vec::new();

    // Every container, anyone's, says which images are in use; prova's own may go themselves.
    let all =
        bounded(client.list_containers(Some(ListContainersOptions::<String> { all: true, ..Default::default() })))
            .await?;
    let images_in_use: HashSet<String> = all.iter().filter_map(|c| c.image_id.clone()).collect();
    let ours = bounded(client.list_containers(Some(ListContainersOptions {
        all: true,
        filters: label(),
        ..Default::default()
    })))
    .await?;
    for c in ours {
        let (Some(id), Some(at)) = (c.id, c.created) else { continue };
        let still = matches!(c.state.as_deref(), Some("running" | "paused" | "restarting" | "removing"));
        made.push(Made { kind: Kind::Container, id, at: secs(at), bytes: 0, in_use: still });
    }
    let images =
        bounded(client.list_images(Some(ListImagesOptions { all: false, filters: label(), ..Default::default() })))
            .await?;
    for image in images {
        let tagged = bounded(client.inspect_image(&image.id))
            .await
            .and_then(|i| i.metadata)
            .and_then(|m| wall_of(m.last_tag_time.as_deref()));
        let at = image_at(image.created, tagged);
        let in_use = images_in_use.contains(&image.id) || image.containers > 0;
        made.push(Made { kind: Kind::Image, id: image.id, at, bytes: u64::try_from(image.size).unwrap_or(0), in_use });
    }
    let networks =
        bounded(client.list_networks(Some(ListNetworksOptions { filters: label() }))).await.unwrap_or_default();
    for network in networks {
        let (Some(id), Some(at)) = (network.id, wall_of(network.created.as_deref())) else { continue };
        let inspected = bounded(client.inspect_network(&id, None::<InspectNetworkOptions<String>>)).await;
        let in_use = inspected.is_none_or(|n| n.containers.is_some_and(|c| !c.is_empty()));
        made.push(Made { kind: Kind::Network, id, at, bytes: 0, in_use });
    }

    let mut removed = [0usize; 3];
    let mut freed = 0u64;
    for m in reaped(&made, now, &POLICY) {
        let gone = match m.kind {
            Kind::Container => bounded(client.remove_container(&m.id, Some(super::removal()))).await.is_some(),
            Kind::Image => bounded(client.remove_image(&m.id, Some(image_removal()), None)).await.is_some(),
            Kind::Network => bounded(client.remove_network(&m.id)).await.is_some(),
        };
        if gone {
            removed[m.kind as usize] += 1;
            freed += m.bytes;
        }
    }
    let cache = prune_cache().await;
    let [containers, images, networks] = removed;
    (containers + images + networks > 0 || cache.is_some()).then(|| {
        format!(
            "prova: docker: took away {containers} container(s), {images} image(s) ({} MiB) and {networks} network(s) \
             prova made, unused for {}h or past its {} GiB of images{}",
            freed >> 20,
            POLICY.older_than.as_secs() / 3600,
            POLICY.image_budget >> 30,
            cache.map(|said| format!("; build cache: {said}")).unwrap_or_default()
        )
    })
}

/// How the pass removes an image it decided goes: by id, forced, since an image tagged more than once (a cached build
/// tagged again under a second name) is refused by id otherwise, and would never go. Forcing takes nothing in use: an
/// image any container was made from, running or not, is in use and never reaches here.
pub(crate) fn image_removal() -> bollard::image::RemoveImageOptions {
    bollard::image::RemoveImageOptions { force: true, noprune: false }
}

/// The build cache past [`CACHE_OLDER_THAN`] and beyond [`CACHE_KEEP`], by the CLI (the builder is
/// buildx's, which the daemon's API doesn't prune by these). What it said it reclaimed, when it did.
async fn prune_cache() -> Option<String> {
    let until = format!("until={}h", CACHE_OLDER_THAN.as_secs() / 3600);
    let mut cmd = tokio::process::Command::new("docker");
    cmd.args(["builder", "prune", "--force", "--filter", &until, "--keep-storage", CACHE_KEEP]);
    cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(CALL_WITHIN, cmd.output()).await.ok()?.ok()?;
    let said = String::from_utf8_lossy(&out.stdout);
    let total = said.lines().rev().find(|l| l.starts_with("Total:"))?.trim().to_owned();
    let nothing = total.split_whitespace().nth(1).is_none_or(|bytes| bytes == "0B");
    (out.status.success() && !nothing).then_some(total)
}

#[cfg(test)]
#[path = "docker_reap_tests.rs"]
mod tests;
