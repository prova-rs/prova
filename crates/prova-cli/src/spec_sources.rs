//! Every claim a package answers for: its own `directory` sources, and each declared dependency
//! package's `package` source (docs/plans/package-spec-sources.md). One reader for every verb that
//! reads claims (`attest`, `owed`, `specs`), so a package claim is the same address everywhere. The
//! verbs that WRITE an anchor (`backlog promote`) keep the local scan: a package's prose is changed
//! in the package's own repository.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use prova_core::ledger::claims::{self, Claim, Owed};

use crate::manifest::Manifest;
use crate::packages::ResolvedPackages;

/// External schemes prova reads in `covers`. A package named like one would make `jira:X#y` read as
/// that package's address, so the declaration is refused, naming the clash (E m/81629).
const SCHEMES: &[&str] = &["jira", "junit", "http", "https", "github"];

/// One package source, resolved: its canonical name (the address prefix), and the checkout its
/// `path` is read under.
#[derive(Debug, Clone)]
pub(crate) struct PackageSource {
    pub canonical: String,
    pub root: PathBuf,
    pub path: String,
}

/// The manifest's package sources, resolved against the run's dependencies. A source naming no
/// declared dependency, or a package named like an external scheme, is refused by name.
pub(crate) fn package_sources(manifest: &Manifest, resolved: &ResolvedPackages) -> Result<Vec<PackageSource>, String> {
    let Some(specs) = manifest.specs.as_ref() else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    let declared_sources = specs.source.iter().filter_map(|s| match s {
        crate::manifest::SpecSource::Package { package, path } => Some((package.clone(), path.clone())),
        crate::manifest::SpecSource::Directory { .. } => None,
    });
    for (declared, path) in declared_sources {
        let Some(entry) = resolved.named.get(&declared) else {
            return Err(format!(
                "[[specs.source]] type = \"package\" names `{declared}`, which is not a declared dependency: \
                 add it under [dependencies], or name one that is"
            ));
        };
        // The consumer's alias reaches the package's entry file; its canonical name is the namespace
        // rooted at that entry's directory, and its checkout is that name's root.
        let module_dir = entry.parent().unwrap_or(entry);
        let canonical = resolved
            .namespaces
            .iter()
            .find(|(_, dir)| dir.as_path() == module_dir)
            .map(|(name, _)| name.clone())
            .unwrap_or_else(|| declared.clone());
        let root = resolved.roots.get(&canonical).cloned().unwrap_or_else(|| module_dir.to_path_buf());
        if SCHEMES.contains(&canonical.as_str()) {
            return Err(format!(
                "[[specs.source]] type = \"package\" names package `{canonical}`, which is also an external scheme \
                 (`{canonical}:…`): its claims' addresses would read as that scheme's. Rename the package"
            ));
        }
        out.push(PackageSource { canonical, root, path });
    }
    Ok(out)
}

/// `address` as package `canonical` names it: `<canonical>:<address>`.
fn qualified(canonical: &str, address: &str) -> String {
    format!("{canonical}:{address}")
}

/// Every claim, strict ([`claims::scan`]): the package's own, then each package source's, addressed
/// by the package's canonical name.
pub(crate) fn scan(home: &Path, manifest: &Manifest, resolved: &ResolvedPackages) -> Result<Vec<Claim>, String> {
    let mut all = claims::scan(home, &crate::cmd_specs::spec_scan_roots(manifest)).map_err(|e| e.to_string())?;
    for source in package_sources(manifest, resolved)? {
        let found = claims::scan(&source.root, std::slice::from_ref(&source.path))
            .map_err(|e| format!("package `{}`: {e}", source.canonical))?;
        all.extend(found.into_iter().map(|c| Claim { address: qualified(&source.canonical, &c.address), ..c }));
    }
    Ok(all)
}

/// [`scan`] for the report verbs: a malformed anchor is a row, as [`claims::scan_reporting`] has it.
pub(crate) fn scan_reporting(
    home: &Path,
    manifest: &Manifest,
    resolved: &ResolvedPackages,
) -> Result<(Vec<Claim>, Vec<Owed>), String> {
    let (mut all, mut malformed) =
        claims::scan_reporting(home, &crate::cmd_specs::spec_scan_roots(manifest)).map_err(|e| e.to_string())?;
    for source in package_sources(manifest, resolved)? {
        let (found, bad) = claims::scan_reporting(&source.root, std::slice::from_ref(&source.path))
            .map_err(|e| format!("package `{}`: {e}", source.canonical))?;
        all.extend(found.into_iter().map(|c| Claim { address: qualified(&source.canonical, &c.address), ..c }));
        malformed
            .extend(bad.into_iter().map(|o| Owed { subject: format!("{}: {}", source.canonical, o.subject), ..o }));
    }
    Ok((all, malformed))
}

/// A package's own proofs keep plain `covers` (docs/plans/package-spec-sources.md#settled-in-review):
/// a covered address a dependency package's code declared is qualified as `<package>:<address>`,
/// unless the package already wrote a prefix, it is an opaque external address (no `#`), or it
/// resolves among the consumer's OWN claims (`local`). A consumer test made through a package's
/// helper keeps binding to the consumer's doc, so the consumer's own address always wins.
pub(crate) fn qualify(proofs: &mut [prova_core::ProofObligation], local: &BTreeSet<String>) {
    for proof in proofs {
        let Some(package) = proof.package.clone() else { continue };
        for cover in &mut proof.covers {
            let (address, pin) = match cover.split_once('@') {
                Some((a, p)) => (a.to_string(), Some(p.to_string())),
                None => (cover.clone(), None),
            };
            let Some((path, _)) = address.split_once('#') else { continue };
            if path.contains(':') || local.contains(&address) {
                continue;
            }
            let q = qualified(&package, &address);
            *cover = match pin {
                Some(p) => format!("{q}@{p}"),
                None => q,
            };
        }
    }
}

/// A dangling address that names a package no `package` source reads (`<package>:<path>#<id>`)
/// says which `[[specs.source]]` entry would bind it, rather than only that nothing does.
pub(crate) fn hint_undeclared(owed: &mut [Owed], read: &[PackageSource]) {
    for row in owed.iter_mut().filter(|o| o.status == claims::Status::Dangling) {
        let Some((path, _)) = row.subject.split_once('#') else { continue };
        let Some((package, path)) = path.split_once(':') else { continue };
        if read.iter().any(|s| s.canonical == package) {
            continue;
        }
        let dir = Path::new(path).parent().map(|p| p.display().to_string()).filter(|p| !p.is_empty());
        row.detail.push_str(&format!(
            " — package `{package}`'s claims are read only through a package source: add \
             [[specs.source]] type = \"package\", package = \"{package}\", path = \"{}\"",
            dir.unwrap_or_else(|| path.to_string())
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proof(package: Option<&str>, covers: &[&str]) -> prova_core::ProofObligation {
        prova_core::ProofObligation {
            path: "proofs/x.lua › p".into(),
            promises: None,
            covers: covers.iter().map(|c| c.to_string()).collect(),
            package: package.map(str::to_string),
        }
    }

    /// The qualification rule, each branch: a package's plain local-looking address takes its
    /// prefix (pin kept), and a prefixed, opaque or consumer-resolving one, or a consumer's own
    /// proof, is left as written.
    #[test]
    fn a_packages_plain_covers_are_qualified_and_nothing_else_is() {
        let local: BTreeSet<String> = ["docs/mine.md#own".to_string()].into();
        let mut proofs = vec![
            proof(Some("std"), &["docs/standards.md#go-vet", "docs/standards.md#tidy@d1"]),
            proof(Some("std"), &["other:docs/x.md#y", "jira:PROVA-1", "docs/mine.md#own"]),
            proof(None, &["docs/standards.md#go-vet"]),
        ];
        qualify(&mut proofs, &local);
        assert_eq!(proofs[0].covers, vec!["std:docs/standards.md#go-vet", "std:docs/standards.md#tidy@d1"]);
        assert_eq!(proofs[1].covers, vec!["other:docs/x.md#y", "jira:PROVA-1", "docs/mine.md#own"]);
        assert_eq!(proofs[2].covers, vec!["docs/standards.md#go-vet"], "a consumer's own proof is never qualified");
    }
}
