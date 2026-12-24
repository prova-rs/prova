//! Pages kept outside the repository, each read at the version a pins file names (docs/design/pinned-specs.md).
//!
//! The pins file binds a page to the sha256 of its bytes, so an old commit reads what it read and where the bytes came
//! from never matters. This host keeps them by digest in prova's cache, runs the manifest's `fetch` commands for what
//! the cache lacks, and leaves a readable copy of each page under the package's own state; [`kernel`] decides which
//! place is next and what an answer means.

mod kept;
pub(crate) mod kernel;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use prova_core::layout::SystemLayout;
use prova_core::ledger::claims::Page;

use crate::bounded::Failed;
use crate::home::Home;
use crate::manifest::{Manifest, SpecSource};
use crate::plant::journal::{sha256_hex, write_whole};
use crate::spec_sources::Unread;
use kernel::{Answer, Asked, Held, Miss, Reading, Step};

/// The pins files this build reads.
const SCHEMA: i64 = 1;
/// How long one `fetch` command has to answer with a page.
const FETCH_WITHIN: Duration = Duration::from_secs(30);
/// How long one verb spends on checking the versions of pages whose bytes it has, all of them together: a place that
/// doesn't answer costs a verb this once, never once a page.
const CHECKS_WITHIN: Duration = Duration::from_secs(30);

/// One page's line in a pins file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pin {
    /// The address proofs cover it by: `<address>#<id>`.
    pub address: String,
    pub sha256: String,
    /// What to ask a place that keeps pages by version for, when the line says both.
    pub version: Option<(String, String)>,
}

impl std::fmt::Display for Pin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.address)?;
        match &self.version {
            Some((page, version)) => write!(f, " (page {page}, version {version}, sha256 {})", short(&self.sha256)),
            None => write!(f, " (sha256 {})", short(&self.sha256)),
        }
    }
}

fn short(sha256: &str) -> &str {
    sha256.get(..12).unwrap_or(sha256)
}

/// The pins file at `rel` under `root`. A page whose address could leave the directory its copy is written in, or
/// whose words could read as an option of the command they are handed to, is refused by name.
fn pins(root: &Path, rel: &str) -> Result<Vec<Pin>, Unread> {
    let refuse = |why: String| Unread::config(format!("{rel}: {why}"));
    let text =
        std::fs::read_to_string(root.join(rel)).map_err(|e| refuse(format!("the pins file can't be read: {e}")))?;
    let doc: toml::Table = text.parse().map_err(|e| refuse(format!("{e}")))?;
    match doc.get("schema").and_then(toml::Value::as_integer) {
        Some(SCHEMA) => {}
        Some(other) => return Err(refuse(format!("schema {other}; this prova reads schema {SCHEMA}"))),
        None => return Err(refuse(format!("it says no schema: start it with `schema = {SCHEMA}`"))),
    }
    let skipped =
        |of: &str, key: &str| prova_core::errln!("prova: {rel}: {of}`{key}` is not a key this prova reads; skipped");
    doc.keys().filter(|k| !["schema", "pages"].contains(&k.as_str())).for_each(|k| skipped("", k));
    let Some(pages) = doc.get("pages") else { return Ok(Vec::new()) };
    let pages = pages.as_table().ok_or_else(|| refuse("`pages` is not a table".into()))?;
    let mut out = Vec::new();
    for (address, line) in pages {
        let refuse = |why: &str| refuse(format!("{address:?}: {why}"));
        let path = Path::new(address);
        if address.is_empty()
            || address.contains(['#', ':', '\\'])
            || !path.components().all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(refuse("a page's address is the package-relative path its claims are covered by"));
        }
        let line = line.as_table().ok_or_else(|| refuse("its line is not a table"))?;
        let word = |key: &str| match line.get(key) {
            None => Ok(None),
            Some(v) => match v.as_str() {
                Some(s) if !s.is_empty() && !s.starts_with('-') => Ok(Some(s.to_string())),
                _ => Err(refuse(&format!("`{key}` is a non-empty string that doesn't start with `-`"))),
            },
        };
        let sha256 = word("sha256")?.ok_or_else(|| refuse("it says no `sha256`, which is what binds the page"))?;
        if !is_sha256(&sha256) {
            return Err(refuse("`sha256` is 64 lowercase hex characters"));
        }
        let (page, version) = (word("page")?, word("version")?);
        word("from")?;
        line.keys()
            .filter(|k| !["page", "version", "from", "sha256"].contains(&k.as_str()))
            .for_each(|k| skipped(&format!("{address:?}: "), k));
        out.push(Pin { address: address.clone(), sha256, version: page.zip(version) });
    }
    Ok(out)
}

pub(crate) fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The package's pinned pages, and the `fetch` commands each is asked with.
type Pinned = Vec<(Pin, Vec<Vec<String>>)>;

/// Every page `manifest` pins, without reading one. One address pinned twice is refused: a proof's `covers` would name
/// two texts.
pub(crate) fn pinned(root: &Path, manifest: &Manifest) -> Result<Pinned, Unread> {
    let mut out: Pinned = Vec::new();
    for source in manifest.specs.iter().flat_map(|s| &s.source) {
        let SpecSource::Pinned { pins: file, fetch, .. } = source else { continue };
        for command in fetch {
            how(command).map_err(Unread::config)?;
        }
        for pin in pins(root, file)? {
            if out.iter().any(|(p, _)| p.address == pin.address) {
                return Err(Unread::config(format!("{file}: {:?} is pinned by another source too", pin.address)));
            }
            out.push((pin, fetch.clone()));
        }
    }
    Ok(out)
}

/// How a `fetch` command asks: by digest, or by page and version. One that names neither is refused, since it would
/// answer the same bytes whatever was asked.
fn how(command: &[String]) -> Result<Asked, String> {
    let says = |word: &str| command.iter().any(|a| a.contains(word));
    let shown = command.join(" ");
    match (says("{version}"), says("{page}"), says("{sha256}")) {
        _ if command.first().is_none_or(|program| program.trim().is_empty()) => {
            Err("[[specs.source]] type = \"pinned\": a `fetch` command names no program".into())
        }
        (true, true, _) => Ok(Asked::Version),
        (false, false, true) => Ok(Asked::Digest),
        _ => Err(format!(
            "[[specs.source]] type = \"pinned\": the `fetch` command `{shown}` must say `{{sha256}}`, or both \
             `{{page}}` and `{{version}}`"
        )),
    }
}

/// Every pinned page's text, each from the cache or fetched, and judged by its digest. Their readable copies are
/// written as they are read. A file still in the repository at a page's address must hold the page's own bytes: two
/// texts at one address, and a reader of either can't tell.
pub(crate) fn pages(home: &Home, manifest: &Manifest) -> Result<Vec<Page>, Unread> {
    if !manifest.specs.iter().flat_map(|s| &s.source).any(|s| matches!(s, SpecSource::Pinned { .. })) {
        return Ok(Vec::new());
    }
    let root = &home.dir;
    let pinned = pinned(root, manifest)?;
    let cache = Cache::of_this_host()?;
    let mut out = Vec::new();
    let mut checks = Checks::default();
    for (pin, fetch) in &pinned {
        let bytes = read(&cache, pin, fetch, root, &mut checks)?;
        if std::fs::read(root.join(&pin.address)).is_ok_and(|file| file != bytes) {
            return Err(Unread::red(format!(
                "{pin}: the file {} is still here and isn't what its pin names: the page is the source, so write the \
                 file from it, or move the pin",
                pin.address
            )));
        }
        let text = String::from_utf8(bytes).map_err(|_| Unread::red(format!("{pin}: the page isn't UTF-8 text")))?;
        out.push(Page { address: pin.address.clone(), text });
    }
    if let Err(why) = copies(home, &out) {
        prova_core::errln!("prova: the readable copies of the pinned pages weren't written: {why}");
    }
    Ok(out)
}

/// The time one verb's version checks share, begun by the first.
#[derive(Default)]
struct Checks {
    until: Option<Instant>,
}

impl Checks {
    fn left(&mut self) -> Duration {
        let until = *self.until.get_or_insert_with(|| Instant::now() + CHECKS_WITHIN);
        until.saturating_duration_since(Instant::now()).min(FETCH_WITHIN)
    }
}

/// `pin`'s bytes: the cache's, or the first place that has them. A pin that says its page and version is checked
/// against a place that keeps them by version, once on this host: the cache remembers it.
fn read(cache: &Cache, pin: &Pin, fetch: &[Vec<String>], root: &Path, checks: &mut Checks) -> Result<Vec<u8>, Unread> {
    let mut page = cache.get(&pin.sha256);
    let held = match &page {
        None => Held::Nothing,
        Some(_) if cache.checked(pin) => Held::Checked,
        Some(_) => Held::Bytes,
    };
    // A place asked by version can be asked only for a pin that says its page and version.
    let asked: Vec<(&Vec<String>, Asked)> = fetch
        .iter()
        .filter_map(|c| how(c).ok().map(|asked| (c, asked)))
        .filter(|(_, asked)| *asked == Asked::Digest || pin.version.is_some())
        .collect();
    let (mut reading, mut step) = Reading::begin(&pin.sha256, asked.iter().map(|(_, a)| *a).collect(), held);
    loop {
        match step {
            Step::Ask(at) => {
                let within = if reading.in_hand() { checks.left() } else { FETCH_WITHIN };
                let answer = match run(asked[at].0, pin, root, within) {
                    Ok(answered) => {
                        let sha256 = sha256_hex(&answered);
                        if sha256 == pin.sha256 {
                            page = Some(answered);
                        }
                        Answer::Bytes { sha256 }
                    }
                    Err(why) => Answer::Nothing { why },
                };
                step = reading.answered(answer);
            }
            Step::Use { checked } => {
                for line in said(&asked, reading.misses()) {
                    prova_core::errln!("prova: {pin}: {line}");
                }
                if !checked && asked.iter().any(|(_, how)| *how == Asked::Version) {
                    prova_core::errln!(
                        "prova: {pin}: its bytes are the pinned ones; that they are this version's wasn't checked"
                    );
                }
                let Some(page) = page else {
                    return Err(Unread::infra(format!("{pin}: read, and its bytes are not at hand: a fault in prova")));
                };
                if held == Held::Nothing {
                    if let Err(why) = cache.put(&pin.sha256, &page) {
                        prova_core::errln!("prova: {pin} was read, and not kept in {}: {why}", cache.dir.display());
                    }
                }
                if checked && held != Held::Checked {
                    if let Err(why) = cache.put_checked(pin) {
                        prova_core::errln!("prova: {pin}: its version was checked, and that isn't kept: {why}");
                    }
                }
                return Ok(page);
            }
            Step::Wrong { by, sha256 } => {
                return Err(Unread::red(format!(
                    "{pin}: the pin is wrong: `{}` holds that version with other bytes (sha256 {}). Pin the digest the \
                     version has",
                    asked[by].0.join(" "),
                    short(&sha256)
                )));
            }
            Step::Unread => {
                let places = said(&asked, reading.misses());
                let places =
                    if places.is_empty() { "no `fetch` command can be asked for it".into() } else { places.join("; ") };
                return Err(Unread::infra(format!(
                    "{pin} couldn't be read, so this says nothing of the change: it isn't in {}; {places}",
                    cache.dir.display()
                )));
            }
        }
    }
}

/// What each place asked gave, in words.
fn said(asked: &[(&Vec<String>, Asked)], misses: &[(usize, Miss)]) -> Vec<String> {
    let one = |(at, miss): &(usize, Miss)| {
        let command = asked[*at].0.join(" ");
        match miss {
            Miss::Nothing(why) => format!("`{command}`: {why}"),
            Miss::Damaged(sha256) => {
                format!("`{command}` answered other bytes (sha256 {}): that store is damaged", short(sha256))
            }
        }
    };
    misses.iter().map(one).collect()
}

/// Ask one place, `within` its bound, for the page.
fn run(command: &[String], pin: &Pin, root: &Path, within: Duration) -> Result<Vec<u8>, String> {
    if within.is_zero() {
        return Err(format!("not asked: this verb's {CHECKS_WITHIN:?} for checking versions ran out"));
    }
    ask(command, pin, root, within).map_err(|failed| failed.why)
}

/// What `command` answers within `within`, `pin`'s words in its arguments. No shell reads them.
fn ask(command: &[String], pin: &Pin, root: &Path, within: Duration) -> Result<Vec<u8>, Failed> {
    let (page, version) = pin.version.clone().unwrap_or_default();
    ask_filled(
        command,
        &[("{sha256}", &pin.sha256), ("{page}", &page), ("{version}", &version)],
        root,
        within,
        u64::MAX,
    )
}

/// What `command` answers within `within` and `at_most` bytes, each word of `fills` replaced in its arguments: the one
/// way a store is asked for bytes by what names them, a pinned page's or a package's. No shell reads them.
pub(crate) fn ask_filled(
    command: &[String],
    fills: &[(&str, &str)],
    root: &Path,
    within: Duration,
    at_most: u64,
) -> Result<Vec<u8>, Failed> {
    let fill = |arg: &String| fills.iter().fold(arg.clone(), |arg, (word, value)| arg.replace(word, value));
    let mut args = command.iter().map(fill);
    let program = args.next().ok_or_else(|| "it names no program".to_string())?;
    let bytes =
        crate::bounded::answer_at_most(Command::new(program).args(args).current_dir(root), None, within, at_most)?;
    if bytes.is_empty() {
        return Err("it answered nothing, and said it had".to_string().into());
    }
    Ok(bytes)
}

/// Bytes by digest, shared by every checkout on this machine (`<cache>/<kind>/<sha256>`): pinned pages under
/// `specs`, package archives under `packages-by-digest`.
pub(crate) struct Cache {
    pub(crate) dir: PathBuf,
}

impl Cache {
    fn of_this_host() -> Result<Cache, Unread> {
        let layout = prova_core::layout::XdgSystemLayout::new().map_err(|e| Unread::infra(e.to_string()))?;
        Ok(Cache::under(&layout, "specs"))
    }

    /// The cache of `kind` under `layout`'s cache directory.
    pub(crate) fn under(layout: &dyn SystemLayout, kind: &str) -> Cache {
        Cache { dir: layout.cache_dir().join(kind) }
    }

    pub(crate) fn path(&self, sha256: &str) -> PathBuf {
        self.dir.join(sha256)
    }

    /// The bytes held for `sha256`: only ones that still have that digest. Others are fetched again over them.
    pub(crate) fn get(&self, sha256: &str) -> Option<Vec<u8>> {
        std::fs::read(self.path(sha256)).ok().filter(|bytes| sha256_hex(bytes) == sha256)
    }

    pub(crate) fn put(&self, sha256: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
        let path = self.path(sha256);
        write_whole(&path, &self.dir.join(format!("{sha256}.{}.tmp", std::process::id())), bytes, Some(0o444))?;
        Ok(path)
    }

    /// The mark that a place gave these bytes for this page and version. Its name is all it says, and it only ever
    /// vouches: no mark means ask, so a pin is never wrong by what this cache remembers.
    fn mark(&self, pin: &Pin) -> Option<PathBuf> {
        let (page, version) = pin.version.as_ref()?;
        let of = sha256_hex(format!("{page}\0{version}").as_bytes());
        Some(self.dir.join(format!("{}.{}.checked", pin.sha256, short(&of))))
    }

    fn checked(&self, pin: &Pin) -> bool {
        self.mark(pin).is_some_and(|mark| mark.exists())
    }

    fn put_checked(&self, pin: &Pin) -> std::io::Result<()> {
        let Some(mark) = self.mark(pin) else { return Ok(()) };
        let tmp = mark.with_extension(format!("{}.tmp", std::process::id()));
        write_whole(&mark, &tmp, &[], Some(0o444))
    }
}

/// Leave each page readable at `<state>/specs/<address>`, so a person or an agent finds a spec by looking, and take
/// away the copy of a page no longer pinned. Nothing reads them back.
fn copies(home: &Home, pages: &[Page]) -> std::io::Result<()> {
    let dir = crate::var::dir(home)?.join("specs");
    let mut kept = BTreeSet::new();
    for page in pages {
        let path = dir.join(&page.address);
        if std::fs::read(&path).ok().as_deref() != Some(page.text.as_bytes()) {
            let tmp = dir.join(format!("{}.{}.tmp", page.address, std::process::id()));
            write_whole(&path, &tmp, page.text.as_bytes(), Some(0o444))?;
        }
        kept.insert(path);
    }
    prune(&dir, &kept)
}

fn prune(dir: &Path, kept: &BTreeSet<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() && !path.is_symlink() {
            prune(&path, kept)?;
        } else if !kept.contains(&path) && path.extension().is_none_or(|e| e != "tmp") {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// `prova specs fetch <sha256> [--page <id> --version <name> | --kept]`: the path of the checked copy of one version's bytes,
/// for a tool that shows a page's change. One reader of these bytes, so every caller judges them the same way.
pub(crate) fn fetch_subcommand(args: &[String]) -> std::process::ExitCode {
    const USAGE: &str = "usage: prova specs fetch <sha256> [--page <id> --version <name> | --kept]";
    if args.iter().any(|a| a == "-h" || a == "--help") {
        prova_core::outln!(
            "{USAGE}\n\nPrints the path of this machine's checked copy of a pinned page's bytes, fetching them with the\n\
             `fetch` commands of the manifest's `pinned` sources when it has none. Exit 0: the path. 1: that version\n\
             has other bytes, so the digest is wrong. 2: no place gave the bytes, which says nothing of the digest.\n\n\
             --kept asks instead whether the bytes are kept, of the commands that ask by `{{sha256}}` alone and never of\n\
             this machine's copy. Exit 0: `kept`, and by which. 1: `absent`, every one said it holds none, with the\n\
             source's `absent_code`. 2: `unread`, one couldn't say."
        );
        return std::process::ExitCode::SUCCESS;
    }
    let done = (|| -> Result<Option<String>, Unread> {
        let usage = |why: &str| Unread::config(format!("specs fetch: {why}\n{USAGE}"));
        let (mut sha256, mut said, mut kept) = (None, BTreeMap::new(), false);
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            match arg.as_str() {
                "--page" | "--version" => {
                    let value = rest.next().filter(|v| !v.is_empty() && !v.starts_with('-'));
                    said.insert(arg.as_str(), value.ok_or_else(|| usage(&format!("{arg} wants a value")))?.clone());
                }
                "--kept" => kept = true,
                digest if sha256.is_none() && is_sha256(digest) => sha256 = Some(digest.to_string()),
                other => return Err(usage(&format!("unexpected {other:?}"))),
            }
        }
        let sha256 = sha256.ok_or_else(|| usage("which bytes? 64 lowercase hex characters"))?;
        if said.len() == 1 {
            return Err(usage("--page and --version go together"));
        }
        if kept && !said.is_empty() {
            return Err(usage("--kept asks by digest alone, so it takes no --page or --version"));
        }
        let version = said.remove("--page").zip(said.remove("--version"));
        let Ok(home) = crate::resolve_home(None) else { return Ok(None) };
        let Ok(manifest) = crate::read_manifest(&home) else { return Ok(None) };
        if kept {
            return kept::said(&sha256, &manifest, &home.dir).map(Some);
        }
        let mut fetch: Vec<Vec<String>> = Vec::new();
        for source in manifest.specs.iter().flat_map(|s| &s.source) {
            let SpecSource::Pinned { fetch: commands, .. } = source else { continue };
            for command in commands {
                how(command).map_err(Unread::config)?;
                if !fetch.contains(command) {
                    fetch.push(command.clone());
                }
            }
        }
        let cache = Cache::of_this_host()?;
        let pin = Pin { address: "the page asked for".into(), sha256, version };
        let bytes = read(&cache, &pin, &fetch, &home.dir, &mut Checks::default())?;
        let path = cache.path(&pin.sha256);
        // Read but not kept (a full disk): there is no path to hand out.
        if cache.get(&pin.sha256).is_none() {
            cache.put(&pin.sha256, &bytes).map_err(|e| Unread::infra(format!("{}: {e}", path.display())))?;
        }
        Ok(Some(path.display().to_string()))
    })();
    match done {
        Ok(Some(said)) => {
            prova_core::outln!("{said}");
            std::process::ExitCode::SUCCESS
        }
        // Resolving the package said why.
        Ok(None) => crate::exit::config(),
        Err(e) => {
            prova_core::errln!("prova: {e}");
            e.code()
        }
    }
}
