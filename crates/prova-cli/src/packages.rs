//! Resolving `[plugins]` from `prova.toml` into concrete files the engine's searcher can load.
//!
//! Local sources resolve straight to a path. Git sources are fetched via the shared
//! `archetect-git-cache` crate — the same TTL + remote-hash freshness gate archetect uses — into the
//! layout's plugin cache, pinned by ref, so a repeat run reuses the checkout (and, once the interval
//! lapses, cheaply confirms the remote hasn't moved before pulling). A directory plugin's `prova.toml`
//! may carry a `[plugin]`
//! (the analogue of `archetype.yaml`): it declares the `entry` file — so resolution no longer depends
//! on the consumer's alias matching a filename — plus a compatibility range (`requires.prova`) and
//! metadata. The result is handed to `RunConfig`, making the manifest the authoritative plugin source.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use archetect_git_cache::Lease;
use camino::Utf8PathBuf;
use prova_core::SystemLayout;
use serde::Deserialize;

use crate::manifest::{PackageDetail, PackageSource, TopologyDecl};

/// How git plugin sources should be refreshed on this run — the caller (the run flow) derives these
/// from `[updates]` in the manifest and the `-U`/`--offline` flags, and threads them to `fetch_git`.
#[derive(Debug, Clone)]
pub struct GitFetchOptions {
    /// Skip the freshness gates and always fetch (`-U`/`--update`, or `[updates] force`).
    pub force: bool,
    /// Never touch the network; error if a required ref isn't already cached (`--offline`).
    pub offline: bool,
    /// TTL window — within it a cached checkout is reused with no network at all.
    pub interval: Duration,
    /// The consumer's own `[[fetch.packages]]` lines, asked for a package by version after the user's.
    pub package_fetch: Vec<crate::package_digest::FetchLine>,
}

impl Default for GitFetchOptions {
    fn default() -> Self {
        GitFetchOptions {
            force: false,
            offline: false,
            interval: crate::manifest::UpdatesSection::DEFAULT_INTERVAL,
            package_fetch: Vec::new(),
        }
    }
}

/// The fully-resolved plugin set to hand to the engine: `named` maps each consumer require-name to
/// its entry file; `namespaces` maps each plugin's canonical name to its root dir (for intra-plugin
/// `require`s).
#[derive(Debug, Default, Clone)]
pub struct ResolvedPackages {
    pub named: BTreeMap<String, PathBuf>,
    pub namespaces: BTreeMap<String, PathBuf>,
    /// Each plugin's root directory (the checkout dir, or a local dir/file's parent) keyed by
    /// canonical name — where its `prova.toml` and `library/` annotation stub live. Used to
    /// sync IDE annotations into the project's `annotations/` dir.
    pub roots: BTreeMap<String, PathBuf>,
    /// The directory scanned for undeclared (ambient) plugins — the manifest's `[run] plugin_root`,
    /// absolutised against the project root. `None` unless declared: there is no built-in root, so
    /// resolution is always readable off `prova.toml`.
    pub search_root: Option<PathBuf>,
    /// Each declared plugin's advertised topologies (`[[plugin.topologies]]`), keyed by the consumer's
    /// alias — so a `[topologies]` entry `{ plugin, topology }` can resolve the factory the plugin
    /// published under that name.
    pub advertised: BTreeMap<String, Vec<AdvertisedTopology>>,
    /// Session leases on the content-addressed source trees of git plugins, held for the whole run so
    /// the cache reaper can't reclaim a tree while its plugin is being `require`d. `Arc` so cloning
    /// `ResolvedPackages` shares (not drops) the leases; nothing reads this field directly.
    pub leases: Arc<Vec<Lease>>,
}

/// The plugin-relevant view of a `prova.toml`: the `[plugin]` contract, the `[requires]` compat
/// block, and the plugin's own `[plugins]` — its dependencies. Every field is optional: a plugin
/// without a `[plugin]` section falls back to filename conventions and declares no constraint.
/// Remaining sections (`[run]`, `[topologies]`, …) are ignored; the manifest is one file wearing
/// whichever hats it declares.
#[derive(Debug, Deserialize, Default)]
struct PackageManifest {
    #[serde(default, alias = "plugin")]
    package: PackageMeta,
    #[serde(default)]
    requires: PackageRequires,
    /// The plugin's OWN dependencies, resolved transitively (see `resolve_packages`).
    ///
    /// Ignoring these was a real gap: a plugin that composes others — the whole point of publishing
    /// a topology — could not be consumed without its consumer re-declaring every internal it
    /// happens to `require`. That leaks implementation detail into every consumer's manifest and
    /// breaks the moment the plugin changes what it composes. A plugin already states its needs
    /// here; the resolver simply reads them now.
    #[serde(default, alias = "plugins")]
    dependencies: BTreeMap<String, PackageSource>,
}

#[derive(Debug, Deserialize, Default)]
struct PackageMeta {
    /// Canonical name — the namespace for intra-plugin `require`s. Defaults to the consumer's key.
    name: Option<String>,
    /// The entry file, relative to the plugin root (e.g. `rabbitmq.lua` or `src/rabbitmq.lua`).
    entry: Option<String>,
    #[allow(dead_code)]
    description: Option<String>,
    #[allow(dead_code)]
    license: Option<String>,
    /// Topologies this plugin advertises (`[[plugin.topologies]]`) — its public topology contract. A
    /// consumer references one by `name` in `[topologies]`; the `factory` is the plugin's own detail.
    #[serde(default)]
    topologies: Vec<AdvertisedTopology>,
}

/// One advertised topology (`[[plugin.topologies]]`): a public `name`, the dotted `factory` path
/// inside the plugin's namespace it resolves to, and the environment it needs (`requires`).
#[derive(Debug, Deserialize, Clone)]
pub struct AdvertisedTopology {
    pub name: String,
    pub factory: String,
    #[serde(default)]
    pub requires: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
struct PackageRequires {
    /// The range of prova versions this plugin is compatible with (semver `VersionReq`, e.g. `^0.1`).
    prova: Option<String>,
}

/// Resolve every declared plugin to a concrete entry file (fetching git sources into the cache) and
/// register its namespace. `base_dir` is the manifest's directory (local paths resolve relative to
/// it); `sources` are the `[sources]` aliases; `prova_version` is the running version, checked
/// against each plugin's `requires.prova`. Errors name the plugin that failed.
/// Why a package didn't resolve, and whose fault that is (E m/14323): a fetch that failed is the host's or the
/// network's (exit 2); anything else (a source naming both `path` and `git`, a manifest that doesn't read, a `prova`
/// range this build doesn't meet, no entry) is the change's (exit 78).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageError {
    /// The fetch failed: the host's, not the change's.
    pub host: bool,
    pub msg: String,
}

impl PackageError {
    pub(crate) fn host(msg: String) -> Self {
        PackageError { host: true, msg }
    }

    /// The exit this error is: [`crate::exit::host`] for a failed fetch, else [`crate::exit::config`].
    pub fn exit(&self) -> std::process::ExitCode {
        if self.host {
            crate::exit::host()
        } else {
            crate::exit::config()
        }
    }
}

impl From<String> for PackageError {
    fn from(msg: String) -> Self {
        PackageError { host: false, msg }
    }
}

impl From<PackageError> for String {
    fn from(e: PackageError) -> Self {
        e.msg
    }
}

impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

pub fn resolve_packages(
    plugins: &BTreeMap<String, PackageSource>,
    base_dir: &Path,
    layout: &dyn SystemLayout,
    sources: &BTreeMap<String, String>,
    prova_version: &str,
    git_opts: &GitFetchOptions,
) -> Result<ResolvedPackages, PackageError> {
    let mut resolved = ResolvedPackages::default();
    let mut leases: Vec<Lease> = Vec::new();

    // Breadth-first from the consumer's own `[plugins]`, then each resolved plugin's, and so on.
    //
    // Breadth-first plus first-wins is what makes the precedence rule fall out for free: everything
    // the consumer declared is resolved before anything merely pulled in, so **an explicit
    // declaration always beats a transitive one**. A project that pins `postgres` to a specific tag
    // keeps that tag even when a plugin it uses asks for another — the consumer owns its own
    // environment, and a dependency cannot quietly swap a version out from under it.
    //
    // `queued` also terminates cycles (A needs B needs A): a name is enqueued at most once, so a
    // loop is simply a plugin already seen rather than an error to report — nothing about a cycle
    // makes an environment wrong, it only needs to stop.
    let mut queue: std::collections::VecDeque<(String, PackageSource, PathBuf, Option<String>)> =
        plugins.iter().map(|(n, s)| (n.clone(), s.clone(), base_dir.to_path_buf(), None)).collect();
    let mut queued: std::collections::BTreeSet<String> = plugins.keys().cloned().collect();

    while let Some((name, source, dir, via)) = queue.pop_front() {
        // Errors name the plugin that asked, not just the plugin that failed — a transitive
        // failure is otherwise unattributable from a consumer's manifest, which never mentions it.
        let blame = |e: PackageError| PackageError {
            host: e.host,
            msg: match &via {
                Some(parent) => format!("package {name:?} (required by {parent:?}): {}", e.msg),
                None => format!("package {name:?}: {}", e.msg),
            },
        };

        let detail = match &source {
            // A bare string is classified: a git URL or org/repo shorthand becomes a git source; a
            // path stays a path. (The table form is already explicit.)
            PackageSource::Path(s) => classify_string_source(s, sources).map_err(|e| blame(e.into()))?,
            PackageSource::Detailed(d) => d.clone(),
        };
        let one = resolve_one(&name, &detail, &dir, layout, prova_version, git_opts).map_err(blame)?;

        // Enqueue this plugin's own dependencies, each resolved against ITS manifest directory.
        let dep_base = one.manifest_dir.clone().unwrap_or_else(|| one.root.clone());
        for (dep_name, dep_source) in &one.deps {
            // A plugin declaring itself (`kitchen = { path = "." }`, the self-resolution every
            // plugin's own suite uses) is not a dependency to chase.
            if *dep_name == name || !queued.insert(dep_name.clone()) {
                continue;
            }
            queue.push_back((dep_name.clone(), dep_source.clone(), dep_base.clone(), Some(name.clone())));
        }

        // The entry's directory is the module root — where sibling `require`s resolve.
        if let Some(d) = one.entry.parent() {
            resolved.namespaces.insert(one.canonical.clone(), d.to_path_buf());
        }
        resolved.roots.insert(one.canonical.clone(), one.root);
        resolved.named.insert(name.clone(), one.entry);
        if !one.advertised.is_empty() {
            resolved.advertised.insert(name.clone(), one.advertised);
        }
        if let Some(lease) = one.lease {
            leases.push(lease);
        }
    }
    resolved.leases = Arc::new(leases);
    Ok(resolved)
}

/// A `[topologies]` entry resolved to what the engine and `up` need: the dotted factory path to
/// register, and the effective environment requirements (advertisement + registration, merged).
pub struct ResolvedTopology {
    pub factory: String,
    pub requires: Vec<String>,
}

/// Resolve a `[topologies]` entry. The direct `factory` form is used verbatim; the `topology` form
/// looks the name up in the plugin's advertised set (`[[plugin.topologies]]`) — its public contract —
/// and inherits that advertisement's `requires`. Exactly one of `factory`/`topology` must be present.
/// The registration's own `requires` are always added on top.
pub fn resolve_topology(
    alias: &str,
    decl: &TopologyDecl,
    plugins: &ResolvedPackages,
) -> Result<ResolvedTopology, String> {
    let (factory, mut requires) = match (&decl.factory, &decl.topology) {
        (Some(f), None) => (f.clone(), Vec::new()),
        (None, Some(t)) => advertised(&decl.package, t, plugins)?,
        (Some(_), Some(_)) => return Err(format!("topology {alias:?}: give either `factory` or `topology`, not both")),
        (None, None) => {
            return Err(format!(
                "topology {alias:?}: needs a `factory` (a dotted path) or a `topology` (an advertised name)"
            ))
        }
    };
    requires.extend(decl.requires.iter().cloned());
    Ok(ResolvedTopology { factory, requires })
}

/// The factory and advertised `requires` a `plugin` publishes under `topology`. For a declared plugin
/// the advertisements were captured at resolve time; for an ambient one (under the `plugin_root`),
/// read its manifest now.
fn advertised(plugin: &str, topology: &str, plugins: &ResolvedPackages) -> Result<(String, Vec<String>), String> {
    let advertised: Vec<AdvertisedTopology> = if let Some(adv) = plugins.advertised.get(plugin) {
        adv.clone()
    } else if let Some(root) = &plugins.search_root {
        read_package_manifest(&root.join(plugin))
            .map_err(|e| format!("package {plugin:?}: {e}"))?
            .map(|m| m.package.topologies)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    advertised.iter().find(|a| a.name == topology).map(|a| (a.factory.clone(), a.requires.clone())).ok_or_else(|| {
        let names: Vec<&str> = advertised.iter().map(|a| a.name.as_str()).collect();
        if names.is_empty() {
            format!("package {plugin:?} advertises no topologies (wanted {topology:?})")
        } else {
            format!("package {plugin:?} advertises no topology {topology:?} (has: {})", names.join(", "))
        }
    })
}

/// Does this `prova up` argument name a git source (a URL or `org/repo@ref` shorthand) rather than a
/// local topology name? Used to route `prova up <url>` / `prova up <topology> <url>` to the git path.
pub fn is_git_source(s: &str) -> bool {
    if is_git_url(s) {
        return true;
    }
    // `host:org/repo` where host is a known git host, or a bare `org/repo@ref`.
    if let Some((prefix, _)) = s.split_once(':') {
        if known_host(prefix).is_some() {
            return true;
        }
    }
    let (core, reference) = split_ref(s);
    is_org_repo(core) && reference.is_some()
}

/// A git repo fetched as a topology source: the internal require-name it was resolved under, the
/// resolved plugins (so `require(<name>)` works), and the topologies it advertises.
pub struct GitTopologySource {
    pub require_name: String,
    pub dependencies: ResolvedPackages,
    pub advertised: Vec<AdvertisedTopology>,
}

/// Fetch `url` (a git source) as a plugin and read the topologies it advertises. The plugin is
/// resolved under a require-name derived from the repo, so a topology registration can reference it as
/// `require(<name>).<factory>`. Reuses the same pinned, freshness-gated fetch a `[plugins]` git source
/// uses.
pub fn fetch_topology_source(
    url: &str,
    layout: &dyn SystemLayout,
    prova_version: &str,
    git_opts: &GitFetchOptions,
) -> Result<GitTopologySource, String> {
    let require_name = url_require_name(url);
    let mut one = BTreeMap::new();
    one.insert(require_name.clone(), PackageSource::Path(url.to_string()));
    // base_dir is irrelevant for a git source (only local `path` sources use it).
    let plugins = resolve_packages(&one, Path::new("."), layout, &BTreeMap::new(), prova_version, git_opts)?;
    let advertised = plugins.advertised.get(&require_name).cloned().unwrap_or_default();
    Ok(GitTopologySource { require_name, dependencies: plugins, advertised })
}

/// A valid Lua identifier derived from a git URL's repo name (`…/prova-parallels.git@main` →
/// `prova_parallels`), for use as the internal `require` name. Non-identifier characters become `_`;
/// a leading digit (or an empty result) is prefixed with `_`.
fn url_require_name(url: &str) -> String {
    let core = split_ref(url).0;
    let core = core.strip_suffix(".git").unwrap_or(core);
    let seg = core.rsplit(['/', ':']).next().unwrap_or(core);
    let mut out: String = seg.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if out.is_empty() {
        return "source".to_string();
    }
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

/// One resolved plugin: its entry file, canonical namespace name, root directory (where the
/// `prova.toml` and `library/` annotation stub live), and the topologies it advertises.
struct ResolvedOne {
    entry: PathBuf,
    canonical: String,
    root: PathBuf,
    advertised: Vec<AdvertisedTopology>,
    /// The git source's session lease (`None` for local sources) — kept alive for the run.
    lease: Option<Lease>,
    /// This plugin's own `[plugins]`, to be resolved transitively.
    deps: BTreeMap<String, PackageSource>,
    /// The directory its manifest was read from — the base a dependency's relative `path` resolves
    /// against. A transitive path is written relative to the plugin that declares it, never to the
    /// consumer that happens to be pulling it in.
    manifest_dir: Option<PathBuf>,
}

/// Classify a bare string plugin source into a `PackageDetail`:
/// - a git URL (`https://…`, `git@…`, `….git`) → a `git` source (with an optional trailing `@ref`);
/// - `host:org/repo[@ref]` where `host` is `github`/`gh`/`gitlab`/`gl` or a registered `[sources]`
///   alias → the expanded `git` source;
/// - a bare `org/repo@ref` (an `@ref` is required, so a plain relative path is never mistaken for a
///   remote) → `https://github.com/org/repo` at that ref;
/// - anything else → a local `path`.
///
/// The `@ref` becomes the `tag` field, which `git clone --branch` accepts for **either** a tag or a
/// branch; pin to a commit with the explicit table form (`{ git = "…", rev = "…" }`).
fn classify_string_source(s: &str, sources: &BTreeMap<String, String>) -> Result<PackageDetail, String> {
    if is_git_url(s) {
        let (url, reference) = split_ref(s);
        return Ok(git_detail(url.to_string(), reference));
    }
    if let Some((prefix, rest)) = s.split_once(':') {
        if let Some(base) = expand_prefix(prefix, sources) {
            let (path, reference) = split_ref(rest);
            return Ok(git_detail(join_url(&base, path), reference));
        }
    }
    if let (core, Some(reference)) = split_ref(s) {
        if is_org_repo(core) {
            return Ok(git_detail(format!("https://github.com/{core}"), Some(reference)));
        }
    }
    Ok(PackageDetail { path: Some(s.to_string()), ..Default::default() })
}

fn git_detail(url: String, reference: Option<String>) -> PackageDetail {
    PackageDetail { git: Some(url), tag: reference, ..Default::default() }
}

/// A recognizable git URL (not a shorthand or a path).
fn is_git_url(s: &str) -> bool {
    s.contains("://") || s.starts_with("git@") || s.ends_with(".git")
}

/// Split a trailing `@ref` off, but only when the `@` is after the last `/`, so `git@host:…` and
/// `user@host` URLs are left intact.
fn split_ref(s: &str) -> (&str, Option<String>) {
    if let Some(at) = s.rfind('@') {
        let after_last_slash = s.rfind('/').is_none_or(|slash| at > slash);
        if after_last_slash {
            return (&s[..at], Some(s[at + 1..].to_string()));
        }
    }
    (s, None)
}

/// Expand a shorthand prefix to a base URL: a registered `[sources]` alias (itself a `host:org`
/// shorthand or a base URL), or a built-in host (`github`/`gh`, `gitlab`/`gl`). `None` if unknown
/// (so `C:\path` and the like fall through to a local path).
fn expand_prefix(prefix: &str, sources: &BTreeMap<String, String>) -> Option<String> {
    if let Some(base) = sources.get(prefix) {
        return Some(expand_base(base));
    }
    known_host(prefix).map(str::to_string)
}

fn known_host(prefix: &str) -> Option<&'static str> {
    match prefix {
        "github" | "gh" => Some("https://github.com"),
        "gitlab" | "gl" => Some("https://gitlab.com"),
        _ => None,
    }
}

/// Expand a `[sources]` value — a full base URL or a `host:org` shorthand — into a base URL.
fn expand_base(base: &str) -> String {
    if base.contains("://") {
        return base.trim_end_matches('/').to_string();
    }
    if let Some((host, org)) = base.split_once(':') {
        if let Some(h) = known_host(host) {
            return format!("{h}/{org}");
        }
    }
    base.to_string()
}

fn join_url(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path)
}

/// Does `s` look like `org/repo` (one slash, repo-name characters, not a path)?
fn is_org_repo(s: &str) -> bool {
    if s.starts_with('.') || s.starts_with('/') || s.starts_with('~') || s.contains('\\') {
        return false;
    }
    let parts: Vec<&str> = s.split('/').collect();
    parts.len() == 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
}

fn resolve_one(
    name: &str,
    detail: &PackageDetail,
    base_dir: &Path,
    layout: &dyn SystemLayout,
    prova_version: &str,
    git_opts: &GitFetchOptions,
) -> Result<ResolvedOne, PackageError> {
    let by_version = detail.version.is_some() || detail.sha256.is_some();
    let (root, lease) = match (&detail.path, &detail.git) {
        _ if by_version => (by_version_tree(detail, name, base_dir, layout, git_opts)?, None),
        (Some(_), Some(_)) => return Err(String::from("set either `path` or `git`, not both").into()),
        (Some(path), None) => (resolve_relative(base_dir, path), None),
        (None, Some(git)) => {
            let (root, lease) = fetch_git(git, detail, layout, git_opts).map_err(PackageError::host)?;
            (root, Some(lease))
        }
        (None, None) => return Err(String::from("needs a `path` or a `git` source").into()),
    };

    // A directory source may carry a `prova.toml` with a `[plugin]` section. When the source is a direct file, its own
    // directory is the plugin root (so a single-file plugin can still declare a manifest beside it).
    let manifest_dir = if root.is_file() { root.parent().map(Path::to_path_buf) } else { Some(root.clone()) };
    let manifest = manifest_dir.as_deref().map(read_package_manifest).transpose()?.flatten();

    // Compatibility gate: a plugin's `requires.prova` range must admit the running version.
    if let Some(m) = &manifest {
        if let Some(req) = &m.requires.prova {
            check_compat(req, prova_version)?;
        }
    }

    // Entry precedence: consumer `entry=` override → manifest `entry` → filename conventions.
    let manifest_entry = manifest.as_ref().and_then(|m| m.package.entry.as_deref());
    let entry = module_file(&root, name, detail.entry.as_deref(), manifest_entry)?;

    // Canonical namespace: manifest `[plugin] name`, else the consumer's key.
    let canonical = manifest.as_ref().and_then(|m| m.package.name.clone()).unwrap_or_else(|| name.to_string());

    // Plugin root: where `prova.toml` and `library/` live (the dir for a directory source, a
    // file's parent for a single-file source).
    let plugin_root = manifest_dir.clone().unwrap_or_else(|| root.clone());

    // The topologies the plugin advertises (`[[plugin.topologies]]`) — its public topology contract —
    // and the dependencies it needs to honour them.
    let (advertised, deps) = manifest.map(|m| (m.package.topologies, m.dependencies)).unwrap_or_default();

    Ok(ResolvedOne { entry, canonical, root: plugin_root, advertised, lease, deps, manifest_dir })
}

/// The tree of a package named by `version` and `sha256`, which name it whole: never with a `path`, a `git` source
/// or its refs.
fn by_version_tree(
    detail: &PackageDetail,
    name: &str,
    base_dir: &Path,
    layout: &dyn SystemLayout,
    git_opts: &GitFetchOptions,
) -> Result<PathBuf, PackageError> {
    let others = [
        ("path", &detail.path),
        ("git", &detail.git),
        ("tag", &detail.tag),
        ("branch", &detail.branch),
        ("rev", &detail.rev),
    ];
    if let Some((key, _)) = others.iter().find(|(_, v)| v.is_some()) {
        return Err(format!("`version` and `sha256` name a package by themselves: drop `{key}`, or them").into());
    }
    match (&detail.version, &detail.sha256) {
        (Some(version), Some(sha256)) => crate::package_digest::tree(name, version, sha256, base_dir, layout, git_opts),
        (Some(_), None) => {
            Err(String::from("`version` needs `sha256`, the digest of its archive, which binds it").into())
        }
        _ => Err(String::from("`sha256` needs `version`, the version its archive is").into()),
    }
}

/// The plugin namespace for a standalone entry file (`prova plugin lint <file>`): its canonical name
/// (from a sibling `prova.toml [plugin] name`, else the file stem) mapped to its directory, so the file's
/// own `require("<canonical>.<sub>")` siblings resolve during lint. `None` if the file has no parent.
pub fn namespace_for_file(file: &Path) -> Option<(String, PathBuf)> {
    let dir = file.parent()?;
    let canonical = read_package_manifest(dir)
        .ok()
        .flatten()
        .and_then(|m| m.package.name)
        .or_else(|| file.file_stem().and_then(|s| s.to_str()).map(str::to_string))?;
    Some((canonical, dir.to_path_buf()))
}

/// Read a `dir/prova.toml`'s plugin view if present. `Ok(None)` when absent; `Err` on malformed TOML.
fn read_package_manifest(dir: &Path) -> Result<Option<PackageManifest>, String> {
    // A plugin's manifest IS a `prova.toml` — the same file a project uses. It reads the `[plugin]`
    // (and `[requires]`) sections and ignores the rest (`[run]`, `[plugins]`, …), so one manifest can
    // be a plugin, a suite, or both. There is no separate `prova-plugin.toml`.
    let path = dir.join("prova.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            toml::from_str::<PackageManifest>(&text).map(Some).map_err(|e| format!("invalid prova.toml [package]: {e}"))
        }
        Err(_) => Ok(None),
    }
}

/// Check the running prova version against a plugin's `requires.prova` semver range. On 0.x, the
/// minor is the breaking axis, which `semver`'s `VersionReq` handles (`^0.1` = `>=0.1.0, <0.2.0`).
///
/// The comparison is [`crate::manifest::prova_requirement_satisfied`], shared with the package
/// reader — a `prova.toml` is one file wearing whichever hats it declares, so the same
/// `requires.prova` must not mean one thing to a plugin consumer and another to the plugin's own
/// self-test suite. Only the wording is local to this caller.
fn check_compat(req: &str, prova_version: &str) -> Result<(), String> {
    let version = semver::Version::parse(prova_version)
        .map_err(|e| format!("cannot parse prova version {prova_version:?}: {e}"))?;
    if crate::manifest::prova_requirement_satisfied(req, &version)? {
        Ok(())
    } else {
        Err(format!(
            "requires prova {req} but this is {prova_version} \
             (upgrade prova, or pin an older package version)"
        ))
    }
}

/// Resolve `path` against `base_dir` unless it is already absolute.
fn resolve_relative(base_dir: &Path, path: &str) -> PathBuf {
    let p = PathBuf::from(path);
    if p.is_absolute() {
        p
    } else {
        base_dir.join(p)
    }
}

/// Pick the entry file inside a resolved directory (or accept a direct file). Precedence:
/// the consumer's `entry=` override → the manifest's `entry` → `init.lua` → `<name>.lua`. The
/// manifest/`init.lua` are the robust paths; `<name>.lua` is a last-ditch back-compat fallback that
/// couples the file to the consumer's alias (which is exactly why a published plugin declares
/// `entry` in `prova.toml [plugin]` instead).
fn module_file(root: &Path, name: &str, entry: Option<&str>, manifest_entry: Option<&str>) -> Result<PathBuf, String> {
    if root.is_file() {
        return Ok(root.to_path_buf());
    }
    if !root.exists() {
        return Err(format!("{} does not exist", root.display()));
    }
    // A declared entry (consumer override, then the plugin's own manifest) must exist if given.
    for (source, declared) in [("[dependencies] entry", entry), ("prova.toml [package] entry", manifest_entry)] {
        if let Some(rel) = declared {
            let candidate = root.join(rel);
            return if candidate.is_file() {
                Ok(candidate)
            } else {
                Err(format!("{source} {rel:?} not found at {}", candidate.display()))
            };
        }
    }
    // Zero-config conventions: idiomatic `init.lua` first, then the (frail) alias-named file.
    for candidate in [root.join("init.lua"), root.join(format!("{name}.lua"))] {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "no entry file in {} (add `[package] entry = \"…\"` to prova.toml, an `init.lua`, \
         or set `entry` on the dependency)",
        root.display()
    ))
}

/// Resolve a git plugin through the content-addressed cache, returning the immutable tree dir to
/// require from and the session lease (held for the run). Freshness is the shared crate's gate: a
/// bare `rev` pin is content-addressed and never re-probed; a `tag` or `branch` (or the default
/// branch) is TTL-gated and, once stale, confirmed against the remote hash before any pull — so a
/// floating major (`@v1`) follows its releases automatically. Pin a `rev` for reproducibility.
pub(crate) fn fetch_git(
    url: &str,
    detail: &PackageDetail,
    layout: &dyn SystemLayout,
    git_opts: &GitFetchOptions,
) -> Result<(PathBuf, Lease), String> {
    use archetect_git_cache::{FetchOptions, Freshness, RefPin};

    // Map the pin to (immutability, ref). Only a bare `rev` is content-addressed and immutable;
    // tags are symbolic refs like branches — the ecosystem's floating majors (`@v1` tracking the
    // latest v1.x.y) depend on them moving — so both take the cheap ls-remote hash gate once the
    // TTL lapses, pulling only when the remote oid actually differs.
    let (pin, gitref): (RefPin, Option<&str>) = match (&detail.tag, &detail.branch, &detail.rev) {
        (Some(t), _, _) => (RefPin::Mutable, Some(t.as_str())),
        (_, Some(b), _) => (RefPin::Mutable, Some(b.as_str())),
        (_, _, Some(r)) => (RefPin::Immutable, Some(r.as_str())),
        _ => (RefPin::Mutable, None),
    };
    // The crate owns the `sources/`+`trees/` layout under this root and returns the immutable tree.
    let cache_root = layout.package_cache_dir();
    let cache_root = Utf8PathBuf::from_path_buf(cache_root.clone())
        .map_err(|_| format!("plugin cache path is not UTF-8: {}", cache_root.display()))?;

    let opts = FetchOptions { force: git_opts.force, offline: git_opts.offline, interval: git_opts.interval, pin };
    let resolved = match archetect_git_cache::resolve(url, gitref, &cache_root, &opts) {
        Ok(resolved) => resolved,
        // Stale if the check errs (ergon:E/stale-if-error-package-cache): past the TTL, a freshness check the network
        // or a hermetic gate refuses (`transport 'ssh' not allowed`) says nothing against a pinned ref already cached,
        // so it is used, said once. Only a pin, a tag or a rev, falls back: a branch (or the default branch) is meant to
        // move, so its stale copy is older code a gate would judge by, and its failed check stays the error (D m/56808).
        // Uncached stays the error it was, and so does a forced update (`-U`), which asked for the remote by name.
        Err(online) if !opts.offline && !opts.force && (detail.tag.is_some() || detail.rev.is_some()) => {
            let cached = FetchOptions { offline: true, ..opts };
            match archetect_git_cache::resolve(url, gitref, &cache_root, &cached) {
                Ok(resolved) => {
                    prova_core::errln!(
                        "prova: warning: package {url}{}: its freshness check failed ({online}); using the cached copy",
                        gitref.map(|g| format!(" @ {g}")).unwrap_or_default()
                    );
                    resolved
                }
                Err(_) => return Err(format!("fetching {url}: {online}")),
            }
        }
        Err(e) => return Err(format!("fetching {url}: {e}")),
    };

    // Only speak up when the cache actually changed — a silent freshness confirmation stays silent.
    match resolved.freshness {
        Freshness::Cloned => prova_core::errln!("prova: fetching package {url}"),
        Freshness::Updated => prova_core::errln!("prova: updating package {url}"),
        Freshness::UpToDate { .. } => {}
    }
    Ok((resolved.tree_dir.into_std_path_buf(), resolved.lease))
}

/// Quietly reap plugin source trees unused past `retention`, at most ~once/day (a `.last-prune` stamp
/// in the plugin cache throttles it). Safe to call every run: the run's own trees are leased and so
/// skipped. Best-effort — failures are ignored (pruning is housekeeping, not correctness).
pub fn prune_package_cache(layout: &dyn SystemLayout, retention: Duration) {
    let cache_root = layout.package_cache_dir();
    if !cache_root.exists() {
        return;
    }
    let stamp = cache_root.join(".last-prune");
    // Throttle to daily: skip if the stamp was touched within the last day.
    if let Ok(modified) = std::fs::metadata(&stamp).and_then(|m| m.modified()) {
        if modified.elapsed().map(|e| e < Duration::from_secs(86_400)).unwrap_or(false) {
            return;
        }
    }
    if let Ok(cache_root) = Utf8PathBuf::from_path_buf(cache_root.clone()) {
        let _ = archetect_git_cache::prune(&cache_root, retention);
    }
    let _ = std::fs::write(&stamp, b"");
}

#[cfg(test)]
mod tests {
    use super::*;
    use prova_core::RootedSystemLayout;

    #[test]
    fn resolves_a_local_file_path() {
        let dir = std::env::temp_dir().join(format!("prova-plugin-local-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("greet.lua");
        std::fs::write(&file, "return {}").unwrap();

        let mut plugins = BTreeMap::new();
        plugins.insert("greet".to_string(), PackageSource::Path("greet.lua".into()));
        let layout = RootedSystemLayout::new(dir.join("home"));

        let resolved =
            resolve_packages(&plugins, &dir, &layout, &BTreeMap::new(), "0.1.1", &GitFetchOptions::default())
                .expect("resolve");
        assert_eq!(resolved.named["greet"], file);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A bare repository at `dir/remote.git` holding one commit tagged `v1`, as a package's origin. Its URL is
    /// `file://`, so the test reaches no network.
    fn tagged_remote(dir: &Path) -> String {
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("init.lua"), "return {}").unwrap();
        let git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", "one"]);
        git(&work, &["tag", "v1"]);
        git(dir, &["clone", "-q", "--bare", "work", "remote.git"]);
        format!("file://{}", dir.join("remote.git").display())
    }

    /// Every mirror's freshness stamp set back to 0, so the next resolve is past its TTL whatever the clock says
    /// (rule 3: the test lapses the TTL itself, never sleeps on it).
    fn lapse_ttl(cache: &Path) {
        for mirror in std::fs::read_dir(cache.join("sources")).unwrap() {
            let mirror = mirror.unwrap().path();
            if !mirror.is_dir() {
                continue; // the cache's own lock files sit beside the mirrors
            }
            let config = mirror.join("config");
            let text = std::fs::read_to_string(&config).unwrap();
            let lapsed: Vec<String> = text
                .lines()
                .map(|l| {
                    if l.trim_start().starts_with("checkedatms") {
                        "\tcheckedatms = 0".to_owned()
                    } else {
                        l.to_owned()
                    }
                })
                .collect();
            std::fs::write(&config, lapsed.join("\n") + "\n").unwrap();
        }
    }

    /// ergon:E/stale-if-error-package-cache (themis bounce 5d50afb00807): a cached tag whose freshness check is refused
    /// once its TTL lapsed (a hermetic gate refusing ssh, a remote gone) is used from the cache, never an error. A
    /// forced update and an uncached ref stay errors.
    #[test]
    fn a_cached_tag_whose_freshness_check_is_refused_is_used_from_the_cache() {
        let dir = std::env::temp_dir().join(format!("prova-stale-if-error-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let url = tagged_remote(&dir);
        let layout = RootedSystemLayout::new(dir.join("home"));
        let detail = PackageDetail { git: Some(url.clone()), tag: Some("v1".into()), ..Default::default() };
        let opts = GitFetchOptions::default();
        let (first, _lease) = fetch_git(&url, &detail, &layout, &opts).expect("the first fetch clones");

        // The remote goes away, and the TTL lapses: the next resolve must check, and its check fails.
        std::fs::remove_dir_all(dir.join("remote.git")).unwrap();
        lapse_ttl(&layout.package_cache_dir());
        let (again, _lease) = fetch_git(&url, &detail, &layout, &opts).expect("the cached tag is used");
        assert_eq!(again, first, "the same cached tree");

        // A forced update asked for the remote by name: its failure is said, never covered by the cache.
        let forced = GitFetchOptions { force: true, ..GitFetchOptions::default() };
        assert!(fetch_git(&url, &detail, &layout, &forced).is_err(), "-U against a gone remote is an error");
        // A ref never cached has nothing to fall back on.
        let other = PackageDetail { git: Some(url.clone()), tag: Some("v2".into()), ..Default::default() };
        assert!(fetch_git(&url, &other, &layout, &opts).is_err(), "an uncached ref is still an error");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// D m/56808: a branch is meant to move, so a cached branch whose freshness check fails is never judged by its stale
    /// copy: the failed check stays the error, as it was.
    #[test]
    fn a_cached_branch_whose_freshness_check_is_refused_stays_an_error() {
        let dir = std::env::temp_dir().join(format!("prova-stale-branch-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let url = tagged_remote(&dir);
        let layout = RootedSystemLayout::new(dir.join("home"));
        let detail = PackageDetail { git: Some(url.clone()), branch: Some("main".into()), ..Default::default() };
        let opts = GitFetchOptions::default();
        fetch_git(&url, &detail, &layout, &opts).expect("the first fetch clones");
        std::fs::remove_dir_all(dir.join("remote.git")).unwrap();
        lapse_ttl(&layout.package_cache_dir());
        assert!(fetch_git(&url, &detail, &layout, &opts).is_err(), "a branch's failed check is the error");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_local_plugin_is_an_error() {
        let dir = std::env::temp_dir().join(format!("prova-plugin-missing-test-{}", std::process::id()));
        let mut plugins = BTreeMap::new();
        plugins.insert("nope".to_string(), PackageSource::Path("nope.lua".into()));
        let layout = RootedSystemLayout::new(&dir);
        let err = resolve_packages(&plugins, &dir, &layout, &BTreeMap::new(), "0.1.1", &GitFetchOptions::default())
            .unwrap_err();
        assert!(err.msg.contains("nope"), "{err}");
        assert!(!err.host, "a missing local package is the change's, never the host's");
    }

    #[test]
    fn manifest_entry_resolves_under_a_different_alias() {
        // A repo whose entry file is `rabbitmq.lua`, declared in prova.toml [plugin] — pulled under a
        // DIFFERENT consumer alias `mq`. Filename-matching would look for `mq.lua` and fail; the
        // manifest entry makes it resolve regardless of the alias, and namespaces it by canonical name.
        let dir = std::env::temp_dir().join(format!("prova-plugin-entry-{}", std::process::id()));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("rabbitmq.lua"), "return { container = function() end }").unwrap();
        std::fs::write(repo.join("prova.toml"), "[plugin]\nname = \"rabbitmq\"\nentry = \"rabbitmq.lua\"\n").unwrap();

        let mut plugins = BTreeMap::new();
        plugins.insert("mq".to_string(), PackageSource::Path("repo".into()));
        let layout = RootedSystemLayout::new(dir.join("home"));

        let resolved =
            resolve_packages(&plugins, &dir, &layout, &BTreeMap::new(), "0.1.1", &GitFetchOptions::default())
                .expect("resolve");
        assert_eq!(resolved.named["mq"], repo.join("rabbitmq.lua"));
        // Namespaced by canonical name `rabbitmq` (from the manifest), not the alias `mq`.
        assert_eq!(resolved.namespaces["rabbitmq"], repo);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn incompatible_prova_version_is_rejected() {
        assert!(check_compat("^0.2", "0.1.1").is_err());
        assert!(check_compat(">=0.1, <0.2", "0.1.1").is_ok());
        assert!(check_compat("^0.1", "0.1.5").is_ok());
    }

    fn git(detail: &PackageDetail) -> (&str, Option<&str>) {
        (detail.git.as_deref().unwrap(), detail.tag.as_deref())
    }

    #[test]
    fn classifies_full_git_urls() {
        let none = BTreeMap::new();
        let d = classify_string_source("https://github.com/acme/prova-redis.git", &none).unwrap();
        assert_eq!(git(&d), ("https://github.com/acme/prova-redis.git", None));

        let d = classify_string_source("https://github.com/acme/prova-redis@v1.2", &none).unwrap();
        assert_eq!(git(&d), ("https://github.com/acme/prova-redis", Some("v1.2")));

        // A `git@host:...` scp URL keeps its early `@`.
        let d = classify_string_source("git@github.com:acme/prova-redis.git", &none).unwrap();
        assert_eq!(git(&d), ("git@github.com:acme/prova-redis.git", None));
    }

    #[test]
    fn expands_host_prefix_shorthand() {
        let none = BTreeMap::new();
        let d = classify_string_source("github:acme/prova-redis@v1", &none).unwrap();
        assert_eq!(git(&d), ("https://github.com/acme/prova-redis", Some("v1")));

        let d = classify_string_source("gl:acme/prova-redis", &none).unwrap();
        assert_eq!(git(&d), ("https://gitlab.com/acme/prova-redis", None));
    }

    #[test]
    fn expands_registered_alias() {
        let mut sources = BTreeMap::new();
        sources.insert("acme".to_string(), "github:acme".to_string());
        sources.insert("mirror".to_string(), "https://git.acme.io/plugins".to_string());

        let d = classify_string_source("acme:redis@v1", &sources).unwrap();
        assert_eq!(git(&d), ("https://github.com/acme/redis", Some("v1")));

        let d = classify_string_source("mirror:redis", &sources).unwrap();
        assert_eq!(git(&d), ("https://git.acme.io/plugins/redis", None));
    }

    #[test]
    fn bare_org_repo_needs_a_ref_else_is_a_path() {
        let none = BTreeMap::new();
        // With @ref → github shorthand.
        let d = classify_string_source("acme/prova-redis@v1", &none).unwrap();
        assert_eq!(git(&d), ("https://github.com/acme/prova-redis", Some("v1")));

        // Without @ref → a local path (never a surprise fetch).
        let d = classify_string_source("test-support/redis", &none).unwrap();
        assert_eq!(d.path.as_deref(), Some("test-support/redis"));
        assert!(d.git.is_none());
    }

    #[test]
    fn plain_paths_stay_paths() {
        let none = BTreeMap::new();
        for p in ["./plugins/greet.lua", "greet.lua", "../shared/x.lua", "/abs/x.lua"] {
            let d = classify_string_source(p, &none).unwrap();
            assert_eq!(d.path.as_deref(), Some(p), "{p} should be a path");
            assert!(d.git.is_none(), "{p} should not be git");
        }
    }
}
