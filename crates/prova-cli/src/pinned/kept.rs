//! Whether a store keeps a page's bytes, read from the store and never from this machine's copy: what a tool asks
//! before it lets a pin move to them.

use std::path::Path;

use super::kernel::{kept, Asked, Holds, Kept};
use super::{ask, how, short, Pin, FETCH_WITHIN};
use crate::manifest::{Manifest, SpecSource};
use crate::plant::journal::sha256_hex;
use crate::spec_sources::Unread;

/// A command asked by digest, and the exit code it says "I hold no such bytes" with.
type Store<'a> = (&'a Vec<String>, Option<i32>);

/// Every command `manifest` asks by digest, each once. One asked by page and version says which bytes a version has,
/// never whether a store keeps a digest, so it isn't asked.
fn stores(manifest: &Manifest) -> Result<Vec<Store<'_>>, Unread> {
    let mut out: Vec<Store<'_>> = Vec::new();
    for source in manifest.specs.iter().flat_map(|s| &s.source) {
        let SpecSource::Pinned { fetch, absent_code, .. } = source else { continue };
        if *absent_code == Some(0) {
            let why = "[[specs.source]] type = \"pinned\": `absent_code` is 0, which is how a command gives a page";
            return Err(Unread::config(why.into()));
        }
        for command in fetch {
            let by_digest = how(command).map_err(Unread::config)? == Asked::Digest;
            if by_digest && !out.contains(&(command, *absent_code)) {
                out.push((command, *absent_code));
            }
        }
    }
    if out.is_empty() {
        let why = "specs fetch --kept: no `pinned` source has a `fetch` command that asks by `{sha256}` alone";
        return Err(Unread::config(why.into()));
    }
    Ok(out)
}

/// `kept`, and which store gave the bytes; `absent` is the change's and `unread` the host's, each naming what every
/// store said.
pub(super) fn said(sha256: &str, manifest: &Manifest, root: &Path) -> Result<String, Unread> {
    let stores = stores(manifest)?;
    let pin = Pin { address: "the bytes asked for".into(), sha256: sha256.to_string(), version: None };
    let (mut holds, mut words) = (Vec::new(), Vec::new());
    for (command, absent_code) in &stores {
        let shown = command.join(" ");
        let (held, why) = match ask(command, &pin, root, FETCH_WITHIN) {
            Ok(bytes) => {
                let has = sha256_hex(&bytes);
                let why = format!("answered other bytes (sha256 {}): that store is damaged", short(&has));
                (Holds::Bytes { sha256: has }, why)
            }
            Err(failed) if failed.code.is_some() && failed.code == *absent_code => {
                (Holds::No, "holds no such bytes".into())
            }
            Err(failed) => (Holds::Unsaid, failed.why),
        };
        holds.push(held);
        words.push(format!("`{shown}`: {why}"));
        // One store that has them is the answer.
        if matches!(kept(sha256, &holds), Kept::By { .. }) {
            break;
        }
    }
    let words = words.join("; ");
    match kept(sha256, &holds) {
        Kept::By { place } => Ok(format!("kept {sha256} by `{}`", stores[place].0.join(" "))),
        Kept::Absent => Err(Unread::red(format!("absent: {sha256} is in no store: {words}"))),
        Kept::Unread => Err(Unread::infra(format!("unread: whether {sha256} is kept isn't known: {words}"))),
    }
}
