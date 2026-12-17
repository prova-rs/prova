//! Claims — obligations that enter from outside prova, and the ledger that reconciles them.
//!
//! A `<!-- claim: id -->` anchor in prose is a deliberate act: *this sentence is normative and I
//! intend it to be proven*. That single act admits an obligation into the system from a design doc,
//! a README, anywhere. A proof discharges it with `covers = "path#id"`.
//!
//! `prova owed` answers the one question an agent orienting in a repo should ask — **what is owed
//! here?** — across every origin, because an answer that lives in two places has one that goes
//! stale. Open promises and unproven claims are the same kind of thing: work someone scoped and
//! nobody finished.
//!
//! Reported, never fatal — with two exceptions, both defects that make an anchor impossible to
//! trust rather than merely behind: a **duplicate id** (an ambiguous address nothing can discharge)
//! and a **malformed anchor** (the `claim:`/`backlog:` keyword is there, so the line means to be an
//! anchor, but it cannot be read — a no-id or a mistyped date). Both error, naming file and line,
//! because the alternative — silently treating the line as prose — is an obligation the author
//! wrote and then hunts for and cannot find.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

/// The two states of one prose obligation, distinguished only by the anchor's keyword.
///
/// `claim` is owed: it is reconciled, it can be bound by a proof, and an uncovered one reports as
/// `UNPROVEN`. `backlog` is the cold state of the very same thing — captured in place, but muted:
/// out of `owed`, never failing CI, invisible to an agent driving the doc. It is a not-yet-claim a
/// human promotes when its time comes. The two share one id namespace, so promotion is a keyword
/// flip in place (`prova backlog promote`) and a stray duplicate across the states is still caught.
///
/// The invariant that keeps the state machine legible: **only a claim can be bound.** A backlog
/// item is unbound by definition; a proof that `covers` one is pointing at something still cold,
/// and the ledger says so (`BACKLOGGED`) rather than silently discharging it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Claim,
    Backlog,
}

impl Kind {
    /// The anchor keyword — `claim` or `backlog` — as it appears after `<!--`.
    pub fn keyword(self) -> &'static str {
        match self {
            Kind::Claim => "claim",
            Kind::Backlog => "backlog",
        }
    }
}

/// A normative statement anchored in prose — a claim, or its cold-state counterpart, a backlog item.
#[derive(Debug, Clone)]
pub struct Claim {
    /// Which state this anchor is in: an owed `claim`, or a muted `backlog` item.
    pub kind: Kind,
    /// `path#id`, package-relative — the address a proof names in `covers`.
    pub address: String,
    pub file: PathBuf,
    pub line: usize,
    /// Short digest of the claim's normalized text — what a pinned binding compares against.
    pub digest: String,
    /// The anchor's properties — `key=value` tokens after the id, all optional
    /// (docs/design/lifecycle.md#anchor-records-when-it-was-captured). Two keys are BLESSED with
    /// semantics prova itself relies on: `recorded` (when the item was first written down —
    /// stamped by the capture tool, the ideal on every anchor) and `due` (a hard external
    /// deadline). Both are ISO-date validated at parse. Every other key is the author's own
    /// vocabulary, passed through verbatim to the reminder surface (`account.specs`) so workflows
    /// compose over properties prova has never heard of.
    pub props: BTreeMap<String, String>,
}

impl Claim {
    /// When the item was first written down (`recorded=YYYY-MM-DD`) — the blessed capture stamp.
    pub fn recorded(&self) -> Option<&str> {
        self.props.get("recorded").map(String::as_str)
    }

    /// The hard external deadline (`due=YYYY-MM-DD`), when one exists. Most items want no due
    /// date — age policies over `recorded` are the sliding window; `due` is for commitments.
    pub fn due(&self) -> Option<&str> {
        self.props.get("due").map(String::as_str)
    }
}

/// The prose an anchor labels: the lines under it, to the next blank line. A paragraph is what an
/// author thinks of as "the claim", and taking more would make every neighbouring edit churn.
fn claim_text(lines: &[&str], anchor_index: usize) -> String {
    lines.iter().skip(anchor_index + 1).take_while(|l| !l.trim().is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// Collapse whitespace before hashing.
///
/// A pin that fired when someone reflowed a paragraph would be switched off within a week, so
/// wrapping and indentation must not count. Case and punctuation DO count: "must" and "may" are
/// the whole content of a normative claim.
pub fn digest(text: &str) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut hasher = <Sha256 as Digest>::new();
    hasher.update(normalized.as_bytes());
    hex::encode(hasher.finalize())[..8].to_string()
}

/// Split `path#id@digest` into its address and pin. No `@` means an unpinned binding — bound, but
/// not watching the text.
pub fn split_pin(address: &str) -> (&str, Option<&str>) {
    match address.rsplit_once('@') {
        Some((addr, pin)) if !pin.is_empty() => (addr, Some(pin)),
        _ => (address, None),
    }
}

/// Every claim whose bare id matches `id` — the resolution behind `prova attest <id>`.
///
/// The full `path#id` address is a machine coordinate: an agent has it in its buffer, a human
/// does not. Ids are the memorable half, so a unique one resolves; the same id anchored in two
/// documents is legal, and then the caller gets the candidates, never a coin flip.
pub fn matching_id<'c>(claims: &'c [Claim], id: &str) -> Vec<&'c Claim> {
    let suffix = format!("#{id}");
    claims.iter().filter(|c| c.address.ends_with(&suffix)).collect()
}

/// The cold shelf: every backlog-state anchor, in scan order. The muted counterpart to the owed
/// claims `reconcile` reports — captured work a human has not yet decided to make active.
pub fn backlog(claims: &[Claim]) -> Vec<&Claim> {
    claims.iter().filter(|c| c.kind == Kind::Backlog).collect()
}

/// What the ledger found. Ordered worst-first so the actionable rows are read.
///
/// The tags are the negations of the lifecycle stages (docs/design/lifecycle.md), and one
/// grammar: past participles about the obligation. `DANGLING` and `UNPROVEN` are the two
/// directions of a broken link — a proof pointing at prose that is not there, and prose no proof
/// points at — and the earlier names (`UNBOUND` for the first) did not say which was which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Status {
    /// A line that means to be an anchor (the `claim:`/`backlog:` keyword is there) but cannot be
    /// read, or an id anchored twice in one file. Worst first: until it is fixed, whatever it
    /// meant to claim is claimed by nothing. `owed` names it and still answers for the rest.
    Malformed,
    /// A `covers` naming an address with no anchor. Two situations produce this — prose not
    /// written yet, and prose deleted once the proof captured the contract — and the remedies
    /// differ, so the message names both rather than guessing.
    Dangling,
    /// A `covers` naming an anchor that is still in `backlog` state. The address resolves, but a
    /// backlog item is unbound by definition — the proof is trying to discharge something nobody
    /// has promoted to a claim yet. The remedy is one keyword: `prova backlog promote <id>`.
    Backlogged,
    /// An anchored claim nothing covers. The intake half: an obligation with no proof.
    Unproven,
    /// A pinned claim whose text changed. The drift that keeps everything green: the anchor still
    /// resolves and the proof still passes, but the claim now says something the proof may not
    /// check. Only the text can catch it.
    Stale,
    /// A claim the last run held back by its host alone: a `requires` it answered no to, a switch
    /// not thrown (docs/plans/attest-gated-claims.md). A gate may accept it per run; this row keeps
    /// "nobody runs this anywhere" on the ledger. Read from the record, never evaluated.
    Gated,
    /// A proof authored ahead of its implementation — flagged `promises`, not yet kept.
    Promised,
}

impl Status {
    pub fn tag(self) -> &'static str {
        match self {
            Status::Malformed => "MALFORMED",
            Status::Dangling => "DANGLING",
            Status::Backlogged => "BACKLOGGED",
            Status::Unproven => "UNPROVEN",
            Status::Stale => "STALE",
            Status::Gated => "GATED",
            Status::Promised => "PROMISED",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Owed {
    pub status: Status,
    /// Where the obligation lives: a claim address, or the proof's node path.
    pub subject: String,
    /// The reason, remedy, or claim text — whatever the reader needs next.
    pub detail: String,
}

#[derive(Debug)]
pub enum ClaimError {
    /// Same id twice in one file. Errors, because the address it forms cannot be discharged.
    Duplicate {
        id: String,
        file: PathBuf,
        first: usize,
        again: usize,
    },
    /// A line that is clearly an anchor attempt — the `claim:` / `backlog:` keyword is there — but
    /// cannot be read (no id, a mistyped date, trailing junk). Errors rather than silently becoming
    /// prose: an author who wrote `<!-- backlog: … -->` expects it to appear, so a mistake must say
    /// why, not vanish into a thing they hunt for and cannot find.
    Malformed {
        file: PathBuf,
        line: usize,
        reason: String,
    },
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// A declared source that is not there. Red, never skipped: a repository that loses its docs
    /// must not pass a gate that reads them as "no claims declared".
    Missing {
        path: PathBuf,
    },
}

impl std::fmt::Display for ClaimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClaimError::Duplicate { id, file, first, again } => write!(
                f,
                "duplicate claim id '{id}' in {} (lines {first} and {again}) — an ambiguous \
                 address cannot be discharged by anything; rename one",
                file.display()
            ),
            ClaimError::Malformed { file, line, reason } => {
                write!(f, "malformed anchor at {}:{} — {reason}", file.display(), line)
            }
            ClaimError::Io { path, source } => {
                write!(f, "reading {}: {source}", path.display())
            }
            ClaimError::Missing { path } => write!(
                f,
                "declared spec source `{}` does not exist: restore it, or remove its [[specs.source]] entry",
                path.display()
            ),
        }
    }
}

/// Scan the configured docs for anchors.
///
/// The anchor is an HTML comment so it renders as nothing: prose carrying a machine-readable
/// obligation must still read as prose, or authors stop writing it.
pub fn scan(root: &Path, docs: &[String]) -> Result<Vec<Claim>, ClaimError> {
    let mut claims = Vec::new();
    let mut problems = Vec::new();
    collect(root, docs, &mut claims, &mut problems)?;
    match problems.into_iter().next() {
        Some(first) => Err(first),
        None => Ok(claims),
    }
}

/// [`scan`] for the report verbs (`owed`, `evidence`): an unreadable anchor or a duplicate id is
/// handed back as a `MALFORMED` row, and every other anchor is still read. One bad line must not
/// silence a whole project's account; the gate (`attest`) keeps the strict [`scan`]. An unreadable
/// file is still an error: that is the environment, not an anchor.
pub fn scan_reporting(root: &Path, docs: &[String]) -> Result<(Vec<Claim>, Vec<Owed>), ClaimError> {
    let mut claims = Vec::new();
    let mut problems = Vec::new();
    collect(root, docs, &mut claims, &mut problems)?;
    Ok((claims, malformed(problems)))
}

/// One page's text, and the address its claims take (`<address>#<id>`): a spec whose bytes are no file in the package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub address: String,
    pub text: String,
}

/// [`scan`] over `pages`.
pub fn scan_pages(pages: &[Page]) -> Result<Vec<Claim>, ClaimError> {
    let (claims, problems) = collect_pages(pages);
    match problems.into_iter().next() {
        Some(first) => Err(first),
        None => Ok(claims),
    }
}

/// [`scan_reporting`] over `pages`.
pub fn scan_pages_reporting(pages: &[Page]) -> (Vec<Claim>, Vec<Owed>) {
    let (claims, problems) = collect_pages(pages);
    (claims, malformed(problems))
}

fn collect_pages(pages: &[Page]) -> (Vec<Claim>, Vec<ClaimError>) {
    let (mut claims, mut problems) = (Vec::new(), Vec::new());
    for page in pages {
        collect_text(PathBuf::from(&page.address), &page.text, &mut claims, &mut problems);
    }
    (claims, problems)
}

/// Each unreadable anchor as its `MALFORMED` row.
fn malformed(problems: Vec<ClaimError>) -> Vec<Owed> {
    problems
        .into_iter()
        .map(|p| match p {
            ClaimError::Malformed { ref file, line, ref reason } => Owed {
                status: Status::Malformed,
                subject: format!("{}:{line}", file.display()),
                detail: reason.clone(),
            },
            ClaimError::Duplicate { ref file, again, .. } => Owed {
                status: Status::Malformed,
                subject: format!("{}:{again}", file.display()),
                detail: p.to_string(),
            },
            ClaimError::Missing { ref path } => {
                Owed { status: Status::Malformed, subject: path.display().to_string(), detail: p.to_string() }
            }
            ClaimError::Io { .. } => unreachable!("collect returns Io as its error"),
        })
        .collect()
}

fn collect(
    root: &Path,
    docs: &[String],
    claims: &mut Vec<Claim>,
    problems: &mut Vec<ClaimError>,
) -> Result<(), ClaimError> {
    for entry in docs {
        let path = root.join(entry);
        if path.is_dir() {
            collect_dir(root, &path, claims, problems)?;
        } else if path.exists() {
            collect_file(root, &path, claims, problems)?;
        } else {
            // A row, not a hard stop: the report verbs still read every other source, and the
            // gate (`attest`, strict `scan`) refuses on it.
            problems.push(ClaimError::Missing { path: PathBuf::from(entry) });
        }
    }
    Ok(())
}

fn collect_dir(
    root: &Path,
    dir: &Path,
    out: &mut Vec<Claim>,
    problems: &mut Vec<ClaimError>,
) -> Result<(), ClaimError> {
    let entries = std::fs::read_dir(dir).map_err(|source| ClaimError::Io { path: dir.to_path_buf(), source })?;
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_dir(root, &path, out, problems)?;
        } else if path.extension().is_some_and(|e| e == "md" || e == "markdown") {
            collect_file(root, &path, out, problems)?;
        }
    }
    Ok(())
}

fn collect_file(
    root: &Path,
    path: &Path,
    out: &mut Vec<Claim>,
    problems: &mut Vec<ClaimError>,
) -> Result<(), ClaimError> {
    let text = std::fs::read_to_string(path).map_err(|source| ClaimError::Io { path: path.to_path_buf(), source })?;
    collect_text(path.strip_prefix(root).unwrap_or(path).to_path_buf(), &text, out, problems);
    Ok(())
}

/// The anchors of one doc's `text`, addressed by `relative`.
fn collect_text(relative: PathBuf, text: &str, out: &mut Vec<Claim>, problems: &mut Vec<ClaimError>) {
    let all: Vec<&str> = text.lines().collect();
    // One namespace across both states: an id anchored twice is ambiguous whether the second is a
    // claim or a backlog item, so the duplicate check spans them. It is also what makes promotion a
    // safe in-place flip — the id is the identity, the keyword is only the state.
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    // Inside a fenced code block, a line is an example, never an anchor (D m/11855): a doc that
    // teaches the anchor rule shows the wrong shape in a fence, and that must not turn a project red.
    // A fence still open at the end hides every anchor below it, so it is said, never silent (D m/11902).
    let mut fence: Option<(char, usize, usize)> = None;
    for (index, line) in text.lines().enumerate() {
        let line_no = index + 1;
        if let Some((ch, run, rest)) = fence_marker(line) {
            match fence {
                None => fence = Some((ch, run, line_no)),
                Some((open, len, _)) if open == ch && run >= len && rest.trim().is_empty() => fence = None,
                Some(_) => {}
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        let (kind, id, props) = match parse_anchor(line) {
            Anchor::Prose => continue,
            Anchor::Malformed(reason) => {
                problems.push(ClaimError::Malformed { file: relative.clone(), line: line_no, reason });
                continue;
            }
            Anchor::Found { kind, id, props } => (kind, id, props),
        };
        if let Some(&first) = seen.get(&id) {
            problems.push(ClaimError::Duplicate { id, file: relative.clone(), first, again: line_no });
            continue;
        }
        out.push(Claim {
            kind,
            address: format!("{}#{id}", relative.display()),
            file: relative.clone(),
            line: line_no,
            digest: digest(&claim_text(&all, index)),
            props,
        });
        seen.insert(id, line_no);
    }
    if let Some((ch, _, opened)) = fence {
        let mark: String = std::iter::repeat_n(ch, 3).collect();
        problems.push(ClaimError::Malformed {
            file: relative.clone(),
            line: opened,
            reason: format!(
                "the {mark} fence opened at line {opened} never closes, so no anchor after it is read: \
                 close it, or remove a stray {mark}"
            ),
        });
    }
}

/// A fence line (CommonMark's ``` or ~~~, three or more, after any indent): its character, its run, and
/// what follows the run (an info string on an opening fence; nothing on a closing one).
fn fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let body = line.trim_start_matches(' ');
    // Four or more spaces is indented code, never a fence.
    if line.len() - body.len() >= 4 {
        return None;
    }
    let ch = body.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = body.chars().take_while(|c| *c == ch).count();
    let rest = &body[run..];
    // A backtick fence's info string holds no backtick (inline code like ```x``` is no fence).
    (run >= 3 && !(ch == '`' && rest.contains('`'))).then_some((ch, run, rest))
}

/// An anchor written after prose on its line (`…its marker. <!-- claim: id -->`) is the author
/// meaning an anchor, but it is not one: the line is prose. Said Malformed, never left invisible,
/// so a `covers` naming it never reads as a bare DANGLING (substrate red e538fc9a, C's
/// ASYNCIFICATION.md:433). A mention inside a code span (`` `<!-- claim: id -->` ``, as the docs
/// that teach the grammar write it) is prose and stays so: only an anchor opened outside backticks
/// counts.
fn trailing_anchor(line: &str) -> Option<String> {
    for kw in ["claim:", "backlog:"] {
        let mut from = 0;
        while let Some(at) = line[from..].find("<!--").map(|i| from + i) {
            from = at + 4;
            let outside_code = line[..at].matches('`').count().is_multiple_of(2);
            if outside_code && line[from..].trim_start().starts_with(kw) {
                return Some(format!(
                    "`{kw}` anchor must start its line — put `<!--` on a line of its own, above the \
                     prose it anchors (after other text, it is read as prose and never registers)"
                ));
            }
        }
    }
    None
}

/// What one line is, read as an anchor.
enum Anchor {
    /// No `claim:`/`backlog:` keyword — ordinary prose, and it must stay invisible.
    Prose,
    /// A well-formed anchor: `<!-- claim: id -->`, optionally with `key=value` properties —
    /// `<!-- backlog: id recorded=2026-08-11 due=2027-01-01 -->`.
    Found { kind: Kind, id: String, props: BTreeMap<String, String> },
    /// The keyword is there, so the line MEANS to be an anchor, but it cannot be read — with why.
    Malformed(String),
}

/// Read a line as an anchor. The keyword (`claim:`/`backlog:`) is the line of intent: without it,
/// the line is prose and stays invisible; WITH it, a mistake is reported (`Malformed`), never
/// silently dropped. Tolerant of spacing, strict about shape: an id, then zero or more
/// `key=value` properties — named, because the bare date this grammar once carried could never
/// say whether it meant recorded-on or due-by, and a slot that cannot answer that is worse than
/// no slot (docs/design/lifecycle.md#anchor-records-when-it-was-captured).
fn parse_anchor(line: &str) -> Anchor {
    let Some(rest) = line.trim().strip_prefix("<!--").map(str::trim_start) else {
        return trailing_anchor(line).map_or(Anchor::Prose, Anchor::Malformed);
    };
    let (kind, rest) = if let Some(rest) = rest.strip_prefix("claim:") {
        (Kind::Claim, rest)
    } else if let Some(rest) = rest.strip_prefix("backlog:") {
        (Kind::Backlog, rest)
    } else {
        return Anchor::Prose; // an HTML comment, but not an anchor keyword
    };
    // Past the keyword, the author meant an anchor — every failure from here is Malformed, not Prose.
    let kw = kind.keyword();
    let Some(body) = rest.trim_start().strip_suffix("-->").map(str::trim) else {
        if rest.contains("-->") {
            return Anchor::Malformed(format!(
                "`{kw}:` anchor must end its line — move the text after `-->` to the next line \
                 (the claim's prose follows its anchor)"
            ));
        }
        return Anchor::Malformed(format!("`{kw}:` anchor is not closed with `-->` on this line"));
    };
    let mut parts = body.split_whitespace();
    let Some(id) = parts.next() else {
        return Anchor::Malformed(format!("`{kw}:` has no id — write `<!-- {kw}: some-id -->`"));
    };
    let mut props: BTreeMap<String, String> = BTreeMap::new();
    for tok in parts {
        let Some((key, value)) = tok.split_once('=') else {
            if valid_iso_date(tok) {
                return Anchor::Malformed(format!(
                    "a bare date after the id `{id}` no longer means anything — name it: \
                     `recorded={tok}` (when the item was captured) or `due={tok}` (a hard \
                     deadline)"
                ));
            }
            return Anchor::Malformed(format!(
                "unexpected {tok:?} — after the id, an anchor carries `key=value` properties \
                 (e.g. `recorded=2026-08-11`), nothing bare"
            ));
        };
        if key.is_empty() || value.is_empty() {
            return Anchor::Malformed(format!("property {tok:?} — both halves of `key=value` are required"));
        }
        if matches!(key, "recorded" | "due") && !valid_iso_date(value) {
            return Anchor::Malformed(format!(
                "`{key}={value}` — `{key}` is a blessed property and its value must be a real \
                 YYYY-MM-DD date"
            ));
        }
        if props.insert(key.to_string(), value.to_string()).is_some() {
            return Anchor::Malformed(format!("property `{key}` appears twice — one value per key"));
        }
    }
    Anchor::Found { kind, id: id.to_string(), props }
}

/// A strict `YYYY-MM-DD` check: exact shape plus plausible month/day ranges, no date crate. The
/// reminder condition does the real calendar arithmetic against `now`; here we only refuse an
/// obviously malformed date so a typo does not silently ride along as a deadline.
fn valid_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let digits = |r: &[u8]| r.iter().all(u8::is_ascii_digit);
    if !(digits(&b[0..4]) && digits(&b[5..7]) && digits(&b[8..10])) {
        return false;
    }
    let month: u32 = s[5..7].parse().unwrap_or(0);
    let day: u32 = s[8..10].parse().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

/// The external schemes prova reads in `covers` (`jira:PROVA-142`): an address in one is opaque,
/// owed to no local prose. Any other `scheme:x` names nothing prova can read, so it backs nothing.
pub const EXTERNAL_SCHEMES: &[&str] = &["jira", "junit", "http", "https", "github"];

/// The scheme of an external-looking address (`x:y`, no `#`) that is none of [`EXTERNAL_SCHEMES`].
pub fn unknown_scheme(raw: &str) -> Option<&str> {
    if raw.contains('#') {
        return None;
    }
    let (scheme, _) = raw.split_once(':')?;
    (!EXTERNAL_SCHEMES.contains(&scheme)).then_some(scheme)
}

/// Reconcile anchors against what the proofs claim to discharge.
pub fn reconcile(claims: &[Claim], proofs: &[crate::ProofObligation]) -> Vec<Owed> {
    let mut owed = Vec::new();

    for proof in proofs {
        for raw in &proof.covers {
            // External addresses (`jira:PROVA-142`) are opaque to this pass — unresolvable is not
            // unbound, and reporting one as the other would send an agent hunting for prose that
            // was never supposed to be local.
            if raw.contains(':') && !raw.contains('#') {
                if let Some(scheme) = unknown_scheme(raw) {
                    owed.push(Owed {
                        status: Status::Dangling,
                        subject: raw.to_string(),
                        detail: format!(
                            "{} covers it, but `{scheme}:` is no scheme prova reads ({}) and it names no \
                             claim (`doc.md#id`)",
                            proof.path,
                            EXTERNAL_SCHEMES.join(", ")
                        ),
                    });
                }
                continue;
            }
            let (address, pin) = split_pin(raw);
            let Some(claim) = claims.iter().find(|c| c.address == address) else {
                owed.push(Owed {
                    status: Status::Dangling,
                    subject: address.to_string(),
                    detail: format!(
                        "{} covers it, but no anchor exists — write the prose, or retire the \
                         reference into `proves`",
                        proof.path
                    ),
                });
                continue;
            };
            // Only a claim can be bound. The anchor resolves, but it is still in backlog state —
            // the proof is discharging something nobody promoted to a claim yet. Report it rather
            // than treat a cold item as covered; the remedy is one keyword.
            if claim.kind == Kind::Backlog {
                owed.push(Owed {
                    status: Status::Backlogged,
                    subject: address.to_string(),
                    detail: format!(
                        "{} covers it, but it is still a backlog item — `prova backlog promote {}` \
                         to make it a claim a proof can discharge",
                        proof.path,
                        address.rsplit('#').next().unwrap_or(address),
                    ),
                });
                continue;
            }
            // A pin is opt-in per binding: unpinned bindings are bound but not watching the text,
            // so a wording change on a claim whose exact phrasing is not the contract costs
            // nobody a re-confirmation.
            if pin.is_some_and(|pin| pin != claim.digest) {
                owed.push(Owed {
                    status: Status::Stale,
                    subject: address.to_string(),
                    detail: format!(
                        "the claim's text changed since {} pinned it — re-read it and confirm the \
                         proof still discharges it, then `prova owed --pin`",
                        proof.path
                    ),
                });
            }
        }
        if let Some(reason) = &proof.promises {
            owed.push(Owed { status: Status::Promised, subject: proof.path.clone(), detail: reason.clone() });
        }
    }

    // Backlog items are muted: a cold item is not owed, so it never enters this pass. That muting
    // is the whole point — a bug or half-formed spec can be parked in a doc being actively driven
    // without adding to what that doc owes right now.
    for claim in claims.iter().filter(|c| c.kind == Kind::Claim) {
        let covered = proofs.iter().any(|p| p.covers.iter().any(|a| split_pin(a).0 == claim.address));
        if !covered {
            owed.push(Owed {
                status: Status::Unproven,
                subject: claim.address.clone(),
                detail: format!("{}:{} — no proof covers it", claim.file.display(), claim.line),
            });
        }
    }

    owed.sort_by(|a, b| a.status.cmp(&b.status).then(a.subject.cmp(&b.subject)));
    owed
}

/// Write the current digest onto every unpinned binding in `files`, and refresh any pin whose
/// claim has since been edited.
///
/// The pin is written by the tool, into the proof source. A digest a human types is one nobody
/// verifies; a digest in a lockfile is invisible in review. In the source it shows up in the diff
/// as "this claim's text changed and someone re-accepted it" — which is exactly the signal a
/// reviewer wants, and is worth the churn it costs.
pub fn pin(files: &[PathBuf], claims: &[Claim]) -> Result<usize, ClaimError> {
    let mut pinned = 0;
    for file in files {
        let text = std::fs::read_to_string(file).map_err(|source| ClaimError::Io { path: file.clone(), source })?;
        let mut updated = text.clone();
        for claim in claims {
            // Quoted so one address cannot match inside a longer one (`#claim` in `#claim-2`).
            for quote in ['"', '\''] {
                let bare = format!("{quote}{}{quote}", claim.address);
                let want = format!("{quote}{}@{}{quote}", claim.address, claim.digest);
                if updated.contains(&bare) {
                    updated = updated.replace(&bare, &want);
                    continue;
                }
                // An existing pin on this address, stale or not, is replaced wholesale.
                let prefix = format!("{quote}{}@", claim.address);
                if let Some(at) = updated.find(&prefix) {
                    let rest = &updated[at + prefix.len()..];
                    if let Some(end) = rest.find(quote) {
                        let old = &updated[at..at + prefix.len() + end + 1];
                        updated = updated.replace(old, &want);
                    }
                }
            }
        }
        if updated != text {
            std::fs::write(file, &updated).map_err(|source| ClaimError::Io { path: file.clone(), source })?;
            pinned += 1;
        }
    }
    Ok(pinned)
}

/// Promote a backlog item to a claim in place: flip `<!-- backlog: id -->` to `<!-- claim: id -->`
/// on its own line. The id and the prose beneath it do not move — only the state changes, so the
/// diff reads as exactly what happened, and the address a future proof will name is already the one
/// the reader sees. Demotion (claim → backlog) is the inverse and deliberately not offered here: it
/// is only safe when nothing binds the claim, a check that belongs to the caller with the proofs in
/// hand, not to a keyword flip that cannot see them.
pub fn promote(claim: &Claim, root: &Path) -> Result<(), ClaimError> {
    let path = root.join(&claim.file);
    let text = std::fs::read_to_string(&path).map_err(|source| ClaimError::Io { path: path.clone(), source })?;
    // Rewrite by line, preserving every other byte — split_inclusive keeps line endings and any
    // missing trailing newline, so a promotion never reflows or reformats the surrounding document.
    let idx = claim.line.saturating_sub(1);
    let mut out = String::with_capacity(text.len());
    for (i, segment) in text.split_inclusive('\n').enumerate() {
        if i == idx {
            out.push_str(&segment.replacen("backlog:", "claim:", 1));
        } else {
            out.push_str(segment);
        }
    }
    std::fs::write(&path, &out).map_err(|source| ClaimError::Io { path, source })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(line: &str) -> Option<(Kind, String, BTreeMap<String, String>)> {
        match parse_anchor(line) {
            Anchor::Found { kind, id, props } => Some((kind, id, props)),
            _ => None,
        }
    }

    fn props(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }
    fn is_prose(line: &str) -> bool {
        matches!(parse_anchor(line), Anchor::Prose)
    }
    fn is_malformed(line: &str) -> bool {
        matches!(parse_anchor(line), Anchor::Malformed(_))
    }

    // --- reconcile ------------------------------------------------------------------------
    //
    // What `prova owed` reports, and therefore what a human believes is still outstanding. Every
    // branch below is a way for the ledger to be confidently wrong rather than loud: a covered
    // claim reported as unproven sends someone to write a proof that exists, and — the expensive
    // direction — an unproven claim omitted reads as discharged when nothing tests it.

    fn claim_at(kind: Kind, address: &str, digest: &str) -> Claim {
        Claim {
            kind,
            address: address.to_string(),
            file: PathBuf::from(address.split('#').next().unwrap_or(address)),
            line: 3,
            digest: digest.to_string(),
            props: BTreeMap::new(),
        }
    }

    fn proof(path: &str, covers: &[&str]) -> crate::ProofObligation {
        crate::ProofObligation {
            path: path.to_string(),
            promises: None,
            covers: covers.iter().map(|c| c.to_string()).collect(),
            package: None,
        }
    }

    fn statuses(owed: &[Owed]) -> Vec<(Status, &str)> {
        owed.iter().map(|o| (o.status, o.subject.as_str())).collect()
    }

    /// The two directions of a broken link, which is why they are separate statuses: a proof
    /// pointing at prose that is not there, and prose no proof points at.
    #[test]
    fn a_cover_without_an_anchor_dangles_and_an_anchor_without_a_cover_is_unproven() {
        let claims = vec![claim_at(Kind::Claim, "docs/a.md#kept", "d1")];
        let proofs = vec![proof("proofs/x.lua", &["docs/a.md#absent"])];

        let owed = reconcile(&claims, &proofs);
        assert_eq!(
            statuses(&owed),
            vec![(Status::Dangling, "docs/a.md#absent"), (Status::Unproven, "docs/a.md#kept"),]
        );
        assert!(owed[0].detail.contains("proofs/x.lua"), "the dangling row names the proof");
        assert!(owed[1].detail.contains("no proof covers it"));
    }

    /// A claim a proof covers is discharged and must NOT appear. This is the assertion that fails
    /// if the match ever drifts (an address compared with a pin still attached, say) — the whole
    /// ledger would then report every bound claim as unproven at once.
    #[test]
    fn a_covered_claim_is_not_owed() {
        let claims = vec![claim_at(Kind::Claim, "docs/a.md#bound", "d1")];
        let proofs = vec![proof("proofs/x.lua", &["docs/a.md#bound"])];
        assert!(reconcile(&claims, &proofs).is_empty());

        // …including when the binding carries a pin that still matches the claim's text.
        let pinned = vec![proof("proofs/x.lua", &["docs/a.md#bound@d1"])];
        assert!(reconcile(&claims, &pinned).is_empty(), "a matching pin is not an obligation");
    }

    /// An external address is opaque, not unbound. Reporting `jira:PROVA-142` as dangling would
    /// send an agent hunting for local prose that was never supposed to exist.
    #[test]
    fn an_external_address_is_skipped_rather_than_reported_as_dangling() {
        let proofs = vec![proof("proofs/x.lua", &["jira:PROVA-142", "https://example.test/spec"])];
        assert!(reconcile(&[], &proofs).is_empty());

        // The discriminator is the `#`: an address carrying one is local, even with a scheme-like
        // prefix, so it is still reconciled rather than waved through.
        let local = vec![proof("proofs/x.lua", &["pkg:docs/a.md#id"])];
        assert_eq!(statuses(&reconcile(&[], &local)), vec![(Status::Dangling, "pkg:docs/a.md#id")]);
    }

    /// A backlog item is muted in BOTH directions: covering one is reported (a proof cannot
    /// discharge what nobody promoted), and an uncovered one is silent (a parked item is not
    /// owed). The muting is the point — half-formed work can be parked in a doc under active
    /// development without inflating what that doc owes today.
    #[test]
    fn a_backlog_item_is_muted_when_uncovered_and_reported_when_covered() {
        let claims = vec![claim_at(Kind::Backlog, "docs/a.md#parked", "d1")];
        assert!(reconcile(&claims, &[]).is_empty(), "a cold item is not owed");

        let owed = reconcile(&claims, &[proof("proofs/x.lua", &["docs/a.md#parked"])]);
        assert_eq!(statuses(&owed), vec![(Status::Backlogged, "docs/a.md#parked")]);
        assert!(
            owed[0].detail.contains("prova backlog promote parked"),
            "the remedy names the BARE id, not the address: {}",
            owed[0].detail
        );
    }

    /// Pinning is opt-in per binding, so a wording change costs a re-confirmation only where the
    /// author asked for one. A pin that fired on every binding would make ordinary prose edits
    /// re-confirm the whole suite; one that never fired would silently drop the guarantee.
    #[test]
    fn a_stale_pin_is_reported_and_an_unpinned_binding_is_not() {
        let claims = vec![claim_at(Kind::Claim, "docs/a.md#watched", "current")];

        let stale = reconcile(&claims, &[proof("proofs/x.lua", &["docs/a.md#watched@older"])]);
        assert_eq!(statuses(&stale), vec![(Status::Stale, "docs/a.md#watched")]);
        assert!(stale[0].detail.contains("prova owed --pin"), "the row names its remedy");

        let unpinned = reconcile(&claims, &[proof("proofs/x.lua", &["docs/a.md#watched"])]);
        assert!(unpinned.is_empty(), "an unpinned binding does not watch the text");
    }

    /// An open promise is owed against the PROOF, not against a claim — it is the one row whose
    /// subject is a node path, and it rides alongside whatever its covers produced.
    #[test]
    fn a_promise_is_owed_against_the_proof_that_made_it() {
        let mut p = proof("proofs/x.lua", &[]);
        p.promises = Some("the retry path is not covered yet".to_string());

        let owed = reconcile(&[], &[p]);
        assert_eq!(statuses(&owed), vec![(Status::Promised, "proofs/x.lua")]);
        assert_eq!(owed[0].detail, "the retry path is not covered yet");
    }

    /// Worst-first, then by subject: the rows are read top-down and truncated by whoever is
    /// reading, so the order decides what gets acted on.
    #[test]
    fn rows_are_ordered_worst_first_then_by_subject() {
        let claims = vec![
            claim_at(Kind::Claim, "docs/a.md#unproven-b", "d"),
            claim_at(Kind::Claim, "docs/a.md#unproven-a", "d"),
            claim_at(Kind::Claim, "docs/a.md#pinned", "current"),
        ];
        let mut promising = proof("proofs/z.lua", &["docs/a.md#pinned@stale"]);
        promising.promises = Some("open".to_string());
        let proofs = vec![proof("proofs/x.lua", &["docs/a.md#missing"]), promising];

        assert_eq!(
            statuses(&reconcile(&claims, &proofs)),
            vec![
                (Status::Dangling, "docs/a.md#missing"),
                (Status::Unproven, "docs/a.md#unproven-a"),
                (Status::Unproven, "docs/a.md#unproven-b"),
                (Status::Stale, "docs/a.md#pinned"),
                (Status::Promised, "proofs/z.lua"),
            ]
        );
    }

    #[test]
    fn an_anchor_is_recognised_regardless_of_spacing() {
        assert_eq!(ids("<!-- claim: busy-not-absent -->"), Some((Kind::Claim, "busy-not-absent".into(), props(&[]))));
        assert_eq!(ids("<!--claim:tight-->"), Some((Kind::Claim, "tight".into(), props(&[]))));
        assert_eq!(ids("   <!-- claim: indented -->  "), Some((Kind::Claim, "indented".into(), props(&[]))));
    }

    #[test]
    fn a_backlog_anchor_is_the_same_shape_with_a_different_keyword() {
        assert_eq!(ids("<!-- backlog: flaky-teardown -->"), Some((Kind::Backlog, "flaky-teardown".into(), props(&[]))));
        assert_eq!(ids("<!--backlog:tight-->"), Some((Kind::Backlog, "tight".into(), props(&[]))));
    }

    /// The property grammar: named `key=value` tokens, blessed dates validated, custom keys
    /// verbatim — and the bare date the grammar once carried is a TAUGHT refusal, because a slot
    /// that cannot say recorded-or-due is worse than no slot.
    #[test]
    fn an_anchor_carries_named_properties() {
        assert_eq!(
            ids("<!-- backlog: flaky-teardown recorded=2026-08-11 -->"),
            Some((Kind::Backlog, "flaky-teardown".into(), props(&[("recorded", "2026-08-11")])))
        );
        assert_eq!(
            ids("<!-- claim: never-preempt recorded=2026-08-11 due=2026-12-31 owner=jimmie -->"),
            Some((
                Kind::Claim,
                "never-preempt".into(),
                props(&[("recorded", "2026-08-11"), ("due", "2026-12-31"), ("owner", "jimmie")])
            ))
        );
        // The old positional date is refused BY NAME, teaching both spellings.
        let Anchor::Malformed(why) = parse_anchor("<!-- backlog: id 2026-09-01 -->") else {
            panic!("a bare date must be malformed now");
        };
        assert!(why.contains("recorded=2026-09-01") && why.contains("due=2026-09-01"), "{why}");
    }

    #[test]
    fn an_anchor_followed_by_prose_says_it_must_end_its_line() {
        let line = "<!-- claim: x --> A stream append may carry";
        let Anchor::Malformed(why) = parse_anchor(line) else {
            panic!("an anchor with prose after it on its line must be malformed");
        };
        assert!(why.contains("must end its line"), "{why}");
        let Anchor::Malformed(why) = parse_anchor("<!-- claim: x") else { panic!("unclosed") };
        assert!(why.contains("not closed"), "{why}");
    }

    /// Substrate red e538fc9a: an anchor after prose on its line was read as prose, so the `covers`
    /// naming it said DANGLING with no word of why. It is Malformed now, naming the fix; a mention
    /// in a code span (how the grammar is taught) stays prose.
    #[test]
    fn an_anchor_after_prose_says_it_must_start_its_line() {
        for line in [
            "   newer take or clears its marker. <!-- claim: an-ack-lands-only-on-the-take-it-names -->",
            "- an item <!-- backlog: later-thing recorded=2026-11-14 -->",
            "a `quoted` word, then <!--claim: x -->",
        ] {
            let Anchor::Malformed(why) = parse_anchor(line) else {
                panic!("an anchor after prose must be malformed: {line}");
            };
            assert!(why.contains("must start its line"), "{why}");
        }
        for line in [
            "A `<!-- claim: id -->` anchor is a deliberate act",
            "anchor it `<!-- backlog: id -->` instead.",
            "an html comment <!-- not an anchor --> in prose",
        ] {
            assert!(matches!(parse_anchor(line), Anchor::Prose), "must stay prose: {line}");
        }
    }

    /// D m/11855: a fenced example is never an anchor, in either rule. A doc teaching the anchor
    /// rule shows the wrong shape (`- item <!-- claim: x -->`) and a right one in a fence; neither
    /// registers, neither is Malformed, and an anchor after the fence closes reads as ever. A longer
    /// closing run closes; a ``` inside a ~~~ fence does not.
    #[test]
    fn a_fenced_example_is_never_an_anchor() {
        let root = crate::engine::make_tempdir().unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(
            root.join("docs/guide.md"),
            "# Guide\n\n```md\n- item <!-- claim: wrong-shape -->\n<!-- claim: shown-not-owed -->\n```\n\n\
             ~~~\n```\n<!-- claim: still-fenced -->\n~~~~\n\n<!-- claim: real-one -->\nThe real claim.\n",
        )
        .unwrap();
        let (claims, owed) = scan_reporting(&root, &["docs".to_string()]).unwrap();
        let found: Vec<&str> = claims.iter().map(|c| c.address.as_str()).collect();
        assert_eq!(found, ["docs/guide.md#real-one"], "only the anchor outside every fence registers");
        assert!(owed.is_empty(), "a fenced wrong shape is not Malformed: {owed:?}");
    }

    /// D m/11902: a fence that never closes hides every anchor below it, so it is said as Malformed at
    /// the line that opened it, never a silent loss. Indented four spaces, or ```inline``` code, is no
    /// fence at all, so the anchors around it read as ever.
    #[test]
    fn an_unclosed_fence_is_said_never_a_silent_loss() {
        let root = crate::engine::make_tempdir().unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(
            root.join("docs/open.md"),
            "<!-- claim: before -->\nRead.\n\n    ```\nindented code, no fence\n\nuse ```inline``` here\n\
             <!-- claim: middle -->\nRead too.\n\n```\n<!-- claim: hidden -->\nnever closed\n",
        )
        .unwrap();
        let (claims, owed) = scan_reporting(&root, &["docs".to_string()]).unwrap();
        let found: Vec<&str> = claims.iter().map(|c| c.address.as_str()).collect();
        assert_eq!(found, ["docs/open.md#before", "docs/open.md#middle"]);
        let said = format!("{owed:?}");
        assert!(owed.len() == 1 && said.contains("fence opened at line 11 never closes"), "{said}");
    }

    /// A's m/9104 and m/9196: one bad anchor refused `prova owed` for a whole project for a day.
    /// The report scan names it and still reads every other anchor; the strict scan still refuses.
    #[test]
    fn a_malformed_anchor_is_named_and_the_rest_still_answer() {
        let root = crate::engine::make_tempdir().unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(
            root.join("docs/a.md"),
            "<!-- claim: before -->\nprose\n\n<!-- claim: bad --> prose on its line\n\n\
             <!-- claim: after -->\nprose\n\n<!-- claim: before -->\nagain\n",
        )
        .unwrap();
        let docs = vec!["docs".to_string()];
        let (claims, rows) = scan_reporting(&root, &docs).unwrap();
        let ids: Vec<&str> = claims.iter().map(|c| c.address.as_str()).collect();
        assert_eq!(ids, vec!["docs/a.md#before", "docs/a.md#after"]);
        let subjects: Vec<(Status, &str)> = rows.iter().map(|r| (r.status, r.subject.as_str())).collect();
        assert_eq!(subjects, vec![(Status::Malformed, "docs/a.md:4"), (Status::Malformed, "docs/a.md:9")]);
        assert!(rows[0].detail.contains("must end its line"), "{}", rows[0].detail);
        assert!(rows[1].detail.contains("duplicate claim id 'before'"), "{}", rows[1].detail);
        // The gate's scan is unchanged: the first problem, in file order, refuses.
        let Err(ClaimError::Malformed { line, .. }) = scan(&root, &docs) else {
            panic!("the strict scan must still refuse a malformed anchor");
        };
        assert_eq!(line, 4);
    }

    #[test]
    fn ordinary_prose_is_invisible() {
        // Unanchored prose must never become an obligation. Without the keyword there is no intent
        // to anchor, so the line is prose — silently, no error.
        assert!(is_prose("This claim: is just a sentence."));
        assert!(is_prose("<!-- a normal comment -->"));
        assert!(is_prose("Just a paragraph about claims and backlog items."));
    }

    #[test]
    fn a_malformed_anchor_is_reported_not_silently_dropped() {
        // The keyword IS there, so the author meant an anchor — a mistake must say why rather than
        // vanish into prose and become a thing hunted for and not found.
        assert!(is_malformed("<!-- claim: two words -->"));
        assert!(is_malformed("<!-- claim: -->"));
        assert!(is_malformed("<!-- backlog: -->"));
        assert!(is_malformed("<!-- backlog: id due=2026-13-01 -->")); // impossible month
        assert!(is_malformed("<!-- backlog: id recorded=2026-9-1 -->")); // not zero-padded
        assert!(is_malformed("<!-- backlog: id notadate -->")); // bare token
        assert!(is_malformed("<!-- backlog: id =value -->")); // no key
        assert!(is_malformed("<!-- backlog: id owner= -->")); // no value
        assert!(is_malformed("<!-- backlog: id owner=a owner=b -->")); // one value per key
    }

    /// The digest normalizes whitespace before hashing: a reflowed paragraph is the SAME claim,
    /// an edited one is not — the whole point of a pin.
    #[test]
    fn digest_normalizes_whitespace_only() {
        let a = digest("the broker  never\n  preempts a lease");
        assert_eq!(a, digest("the broker never preempts a lease"));
        assert_ne!(a, digest("the broker never preempts a slot"));
        assert_eq!(a.len(), 8, "short digest, stable width");
    }

    /// `path#id@digest` splits into address and pin; no `@` (or an empty pin) means unpinned —
    /// bound, but not watching the text.
    #[test]
    fn split_pin_reads_the_optional_watch() {
        assert_eq!(split_pin("docs/a.md#x@abcd1234"), ("docs/a.md#x", Some("abcd1234")));
        assert_eq!(split_pin("docs/a.md#x"), ("docs/a.md#x", None));
        assert_eq!(split_pin("docs/a.md#x@"), ("docs/a.md#x@", None));
        assert_eq!(split_pin("PROJ-123"), ("PROJ-123", None), "a ticket address has no anchor");
    }

    /// End to end over a real doc tree: addresses are package-relative `path#id`, line numbers
    /// are 1-based at the anchor, both states scan, bare ids resolve uniquely (and ambiguity
    /// hands back candidates, never a coin flip), and a malformed anchor fails the SCAN loudly.
    #[test]
    fn scan_reads_a_doc_tree_and_bare_ids_resolve() {
        let root = crate::engine::make_tempdir().unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(
            root.join("docs/design.md"),
            "# Doc\n\n<!-- claim: never-preempt -->\nThe broker never preempts.\n\n<!-- backlog: flaky recorded=2026-09-01 -->\nFlaky teardown.\n",
        )
        .unwrap();
        std::fs::write(root.join("docs/other.md"), "<!-- claim: flaky -->\nA different flaky.\n").unwrap();

        let claims = scan(&root, &["docs".to_string()]).unwrap();
        assert_eq!(claims.len(), 3);
        let never = claims.iter().find(|c| c.address.ends_with("#never-preempt")).unwrap();
        assert_eq!(never.kind, Kind::Claim);
        assert_eq!(never.address, "docs/design.md#never-preempt");
        assert_eq!(never.line, 3);
        assert_eq!(never.digest.len(), 8);
        let flaky_backlog = claims.iter().find(|c| c.kind == Kind::Backlog).unwrap();
        assert_eq!(flaky_backlog.recorded(), Some("2026-09-01"));
        assert_eq!(flaky_backlog.due(), None);

        assert_eq!(matching_id(&claims, "never-preempt").len(), 1);
        assert_eq!(matching_id(&claims, "flaky").len(), 2, "ambiguity hands back candidates");
        assert_eq!(matching_id(&claims, "absent").len(), 0);
        assert_eq!(backlog(&claims).len(), 1);

        std::fs::write(root.join("docs/bad.md"), "<!-- claim: -->\n").unwrap();
        assert!(scan(&root, &["docs".to_string()]).is_err(), "malformed anchors fail the scan");
    }
}
