//! The startup package, resolved once and never from a planted tree.
//!
//! A server may start while a plant (`prova tests falsify --patch`) has changed the tree: it must, or
//! nobody could ask `job` what became of that plant. What it resolves it keeps for its whole life, so
//! it resolves only while it holds the tree (crate::plant), at its start when it can and otherwise at
//! the first call that does.

use super::*;

/// The startup package's manifest, resolved: the exact inputs a CLI run would use from there.
pub(super) struct Snapshot {
    pub home: Option<Home>,
    /// Manifest `[run] proofs` (empty when there is no manifest).
    pub proofs: Vec<String>,
    /// Manifest `[suites.*]` declarations.
    pub declared: BTreeMap<String, SuiteDecl>,
    pub jobs: usize,
    pub dependencies: packages::ResolvedPackages,
    /// Capabilities the startup package's `prova.lua` registered. Per-package calls re-resolve their
    /// own (see `CallEnv`), so two packages served by one warm server never share a vocabulary.
    pub capabilities: prova_core::Capabilities,
    /// Manifest `[topologies]` registrations — the only door the inhabited `up` resolves through.
    pub topologies: BTreeMap<String, TopologyDecl>,
    /// The startup resolution's thrown switches (`[run] switches`, plus the startup profile's).
    pub switches: Vec<String>,
}

impl McpEnv {
    /// Resolve the startup package if its tree can be held now; a plant there leaves it for the first
    /// call that holds the tree. A missing manifest is fine: `eval` still works with the built-ins, and
    /// `run`/`list` report the absence per call.
    pub(super) fn start(&self) -> Result<(), ExitCode> {
        let start = self.manifest_path.as_deref().and_then(|p| Path::new(p).parent());
        let start = start.filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        match crate::plant::hold_for_run(start) {
            Ok(_tree) => {
                let _ = self.snapshot.set(self.resolve()?);
            }
            Err(why) => prova_core::errln!("prova mcp: {why}; serving what reads no tree until then"),
        }
        Ok(())
    }

    /// The startup package as resolved, resolving it now if no call could yet. The caller holds the tree.
    pub(super) fn snapshot(&self) -> Result<&Snapshot, String> {
        if let Some(snapshot) = self.snapshot.get() {
            return Ok(snapshot);
        }
        let resolved = self
            .resolve()
            .map_err(|_| "could not resolve the startup package — details on the server's stderr".to_string())?;
        Ok(self.snapshot.get_or_init(|| resolved))
    }

    /// The startup package's dependency roots: as resolved, or resolved now if the tree can be held. `Err`
    /// says why they are not known, so an answer without them never reads as a package that has none.
    pub(super) fn startup_roots(&self) -> Result<Vec<PathBuf>, String> {
        let _tree = match self.snapshot.get() {
            Some(_) => None,
            None => Some(self.hold(None)?),
        };
        Ok(self.snapshot()?.dependencies.roots.values().cloned().collect())
    }

    /// The startup home: the resolved one, or, until it is resolved, whatever is found there now.
    pub(super) fn startup_home(&self) -> Result<Option<Home>, String> {
        match self.snapshot.get() {
            Some(snapshot) => Ok(snapshot.home.clone()),
            None => self.find_home(),
        }
    }

    fn find_home(&self) -> Result<Option<Home>, String> {
        match &self.manifest_path {
            Some(path) => Ok(Some(crate::home::from_manifest_path(Path::new(path)))),
            None => crate::home::find(Path::new(".")).map_err(|e| e.to_string()),
        }
    }

    /// Hold the tree a call targets, for the call's life: refused by the plant's id while one owns it.
    pub(super) fn hold(&self, package: Option<&str>) -> Result<crate::plant::Held, String> {
        let home = self.locate(package)?;
        crate::plant::hold_for_run(home.as_ref().map_or(Path::new("."), |h| h.dir.as_path()))
    }

    fn resolve(&self) -> Result<Snapshot, ExitCode> {
        let home = self.find_home().map_err(|e| {
            prova_core::errln!("prova: {e}");
            crate::exit::config()
        })?;
        let mut sources = BTreeMap::new();
        let mut snapshot = match &home {
            Some(found) => {
                let profile = self.profile.clone();
                let r = crate::resolve_from_manifest(
                    found,
                    profile,
                    None,
                    None,
                    None,
                    &self.layout,
                    false,
                    false,
                    true,
                    &[],
                    &self.clock,
                )?;
                sources = r.sources;
                Snapshot {
                    home: home.clone(),
                    proofs: r.proofs,
                    declared: r.suites,
                    jobs: r.jobs,
                    dependencies: r.dependencies,
                    capabilities: r.capabilities,
                    topologies: r.topologies,
                    switches: r.switches,
                }
            }
            None => Snapshot {
                home: None,
                proofs: Vec::new(),
                declared: BTreeMap::new(),
                jobs: 1,
                dependencies: packages::ResolvedPackages::default(),
                capabilities: prova_core::Capabilities::default(),
                topologies: BTreeMap::new(),
                switches: Vec::new(),
            },
        };
        crate::layer_cli_packages(&self.cli_packages, &self.layout, &sources, &mut snapshot.dependencies)?;
        Ok(snapshot)
    }
}
