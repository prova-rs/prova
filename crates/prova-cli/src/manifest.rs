//! The package manifest (`prova.toml`) — declare *what* to run and *how*, so `prova` with no
//! arguments runs the configured suite and CI is just `prova`. A general-purpose harness needs a
//! stable way to name suites and environments across local and CI; this is it.
//!
//! ```toml
//! [run]                         # the default profile
//! proofs = ["proofs"]          # dir-name patterns; omit to default to ["proofs"]
//! jobs   = 4                    # concurrency (throughput only)
//! format = "console"           # "console" | "json" | "tap"
//! color  = "auto"               # "auto" | "always" | "never" (console format only)
//! progress = "auto"             # "auto" | "always" | "never" — stderr activity during pauses
//! quiet  = false                # true → only failures, the recap, and the summary
//! github = "auto"               # "auto" | "on" | "off" — GHA annotations + step summary
//! junit  = "target/prova.xml"   # also write a JUnit XML report here (home-relative)
//!
//! [run.env]                     # environment for the run
//! LOG = "info"
//!
//! [profiles.ci]                 # `prova --profile ci` overlays this on [run]
//! jobs = 8
//! must_run = ["docker", "dotnet >= 9"]   # capabilities CI GUARANTEES: unmet → fail, never skip.
//!                               # (A test's `requires` says what it needs; a profile's `must_run`
//!                               #  says what this environment promises. Same expression grammar,
//!                               #  and the reason a suite whose every test skipped can't exit 0
//!                               #  here. A version constraint is the difference between "dotnet is
//!                               #  installed" and "dotnet can build this".)
//! [profiles.ci.env]
//! CI = "true"
//! [profiles.ci.dependencies]         # CI-only capabilities, still pinned in-repo (not an out-of-band input)
//! toxiproxy = { git = "https://github.com/acme/prova-toxiproxy", tag = "v1" }
//!
//! ```
//!
//! ```toml
//! [capabilities]                # the capability vocabulary (docs/design/capabilities.md)
//! docker  = { intrinsic = "docker" }                      # prova's own checker, said out loud
//! gpu     = { package = "env", capability = "gpu" }       # a Lua predicate, from a package
//! java    = { command = "java", version = ["-version"], stream = "stderr" }
//! "*"     = "error"             # what an undeclared name means: probe | warn | error
//! ```
//!
//! It resolves WITH the manifest, which is what lets `must_run` guarantee one: the precondition is
//! checked before any suite exists, so a suite-declared capability would not yet. (An optional
//! `prova.lua` companion hosting `runtime.capability(name, fn)` is the DEPRECATED predecessor —
//! docs/design/deprecations.md#retire-capability-companion. A name declared in both resolves from
//! the manifest.)
//!
//! ```toml
//! [suites.grpc]                 # an explicit suite: these files share one state (Scope.Suite)
//! paths = ["services/grpc"]     # (a directory's own `suite.lua` is the zero-config alternative)
//! setup = "services/grpc/suite.lua"
//! ```

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;

/// A parsed `prova.toml`. The `[run]` table is the default profile; `[profiles.<name>]` tables are
/// overlays selected with `--profile <name>`. `[suites.<name>]` tables declare explicit suites for
/// grouping that doesn't match the directory tree (a directory's `suite.lua` is the zero-config path).
#[derive(Debug, Deserialize, Default)]
pub struct Manifest {
    #[serde(default)]
    pub run: Profile,
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    #[serde(default)]
    pub suites: BTreeMap<String, SuiteDecl>,
    /// Declared dependencies (`[dependencies]`): `require(name)` resolves to this source (a local
    /// file/dir or a git repo). Every dependency is itself a package — the same `prova.toml` shape,
    /// wearing the library hat. Not profile-specific — the dependency set is a property of the
    /// package, applied to every run. `[plugins]` is the deprecated spelling (retires at 1.0).
    #[serde(default, alias = "plugins")]
    pub dependencies: BTreeMap<String, PackageSource>,
    /// `[globals]` — which modules are bound as unqualified ambient globals (`inject`). A property of
    /// the package, not a profile: the API surface a suite is written against does not vary by run
    /// profile. `None` (no section) falls back to the default set; a present section is authoritative.
    #[serde(default)]
    pub globals: Option<GlobalsSection>,
    /// Registered source aliases for dependency shorthands: `alias → base`, where `base` is a host
    /// shorthand (`github:acme`) or a base URL (`https://github.com/acme`). A dependency written
    /// `"acme:redis"` then expands via `acme` to `https://github.com/acme/redis`.
    #[serde(default)]
    pub sources: BTreeMap<String, String>,
    /// Named topologies (`[topologies]`) — each exposes a factory a package provides under its
    /// name, so `prova up <name>` (and any proof) can address it. Sugar for
    /// `prova.topology(<name>, require(<package>).<factory>)`. A property of the package, not a profile.
    #[serde(default)]
    pub topologies: BTreeMap<String, TopologyDecl>,
    /// `[capabilities]` — the capability vocabulary (docs/design/capabilities.md): name → factory,
    /// plus the `"*"` fall-through policy. A property of the package, not a profile: letting the
    /// *meaning* of a name vary by profile would rebuild the drift the old built-in refusal
    /// prevented, except invisibly. See `crate::capabilities` for the shape and its rules.
    #[serde(default)]
    pub capabilities: BTreeMap<String, crate::capabilities::CapabilityEntry>,
    /// How prova manages the package's LuaLS IDE integration (`.luarc.json` + synced annotations).
    /// Not profile-specific — a property of the package.
    #[serde(default)]
    pub luals: Luals,
    /// How often git plugin sources are checked for updates, and whether to force them. Not
    /// profile-specific — a property of the package. Mirrors archetect's `updates` config so the two
    /// tools read the same knobs.
    #[serde(default)]
    pub updates: UpdatesSection,
    /// Project-provided agent context docs: markdown/text files surfaced by `prova learn` as
    /// `ctx:<stem>` topics, so a team's own doctrine rides the same discovery rail as prova's.
    /// Paths are home-relative (`~/` expands). A property of the package, not a profile — and a
    /// declared-but-missing file is reported loudly by `learn`, never silently absent.
    #[serde(default)]
    pub context: Vec<String>,
    /// How prova nudges the AGENT working in this package (`prova learn project`). A property of the
    /// package, not a profile — the same guidance regardless of which run profile is selected.
    #[serde(default)]
    pub agent: AgentSection,
    /// `[specs]` — the prose layer: the docs that hold anchored obligations (both `claim` and
    /// `backlog` states). **Absent by default, and absence is the whole point**: a package that
    /// never opts in pays nothing, scans nothing, and is never told about a subsystem it does not
    /// use. Declaring `docs` is the opt-in. (Renamed from `[claims]` — the section declares the
    /// prose that holds claims AND backlog items, so it was under-named. The alias keeps the old
    /// spelling WORKING, because ignoring a whole declared section is the manifest's version of a
    /// dropped option: every `covers` then reports DANGLING with the prose sitting right there —
    /// docs/design/agent-ergonomics.md#checklist-archetype-stale-claims-table.)
    #[serde(default, alias = "claims")]
    pub specs: Option<SpecsSection>,
    /// `[placement]` — the broker prova dials at run start (docs/design/placement.md §Transport).
    /// A property of the package, not a profile: where capability and contention questions are
    /// answered does not vary by run profile. `PROVA_PLACEMENT_BROKER` overrides it per
    /// invocation, and configured-but-unreachable is a loud error, never a silent local fallback.
    #[serde(default)]
    pub placement: Option<PlacementSection>,
    /// `[resume]` — what `--resume`'s tree fingerprint covers beyond this package's own
    /// repository (docs/plans/resume.md#extra-roots). A package property: which bytes a verdict
    /// depends on cannot vary by lane.
    #[serde(default)]
    pub resume: ResumeSection,
    /// `[stress]` — how `prova stress` builds and lists the nextest cases it copies
    /// (docs/design/flakes.md#stress-mode). A package property: the binaries a stress run copies must
    /// be the ones the gate builds.
    #[serde(default)]
    pub stress: StressSection,
    /// `[modules]` — the build tool's units a module adapter reads (docs/plans/module-proofs.md).
    /// A package property: which build tool owns which directory cannot vary by lane.
    #[serde(default)]
    pub modules: ModulesSection,
    /// `[isolation]` (docs/design/manifest.md#isolation, [`prova_core::isolation::Isolation`]).
    #[serde(default)]
    pub isolation: Option<prova_core::isolation::Isolation>,
    /// `[state]` — where this package's shared state also goes (docs/plans/INIT-DISTRIBUTED.md step 3).
    /// A package property. Absent, Prova keeps its state in its files exactly as it always has.
    // State writes read the section on their own ([`StateSection::of_manifest_text`]); the field makes
    // `[state]` part of the strict schema, so a typo'd key is a parse error.
    #[serde(default)]
    #[allow(dead_code)]
    pub state: StateSection,
    /// `[cliffs]` — when a proof skipped in every run is said by name ([`prova_core::cliffs`]). A
    /// package property: how long a skip may read like a pass cannot vary by lane.
    #[serde(default)]
    pub cliffs: CliffsSection,
}

/// `[state]` — `service` is the address of a `prova.state.v1` service (`http://host:port`). With
/// it set, the flake ledger and run records are written to this package's files first, as always,
/// and then sent to the service; a service that does not answer is said once by name and the files
/// serve (the run never fails on it). Prova needs no service to work (rule 12), so there is no
/// discovery here: an address is the whole configuration.
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StateSection {
    #[serde(default)]
    pub service: Option<String>,
}

impl StateSection {
    /// The `[state]` section of a manifest's text, read on its own (every other key ignored), so a
    /// state write never re-parses, or re-warns about, the rest of the manifest. Absent or unreadable
    /// is no section: the files serve.
    pub fn of_manifest_text(text: &str) -> StateSection {
        #[derive(Deserialize)]
        struct Only {
            #[serde(default)]
            state: Option<toml::Value>,
        }
        toml::from_str::<Only>(text)
            .ok()
            .and_then(|o| o.state)
            .and_then(|v| v.try_into::<StateSection>().ok())
            .unwrap_or_default()
    }
}

/// `[cliffs]` — `skipped_after` is the window (`"1d"` by default, the `[updates]` duration syntax):
/// a proof skipped in every run for longer than it is said at the end of a run and in `prova owed`.
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CliffsSection {
    pub skipped_after: Option<String>,
}

impl CliffsSection {
    /// The window, defaulting to [`prova_core::cliffs::DEFAULT_WINDOW_MS`].
    pub fn skipped_after(&self) -> Result<Duration, String> {
        match &self.skipped_after {
            None => Ok(Duration::from_millis(prova_core::cliffs::DEFAULT_WINDOW_MS)),
            Some(s) => parse_duration_of("cliffs.skipped_after", s),
        }
    }
}

/// `[modules]` — `from` names the adapters (a bundled `prova.<name>` or a `[dependencies]` package;
/// several may share a repository, e.g. cargo + swiftpm), and `reads` names, per module, the paths
/// only its TESTS read at run time (never propagated to dependents; the adapter's census checks it).
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ModulesSection {
    #[serde(default)]
    pub from: Vec<String>,
    #[serde(default)]
    pub reads: BTreeMap<String, Vec<String>>,
}

/// `[stress]` — `nextest` is the argument list `prova stress` hands `cargo nextest list` when the
/// command line gives none after `--`: the gate's own build flags (`["--workspace", "--features",
/// "cos-daemon/test-daemon", "--profile", "prova"]`), so a stress binary is the gate's binary.
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StressSection {
    #[serde(default)]
    pub nextest: Vec<String>,
}

/// `[resume]` — `roots` are directories OUTSIDE this package's repository that its runs read: a
/// sibling checkout a build links by path, for one (Substrate's `[patch]` path dependencies).
/// Home-relative. The fingerprint digests each root's own tracked tree too, so editing one refuses
/// `--resume` instead of carrying passes across bytes that changed — which is what an edit to
/// `../fleet` would otherwise do, silently (2026-09-22). A root that cannot be fingerprinted refuses
/// the resume as well.
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ResumeSection {
    #[serde(default)]
    pub roots: Vec<String>,
}

/// `[runner]` — the binary UNDER TEST
/// (docs/design/manifest.md#runner-is-the-subject-not-the-conductor). Nothing re-execs: the
/// binary you invoke conducts, and a RUN provisions this subject just in time, injecting it as
/// `prova.bin` so nested proofs judge the tree's build. A property of the package, never a
/// profile — which binary the suite tests cannot vary by lane.
///
/// Deliberately NOT a field on `Manifest`, and read WITHOUT serde: the section is parsed
/// leniently (by key, unknown keys ignored) because its job is bridging version skew — a field
/// this binary predates must never disarm subject resolution by failing the strict schema.
#[derive(Debug, Clone)]
pub struct RunnerSection {
    /// Provision the subject (e.g. `"cargo build -p prova-cli"`). Runs at the home, stdio
    /// inherited — a failed build is a loud failed provision (exit 2), never a verdict.
    /// Optional: omit when `bin` is prebuilt by something else.
    pub build: Option<String>,
    /// The subject binary, home-relative — what `prova.bin` names during a run.
    pub bin: String,
    /// The build's input roots, home-relative (dirs or files). When declared, a run skips the
    /// build while no file under them is newer than the last provision (the stamp or the bin's
    /// own mtime, whichever is later) — a ~15ms sweep instead of a multi-second no-op
    /// `cargo build`. Undeclared means every run builds: correctness needs no configuration,
    /// speed is the opt-in.
    pub sources: Vec<String>,
    /// Package lock tokens the provision holds (exclusive, blocking) while the build runs —
    /// the same tokens the suite's `locks = { … }` names, so a provision can never race a
    /// proof holding `writes("cargo")` in another instance. Declare the build tool's token:
    /// `locks = ["cargo"]`.
    pub locks: Vec<String>,
}

/// `[placement]` — where capability and contention questions are answered (docs/design/placement.md).
#[derive(Debug, Deserialize, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct PlacementSection {
    /// The broker address — a `unix://<path>` socket on THIS machine. Prova never dials a remote
    /// broker; which machines exist is the broker's business, behind this socket.
    pub broker: Option<String>,
}

/// `[specs]` — the prose layer of the obligation ledger: the sources an author writes obligations in.
#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpecsSection {
    /// The spec sources — where prose obligations live, declared explicitly (`[[specs.source]]`).
    /// prova takes a strong stance on explicitness: no source, no scan, no feature you did not ask
    /// for. Conventions belong in an init archetype, not an implicit default. Today the one source
    /// type is `directory`; docs/plans/spec-sources.md holds the room left for `jira`/`github`.
    #[serde(default)]
    pub source: Vec<SpecSource>,
    /// DEPRECATED: the old flat list of directories/files. Use `[[specs.source]] type = "directory"`.
    /// A second spelling of a directory source, which "one way, one terminology" cuts — kept working
    /// with a warning so existing projects migrate rather than break.
    #[serde(default)]
    pub docs: Vec<String>,
}

/// One spec source. A `type`-tagged entry, open to `jira`/`github`/… later; today only a local
/// `directory`. See docs/plans/spec-sources.md.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SpecSource {
    /// A local path — a directory scanned for anchors, or a single markdown file. Read/write, which
    /// is what lets `prova backlog promote` rewrite an anchor in place.
    Directory { path: String },
}

impl SpecsSection {
    /// The package-relative paths to scan: explicit sources first, then the deprecated `docs` list.
    pub fn scan_roots(&self) -> Vec<String> {
        let mut roots: Vec<String> = self
            .source
            .iter()
            .map(|s| match s {
                SpecSource::Directory { path } => path.clone(),
            })
            .collect();
        roots.extend(self.docs.iter().cloned());
        roots
    }

    /// Whether the deprecated `docs` list is in use — the caller announces the deprecation once.
    pub fn uses_deprecated_docs(&self) -> bool {
        !self.docs.is_empty()
    }
}

/// `[agent]` — knobs on the guidance `prova learn` gives an agent. The seed of a configurable skill:
/// what an agent is nudged toward is a property of the project, on by default, opt-out per-package.
#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
pub struct AgentSection {
    /// Whether `prova learn project` nudges spec-first PDD (author behaviour as `spec`-flagged
    /// proofs, burn them down). Default **on** — set `spec_first = false` to silence it for a package
    /// that isn't run that way. Not overbearing: it is a one-line inclination in `learn`, never a gate.
    pub spec_first: Option<bool>,
}

impl AgentSection {
    /// Whether to surface the spec-first nudge — default on.
    pub fn spec_first(&self) -> bool {
        self.spec_first.unwrap_or(true)
    }
}

/// Git-source update policy (`[updates]`). Governs the shared cache's freshness gate for `[plugins]`
/// git sources: within `interval` the cache is used with no network; past it, a cheap `ls-remote`
/// decides whether to actually pull. `force` (also `-U`/`--update`) skips the gate entirely.
#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
pub struct UpdatesSection {
    /// A human duration — `"1d"`, `"12h"`, `"30m"`, `"3600s"`, or a bare integer (seconds). Defaults
    /// to 1 day when absent (a re-check is cheap and silent when the remote hasn't moved).
    pub interval: Option<String>,
    /// Force updates, ignoring the freshness gates. The CLI `-U`/`--update` flag also sets this.
    pub force: Option<bool>,
    /// How long an unused materialized source tree survives before the quiet prune reaps it — same
    /// duration syntax. Defaults to 90 days.
    pub retention: Option<String>,
}

impl UpdatesSection {
    /// The default freshness interval when `[updates] interval` is absent: 1 day (matches archetect).
    pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(86_400);
    /// The default retention when `[updates] retention` is absent: 90 days (matches archetect).
    pub const DEFAULT_RETENTION: Duration = Duration::from_secs(7_776_000);

    /// Resolve `interval` to a `Duration`, defaulting to [`Self::DEFAULT_INTERVAL`]. An unparseable
    /// value is an error the caller surfaces.
    pub fn interval_duration(&self) -> Result<Duration, String> {
        match &self.interval {
            None => Ok(Self::DEFAULT_INTERVAL),
            Some(s) => parse_duration(s),
        }
    }

    /// Resolve `retention` to a `Duration`, defaulting to [`Self::DEFAULT_RETENTION`].
    pub fn retention_duration(&self) -> Result<Duration, String> {
        match &self.retention {
            None => Ok(Self::DEFAULT_RETENTION),
            Some(s) => parse_duration(s),
        }
    }

    /// Whether `[updates] force` is set (default false).
    pub fn force(&self) -> bool {
        self.force.unwrap_or(false)
    }
}

/// Parse a human duration: a bare integer is seconds; a trailing `d`/`h`/`m`/`s` scales it. Keeps
/// the manifest friendly (`"7d"`) without pulling in a date-parsing dependency.
fn parse_duration(s: &str) -> Result<Duration, String> {
    parse_duration_of("updates.interval", s)
}

/// [`parse_duration`], its errors naming `key`.
fn parse_duration_of(key: &str, s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let (num, scale) = match s.strip_suffix(|c: char| c.is_ascii_alphabetic()) {
        Some(prefix) => (prefix, s.as_bytes()[s.len() - 1].to_ascii_lowercase()),
        None => (s, b's'),
    };
    let value: u64 =
        num.trim().parse().map_err(|_| format!("invalid {key} {s:?} (expected e.g. \"7d\", \"12h\", \"3600s\")"))?;
    let secs = match scale {
        b's' => value,
        b'm' => value * 60,
        b'h' => value * 3600,
        b'd' => value * 86_400,
        other => return Err(format!("invalid {key} unit {:?} in {s:?} (use d/h/m/s)", other as char)),
    };
    Ok(Duration::from_secs(secs))
}

/// LuaLS / `.luarc.json` management policy. The annotation set under `<home>/annotations/` is always
/// refreshed (it's prova-owned and gitignored); this only governs whether prova writes the *pointer*
/// (`.luarc.json` at the package root).
#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
pub struct Luals {
    /// `"auto"` (default) | `"always"` | `"never"`. See [`Manage`].
    pub manage: Option<String>,
}

/// Resolved `.luarc.json` management policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manage {
    /// The default: create `.luarc.json` if absent, else reconcile prova's entries into it
    /// **quietly and non-destructively** (user keys and entries are never touched; identical
    /// content is never rewritten, so the steady state is silent). A file prova cannot parse as
    /// plain JSON (JSONC/comments) is left alone with a hint — the run itself is fine.
    Auto,
    /// Same reconcile, but an unmergeable file is an error — the explicit "wire my editor" ask
    /// (`prova ide setup`) must not silently do nothing.
    Always,
    /// Never touch `.luarc.json` (annotations still sync; the user wires the pointer themselves).
    /// The right policy when a repo deliberately commits a hand-maintained `.luarc.json` —
    /// prova's entries are machine-local absolute paths, which would keep the tracked file dirty.
    Never,
}

impl Manage {
    /// Parse a `manage` value (`[luals] manage` or `--manage`), defaulting to `Auto` when absent. An
    /// unrecognized value is an error the caller surfaces.
    pub fn parse(value: Option<&str>) -> Result<Manage, String> {
        match value {
            None | Some("auto") => Ok(Manage::Auto),
            Some("always") => Ok(Manage::Always),
            Some("never") => Ok(Manage::Never),
            Some(other) => Err(format!("invalid manage = {other:?} (expected \"auto\", \"always\", or \"never\")")),
        }
    }
}

impl Luals {
    /// Resolve the policy, defaulting to `Auto`. An unrecognized value is an error the caller surfaces.
    pub fn manage(&self) -> Result<Manage, String> {
        Manage::parse(self.manage.as_deref())
    }
}

/// The `heed` manifest surface: `true`/`false` (heed all / none) OR a list of selectors (heed a
/// SUBSET, matched against reminder name/tags — parity with test selection). Aliased to the older
/// `heed_reminders` bool so existing manifests keep working.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(untagged)]
pub enum HeedSpec {
    All(bool),
    Selectors(Vec<String>),
}

impl Default for HeedSpec {
    fn default() -> Self {
        HeedSpec::All(false)
    }
}

impl HeedSpec {
    pub fn resolve(&self) -> Heed {
        match self {
            HeedSpec::All(false) => Heed::None,
            HeedSpec::All(true) => Heed::All,
            HeedSpec::Selectors(v) if v.is_empty() => Heed::None,
            HeedSpec::Selectors(v) => Heed::Matching(v.clone()),
        }
    }
}

/// Resolved heed policy — which DUE reminders fail the run. `None` (default): DUE is non-fatal.
/// `All`: every DUE reminder gates. `Matching`: only DUE reminders whose name/tag matches a selector
/// gate (so a profile heeds exactly the reminders that lane's phase is about).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Heed {
    #[default]
    None,
    All,
    Matching(Vec<String>),
}

impl Heed {
    /// Union — can only TIGHTEN (like `must_run`): `All` absorbs, selectors merge, `None` is the
    /// identity. A profile can promise MORE heeding than the package baseline, never less.
    pub fn merge(self, other: Heed) -> Heed {
        match (self, other) {
            (Heed::All, _) | (_, Heed::All) => Heed::All,
            (Heed::None, x) | (x, Heed::None) => x,
            (Heed::Matching(mut a), Heed::Matching(b)) => {
                for s in b {
                    if !a.contains(&s) {
                        a.push(s);
                    }
                }
                Heed::Matching(a)
            }
        }
    }

    /// Does this policy make `entry` (a DUE reminder) fatal?
    ///
    /// `Matching` speaks the one selector grammar
    /// (docs/design/reminders.md#heed-selector-is-the-one-grammar): each selector is a `-k`-style
    /// substring over the reminder's name and declaring file AND a tag include (the axes compose
    /// as OR, exactly as the lane report narrows), and a `!`-prefixed selector excludes on both
    /// axes — so `--heed=deps`, `--heed=quality`, and `--heed=!flaky` all mean what the same
    /// spelling means everywhere else.
    pub fn heeds(&self, entry: &prova_core::ledger::ReminderEntry) -> bool {
        match self {
            Heed::None => false,
            Heed::All => true,
            Heed::Matching(sels) => {
                let mut selection = prova_core::Selection::default();
                for s in sels {
                    match s.strip_prefix('!') {
                        Some(rest) => {
                            selection.keyword_excludes.push(rest.to_string());
                            selection.tag_excludes.push(rest.to_string());
                        }
                        None => {
                            selection.keywords.push(s.clone());
                            selection.tags.push(s.clone());
                        }
                    }
                }
                selection.selects_reminder(&entry.name, entry.file.as_deref(), &entry.tags)
            }
        }
    }
}

/// Where a dependency package's Lua comes from. The string shorthand is a local path; the table
/// form adds git and an in-repo `entry` path.
///
/// ```toml
/// [dependencies]
/// greet    = "./packages/greet.lua"                                  # local path shorthand
/// fixtures = { path = "./test-support" }                             # local dir (fixtures.lua / init.lua)
/// rabbitmq = { git = "https://github.com/acme/prova-rabbitmq", tag = "v1.0.0" }
/// nats     = { git = "https://github.com/acme/prova-nats", rev = "abc123", entry = "src/nats.lua" }
/// ```
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(untagged)]
pub enum PackageSource {
    /// A local path to a `.lua` file or a directory (resolved to `<name>.lua` then `init.lua`).
    Path(String),
    /// The detailed form: a local `path` or a `git` repo, with an optional in-repo `entry` path and
    /// a pin (`tag` / `branch` / `rev`).
    Detailed(PackageDetail),
}

/// The table form of a package source. Exactly one of `path` / `git` is expected.
#[derive(Debug, Deserialize, Clone, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct PackageDetail {
    /// A local path to a `.lua` file or a directory.
    pub path: Option<String>,
    /// A git repository URL.
    pub git: Option<String>,
    /// Pin to a tag (shallow-cloned).
    pub tag: Option<String>,
    /// Pin to a branch (shallow-cloned).
    pub branch: Option<String>,
    /// Pin to a specific commit (cloned, then checked out).
    pub rev: Option<String>,
    /// Path within the repo/dir to the entry file; overrides the package's own `[package] entry`,
    /// then `init.lua`, then `<name>.lua`. (Was `module`, renamed 2026-11-04 so "module" names a
    /// build tool's unit: docs/plans/module-proofs.md#decisions-user-2026-11-04.)
    pub entry: Option<String>,
}

/// A named topology (`[topologies] <name> = { package = "...", … }`). It names one of a package's
/// topologies in one of two ways — exactly one must be given:
///
/// - `topology = "linux-vm"` — by the package's advertised NAME (`[[package.topologies]]`). The
///   public, encapsulated form: the package author owns the factory path; you pick from what's
///   advertised.
/// - `factory = "topologies.linux_vm"` — by a direct dotted path into the package's namespace.
///   Handy for your own packages, where there's no contract to mediate.
///
/// Either way the entry desugars to `prova.topology("<name>", require("<package>").<factory>)`.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TopologyDecl {
    /// The package that provides it — a name declared in `[dependencies]` or an ambient package
    /// under the `packages` directory. `plugin` is the deprecated spelling (retires at 1.0).
    #[serde(alias = "plugin")]
    pub package: String,
    /// The package's advertised topology name (`[[package.topologies]]`). Mutually exclusive with
    /// `factory`.
    pub topology: Option<String>,
    /// A direct dotted path to the factory inside the package's namespace. Mutually exclusive with
    /// `topology`.
    pub factory: Option<String>,
    /// Environment this topology needs (capability expressions, e.g. `["docker"]`), added to whatever
    /// the package's advertisement declares. An unmet requirement blocks `prova up` before provisioning.
    #[serde(default)]
    pub requires: Vec<String>,
    /// Options handed to the factory as its second argument: the entry desugars to
    /// `require("<package>").<factory>(ctx, <options>)`. This is how a manifest-registered topology
    /// passes what the factory needs but the caller can't otherwise supply — e.g. the base VM template
    /// `options = { image = "ubuntu-24.04" }` for the `parallels` `vm` topology. Absent → the factory is
    /// registered bare (`(ctx)`), unchanged.
    #[serde(default)]
    pub options: toml::Table,
    /// How long this topology needs to come up, as a duration
    /// (docs/design/agent-ergonomics.md#start-timeout-is-unconfigurable). The DEFINITION knows its
    /// own cost — a kind cluster with eight rollouts is honestly minutes — and without a way to say
    /// so, `prova start` could only ever inhabit topologies faster than its fixed default. Absent
    /// → 300s; `prova start --timeout` overrides either.
    pub startup: Option<String>,
    /// How widely one instance is shared inside a RUN
    /// (docs/design/topologies.md#run-wide-topology-is-provisioned-once): `"file"` — the default,
    /// and every entry already in the wild — leaves the declaring file's fixture semantics
    /// untouched, so a package whose proofs span N files builds this environment N times.
    /// `"run"` provisions it ONCE per run and shares that instance with every declaring file.
    ///
    /// A package-level decision, deliberately: run-wide means the environment accumulates state
    /// across files and the value each file sees is the JSON projection (clients attach by `url`),
    /// which is a trade only the package's own author can make.
    pub scope: Option<String>,
}

/// How widely a registered topology is shared within one run — the parsed `scope` key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopologyScope {
    /// One instance per declaring file (the fixture's own `Scope.File`) — the default.
    File,
    /// One instance for the whole run, held by the run and shared with every declaring file.
    Run,
}

impl TopologyDecl {
    /// The declared sharing scope, or the file-local default. An unrecognized value is REFUSED
    /// rather than dropped (docs/design/agent-ergonomics.md#unhonorable-option-is-refused): silently
    /// reading `scope = "session"` as file-local would hand back N× provisioning under a key that
    /// says otherwise.
    pub fn sharing(&self, alias: &str) -> Result<TopologyScope, String> {
        match self.scope.as_deref() {
            None | Some("file") => Ok(TopologyScope::File),
            Some("run") => Ok(TopologyScope::Run),
            Some(other) => Err(format!(
                "topology {alias:?}: scope = {other:?} is not a sharing scope — say \"run\" (one \
                 instance for the whole run) or \"file\" (one per declaring file, the default)"
            )),
        }
    }
}

/// An explicitly-declared suite: its `paths` are discovered into one suite (sharing an optional
/// `setup` `suite.lua`). Requires/env belong in the setup file (`suite.config`) / `[run.env]`.
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SuiteDecl {
    #[serde(default)]
    pub paths: Vec<String>,
    pub setup: Option<String>,
}

/// One run profile. Every field is optional so a profile can override just what it needs.
///
/// `deny_unknown_fields`: this is a closed struct, not an open map. Ignoring a key here buys no
/// forward compatibility worth having — new keys arrive with a new binary, and `[requires] prova`
/// is how a manifest says it needs one — while costing a silently-dropped setting. That is the
/// trade prova refuses everywhere else (`must_run`, empty-selection-is-exit-2).
#[derive(Debug, Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Directory-NAME patterns marking proof locations. Prova runs the `*.prova.lua` (and the
    /// accepted `*_test.lua` / `*.test.lua`) in every directory
    /// matching one of these anywhere below the package root — a pattern is a basename (glob
    /// metacharacters allowed), NOT a path, so `["proofs"]` finds every `proofs/` dir at any depth, not
    /// just `<root>/proofs`. Omitted → the default `["proofs"]` (see [`Resolved::DEFAULT_PROOFS`]).
    #[serde(default)]
    pub proofs: Vec<String>,
    /// The directory holding this package's own local packages, relative to the package **root**
    /// (like `proofs`). No default: the one place prova scans is the one this file names.
    ///
    /// Deliberately singular. An ambient directory exists for a single job — "my package's own
    /// packages, don't make me name each one" — and that is inherently one place. A package from
    /// anywhere else gets a name and a pinned source in `[dependencies]` (a path or a git ref),
    /// which is both more explicit and more reproducible than a second directory scanned by
    /// convention. A list would only add a precedence question ("two directories both hold `foo` —
    /// which wins?") without adding capability. `plugin_root` is the deprecated spelling (retires
    /// at 1.0).
    #[serde(alias = "plugin_root")]
    pub packages: Option<String>,
    /// The companion file loaded once, pre-suite, for `runtime.*` config (capabilities). Relative to
    /// the home. Defaults to `prova.lua` beside the manifest; point it elsewhere (e.g.
    /// `proofs/shared/config.lua`) to keep the home clean.
    pub config: Option<String>,
    pub jobs: Option<usize>,
    /// The lane's time budget (docs/design/manifest.md#lane-time-budgets), e.g. `"30s"`: the run
    /// goes red when the suite's wall time exceeds it, even all-green — a conduct-carrying proof
    /// landing in the wrong lane is caught at placement time, not discovered at usage time. A
    /// budget prices ONE lane's composition, so it never inherits: `[run] budget` binds only the
    /// bare run, a profile's only that profile (the heavy lanes are exactly the ones a bare-run
    /// budget must not leak onto).
    pub budget: Option<String>,
    pub format: Option<String>,
    /// Console color mode: `"auto"` (default) | `"always"` | `"never"`. CLI `--color` wins.
    pub color: Option<String>,
    /// Activity reporting during blocking pauses (image pulls, readiness polls): `"auto"`
    /// (default) | `"always"` | `"never"`. stderr only — it can never affect `--format json`
    /// or `tap`, which is why it is safe to leave on. CLI `--progress` and `PROVA_PROGRESS` win.
    pub progress: Option<String>,
    /// Only print failures, the recap, and the summary. CLI `--quiet` wins (it can only enable).
    pub quiet: Option<bool>,
    /// GitHub Actions sink: `"auto"` (default; on when `GITHUB_ACTIONS=true` and this is the job's
    /// own run, not one nested inside another) | `"on"` (any depth) | `"off"`. CLI `--gha` and
    /// `PROVA_GHA` win.
    pub github: Option<String>,
    /// Also write a JUnit XML report to this home-relative path — the manifest form of `--junit`,
    /// so a CI profile needs no extra flag. CLI `--junit` wins.
    pub junit: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Profile-scoped dependencies (`[profiles.<name>.dependencies]`), overlaid on the
    /// package-wide `[dependencies]` set. The principled home for CI-only capabilities: declared in
    /// `prova.toml` so a `--profile ci` run and local dev resolve the same pinned source, instead
    /// of injecting dependencies through an out-of-band CI input. On a name conflict the profile's
    /// entry wins. `plugins` is the deprecated spelling (retires at 1.0).
    #[serde(default, alias = "plugins")]
    pub dependencies: BTreeMap<String, PackageSource>,
    /// Capabilities this context **guarantees** — checked as a precondition, before anything runs.
    ///
    /// The other half of `requires`, and the reason they are two things: a test's `requires` is a
    /// portable *fact about the test* ("I need docker"), true on a laptop and in CI alike. A
    /// profile's `must_run` is *policy about the environment* ("here, docker is promised"), and it
    /// changes when you move without the test changing at all. That is the same seam the port modes
    /// use — the definition is decoupled from the verb.
    ///
    /// A guaranteed capability that is absent is a **broken environment, not a skipped test**, so it
    /// fails the run. Without this, a suite whose every test skips exits 0, and "we answered
    /// everything" is indistinguishable from "we could not ask anything" (docs/design/test-topology.md).
    ///
    /// Generic over the whole capability vocabulary — the same names and probes `requires` uses, so
    /// `must_run = ["kind"]` needs no new detector.
    #[serde(default)]
    pub must_run: Vec<String>,
    /// Heed the attention account: a DUE reminder fails this context's runs. The `must_run` of
    /// reminders — DUE is non-fatal by default (the world moving is not a defect in the change
    /// under test), and a lane whose *job* is keeping the project current opts in here. Like
    /// every guarantee it can only tighten: `[run] heed` or the profile's, unioned. `heed = true`
    /// heeds all; `heed = ["line-counts", "clippy"]` heeds a subset by reminder name/tag (parity
    /// with test selection), so a lane heeds exactly its phase's reminders. (CLI `--heed` /
    /// `--heed=<selector>` promotes a single invocation the same way.) Aliased to `heed_reminders`.
    #[serde(default, alias = "heed_reminders")]
    pub heed: HeedSpec,
    /// One line shown by `prova run --list` — what this lane is for. Optional; a lane with no
    /// description lists as its settings summary.
    #[serde(default)]
    pub description: Option<String>,
    /// The lane's baked selection: tags a leaf must carry to be in this lane (`!tag` excludes,
    /// same grammar as `--tags`). CLI selection then narrows WITHIN the lane, never past it. A
    /// profile's non-empty list replaces `[run]`'s, like `proofs`.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Opt-in switches this context throws (docs/design/manifest.md#switches-not-env-capabilities):
    /// tests carrying `switch = "<class>"` are off unless their class appears here (or in `-s`).
    /// A throw AUTHORIZES a class, it never widens scope — this composes with the positive
    /// selection above. **Union** across `[run]` + profile + CLI, like `must_run`: a baked throw
    /// cannot be silently un-thrown by a laxer context.
    #[serde(default)]
    pub switches: Vec<String>,
}

/// `[globals]` — the closed shape of the globals-injection knobs. `inject` lists the modules (bundled
/// or plugin names) bound as unqualified ambient globals; the canonical form is always `prova.<name>`
/// (bundled) or `require(name)` (plugin). Presence is authoritative — an omitted section falls back
/// to the default set, a present one (even `inject = []`) is the whole truth.
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GlobalsSection {
    #[serde(default)]
    pub inject: Vec<String>,
}

/// A fully-resolved run configuration (base `[run]` with an optional profile overlaid).
#[derive(Debug, PartialEq)]
pub struct Resolved {
    /// The proof directory-name patterns to discover (never empty — an omitted `[run] proofs`
    /// resolves to [`Resolved::DEFAULT_PROOFS`]).
    pub proofs: Vec<String>,
    /// The package's local-packages directory (`[run] packages`), relative to the package root.
    /// `None` means the package declared none — the searcher then has nowhere to scan, and says so.
    pub packages_dir: Option<String>,
    /// The companion config file (relative to home); `None` → the `prova.lua` default. See `Profile`.
    pub config: Option<String>,
    pub jobs: Option<usize>,
    /// The selected lane's time budget, parsed — the run goes red past it (see `Profile::budget`;
    /// no inheritance: the bare run reads `[run]`'s, a profile reads exactly its own).
    pub budget: Option<Duration>,
    pub format: Option<String>,
    pub color: Option<String>,
    pub progress: Option<String>,
    pub quiet: Option<bool>,
    pub github: Option<String>,
    pub junit: Option<String>,
    pub env: BTreeMap<String, String>,
    /// Explicitly-declared suites (`[suites.*]`), run in addition to the discovered `proofs`.
    pub suites: BTreeMap<String, SuiteDecl>,
    /// Declared dependencies (`[dependencies]`) — name → source, applied to every run.
    pub dependencies: BTreeMap<String, PackageSource>,
    /// Registered source aliases (`[sources]`) for dependency shorthands.
    pub sources: BTreeMap<String, String>,
    /// Named topologies (`[topologies]`) — name → the package factory it exposes.
    pub topologies: BTreeMap<String, TopologyDecl>,
    /// The resolved `[capabilities]` vocabulary — the registrations and the `"*"` fall-through
    /// policy (docs/design/capabilities.md).
    pub capabilities: crate::capabilities::ResolvedCapabilities,
    /// LuaLS IDE-integration policy (`[luals]`).
    pub luals: Luals,
    /// Git-source update policy (`[updates]`), applied to every run.
    pub updates: UpdatesSection,
    /// Module names bound as unqualified ambient globals (`[globals] inject`) — bundled modules and/or
    /// declared dependencies. Package-level (not profile-overridable); absent → the default set.
    /// Validated against the known-module registry + the resolved dependency set.
    pub globals_inject: Vec<String>,
    /// Capabilities this run guarantees — the union of `[run] must_run` and the selected profile's.
    /// A guarantee is **additive**: a profile promises *more* than the package baseline, never less,
    /// because a context that could retract a guarantee would let the strictest bar be silenced by
    /// selecting a laxer profile.
    pub must_run: Vec<String>,
    /// The lane's baked tag selection — the profile's `tags` (non-empty replaces `[run]`'s).
    pub lane_tags: Vec<String>,
    /// The thrown opt-in switches — union of `[run]` and the profile's `switches` (the CLI's `-s`
    /// unions on top at run time).
    pub switches: Vec<String>,
    /// Which DUE reminders fail the run — the union of `[run] heed` and the selected profile's
    /// (and the CLI's `--heed`). Additive/tightening for the same reason `must_run` is: a laxer
    /// profile must not silence a promised bar.
    pub heed: Heed,
    /// Project-provided agent context docs (top-level `context`), home-relative paths.
    pub context: Vec<String>,
    /// `[resume] roots` — home-relative directories the tree fingerprint covers besides the package's own.
    pub resume_roots: Vec<String>,
}

impl Resolved {
    /// The proof directory-name patterns used when `[run] proofs` is omitted — every `proofs/` dir
    /// below the package root.
    pub const DEFAULT_PROOFS: &'static [&'static str] = &["proofs"];
}

/// Manifest keys that have been retired, and what replaced them.
///
/// A removal is a **tombstone, not a deletion**. Dropping a key and letting the generic
/// "unknown field" fire sends every stale manifest, example and blog post to a search engine;
/// an entry here answers in place. The cost is one line per removal, paid once.
///
/// Scoped implicitly, and correctly: an entry only fires where the key is genuinely unknown, so
/// `paths` is a tombstone in `[run]` while remaining a live key in `[suites.*]` — where it means
/// something different (literal paths, not directory-name patterns) and is not going anywhere.
///
/// Entries age out a major or two after removal, once [`suggest`] can carry the stragglers.
const RETIRED_KEYS: &[(&str, &str, &str)] = &[
    // (retired key, replacement, version it was removed in)
    ("paths", "proofs", "0.12"),
];

/// The closest known key to `field`, if one is close enough to be worth naming — the same
/// proximity policy the DSL's `opts` gate uses (`prova_core::suggest`), so the two layers that
/// refuse unknown keys cannot drift on what counts as a typo.
fn suggest<'a>(field: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    prova_core::suggest::nearest(field, candidates)
}

/// Turn serde's "unknown field" into something that says what to do about it.
///
/// Reads the rendered error rather than hooking deserialization, which keeps this to one function
/// at one call site. That does couple it to serde's phrasing — so both behaviours it produces are
/// held by proofs in `proofs/manifest/`, and a phrasing change fails there rather than silently
/// dropping back to the generic message.
fn diagnose_unknown_key(err: &str) -> Option<String> {
    let field = err.split("unknown field `").nth(1)?.split('`').next()?;

    if let Some((_, replacement, removed_in)) = RETIRED_KEYS.iter().find(|(k, ..)| *k == field) {
        return Some(format!("`{field}` was removed in prova {removed_in} — use `{replacement}` instead"));
    }

    let expected = err.split("expected one of ").nth(1)?;
    let known = expected.split('`').skip(1).step_by(2);
    let best = suggest(field, known)?;
    Some(format!("unknown key `{field}` — did you mean `{best}`?"))
}

/// The version this binary reports, for the `[requires] prova` gate.
fn running_version() -> semver::Version {
    // The build stamps a valid semver; if that invariant ever breaks, 0.0.0 makes every
    // `[requires] prova` gate refuse LOUDLY (naming the absurd version) instead of panicking
    // before the gate can even speak.
    semver::Version::parse(prova_core::VERSION).unwrap_or_else(|_| semver::Version::new(0, 0, 0))
}

/// Does the running prova satisfy a `requires.prova` range?
///
/// **The one answer to that question**, and it has to be, because a `prova.toml` is one file
/// wearing whichever hats it declares — a plugin, a suite, or both. `prova init plugin` scaffolds
/// exactly that overlap: a plugin carrying its own self-test suite. If the two readers disagreed,
/// a single `requires.prova = "^0.5"` would pass the plugin's own CI and be rejected by every
/// consumer of it. So the predicate lives here and both callers use it; only the wording differs,
/// because "your suite needs a newer prova" and "this plugin does not support your prova" are
/// different sentences about the same fact.
///
/// Full `VersionReq` semantics, upper bounds included. A caret is a wall on 0.x — `^0.5` is
/// `>=0.5.0, <0.6.0` — which is right for a plugin bound to the Lua API, and is why a SUITE that
/// wants "this or newer" must write `>= 0.13` rather than a bare `0.13`. A bare version is a
/// caret, and a caret would refuse the very upgrades a suite is supposed to keep working across.
pub fn prova_requirement_satisfied(req: &str, running: &semver::Version) -> Result<bool, String> {
    let range = semver::VersionReq::parse(req).map_err(|e| format!("invalid `requires.prova` range {req:?}: {e}"))?;
    Ok(range.matches(running))
}

/// Phase one of the manifest read: the `[requires] prova` gate, and nothing else.
///
/// This runs against a generic `toml::Value`, not the typed schema, and that ordering is the whole
/// point. `[run]` and friends are strict now, so a manifest written for a newer prova will fail
/// schema validation on keys this binary has never heard of — and "unknown field `foo`" is exactly
/// the wrong thing to say to someone whose real problem is an out-of-date binary. Reading the gate
/// first means the diagnosis comes before the symptom.
///
/// Two rules keep this honest as prova changes: `[requires]` must never change shape, and the
/// version must stay something every future binary can still parse. The gate's own syntax cannot
/// evolve, because the binary that needs to read it is by definition the old one.
///
/// The comparison itself is [`prova_requirement_satisfied`], shared with the plugin reader so one
/// file cannot get two answers. A suite that means "this version or newer" writes `>= 0.13`; a
/// bare `0.13` is a caret, and on 0.x a caret walls at `<0.14`.
fn check_version_gate(text: &str) -> Result<(), String> {
    // A syntax error is phase two's to report, with its line and column intact.
    let Ok(value) = text.parse::<toml::Value>() else {
        return Ok(());
    };
    let Some(requires) = value.get("requires") else {
        return Ok(());
    };
    // `[requires]` is intentionally invisible to the typed schema — it has to stay readable by
    // binaries that predate whatever else is in the file. That means nothing else validates its
    // shape, so a typo here would leave the gate silently never firing. Check it in place.
    let table = requires
        .as_table()
        .ok_or_else(|| "[requires] must be a table, e.g. [requires]\nprova = \"0.12\"".to_string())?;
    if let Some(unknown) = table.keys().find(|k| k.as_str() != "prova") {
        return Err(format!("[requires]: unknown key `{unknown}` (the only key is `prova`)"));
    }
    let Some(declared) = table.get("prova") else {
        return Ok(());
    };

    let declared = declared
        .as_str()
        .ok_or_else(|| "[requires] prova must be a version string, e.g. prova = \"0.12\"".to_string())?;
    let running = running_version();
    if prova_requirement_satisfied(declared, &running).map_err(|e| format!("[requires] prova: {e}"))? {
        return Ok(());
    }
    Err(format!(
        "this suite requires prova {declared}, and this is prova {running}.\n\
         prova: see https://github.com/prova-rs/prova/releases — and note that a bare version is a\n\
         prova: caret range, so `>= {running}` is how a suite says \"this or newer\""
    ))
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, String> {
        check_version_gate(text)?;
        let manifest: Manifest = toml::from_str(text).map_err(|e| {
            let raw = e.to_string();
            match diagnose_unknown_key(&raw) {
                Some(hint) => format!("invalid prova.toml: {hint}\n\n{raw}"),
                None => format!("invalid prova.toml: {raw}"),
            }
        })?;
        // A held topology's record and a plant's job share `<var>/running/`, told apart by name.
        if let Some(name) = manifest.topologies.keys().find(|name| crate::plant::job::is_name(name)) {
            return Err(format!(
                "invalid prova.toml: [topologies] {name:?} has the shape of a plant job's name \
                 (plant-<digits>-<digits>), so `ps` and `down` could not see it held; name it something else"
            ));
        }
        crate::deprecations::warn_deprecated_spellings(text);
        Ok(manifest)
    }

    /// The guarantee-flavored axes, merged per their own rules. Guarantees (`must_run`) are the
    /// UNION of the baseline and the profile's — additive, never overriding, unlike
    /// `proofs`/`jobs`/`format`: a profile promises more than the package, never less. Heeding is
    /// a guarantee too — union/tighten, never override. A lane's tags are its selection, so they
    /// OVERRIDE like `proofs` (a lane defines its set). Thrown switches are authorization, so they
    /// UNION like the guarantees — a laxer context can never silently un-throw what the package
    /// baseline threw (docs/design/manifest.md#switches-not-env-capabilities).
    fn merged_guarantees(base: &Profile, overlay: Option<&Profile>) -> (Vec<String>, Heed, Vec<String>, Vec<String>) {
        let mut must_run = base.must_run.clone();
        if let Some(p) = overlay {
            for cap in &p.must_run {
                if !must_run.contains(cap) {
                    must_run.push(cap.clone());
                }
            }
        }
        let heed = base.heed.resolve().merge(overlay.map(|p| p.heed.resolve()).unwrap_or_default());
        let lane_tags = match overlay {
            Some(p) if !p.tags.is_empty() => p.tags.clone(),
            _ => base.tags.clone(),
        };
        let mut switches = base.switches.clone();
        if let Some(p) = overlay {
            for s in &p.switches {
                if !switches.contains(s) {
                    switches.push(s.clone());
                }
            }
        }
        (must_run, heed, lane_tags, switches)
    }

    /// Package-wide `[dependencies]` are the base; the selected profile's
    /// `[profiles.X.dependencies]` overlay it (profile wins on a name conflict), so a CI profile
    /// can add capabilities without an out-of-band input and local `--profile ci` resolves
    /// identically. The reserved-name registry (api-freeze §2) is checked on the MERGED set — a
    /// dependency bearing a bundled namespace name is a validation error, never a silent shadow,
    /// and a profile cannot smuggle one in either.
    fn merged_dependencies(&self, overlay: Option<&Profile>) -> Result<BTreeMap<String, PackageSource>, String> {
        let mut dependencies = self.dependencies.clone();
        if let Some(p) = overlay {
            for (k, v) in &p.dependencies {
                dependencies.insert(k.clone(), v.clone());
            }
        }
        for name in dependencies.keys() {
            if prova_core::RESERVED_NAMESPACES.contains(&name.as_str()) {
                return Err(format!(
                    "[dependencies] {name}: `{name}` is a reserved prova namespace — a package \
                     cannot shadow a bundled global; pick another name"
                ));
            }
        }
        Ok(dependencies)
    }

    /// `[globals] inject` — the package-level list of unqualified ambient globals. Not
    /// profile-overridable (the API surface a suite is written against does not vary by profile):
    /// absent → the default set; present → authoritative, even `inject = []`. Each entry must be
    /// an injectable bundled module or a declared dependency — anything else is a typo that would
    /// silently inject nothing. Validated against the MERGED set so a profile dependency counts.
    fn validated_globals_inject(&self, dependencies: &BTreeMap<String, PackageSource>) -> Result<Vec<String>, String> {
        let globals_inject = match &self.globals {
            Some(g) => g.inject.clone(),
            None => prova_core::default_inject(),
        };
        for name in &globals_inject {
            if !prova_core::is_injectable_module(name) && !dependencies.contains_key(name) {
                return Err(format!(
                    "[globals] inject: `{name}` is neither a bundled module nor a declared package \
                     (bundled modules are the reserved namespaces except `prova`/`Scope`; a package \
                     must be declared in [dependencies])"
                ));
            }
        }
        Ok(globals_inject)
    }

    /// Overlay a profile on the base `[run]` profile. `None` uses the base as-is; `Some(name)` takes
    /// each field from the profile when present, otherwise from the base. Env is base-then-profile
    /// (profile wins). Errors if the named profile does not exist.
    pub fn resolve(&self, profile: Option<&str>) -> Result<Resolved, String> {
        let base = &self.run;
        let overlay = match profile {
            None => None,
            Some(name) => Some(self.profiles.get(name).ok_or_else(|| {
                let available: Vec<&str> = self.profiles.keys().map(String::as_str).collect();
                if available.is_empty() {
                    format!("no such profile {name:?} — prova.toml declares no [profiles.*]")
                } else {
                    format!("no such profile {name:?} — available: {}", available.join(", "))
                }
            })?),
        };

        // An omitted (or empty) `proofs` resolves to the default, so zero-config discovery finds every
        // `proofs/` dir. A profile's non-empty list replaces the base's.
        let proofs = match overlay {
            Some(p) if !p.proofs.is_empty() => p.proofs.clone(),
            _ if !base.proofs.is_empty() => base.proofs.clone(),
            _ => Resolved::DEFAULT_PROOFS.iter().map(|s| s.to_string()).collect(),
        };
        // A profile that names a directory means "scan here instead" — it replaces, never adds, so
        // selecting a profile can not widen resolution.
        let packages_dir = overlay.and_then(|p| p.packages.clone()).or_else(|| base.packages.clone());
        let config = overlay.and_then(|p| p.config.clone()).or_else(|| base.config.clone());
        let jobs = overlay.and_then(|p| p.jobs).or(base.jobs);
        // No `.or(base…)`: a budget prices one lane's composition, never a lane it wasn't
        // written for — the heavy profiles are exactly where a bare-run budget must not leak.
        let budget = match overlay {
            Some(p) => p.budget.as_deref(),
            None => base.budget.as_deref(),
        }
        .map(|s| {
            prova_core::model::parse_duration(s)
                .ok_or_else(|| format!("budget {s:?} is not a duration (e.g. \"30s\", \"500ms\", \"5m\")"))
        })
        .transpose()?;
        let format = overlay.and_then(|p| p.format.clone()).or_else(|| base.format.clone());
        let color = overlay.and_then(|p| p.color.clone()).or_else(|| base.color.clone());
        let progress = overlay.and_then(|p| p.progress.clone()).or_else(|| base.progress.clone());
        let quiet = overlay.and_then(|p| p.quiet).or(base.quiet);
        let github = overlay.and_then(|p| p.github.clone()).or_else(|| base.github.clone());
        let junit = overlay.and_then(|p| p.junit.clone()).or_else(|| base.junit.clone());

        let mut env = base.env.clone();
        if let Some(p) = overlay {
            for (k, v) in &p.env {
                env.insert(k.clone(), v.clone());
            }
        }

        let dependencies = self.merged_dependencies(overlay)?;
        let (must_run, heed, lane_tags, switches) = Self::merged_guarantees(base, overlay);
        let globals_inject = self.validated_globals_inject(&dependencies)?;

        Ok(Resolved {
            proofs,
            packages_dir,
            config,
            jobs,
            budget,
            format,
            color,
            progress,
            quiet,
            github,
            junit,
            env,
            suites: self.suites.clone(),
            dependencies,
            sources: self.sources.clone(),
            topologies: self.topologies.clone(),
            capabilities: crate::capabilities::resolve(&self.capabilities)?,
            luals: self.luals.clone(),
            updates: self.updates.clone(),
            globals_inject,
            must_run,
            lane_tags,
            switches,
            heed,
            context: self.context.clone(),
            resume_roots: self.resume.roots.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[run]
proofs = ["tests"]
jobs   = 4
format = "console"

[run.env]
LOG = "info"

[profiles.ci]
jobs = 8
[profiles.ci.env]
CI = "true"

[profiles.smoke]
proofs = ["tests/smoke"]
"#;

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn default_profile_uses_run_table() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let r = m.resolve(None).unwrap();
        assert_eq!(
            r,
            Resolved {
                proofs: vec!["tests".into()],
                packages_dir: None,
                config: None,
                jobs: Some(4),
                budget: None,
                format: Some("console".into()),
                color: None,
                progress: None,
                quiet: None,
                github: None,
                junit: None,
                env: env(&[("LOG", "info")]),
                suites: BTreeMap::new(),
                dependencies: BTreeMap::new(),
                sources: BTreeMap::new(),
                topologies: BTreeMap::new(),
                capabilities: crate::capabilities::ResolvedCapabilities::default(),
                luals: Luals::default(),
                updates: UpdatesSection::default(),
                globals_inject: prova_core::default_inject(),
                must_run: Vec::new(),
                lane_tags: Vec::new(),
                switches: Vec::new(),
                heed: Heed::None,
                context: Vec::new(),
                resume_roots: Vec::new(),
            }
        );
    }

    /// `[state] service` is the address of a state service, read on its own by state writes; absent is
    /// no service (the files, as always), and a typo'd key is a parse error, never a silent no-service.
    #[test]
    fn parses_the_state_section() {
        let text = "[run]\nproofs = [\"proofs\"]\n[state]\nservice = \"http://127.0.0.1:7171\"\n";
        assert_eq!(Manifest::parse(text).unwrap().state.service.as_deref(), Some("http://127.0.0.1:7171"));
        assert_eq!(StateSection::of_manifest_text(text).service.as_deref(), Some("http://127.0.0.1:7171"));
        assert_eq!(StateSection::of_manifest_text("[run]\nproofs = [\"proofs\"]\n"), StateSection::default());
        assert!(Manifest::parse("[state]\nservise = \"x\"\n").unwrap_err().contains("servise"));
    }

    /// Top-level `context` — the project-provided agent docs `prova learn` serves as
    /// `ctx:<stem>` topics.
    #[test]
    fn parses_context_docs() {
        let m =
            Manifest::parse("[run]\nproofs = [\"proofs\"]\ncontext = [\"docs/agent.md\", \"~/team/conventions.md\"]\n");
        // `context` belongs at the TOP level, not inside [run]. Misplacing it used to be silently
        // ignored — the agent docs simply never loaded, with nothing said. [run] is a closed
        // struct now, so the mistake is reported instead of absorbed.
        let err = m.expect_err("context inside [run] is a misplacement, not a silent no-op");
        assert!(err.contains("context"), "the error names the misplaced key: {err}");

        let m = Manifest::parse("context = [\"docs/agent.md\"]\n[run]\nproofs = [\"proofs\"]\n").unwrap();
        assert_eq!(m.resolve(None).unwrap().context, vec!["docs/agent.md".to_string()]);
    }

    #[test]
    fn parses_plugin_sources_in_both_forms() {
        let m = Manifest::parse(
            r#"
[run]
proofs = ["tests"]

[plugins]
greet    = "./plugins/greet.lua"
fixtures = { path = "./test-support" }
rabbitmq = { git = "https://example.com/acme/prova-rabbitmq", tag = "v1.0.0" }
nats     = { git = "https://example.com/acme/prova-nats", rev = "abc123", entry = "src/nats.lua" }
"#,
        )
        .unwrap();
        let r = m.resolve(None).unwrap();
        assert_eq!(r.dependencies.len(), 4);
        assert_eq!(r.dependencies["greet"], PackageSource::Path("./plugins/greet.lua".into()));
        assert_eq!(
            r.dependencies["fixtures"],
            PackageSource::Detailed(PackageDetail { path: Some("./test-support".into()), ..Default::default() })
        );
        assert_eq!(
            r.dependencies["rabbitmq"],
            PackageSource::Detailed(PackageDetail {
                git: Some("https://example.com/acme/prova-rabbitmq".into()),
                tag: Some("v1.0.0".into()),
                ..Default::default()
            })
        );
        assert_eq!(
            r.dependencies["nats"],
            PackageSource::Detailed(PackageDetail {
                git: Some("https://example.com/acme/prova-nats".into()),
                rev: Some("abc123".into()),
                entry: Some("src/nats.lua".into()),
                ..Default::default()
            })
        );
    }

    #[test]
    fn declares_explicit_suites() {
        let m = Manifest::parse(
            r#"
[run]
proofs = ["tests"]

[suites.grpc]
paths = ["services/grpc"]
setup = "services/grpc/suite.lua"

[suites.rest]
paths = ["services/rest"]
"#,
        )
        .unwrap();
        let r = m.resolve(None).unwrap();
        assert_eq!(r.suites.len(), 2);
        assert_eq!(r.suites["grpc"].paths, vec!["services/grpc".to_string()]);
        assert_eq!(r.suites["grpc"].setup.as_deref(), Some("services/grpc/suite.lua"));
        assert_eq!(r.suites["rest"].setup, None);
    }

    #[test]
    fn parses_registered_sources() {
        let m = Manifest::parse(
            r#"
[run]
proofs = ["tests"]

[sources]
acme   = "github:acme"
mirror = "https://git.acme.io/plugins"

[plugins]
redis = "acme:prova-redis@v1"
"#,
        )
        .unwrap();
        let r = m.resolve(None).unwrap();
        assert_eq!(r.sources["acme"], "github:acme");
        assert_eq!(r.sources["mirror"], "https://git.acme.io/plugins");
        assert_eq!(r.dependencies["redis"], PackageSource::Path("acme:prova-redis@v1".into()));
    }

    #[test]
    fn profile_overlays_base_and_merges_env() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let r = m.resolve(Some("ci")).unwrap();
        // jobs overridden; proofs + format inherited from [run]; env is base-then-profile.
        assert_eq!(r.jobs, Some(8));
        assert_eq!(r.proofs, vec!["tests".to_string()]);
        assert_eq!(r.format.as_deref(), Some("console"));
        assert_eq!(r.env, env(&[("CI", "true"), ("LOG", "info")]));
    }

    #[test]
    fn profile_can_override_proofs() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let r = m.resolve(Some("smoke")).unwrap();
        assert_eq!(r.proofs, vec!["tests/smoke".to_string()]);
        assert_eq!(r.jobs, Some(4)); // inherited
    }

    /// `[topologies]` maps a package name to a plugin factory — the desugaring surface for
    /// `prova up <name>`. A property of the package (not profile-specific), and the entry form is
    /// strict (`deny_unknown_fields`) so a typo'd key is a parse error, not a silently-ignored one.
    #[test]
    fn topologies_parse_as_package_factory_references() {
        let m = Manifest::parse(
            "[run]\nproofs = [\"proofs\"]\n\n\
             [topologies]\n\
             vm = { plugin = \"parallels\", factory = \"topologies.linux_vm\" }\n",
        )
        .unwrap();
        let t = &m.resolve(None).unwrap().topologies;
        assert_eq!(t.len(), 1);
        assert_eq!(t["vm"].package, "parallels");
        assert_eq!(t["vm"].factory.as_deref(), Some("topologies.linux_vm"));
        assert_eq!(t["vm"].topology, None);
    }

    /// A topology named as a plant's job is refused where it is named: `ps` and `down` skip job records.
    #[test]
    fn a_topology_named_as_a_plant_job_is_refused() {
        let named = |name: &str| format!("[topologies]\n{name} = {{ package = \"p\", factory = \"a.b\" }}\n");
        let why = Manifest::parse(&named("plant-12-34")).expect_err("a job's name");
        assert!(why.contains("\"plant-12-34\"") && why.contains("name it something else"), "{why}");
        for fine in ["plant", "plant-12", "plant-a-1", "orders"] {
            assert!(Manifest::parse(&named(fine)).is_ok(), "{fine}");
        }
    }

    /// The sharing scope a registration declares (docs/design/topologies.md#run-wide-topology-is-provisioned-once):
    /// silence is the file-local default every entry in the wild already means, `"run"` is the
    /// opt-in, and anything else is REFUSED naming both honorable values — reading `scope =
    /// "session"` as file-local would hand back N× provisioning under a key that says otherwise.
    #[test]
    fn topology_sharing_scope_is_declared_and_a_wrong_value_is_refused() {
        let m = Manifest::parse(
            "[run]\nproofs = [\"proofs\"]\n\n\
             [topologies]\n\
             plain = { package = \"kitchen\", factory = \"orders\" }\n\
             once  = { package = \"kitchen\", factory = \"orders\", scope = \"run\" }\n\
             filed = { package = \"kitchen\", factory = \"orders\", scope = \"file\" }\n\
             wrong = { package = \"kitchen\", factory = \"orders\", scope = \"session\" }\n",
        )
        .unwrap();
        let t = &m.resolve(None).unwrap().topologies;
        assert_eq!(t["plain"].sharing("plain"), Ok(TopologyScope::File));
        assert_eq!(t["once"].sharing("once"), Ok(TopologyScope::Run));
        assert_eq!(t["filed"].sharing("filed"), Ok(TopologyScope::File));
        let err = t["wrong"].sharing("wrong").expect_err("refused, not dropped");
        assert!(err.contains("\"run\""), "{err}");
        assert!(err.contains("\"file\""), "{err}");
        assert!(err.contains("wrong"), "names the entry: {err}");
    }

    /// `plugin_root` is the whole of ambient on-disk plugin resolution, so each half matters: absent
    /// means *nothing* is scanned (never a silent default — that is the point of declaring it), and a
    /// profile that names one replaces rather than adds, so selecting a profile cannot widen
    /// resolution. It is singular by design: a second ambient directory would only add a precedence
    /// question, while a plugin from elsewhere belongs in `[plugins]` with a name and a pinned source.
    #[test]
    fn plugin_root_is_declared_and_profile_overridable() {
        let m = Manifest::parse(
            r#"
[run]
proofs = ["proofs"]
plugin_root = ".prova/plugins"

[profiles.vendored]
plugin_root = "vendor/plugins"

[profiles.smoke]
proofs = ["proofs/smoke"]
"#,
        )
        .unwrap();

        assert_eq!(m.resolve(None).unwrap().packages_dir.as_deref(), Some(".prova/plugins"));
        // Replaced, not added to.
        assert_eq!(m.resolve(Some("vendored")).unwrap().packages_dir.as_deref(), Some("vendor/plugins"));
        // A profile silent about the root inherits the package's.
        assert_eq!(m.resolve(Some("smoke")).unwrap().packages_dir.as_deref(), Some(".prova/plugins"));
        // No `plugin_root` anywhere means nothing is scanned — no built-in fallback.
        let bare = Manifest::parse("[run]\nproofs = [\"proofs\"]\n").unwrap();
        assert!(bare.resolve(None).unwrap().packages_dir.is_none());
    }

    #[test]
    fn profile_dependencies_overlay_project_wide_dependencies() {
        let m = Manifest::parse(
            r#"
[run]
proofs = ["tests"]

[plugins]
redis = "./plugins/redis.lua"

[profiles.ci]
[profiles.ci.dependencies]
kafka = { git = "https://example.com/acme/prova-kafka", tag = "v1" }
redis = "./plugins/redis-ci.lua"
"#,
        )
        .unwrap();

        // Base run: only the package-wide plugin.
        let base = m.resolve(None).unwrap();
        assert_eq!(base.dependencies.len(), 1);
        assert_eq!(base.dependencies["redis"], PackageSource::Path("./plugins/redis.lua".into()));

        // CI profile: adds kafka, and its redis entry wins over the package-wide one.
        let ci = m.resolve(Some("ci")).unwrap();
        assert_eq!(ci.dependencies.len(), 2);
        assert_eq!(
            ci.dependencies["kafka"],
            PackageSource::Detailed(PackageDetail {
                git: Some("https://example.com/acme/prova-kafka".into()),
                tag: Some("v1".into()),
                ..Default::default()
            })
        );
        assert_eq!(ci.dependencies["redis"], PackageSource::Path("./plugins/redis-ci.lua".into()));
    }

    #[test]
    fn unknown_profile_is_an_error() {
        let m = Manifest::parse(SAMPLE).unwrap();
        assert!(m.resolve(Some("nope")).is_err());
    }

    #[test]
    fn empty_manifest_resolves_to_default_proofs() {
        let m = Manifest::parse("").unwrap();
        let r = m.resolve(None).unwrap();
        // An omitted `[run] proofs` resolves to the default, so discovery still finds `proofs/` dirs.
        assert_eq!(r.proofs, vec!["proofs".to_string()]);
        assert_eq!(r.jobs, None);
    }

    /// `[cliffs] skipped_after`: a day by default, a duration when given, a typo'd key or a bad
    /// duration refused by name.
    #[test]
    fn cliffs_window_defaults_to_a_day_and_is_strict() {
        let day = Manifest::parse("").unwrap().cliffs.skipped_after().unwrap();
        assert_eq!(day, Duration::from_secs(86_400));
        let two = Manifest::parse("[cliffs]\nskipped_after = \"2h\"\n").unwrap();
        assert_eq!(two.cliffs.skipped_after().unwrap(), Duration::from_secs(7_200));
        assert!(Manifest::parse("[cliffs]\nskipped_afer = \"2h\"\n").unwrap_err().contains("skipped_afer"));
        let bad = Manifest::parse("[cliffs]\nskipped_after = \"2w\"\n").unwrap().cliffs.skipped_after();
        assert!(bad.unwrap_err().contains("cliffs.skipped_after"));
    }
}
