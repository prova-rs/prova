//! `prova.help()` — the API surface, discoverable **from inside the environment being driven**.
//!
//! **One source, two sinks.** The LuaCATS stubs in `library/*.lua` already ship to a test author's
//! editor (prova-cli's `annotations.rs` embeds and syncs them). They are hand-written, rich, and
//! canonical — so this module makes them the source for a *second* sink: structured data an
//! **agent** can read at runtime, without opening prova's source.
//!
//! That framing matters. An IDE stub serves a human in an editor; it is invisible to an agent
//! driving `prova eval`. Before this, learning `shell.run`'s return shape meant guessing field
//! names and probing with `for k in pairs(r)`. The stub already said `code`/`stdout`/`stderr`/
//! `duration` — it just could not be *asked*. See `docs/design/agent-ergonomics.md` §0.
//!
//! Deriving from the stub (rather than a parallel Rust registry) is deliberate: a registry would be
//! a second place to write the same summary, and the two would drift. The stub is what ships to the
//! editor, so it is the copy that cannot be allowed to rot.
//!
//! **And the runtime is the third sink.** The closed option tables the engine enforces are generated
//! from the stub classes at build time (build.rs, `stub_classes.rs` → `crate::stub_opts`), so an
//! option the editor completes is an option the runtime accepts, by construction. What cannot be
//! generated — which functions exist — is held by `tests/stubs_cannot_lie.rs`, a walk of the live
//! runtime against these entries in both directions, with a waiver list that only shrinks.

/// The core LuaCATS stubs, embedded once and consumed twice: here (→ `prova.help`) and by
/// prova-cli's `annotations.rs` (→ the IDE annotation folder).
pub const CORE_STUBS: &[(&str, &str)] = &[
    ("prova.lua", include_str!("../../../library/prova.lua")),
    ("modules.lua", include_str!("../../../library/modules.lua")),
    // Bundled first-party modules (`require("prova.<x>")`). Their stubs ride here so they surface in
    // both sinks — `prova.help()` and the IDE — like any core global.
    ("double.lua", include_str!("../../../library/double.lua")),
    ("workspace.lua", include_str!("../../../library/workspace.lua")),
    ("cargo.lua", include_str!("../../../library/cargo.lua")),
    ("github.lua", include_str!("../../../library/github.lua")),
];

/// The first release each API shipped in, keyed as introspect names it (`library/since.toml`).
pub const SINCE_TABLE: &str = include_str!("../../../library/since.toml");

/// When an API shipped. `exact` is the first release that had it; otherwise it is the first whose stubs
/// carried it, an upper bound (before 0.30.13 nothing held the stubs to the runtime, and methods and
/// classes never were). `version` is `next` for an API added since the last release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Since {
    pub version: String,
    pub exact: bool,
}

impl std::fmt::Display for Since {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let grade = if self.exact { "" } else { "stubbed " };
        match self.version.as_str() {
            "next" => write!(f, "{grade}since the next release"),
            v => write!(f, "{grade}since {v}"),
        }
    }
}

fn since_table() -> &'static std::collections::BTreeMap<String, Since> {
    static TABLE: std::sync::OnceLock<std::collections::BTreeMap<String, Since>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let parsed: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> =
            toml::from_str(SINCE_TABLE).unwrap_or_default();
        let mut out = std::collections::BTreeMap::new();
        for (grade, exact) in [("stubbed", false), ("since", true)] {
            for (name, version) in parsed.get(grade).into_iter().flatten() {
                out.insert(name.clone(), Since { version: version.clone(), exact });
            }
        }
        out
    })
}

/// When `name` (an entry's name, or `<Class>.<field>`) shipped, if the core surface has it.
pub fn since(name: &str) -> Option<Since> {
    since_table().get(name.trim_end_matches('?')).cloned()
}

/// The names the since table must cover: every core entry but an alias (`pkg`, which is its class),
/// and every field as `<Class>.<field>`.
pub fn since_keys(entries: &[HelpEntry]) -> std::collections::BTreeSet<String> {
    let mut keys = std::collections::BTreeSet::new();
    for e in entries.iter().filter(|e| !e.signature.starts_with(": ")) {
        keys.insert(e.name.clone());
        for (field, ..) in &e.fields {
            keys.insert(format!("{}.{}", e.name, field.trim_end_matches('?')));
        }
    }
    keys
}

/// One documented thing: a function, a method, or a class (a value shape).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpEntry {
    /// `shell.run`, `Context:manage`, `prova.ShellResult`.
    pub name: String,
    /// `(command: string, opts?: prova.ShellOpts) -> prova.ShellResult`, or for a class the field
    /// shape `{ code: integer, stdout: string, … }`.
    pub signature: String,
    /// The stub's prose, collapsed to one line.
    pub summary: String,
    /// A class's fields, as (name, type, note): what [`filter`] searches when a needle names an
    /// option rather than a function. Empty for a function or method.
    pub fields: Vec<(String, String, Option<String>)>,
}

/// Split a LuaCATS type off its trailing `# note` comment.
fn split_note(s: &str) -> (String, Option<String>) {
    match s.split_once('#') {
        Some((ty, note)) => {
            let note = note.trim();
            (ty.trim().to_string(), (!note.is_empty()).then(|| note.to_string()))
        }
        None => (s.trim().to_string(), None),
    }
}

/// Collapse accumulated `---` prose lines into one summary line.
fn collapse(prose: &[String]) -> String {
    prose.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parse one `---@meta` LuaCATS stub into help entries.
///
/// Recognises the shapes the stubs actually use: `--- prose`, `---@param n ty`, `---@return ty`,
/// `---@class Name`, `---@field n ty`, and the `function name(args) end` / `function C:m() end`
/// declarations they document. Anything else is ignored — this reads documentation, it does not
/// type-check Lua.
/// A class stays open across its `---@field` lines and flushes when the block ends:
/// (name, summary, fields as (name, type, note), deprecated).
type OpenClass = (String, String, Vec<(String, String, Option<String>)>, bool);

/// Close an open `---@class` block into a `{ field: ty, ... }` entry — unless it was
/// `---@deprecated`, which keeps the stub resolving in an editor while the help surface stops
/// advertising it.
fn flush_class(class: &mut Option<OpenClass>, out: &mut Vec<HelpEntry>) {
    flush_class_as(class, out, None);
}

/// [`flush_class`], also entering the class under `alias`: the global it types when that global is
/// not the class's own name (`pkg = {}` after `---@class prova.PackageInfo`), so asking for `pkg`
/// finds it.
fn flush_class_as(class: &mut Option<OpenClass>, out: &mut Vec<HelpEntry>, alias: Option<&str>) {
    if let Some((name, summary, fields, deprecated)) = class.take() {
        if deprecated {
            return;
        }
        let body = fields
            .iter()
            .map(|(n, ty, note)| match note {
                Some(note) => format!("{n}: {ty}  -- {note}"),
                None => format!("{n}: {ty}"),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let signature = if body.is_empty() { "{}".to_string() } else { format!("{{ {body} }}") };
        if let Some(alias) = alias {
            out.push(HelpEntry {
                name: alias.to_string(),
                signature: format!(": {name} {signature}"),
                summary: summary.clone(),
                fields: fields.clone(),
            });
        }
        out.push(HelpEntry { name, signature, summary, fields });
    }
}

/// `NAME = {}` declaring a global after a class that is not NAME's own (`prova.NAME`): the global's
/// name, so the class is entered under it too.
fn typed_global<'a>(line: &'a str, class: &Option<OpenClass>) -> Option<&'a str> {
    let (class_name, ..) = class.as_ref()?;
    let name = line.strip_suffix("= {}")?.trim_end();
    let own = name == class_name || class_name.strip_prefix("prova.") == Some(name);
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !own).then_some(name)
}

/// The modules a stub declares as `---@class prova.str` + `local str = {}`. Such a module is NOT a
/// global: the runtime serves it as `prova.str` (ambient only when `[globals] inject` asks), so its
/// functions are named by that real path and introspect never teaches `str.trim` where only
/// `prova.str.trim` works.
#[derive(Default)]
struct LocalModules {
    last_class: Option<String>,
    names: Vec<String>,
}

impl LocalModules {
    fn saw_class(&mut self, name: &str) {
        self.last_class = Some(name.to_string());
    }

    /// `local X = {}` right after `---@class prova.X` declares module `X`. Lowercase only: a module
    /// is `prova.str`; `prova.Double` is a class (a value shape).
    fn saw_line(&mut self, line: &str) {
        let Some(local) = line.strip_prefix("local ").and_then(|r| r.strip_suffix(" = {}")) else {
            return;
        };
        let local = local.trim();
        if local.starts_with(|c: char| c.is_ascii_lowercase())
            && self.last_class.as_deref() == Some(&format!("prova.{local}"))
        {
            self.names.push(local.to_string());
        }
    }

    /// A declared function's name as the runtime serves it.
    fn real_path(&self, name: &str) -> String {
        match name.split_once('.') {
            Some((owner, f)) if self.names.iter().any(|l| l == owner) => format!("prova.{owner}.{f}"),
            _ => name.to_string(),
        }
    }
}

pub fn parse_stub(src: &str) -> Vec<HelpEntry> {
    parse_stub_with(src, false)
}

/// `parse_stub`, optionally keeping `---@deprecated` entries. The agent-facing surface never keeps
/// them (it must not teach a retiring name); the stub-agreement check does, because a deprecated
/// name the runtime still serves IS stubbed — an editor strikes it through rather than flagging it
/// undefined.
pub fn parse_stub_with(src: &str, keep_deprecated: bool) -> Vec<HelpEntry> {
    let mut out = Vec::new();
    let mut prose: Vec<String> = Vec::new();
    let mut params: Vec<(String, String)> = Vec::new();
    let mut ret: Option<String> = None;
    // `---@deprecated` hides an entry from `prova.help` while leaving the stub in place. That split is
    // the point of the tag here: an editor still resolves a superseded name (an existing suite gets
    // strikethrough, not a red undefined-field), while the agent-facing surface stops advertising it
    // — so a rename can land without either breaking suites or teaching the old word to newcomers.
    let mut deprecated = false;
    let mut class: Option<OpenClass> = None;
    let mut modules = LocalModules::default();

    for line in src.lines() {
        let t = line.trim();

        if t.starts_with("---@deprecated") {
            deprecated = true;
            continue;
        }
        if let Some(rest) = t.strip_prefix("---@class ") {
            flush_class(&mut class, &mut out);
            // `---@class prova.RatchetOpts: prova.MeasureOpts` names `prova.RatchetOpts`: the parent is not the name.
            let name = rest.split_whitespace().next().unwrap_or("").trim_end_matches(':').to_string();
            modules.saw_class(&name);
            class = Some((name, collapse(&prose), Vec::new(), deprecated));
            prose.clear();
            deprecated = false;
            continue;
        }
        if let Some(rest) = t.strip_prefix("---@field ") {
            if let Some((n, ty)) = rest.split_once(char::is_whitespace) {
                let (ty, note) = split_note(ty);
                if let Some((_, _, fields, _)) = class.as_mut() {
                    fields.push((n.trim().to_string(), ty, note));
                }
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("---@param ") {
            flush_class(&mut class, &mut out);
            if let Some((n, ty)) = rest.split_once(char::is_whitespace) {
                params.push((n.trim().to_string(), split_note(ty).0));
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("---@return ") {
            flush_class(&mut class, &mut out);
            ret = Some(split_note(rest).0);
            continue;
        }
        // Prose: `--- text` (but not another `---@tag` we don't model).
        if let Some(rest) = t.strip_prefix("---") {
            if !rest.starts_with('@') {
                let text = rest.trim();
                if !text.is_empty() {
                    prose.push(text.to_string());
                }
                continue;
            }
            continue; // an unmodelled tag — ignore, don't let it leak into prose
        }
        // A declaration closes the block: `function shell.run(command, opts) end`.
        if let Some(rest) = t.strip_prefix("function ") {
            flush_class(&mut class, &mut out);
            if let Some((name, _)) = rest.split_once('(') {
                let name = modules.real_path(name.trim());
                let args = params.iter().map(|(n, ty)| format!("{n}: {ty}")).collect::<Vec<_>>().join(", ");
                let sig = match &ret {
                    Some(r) => format!("({args}) -> {r}"),
                    None => format!("({args})"),
                };
                if !name.is_empty() && (keep_deprecated || !deprecated) {
                    out.push(HelpEntry { name, signature: sig, summary: collapse(&prose), fields: Vec::new() });
                }
            }
            prose.clear();
            params.clear();
            ret = None;
            deprecated = false;
            continue;
        }
        modules.saw_line(t);
        // Any other line ends an open block (e.g. `local ShellResult = {}` after a class).
        if !t.is_empty() {
            let alias = typed_global(t, &class);
            flush_class_as(&mut class, &mut out, alias);
        }
        if t.is_empty() {
            prose.clear();
            params.clear();
            ret = None;
            deprecated = false;
        }
    }
    flush_class(&mut class, &mut out);
    out
}

/// Every entry from the embedded core stubs, sorted by name.
pub fn core_entries() -> Vec<HelpEntry> {
    let mut out: Vec<HelpEntry> = CORE_STUBS.iter().flat_map(|(_, src)| parse_stub(src)).collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// Parse every `*.lua` stub in a plugin's `library/` dir. A missing or empty dir is simply no
/// entries — the plugin shipped no stub (`prova plugin lint` advises one). Read at call time,
/// so help answers for whatever is resolved NOW.
pub fn stub_entries_in(library_dir: &std::path::Path) -> Vec<HelpEntry> {
    let Ok(read) = std::fs::read_dir(library_dir) else {
        return Vec::new();
    };
    let mut files: Vec<std::path::PathBuf> =
        read.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "lua")).collect();
    files.sort();
    files.iter().filter_map(|p| std::fs::read_to_string(p).ok()).flat_map(|src| parse_stub(&src)).collect()
}

/// The full surface: core entries plus each plugin root's `library/` stubs, sorted and deduped
/// (first writer wins, so the core cannot be shadowed by a plugin).
pub fn entries_with_packages<'a>(package_roots: impl IntoIterator<Item = &'a std::path::Path>) -> Vec<HelpEntry> {
    let mut out = core_entries();
    for root in package_roots {
        out.extend(stub_entries_in(&root.join("library")));
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// Case-insensitive substring match across name and summary — `help("shell")`, `help("retry")`.
///
/// Two more answers, so an option is found without opening a stub:
/// - a class's field whose name or note matches is its own entry, `<Class>.<field>`
///   (`help("stdin")` finds `prova.ShellOpts.stdin`), unless the class itself already matched;
/// - a needle naming a function exactly brings the classes its signature names
///   (`help("shell.run")` shows `prova.ShellOpts` and `prova.ShellResult` beside it).
pub fn filter(entries: &[HelpEntry], needle: &str) -> Vec<HelpEntry> {
    let n = needle.to_lowercase();
    let hit = |e: &HelpEntry| e.name.to_lowercase().contains(&n) || e.summary.to_lowercase().contains(&n);
    let mut out: Vec<HelpEntry> = entries.iter().filter(|e| hit(e)).cloned().collect();
    for class in entries.iter().filter(|e| !e.fields.is_empty() && !hit(e)) {
        for (field, ty, note) in &class.fields {
            let (bare, optional) = match field.strip_suffix('?') {
                Some(bare) => (bare, true),
                None => (field.as_str(), false),
            };
            let name = format!("{}.{bare}", class.name);
            let note = note.clone().unwrap_or_default();
            if name.to_lowercase().contains(&n) || note.to_lowercase().contains(&n) {
                let signature = format!("{}: {ty}", if optional { "?" } else { "" });
                out.push(HelpEntry { name, signature, summary: note, fields: Vec::new() });
            }
        }
    }
    for function in entries.iter().filter(|e| e.name.to_lowercase() == n && e.signature.starts_with('(')) {
        for class in entries.iter().filter(|c| !c.fields.is_empty() && names_type(&function.signature, &c.name)) {
            out.push(class.clone());
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// Whether `signature` names the type `ty` as a whole word: `prova.ShellOpts` in
/// `(opts?: prova.ShellOpts)`, but not in `prova.ShellOptsMore`.
fn names_type(signature: &str, ty: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
    signature.match_indices(ty).any(|(at, _)| {
        let before = signature[..at].chars().next_back();
        let after = signature[at + ty.len()..].chars().next();
        !before.is_some_and(word) && !after.is_some_and(word)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_documented_function() {
        let entries = parse_stub(
            r#"
--- Start a long-running command in the background (a booted app, a mock server) and return a
--- handle. stdout/stderr are discarded.
---@param command string
---@param opts? prova.SpawnOpts
---@return prova.Process
function shell.spawn(command, opts) end
"#,
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "shell.spawn");
        assert_eq!(entries[0].signature, "(command: string, opts?: prova.SpawnOpts) -> prova.Process");
        assert!(entries[0].summary.starts_with("Start a long-running command"));
        // Prose wraps across lines in the stubs — it must collapse to one line.
        assert!(!entries[0].summary.contains('\n'));
    }

    #[test]
    fn parses_a_class_into_its_field_shape() {
        // The exact stub whose shape an agent had to GUESS before this existed.
        let entries = parse_stub(
            r#"
--- The result of a finished command.
---@class prova.ShellResult
---@field code integer
---@field stdout string
---@field duration number   # seconds
local ShellResult = {}
---@return boolean          # code == 0
function ShellResult:ok() end
"#,
        );
        let sr = entries.iter().find(|e| e.name == "prova.ShellResult").expect("class entry");
        assert_eq!(sr.signature, "{ code: integer, stdout: string, duration: number  -- seconds }");
        assert_eq!(sr.summary, "The result of a finished command.");
        // The method documented under the class is its own entry.
        let ok = entries.iter().find(|e| e.name == "ShellResult:ok").expect("method entry");
        assert_eq!(ok.signature, "() -> boolean");
    }

    /// A `---@deprecated` entry stays in the stub (so an editor still resolves a superseded name in
    /// an existing suite) but is absent from `prova.help` — the agent-facing surface only advertises
    /// the current spelling. Both halves matter: hiding it in the stub would paint red squiggles over
    /// working tests, and listing it in help would teach the word we are retiring.
    #[test]
    fn deprecated_entries_are_hidden_from_help() {
        let entries = parse_stub(
            r#"
--- A writer hold on a resource.
---@param resource prova.ResourceRef|string
---@return prova.ResourceRef
function prova.writes(resource) end

---@deprecated Use `prova.writes`.
---@param token string
---@return prova.ResourceRef
function prova.resource(token) end
"#,
        );
        assert!(entries.iter().any(|e| e.name == "prova.writes"));
        assert!(
            !entries.iter().any(|e| e.name == "prova.resource"),
            "a deprecated stub must not surface in help, got {entries:?}"
        );

        // And on the real stubs: the retired resource words are gone from help, the new pair is in.
        let all = core_entries();
        for gone in ["prova.resource", "prova.shared"] {
            assert!(!all.iter().any(|e| e.name == gone), "`{gone}` is deprecated and must not be advertised by help()");
        }
        for live in ["prova.writes", "prova.reads", "prova.port"] {
            assert!(all.iter().any(|e| e.name == live), "help() must cover `{live}`");
        }
    }

    /// Every documented FUNCTION carries a summary. This is prova's own stated requirement —
    /// "learnable without reading its source" — enforced rather than aspired to.
    ///
    /// Why functions and not classes: a help entry must **answer**. A function can only answer with
    /// prose, because a signature cannot say what it *does* or what it costs you to get wrong —
    /// `fs.glob(root, pattern) -> string[]` cannot tell you the paths come back ABSOLUTE, and that
    /// gap cost a real failed run. A class answers with its FIELDS: `ShellResult { code, stdout,
    /// stderr, duration }` needs no sentence. So the bar is "can an agent act on this entry alone?"
    ///
    /// This lives in Rust, next to the embedded stubs, rather than as a repo-level policy: it is an
    /// in-crate invariant over data the crate itself carries, so it belongs where `cargo test` will
    /// find it.
    #[test]
    fn every_documented_function_has_a_summary() {
        let entries = core_entries();
        let missing: Vec<&str> = entries
            .iter()
            // A function entry's signature starts with its parameter list; a class's is a field shape.
            .filter(|e| e.signature.starts_with('(') && e.summary.trim().is_empty())
            .map(|e| e.name.as_str())
            .collect();
        assert!(
            missing.is_empty(),
            "{} function(s) are in the stubs but say nothing about themselves, so `prova.help()` \
             cannot answer for them and an agent must read prova's source instead:\n  {}",
            missing.len(),
            missing.join("\n  ")
        );
    }

    #[test]
    fn the_real_stubs_cover_what_cost_probes() {
        let all = core_entries();
        assert!(all.len() > 20, "expected a substantial surface, got {}", all.len());
        // Each of these was a wasted round-trip during the first dogfood (agent-ergonomics.md §0).
        for name in ["shell.run", "shell.spawn", "prova.ShellResult", "Context:tempdir"] {
            assert!(all.iter().any(|e| e.name == name), "help() must cover `{name}`");
        }
        // Filtering is how an agent narrows 100+ entries to the one it needs.
        assert!(!filter(&all, "shell").is_empty());
        assert!(filter(&all, "zzz-no-such-thing").is_empty());
    }

    /// The since table and the stubs agree both ways: a stub with no row has no floor to teach, and a
    /// row with no stub (renamed, removed) teaches a floor for nothing.
    #[test]
    fn since_rows_match_the_stubs() {
        let keys = since_keys(&core_entries());
        let rows: std::collections::BTreeSet<String> = since_table().keys().cloned().collect();
        assert!(rows.len() > 900, "library/since.toml parses: {} rows", rows.len());
        let missing: Vec<_> = keys.difference(&rows).collect();
        let stale: Vec<_> = rows.difference(&keys).collect();
        assert!(
            missing.is_empty(),
            "stub entries with no row in library/since.toml (add each as \"next\"): {missing:?}"
        );
        assert!(stale.is_empty(), "library/since.toml rows naming no stub entry (renamed or removed?): {stale:?}");
    }

    #[test]
    fn since_says_its_grade() {
        let run = since("shell.run").expect("shell.run has a row");
        assert_eq!(run.to_string(), "since 0.1.0");
        let stdin = since("prova.ShellOpts.stdin?").expect("a field, ? and all");
        assert_eq!(stdin.to_string(), "stubbed since 0.16.0");
        assert_eq!(Since { version: "next".into(), exact: true }.to_string(), "since the next release");
    }

    #[test]
    fn a_class_with_a_parent_is_named_without_it() {
        let entries = parse_stub("---@class prova.RatchetOpts: prova.MeasureOpts\n---@field on_regress? string\n");
        assert_eq!(entries[0].name, "prova.RatchetOpts");
    }
}
