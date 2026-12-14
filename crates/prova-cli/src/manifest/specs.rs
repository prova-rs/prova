//! `[specs]`: where a package's prose obligations are read from.

use serde::Deserialize;

/// `[specs]` — the prose layer of the obligation ledger: the sources an author writes obligations in.
#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpecsSection {
    /// The spec sources — where prose obligations live, declared explicitly (`[[specs.source]]`).
    /// prova takes a strong stance on explicitness: no source, no scan, no feature you did not ask
    /// for. Conventions belong in an init archetype, not an implicit default.
    /// docs/plans/spec-sources.md holds the room left for `jira`/`github`.
    #[serde(default)]
    pub source: Vec<SpecSource>,
    /// DEPRECATED: the old flat list of directories/files. Use `[[specs.source]] type = "directory"`.
    /// A second spelling of a directory source, which "one way, one terminology" cuts — kept working
    /// with a warning so existing projects migrate rather than break.
    #[serde(default)]
    pub docs: Vec<String>,
}

/// One spec source, `type`-tagged and open to more types (docs/plans/spec-sources.md).
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SpecSource {
    /// A local directory or markdown file, read/write: `prova backlog promote` rewrites in place.
    Directory { path: String },
    /// A dependency's docs, read-only (crate::spec_sources, docs/plans/package-spec-sources.md).
    Package { package: String, path: String },
    /// Pages kept outside the repository, each read at the version a pins file names and judged by its digest,
    /// read-only (crate::pinned, docs/design/pinned-specs.md). `pins` is package-relative; `fetch` are the commands
    /// asked for a page this machine doesn't hold, in order. `absent_code` is the exit code those asked by digest
    /// say "I hold no such bytes" with; unsaid, no failure is ever read as that.
    Pinned {
        pins: String,
        #[serde(default)]
        fetch: Vec<Vec<String>>,
        #[serde(default)]
        absent_code: Option<i32>,
    },
}

impl SpecsSection {
    /// The package-relative paths to scan: explicit sources first, then the deprecated `docs` list.
    pub fn scan_roots(&self) -> Vec<String> {
        let mut roots: Vec<String> = self
            .source
            .iter()
            .filter_map(|s| match s {
                SpecSource::Directory { path } => Some(path.clone()),
                SpecSource::Package { .. } | SpecSource::Pinned { .. } => None,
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
