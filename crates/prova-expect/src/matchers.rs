//! Matchers and value helpers: the `t:expect` chain, `:eventually`, snapshots, and
//! the structural comparison/display primitives they share.

use crate::*;

// ---------------------------------------------------------------------------------------------
// Matchers
// ---------------------------------------------------------------------------------------------

/// One `:eventually` poll observation, deposited by a probe-mode `Matcher`: `(passed, message)`.
pub type ProbeState = Arc<Mutex<Option<(bool, String)>>>;

pub struct Matcher {
    pub subject: Value,
    pub label: Option<String>,
    pub negated: bool,
    pub run: RunHandle,
    /// `:eventually` probe mode: when set, `record` deposits `(passed, message)` here instead of
    /// counting an assertion or raising — one poll iteration, observed by the retry loop.
    pub probe: Option<ProbeState>,
}

impl Matcher {
    fn record(&self, raw_pass: bool, detail: impl FnOnce() -> String) -> mlua::Result<()> {
        let passed = raw_pass ^ self.negated;
        if let Some(probe) = &self.probe {
            let msg = if passed {
                String::new()
            } else {
                let prefix = self.label.as_ref().map(|l| format!("{l}: ")).unwrap_or_default();
                let neg = if self.negated { "not: " } else { "" };
                format!("{prefix}{neg}{}", detail())
            };
            *lock(probe) = Some((passed, msg));
            return Ok(());
        }
        let mut r = lock(&self.run);
        r.assertions += 1;
        if passed {
            return Ok(());
        }
        let prefix = self.label.as_ref().map(|l| format!("{l}: ")).unwrap_or_default();
        let neg = if self.negated { "not: " } else { "" };
        let msg = format!("{prefix}{neg}{}", detail());
        if r.soft {
            // Inside `expect_all`: collect and keep going.
            r.soft_failures.push(msg);
            Ok(())
        } else {
            r.failure = Some(msg.clone());
            Err(mlua::Error::RuntimeError(msg))
        }
    }
}

/// The `:eventually` handle (docs/plans/api-freeze.md §4): returned by
/// `t:expect(fn):eventually(opts?)`, it dispatches ANY terminal matcher — `__index` hands back an
/// async closure that re-evaluates the function subject and re-runs that matcher (via a
/// probe-mode `Matcher`) until it passes or the deadline lapses. Sugar over the same
/// poll-until-truthy idea as `prova.retry`, which stays the public primitive.
#[derive(Clone)]
#[cfg(feature = "eventually")]
pub struct Eventually {
    pub func: mlua::Function,
    pub label: Option<String>,
    pub negated: bool,
    pub run: RunHandle,
    pub timeout: Duration,
    pub every: Duration,
}

#[cfg(feature = "eventually")]
impl UserData for Eventually {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(mlua::MetaMethod::Index, |lua, this, name: String| {
            let ev = this.clone();
            lua.create_async_function(move |lua, args: mlua::MultiValue| {
                let ev = ev.clone();
                let name = name.clone();
                async move {
                    // `ev:gte(3)` sugars to `f(ev, 3)`: drop the handle, keep the matcher args.
                    let rest: mlua::MultiValue = args.into_iter().skip(1).collect();
                    // Lua-semantics dispatch onto a probe matcher: `m[name](m, ...)`.
                    let dispatch: mlua::Function = lua
                        .load("return function(m, name, ...) return m[name](m, ...) end")
                        .eval()?;
                    // Time is the host's (`set_waiter`), the real time by default: a proof on a manual
                    // clock waits by advancing it, never by sleeping for real.
                    let waiter = crate::waiter_of(&lua);
                    let deadline = waiter.now() + ev.timeout;
                    let mut last = format!("the probe was never evaluated (timeout {:?})", ev.timeout);
                    loop {
                        // Re-evaluate the subject; a raise means "not yet", exactly like prova.retry.
                        match ev.func.call_async::<Value>(()).await {
                            Ok(value) => {
                                let state = Arc::new(Mutex::new(None));
                                let probe = lua.create_userdata(Matcher {
                                    subject: value,
                                    label: ev.label.clone(),
                                    negated: ev.negated,
                                    run: ev.run.clone(),
                                    probe: Some(state.clone()),
                                })?;
                                // A raise from the matcher itself (bad arguments) is a programming
                                // error — propagate, never retry.
                                let mut call_args = mlua::MultiValue::new();
                                call_args.push_back(Value::UserData(probe));
                                call_args.push_back(Value::String(lua.create_string(&name)?));
                                for v in rest.clone() {
                                    call_args.push_back(v);
                                }
                                dispatch.call_async::<()>(call_args).await?;
                                let observed = lock(&state).take();
                                match observed {
                                    Some((true, _)) => {
                                        // Honored: one real assertion for the whole poll.
                                        let real = Matcher {
                                            subject: Value::Nil,
                                            label: None,
                                            negated: false,
                                            run: ev.run.clone(),
                                            probe: None,
                                        };
                                        return real.record(true, String::new);
                                    }
                                    Some((false, msg)) => last = msg,
                                    // The dispatched method never recorded (e.g. `never`, which
                                    // returns a new matcher): not a terminal matcher — refuse.
                                    None => {
                                        return Err(mlua::Error::RuntimeError(format!(
                                            "eventually:{name} is not a terminal matcher — apply modifiers before :eventually()",
                                        )));
                                    }
                                }
                            }
                            Err(err) => last = err.to_string(),
                        }
                        if waiter.now() >= deadline {
                            let real = Matcher {
                                subject: Value::Nil,
                                label: None,
                                negated: false,
                                run: ev.run.clone(),
                                probe: None,
                            };
                            let timeout = ev.timeout;
                            return real.record(false, move || {
                                format!("eventually timed out after {timeout:?} — last: {last}")
                            });
                        }
                        waiter.sleep(ev.every).await;
                    }
                }
            })
        });
    }
}

/// Serialize a `matches_snapshot` subject to the string that gets stored/compared, honoring the
/// **level** dial. A string subject is its own content. A **filesystem subject** — any Lua table with
/// a `path` string field (the convention every prova path-handle follows: `archetect.render` output,
/// `out:file(...)`, `out:dir(...)`) — serializes at a level:
///
/// - `layout` — the sorted relative file paths (the render's *shape*; stable, low-rot). Default for a
///   directory subject.
/// - `content` — the paths plus each file's bytes, as `=== path ===` sections. Default for a *file*
///   subject (a single file has one content and no meaningful "layout").
///
/// The default-by-kind is the anti-rot guard: a broad directory snapshot defaults to the cheap shape,
/// and you *opt into* `content`.
pub fn serialize_snapshot_subject(subject: &Value, level: Option<&str>) -> Result<String, String> {
    match subject {
        Value::String(s) => Ok(s.to_string_lossy().to_string()),
        Value::Table(t) => {
            let path: Option<String> = t.get("path").ok().flatten();
            let path = path.ok_or_else(|| {
                "matches_snapshot: table subject must be a path handle (a `path` field); \
                 got a table without one"
                    .to_string()
            })?;
            serialize_path(Path::new(&path), level)
        }
        // The snapshot protocol: a userdata exposing `snapshot_text()` snapshots as that text —
        // how a terminal `Screen` becomes a golden frame without the engine knowing its type.
        Value::UserData(ud) => {
            use mlua::ObjectLike;
            ud.call_method::<String>("snapshot_text", ()).map_err(|_| {
                "matches_snapshot: userdata subject must expose snapshot_text() \
                 (a terminal Screen does)"
                    .to_string()
            })
        }
        other => Err(format!(
            "matches_snapshot expects a string or a filesystem path-handle subject, got {}",
            other.type_name()
        )),
    }
}

/// Serialize a filesystem path at a snapshot level (see [`serialize_snapshot_subject`]).
pub fn serialize_path(path: &Path, level: Option<&str>) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("matches_snapshot: cannot stat {}: {e}", path.display()))?;

    if meta.is_file() {
        // A single file: `content` is the only meaningful level.
        if matches!(level, Some("layout")) {
            return Err(format!(
                "matches_snapshot: level=\"layout\" needs a directory subject, but {} is a file",
                path.display()
            ));
        }
        return std::fs::read_to_string(path)
            .map_err(|e| format!("matches_snapshot: cannot read {}: {e}", path.display()));
    }

    // A directory: default to the low-rot `layout` (shape), opt into `content`.
    let rels = walk_files_relative(path)?;
    match level.unwrap_or("layout") {
        "layout" => Ok(rels.join("\n")),
        "content" => {
            let mut out = String::new();
            for rel in &rels {
                let full = path.join(rel);
                let body = std::fs::read_to_string(&full).unwrap_or_else(|_| "<binary or unreadable>".to_string());
                out.push_str(&format!("=== {rel} ===\n{body}\n"));
            }
            Ok(out.trim_end().to_string())
        }
        other => Err(format!("matches_snapshot: unknown level {other:?} (expected \"layout\" or \"content\")")),
    }
}

/// Every file under `root`, as `/`-separated relative paths, sorted — a deterministic layout listing.
pub fn walk_files_relative(root: &Path) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries =
            std::fs::read_dir(&dir).map_err(|e| format!("matches_snapshot: cannot read dir {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("matches_snapshot: dir entry error: {e}"))?;
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// A filesystem-safe slug of a node path (or a user-given snapshot name): alphanumerics kept,
/// everything else collapsed to single `-`, lowercased. `"orders › creates a row"` → `"orders-creates-a-row"`.
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for c in s.chars() {
        if c.is_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            out.extend(c.to_lowercase());
            pending_dash = false;
        } else {
            pending_dash = true;
        }
    }
    if out.is_empty() {
        "snapshot".to_string()
    } else {
        out
    }
}

/// The stored `.snap` document: a small header (for review context) then a `---` line, then the raw
/// body. The lone `---` delimiter is robust — a body starting with `#!/bin/sh` or containing later
/// `---` lines round-trips, since only the *first* `---` splits header from body.
pub fn format_snapshot(source: &str, body: &str) -> String {
    format!("prova-snapshot v1\nsource: {source}\n---\n{body}")
}

/// Extract the body from a stored `.snap` document (everything after the first lone `---` line). A
/// document with no delimiter (hand-written / legacy) is treated as all-body.
pub fn snapshot_body(doc: &str) -> &str {
    match doc.split_once("\n---\n") {
        Some((_header, body)) => body,
        None => doc,
    }
}

/// Write a snapshot document, creating the `snapshots/` dir if needed. Returns a message on failure.
pub fn write_snapshot(path: &Path, doc: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create snapshot dir {}: {e}", dir.display()))?;
    }
    std::fs::write(path, doc).map_err(|e| format!("cannot write snapshot {}: {e}", path.display()))
}

/// A minimal LCS-based line diff (`  ` context, `- ` expected-only, `+ ` actual-only), for the
/// snapshot mismatch message. O(n·m) — fine for snapshot-sized inputs.
pub fn line_diff(expected: &str, actual: &str) -> String {
    let a: Vec<&str> = expected.lines().collect();
    let b: Vec<&str> = actual.lines().collect();
    let (n, m) = (a.len(), b.len());
    // dp[i][j] = LCS length of a[i..] and b[j..].
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] { dp[i + 1][j + 1] + 1 } else { dp[i + 1][j].max(dp[i][j + 1]) };
        }
    }
    let mut out = String::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push_str(&format!("    {}\n", a[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push_str(&format!("  - {}\n", a[i]));
            i += 1;
        } else {
            out.push_str(&format!("  + {}\n", b[j]));
            j += 1;
        }
    }
    for line in &a[i..] {
        out.push_str(&format!("  - {line}\n"));
    }
    for line in &b[j..] {
        out.push_str(&format!("  + {line}\n"));
    }
    out.trim_end().to_string()
}

/// Chain modes: `:never()` (negation) and `:eventually{...}` (the poll matcher).
fn add_mode_methods<M: UserDataMethods<Matcher>>(methods: &mut M) {
    methods.add_method("never", |lua, this, ()| {
        lua.create_userdata(Matcher {
            subject: this.subject.clone(),
            label: this.label.clone(),
            negated: !this.negated,
            run: this.run.clone(),
            probe: this.probe.clone(),
        })
    });

    // `:eventually(opts?)` — poll-until-matches (docs/plans/api-freeze.md §4). Legal only on
    // a FUNCTION subject: the returned handle re-evaluates it (and the terminal matcher that
    // follows) until pass or timeout. `opts = { timeout, every }`, defaults matching
    // `prova.retry` — which remains the public primitive this sugars over.
    #[cfg(feature = "eventually")]
    methods.add_method("eventually", |lua, this, opts: Option<Table>| {
        let Value::Function(func) = &this.subject else {
            return Err(mlua::Error::RuntimeError(
                "eventually requires a function subject — wrap the probe: t:expect(function() return ... end):eventually():matches{...}"
                    .into(),
            ));
        };
        let get = |key: &str, default: Duration| -> mlua::Result<Duration> {
            match &opts {
                Some(t) => match t.get::<Option<String>>(key)? {
                    Some(s) => parse_duration(&s).ok_or_else(|| {
                        mlua::Error::RuntimeError(format!(
                            "eventually: cannot parse {key} {s:?} (try \"30s\", \"500ms\")"
                        ))
                    }),
                    None => Ok(default),
                },
                None => Ok(default),
            }
        };
        let timeout = get("timeout", Duration::from_secs(30))?;
        let every = get("every", Duration::from_millis(500))?;
        lua.create_userdata(Eventually {
            func: func.clone(),
            label: this.label.clone(),
            negated: this.negated,
            run: this.run.clone(),
            timeout,
            every,
        })
    });
    // Without `eventually` (a host that never polls a live system — Substrate's hermetic vault
    // proof host builds without mlua's `async`), the method still exists and says why it refuses.
    #[cfg(not(feature = "eventually"))]
    methods.add_method("eventually", |_, _this, _opts: Option<Table>| -> mlua::Result<()> {
        Err(mlua::Error::RuntimeError(
            "eventually is not available in this host: it polls a live system, and this host's proofs \
             are hermetic (prova-expect built without the `eventually` feature)"
                .into(),
        ))
    });
}

/// Structural equality: `:equals` and its alias `:eq`.
fn add_equality_methods<M: UserDataMethods<Matcher>>(methods: &mut M) {
    methods.add_method("equals", |_, this, other: Value| {
        let pass = values_equal(&this.subject, &other);
        this.record(pass, || unequal(&other, &this.subject))
    });
    methods.add_method("eq", |_, this, other: Value| {
        let pass = values_equal(&this.subject, &other);
        this.record(pass, || unequal(&other, &this.subject))
    });

    // Compare the subject against a stored `.snap` file colocated with the test
    // (`<dir>/snapshots/<file-stem>__<key>.snap`). `--update-snapshots` (re)writes it and passes;
    // otherwise a mismatch fails with a line diff and a missing snapshot fails after writing a
    // reviewable `.snap.new`. `arg` is nil, a name string, or an options table `{ name, level }`
    // (Phase A takes only a string subject + name; `level`/tree subjects come with the tree phase).
}

/// `:matches_snapshot` — golden-file comparison with `--update-snapshots` banking.
fn add_snapshot_method<M: UserDataMethods<Matcher>>(methods: &mut M) {
    methods.add_method("matches_snapshot", |_, this, arg: Value| {
        if this.negated {
            return Err(mlua::Error::RuntimeError("matches_snapshot cannot be negated".into()));
        }
        // `arg` is nil | a name string | an options table `{ name?, level? }`.
        let (name, level): (Option<String>, Option<String>) = match arg {
            Value::Nil => (None, None),
            Value::String(s) => (Some(s.to_string_lossy().to_string()), None),
            Value::Table(t) => (t.get::<Option<String>>("name")?, t.get::<Option<String>>("level")?),
            other => {
                return Err(mlua::Error::RuntimeError(format!(
                    "matches_snapshot(name?) expects a string name or an options table, got {}",
                    other.type_name()
                )))
            }
        };
        let actual = serialize_snapshot_subject(&this.subject, level.as_deref()).map_err(mlua::Error::RuntimeError)?;

        // Resolve the `.snap`/`.snap.new` paths + update flag + a header source label from the
        // per-test snapshot context (advancing the auto-name counter for an unnamed snapshot).
        let (snap, snap_new, update, source, registry) = {
            let mut r = lock(&this.run);
            let ctx = r.snapshot.as_mut().ok_or_else(|| {
                mlua::Error::RuntimeError(
                    "matches_snapshot needs a test-file context (no source path recorded for this run)".into(),
                )
            })?;
            let key = match &name {
                Some(n) => slugify(n),
                None => {
                    ctx.counter += 1;
                    format!("{}-{}", ctx.key_base, ctx.counter)
                }
            };
            let base = format!("{}__{}", ctx.stem, key);
            (
                ctx.dir.join(format!("{base}.snap")),
                ctx.dir.join(format!("{base}.snap.new")),
                ctx.update,
                format!("{} / {}", ctx.key_base, key),
                ctx.registry.clone(),
            )
        };

        // Record this `.snap` as referenced (whatever the outcome), so an unreferenced-snapshot
        // reconcile can tell orphaned files from ones a test still points at.
        if let Some(reg) = &registry {
            if let Ok(mut set) = reg.lock() {
                set.insert(snap.clone());
            }
        }

        let stored_doc = format_snapshot(&source, &actual);

        if update {
            if let Err(e) = write_snapshot(&snap, &stored_doc) {
                return Err(mlua::Error::RuntimeError(e));
            }
            let _ = std::fs::remove_file(&snap_new); // accepted → drop any pending .new
            return this.record(true, String::new);
        }

        match std::fs::read_to_string(&snap) {
            Ok(doc) => {
                let expected = snapshot_body(&doc);
                if expected == actual {
                    let _ = std::fs::remove_file(&snap_new);
                    this.record(true, String::new)
                } else {
                    let _ = write_snapshot(&snap_new, &stored_doc);
                    let diff = line_diff(expected, &actual);
                    let path = snap.display().to_string();
                    this.record(false, move || {
                        format!(
                            "snapshot mismatch ({path})\n{diff}\n  \
                             run `prova --update-snapshots` to accept, or see the .snap.new"
                        )
                    })
                }
            }
            Err(_) => {
                let _ = write_snapshot(&snap_new, &stored_doc);
                let path = snap.display().to_string();
                this.record(false, move || {
                    format!(
                        "no snapshot at {path} — wrote {path}.new; \
                         run `prova --update-snapshots` to accept it"
                    )
                })
            }
        }
    });
    // Identity, not structure: the *same* table/function/userdata (reference), or an equal
    // primitive (`rawequal` semantics). Complements the **deep** `equals` — use `is` to assert
    // "this is that same object", including tables that hold function fields `equals` can't compare.
}

/// Identity and truthiness: `:is`, `:is_true` / `:is_false` / `:is_nil` / `:is_truthy`.
fn add_identity_methods<M: UserDataMethods<Matcher>>(methods: &mut M) {
    methods.add_method("is", |_, this, other: Value| {
        let pass = this.subject == other;
        this.record(pass, || format!("expected {} to be (identity) {}", display(&this.subject), display(&other)))
    });
    methods.add_method("is_true", |_, this, ()| {
        let pass = matches!(this.subject, Value::Boolean(true));
        this.record(pass, || format!("expected true, got {}", display(&this.subject)))
    });
    methods.add_method("is_false", |_, this, ()| {
        let pass = matches!(this.subject, Value::Boolean(false));
        this.record(pass, || format!("expected false, got {}", display(&this.subject)))
    });
    methods.add_method("is_nil", |_, this, ()| {
        let pass = matches!(this.subject, Value::Nil);
        this.record(pass, || format!("expected nil, got {}", display(&this.subject)))
    });
    methods.add_method("is_truthy", |_, this, ()| {
        let pass = truthy(&this.subject);
        this.record(pass, || format!("expected a truthy value, got {}", display(&this.subject)))
    });
}

/// Containment and filesystem probes: `:contains`, `:exists`, `:is_file` / `:is_dir`.
fn add_content_methods<M: UserDataMethods<Matcher>>(methods: &mut M) {
    methods.add_method("contains", |_, this, needle: Value| {
        let pass = contains(&this.subject, &needle);
        this.record(pass, || {
            let shown = match (&this.subject, &needle) {
                (Value::String(s), Value::String(n)) => display_windowed(&s.to_string_lossy(), &n.to_string_lossy()),
                _ => display(&this.subject),
            };
            format!("expected {} to contain {}", shown, display(&needle))
        })
    });

    // Filesystem matchers: the subject is a path string (e.g. `t:expect(dir.."/Cargo.toml")`).
    //
    // `exists` means exists for whatever the subject IS — the same resolution `is_empty` below
    // already makes, and for the same reason. Sitting next to `is_nil` in every matcher listing,
    // `exists` reads as its opposite, so `expect(some_table):exists()` is the natural way to
    // write a presence check. It used to FAIL, reporting `expected path <table> to exist` about
    // a value that was never a path — a message no one can act on. The inconsistency was the
    // bug, not the expectation.
    //
    // Strings stay filesystem-checked: asserting a file is there is this matcher's load-bearing
    // use, and `expect(dir.."/f"):exists()` must keep failing when the file is missing. For a
    // string's presence, `never():is_nil()` is the matcher.
    methods.add_method("exists", |_, this, ()| {
        match subject_path(&this.subject) {
            Some(p) => {
                let pass = p.exists();
                let subject = display(&this.subject);
                // A separator-less string that is not on disk is far more likely a value someone
                // meant to null-check than a path they expected to find, so name the other
                // matcher rather than leaving them to guess.
                let looks_like_a_value = matches!(&this.subject, Value::String(_))
                    && !subject.contains(std::path::MAIN_SEPARATOR)
                    && !subject.contains('/');
                this.record(pass, move || {
                    if looks_like_a_value {
                        format!(
                            "expected path {subject} to exist — `exists` is a filesystem \
                             matcher; for a presence check use `never():is_nil()`"
                        )
                    } else {
                        format!("expected path {subject} to exist")
                    }
                })
            }
            // Not path-shaped at all (a table without `path`, a number, a boolean): the only
            // coherent reading is "this value is present".
            None => {
                let pass = !matches!(this.subject, Value::Nil);
                this.record(pass, || "expected a value to be present, got nil".to_string())
            }
        }
    });
    methods.add_method("is_file", |_, this, ()| {
        let pass = subject_path(&this.subject).is_some_and(|p| p.is_file());
        this.record(pass, || format!("expected {} to be a file", display(&this.subject)))
    });
    methods.add_method("is_dir", |_, this, ()| {
        let pass = subject_path(&this.subject).is_some_and(|p| p.is_dir());
        this.record(pass, || format!("expected {} to be a directory", display(&this.subject)))
    });
    // Empty means empty for whatever the subject IS: a string with no bytes, a table with no
    // entries, or a path with no children. It read as filesystem-only, so `expect(""):is_empty()`
    // and `expect({}):is_empty()` both FAILED — reporting `expected "" to be empty` about an
    // empty string, which no one can act on. `has_length(0)` already worked on both, so the
    // inconsistency was the bug, not the expectation.
}

/// Emptiness and render checks: `:is_empty`, `:is_fully_rendered`, `:is_falsy`.
fn add_emptiness_methods<M: UserDataMethods<Matcher>>(methods: &mut M) {
    methods.add_method("is_empty", |_, this, ()| {
        // A string is ambiguous — it may be a path OR a literal. Resolve it by what is on
        // disk: an existing path is a filesystem check (the long-standing behaviour), anything
        // else is its byte length. So `expect(dir):is_empty()` still asks the filesystem, and
        // `expect(""):is_empty()` finally answers about the string.
        let pass = match &this.subject {
            Value::Table(t) => t.clone().pairs::<Value, Value>().next().is_none(),
            Value::String(s) if subject_path(&this.subject).is_none_or(|p| !p.exists()) => s.as_bytes().is_empty(),
            other => path_is_empty(other),
        };
        this.record(pass, || format!("expected {} to be empty", display(&this.subject)))
    });

    // The signature archetype check: every file under a rendered tree (a path string, or a
    // tree/dir handle with a `path`) must be free of leftover template markers — no `{{`, `{%`,
    // or `{#` in file *contents* or *path segments*. GitHub Actions `${{ … }}` expressions are
    // legitimately present in rendered workflows, so they are excluded. Tedious to hand-roll
    // (glob every file, read, scan); one call here.
    methods.add_method("is_fully_rendered", |_, this, ()| {
        let offenders = match subject_path(&this.subject) {
            Some(p) => unrendered_markers(&p),
            None => vec!["subject is not a path or tree handle".to_string()],
        };
        let pass = offenders.is_empty();
        this.record(pass, || {
            let shown = offenders.iter().take(10).cloned().collect::<Vec<_>>().join("\n    ");
            let more = if offenders.len() > 10 {
                format!("\n    … and {} more", offenders.len() - 10)
            } else {
                String::new()
            };
            format!(
                "expected {} to be fully rendered, but found unrendered template markers:\n    {shown}{more}",
                display(&this.subject)
            )
        })
    });

    methods.add_method("is_falsy", |_, this, ()| {
        let pass = !truthy(&this.subject);
        this.record(pass, || format!("expected a falsy value, got {}", display(&this.subject)))
    });

    // Polymorphic on the argument (the `contains` precedent — docs/plans/api-freeze.md §3):
    // a STRING is a Lua pattern match on a string subject (delegates to `string.find`); a
    // TABLE is a recursive structural SUBSET — every key in the shape must exist in the
    // subject and recursively match, extra subject keys ignored, arrays same-index. One
    // semantics for every surface that matches shapes; spec: proofs/spec/matching/.
}

/// Shape and ordering: `:matches`, `:has_length`, `:is_one_of`, `:gt` / `:gte` / `:lt` / `:lte`.
fn add_shape_methods<M: UserDataMethods<Matcher>>(methods: &mut M) {
    methods.add_method("matches", |lua, this, arg: Value| match arg {
        Value::String(pattern) => {
            let pattern = pattern.to_str()?.to_string();
            let (pass, subject) = match &this.subject {
                Value::String(s) => {
                    let subject = s.to_str()?.to_string();
                    let find: mlua::Function = lua.globals().get::<Table>("string")?.get("find")?;
                    let found: Value = find.call((subject.clone(), pattern.clone()))?;
                    (!matches!(found, Value::Nil), subject)
                }
                other => (false, display(other)),
            };
            this.record(pass, || format!("expected {subject:?} to match pattern {pattern:?}"))
        }
        Value::Table(shape) => {
            let mismatch = match &this.subject {
                Value::Table(subject) => subset_mismatch(&shape, subject, &mut Vec::new()),
                other => Some(format!("expected a table, got {}", display(other))),
            };
            let pass = mismatch.is_none();
            this.record(pass, || match mismatch {
                Some(detail) => format!("does not match shape — {detail}"),
                None => "matches the shape".to_string(),
            })
        }
        _ => Err(mlua::Error::RuntimeError("matches takes a Lua pattern (string) or a shape (table)".into())),
    });

    methods.add_method("has_length", |_, this, n: i64| {
        let len = value_length(&this.subject);
        this.record(len == Some(n), || match len {
            Some(l) => format!("expected length {n}, got {l}"),
            None => format!("expected a string/table of length {n}, got {}", display(&this.subject)),
        })
    });

    methods.add_method("is_one_of", |_, this, options: Table| {
        let mut pass = false;
        for item in options.sequence_values::<Value>() {
            if values_equal(&this.subject, &item?) {
                pass = true;
                break;
            }
        }
        this.record(pass, || format!("expected {} to be one of the given options", display(&this.subject)))
    });

    methods.add_method("gt", |_, this, n: f64| {
        let pass = as_number(&this.subject).is_some_and(|x| x > n);
        this.record(pass, || format!("expected {} > {n}", display(&this.subject)))
    });
    methods.add_method("gte", |_, this, n: f64| {
        let pass = as_number(&this.subject).is_some_and(|x| x >= n);
        this.record(pass, || format!("expected {} >= {n}", display(&this.subject)))
    });
    methods.add_method("lt", |_, this, n: f64| {
        let pass = as_number(&this.subject).is_some_and(|x| x < n);
        this.record(pass, || format!("expected {} < {n}", display(&this.subject)))
    });
    methods.add_method("lte", |_, this, n: f64| {
        let pass = as_number(&this.subject).is_some_and(|x| x <= n);
        this.record(pass, || format!("expected {} <= {n}", display(&this.subject)))
    });
}

impl UserData for Matcher {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        add_mode_methods(methods);
        add_equality_methods(methods);
        add_snapshot_method(methods);
        add_identity_methods(methods);
        add_content_methods(methods);
        add_emptiness_methods(methods);
        add_shape_methods(methods);
    }
}

/// A `Value` interpreted as a filesystem path: a string, or a handle table with a `path` field
/// (as returned by `archetect.render(...)` — `t:expect(out:file("Cargo.toml")):exists()`).
pub fn subject_path(v: &Value) -> Option<PathBuf> {
    match v {
        Value::String(s) => s.to_str().ok().map(|bs| PathBuf::from(&*bs)),
        Value::Table(t) => t.get::<Option<String>>("path").ok().flatten().map(PathBuf::from),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Value helpers
// ---------------------------------------------------------------------------------------------

pub fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Nil | Value::Boolean(false))
}

/// How deep `equals` will walk before refusing to go further.
///
/// A guard against CYCLES, not against depth. Two tables that each contain themselves describe an
/// infinite structure, and a naive walk follows it until the stack dies — measured: `t:expect(a)
/// :equals(b)` on two self-referencing tables aborted the whole runner with a stack overflow,
/// exit 134, no verdict and no report for any test in the run. A failed assertion is a result; a
/// dead process is not.
///
/// Deliberately far beyond real data. A payload nested 64 deep is already pathological, so the cap
/// only ever fires on a cycle — and `:matches` is unaffected, since it walks the finite SHAPE
/// rather than the subject.
const MAX_EQUALS_DEPTH: usize = 64;

pub fn values_equal(a: &Value, b: &Value) -> bool {
    values_equal_at(a, b, 0)
}

fn values_equal_at(a: &Value, b: &Value, depth: usize) -> bool {
    if depth > MAX_EQUALS_DEPTH {
        // Unequal rather than a panic: this is an assertion, and its job is to produce a verdict.
        // The only structures that reach here are cyclic, and two distinct infinite structures
        // being reported as different is a defensible answer where aborting is not.
        return false;
    }
    match (a, b) {
        (Value::Nil, Value::Nil) => true,
        (Value::Boolean(x), Value::Boolean(y)) => x == y,
        (Value::Integer(x), Value::Integer(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x == y,
        (Value::Integer(x), Value::Number(y)) | (Value::Number(y), Value::Integer(x)) => (*x as f64) == *y,
        (Value::String(x), Value::String(y)) => x.to_string_lossy() == y.to_string_lossy(),
        // Identity first: the same table IS equal to itself, and short-circuiting here makes a
        // self-referencing structure terminate instead of walking its own cycle forever.
        (Value::Table(x), Value::Table(y)) if x.to_pointer() == y.to_pointer() => true,
        (Value::Table(x), Value::Table(y)) => tables_equal_at(x, y, depth),
        // Sentinels (json.null) and other lightuserdata compare by identity — what makes
        // `t:expect({ x = json.null }):matches{ x = json.null }` hold (api-freeze §3).
        (Value::LightUserData(x), Value::LightUserData(y)) => x == y,
        _ => false,
    }
}

/// The structural-subset walk behind `:matches(shape)`: every key present in `shape` must exist
/// in `subject` and recursively match; extra subject keys are ignored; an array is just integer
/// keys, so elements match same-index (a shape array shorter than the subject's passes, longer
/// fails on the missing index). Scalar leaves compare with `values_equal` (int↔float coercion).
/// Returns the FIRST mismatch as a `path: expected X, got Y` line — the table-aware diff that
/// pinpoints `status.readyReplicas: expected 3, got 1` instead of `<table> != <table>`.
pub fn subset_mismatch(shape: &Table, subject: &Table, path: &mut Vec<String>) -> Option<String> {
    for pair in sorted_pairs(shape) {
        let Ok((key, expected)) = pair else {
            return Some(format!("{}: unreadable shape entry", path_str(path)));
        };
        path.push(key_segment(&key));
        let actual: Value = subject.get::<Value>(key).unwrap_or(Value::Nil);
        let mismatch = match (&expected, &actual) {
            (Value::Table(es), Value::Table(actual_t)) => subset_mismatch(es, actual_t, path),
            _ if values_equal(&expected, &actual) => None,
            (_, Value::Nil) => Some(format!("{}: expected {}, got nothing", path_str(path), display(&expected))),
            _ => Some(format!("{}: expected {}, got {}", path_str(path), display(&expected), display(&actual))),
        };
        path.pop();
        if mismatch.is_some() {
            return mismatch;
        }
    }
    None
}

/// `equals`' failure: two tables name their first difference by path, as `matches` does, rather
/// than `expected <table>, got <table>`.
fn unequal(expected: &Value, actual: &Value) -> String {
    let head = format!("expected {}, got {}", display(expected), display(actual));
    let (Value::Table(e), Value::Table(a)) = (expected, actual) else { return head };
    let first = subset_mismatch(e, a, &mut Vec::new()).or_else(|| extra_key(a, e, &mut Vec::new()));
    match first {
        Some(at) => format!("{head}: first difference at {at}"),
        None => head,
    }
}

/// The first key `actual` has that `expected` lacks, walking tables both hold.
fn extra_key(actual: &Table, expected: &Table, path: &mut Vec<String>) -> Option<String> {
    for pair in sorted_pairs(actual) {
        let Ok((key, value)) = pair else { continue };
        path.push(key_segment(&key));
        let found = match (expected.get::<Value>(key).unwrap_or(Value::Nil), &value) {
            (Value::Nil, _) => Some(format!("{}: expected nothing, got {}", path_str(path), display(&value))),
            (Value::Table(e), Value::Table(a)) => extra_key(a, &e, path),
            _ => None,
        };
        path.pop();
        if found.is_some() {
            return found;
        }
    }
    None
}

/// A table's pairs in a fixed order (integer keys ascending, then strings, then false before true,
/// then the rest by type; a table key's identity has no stable order), so the difference a diff names is the same on every run: Lua's hash order is not.
fn sorted_pairs(t: &Table) -> Vec<mlua::Result<(Value, Value)>> {
    let mut ok: Vec<(Value, Value)> = Vec::new();
    let mut bad: Vec<mlua::Result<(Value, Value)>> = Vec::new();
    for pair in t.clone().pairs::<Value, Value>() {
        match pair {
            Ok(kv) => ok.push(kv),
            Err(e) => bad.push(Err(e)),
        }
    }
    let rank = |k: &Value| match k {
        Value::Integer(i) => (0, *i as f64, String::new()),
        Value::Number(n) => (0, *n, String::new()),
        Value::String(s) => (1, 0.0, s.to_string_lossy().to_string()),
        Value::Boolean(b) => (2, f64::from(u8::from(*b)), String::new()),
        other => (3, 0.0, other.type_name().to_string()),
    };
    ok.sort_by(|a, b| {
        let (ka, kb) = (rank(&a.0), rank(&b.0));
        ka.0.cmp(&kb.0).then(ka.1.total_cmp(&kb.1)).then(ka.2.cmp(&kb.2))
    });
    ok.into_iter().map(Ok).chain(bad).collect()
}

/// One path segment for the subset diff: array indices render as `[i]`, string keys as-is.
pub fn key_segment(key: &Value) -> String {
    match key {
        Value::Integer(i) => format!("[{i}]"),
        Value::String(s) => s.to_string_lossy().to_string(),
        other => format!("[{}]", display(other)),
    }
}

/// Join diff path segments: dots between named keys, indices appended (`status.conditions[1].type`).
pub fn path_str(path: &[String]) -> String {
    if path.is_empty() {
        return "(root)".to_string();
    }
    let mut out = String::new();
    for seg in path {
        if !seg.starts_with('[') && !out.is_empty() {
            out.push('.');
        }
        out.push_str(seg);
    }
    out
}

/// Deep table equality: same set of keys, values recursively equal. (Cyclic tables are not guarded
/// — test data is expected to be acyclic.)
/// Exact table equality, both ways: every key in `x` matches in `y`, and the key counts agree.
///
/// `depth` is the cycle guard's ply counter — see `MAX_EQUALS_DEPTH`. Callers outside the
/// recursion pass 0; there is no wrapper hiding it, because a comparison that cannot say how deep
/// it already is cannot be bounded.
pub fn tables_equal_at(x: &Table, y: &Table, depth: usize) -> bool {
    let mut x_keys = 0;
    for pair in x.clone().pairs::<Value, Value>() {
        let Ok((key, xv)) = pair else { return false };
        x_keys += 1;
        match y.get::<Value>(key) {
            Ok(yv) if values_equal_at(&xv, &yv, depth + 1) => {}
            _ => return false,
        }
    }
    // Equal key counts (with every x-key matched in y) means no extra keys on either side.
    let y_keys = y.clone().pairs::<Value, Value>().count();
    x_keys == y_keys
}

pub fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Integer(i) => Some(*i as f64),
        Value::Number(n) => Some(*n),
        _ => None,
    }
}

/// Length of a string (bytes, matching Lua `#`) or a table (sequence length).
pub fn value_length(v: &Value) -> Option<i64> {
    match v {
        Value::String(s) => Some(s.as_bytes().len() as i64),
        Value::Table(t) => Some(t.raw_len() as i64),
        _ => None,
    }
}

/// `is_empty` on a path subject: an empty directory, or a zero-byte file. A non-path (or missing
/// path) is not empty.
pub fn path_is_empty(v: &Value) -> bool {
    let Some(path) = subject_path(v) else {
        return false;
    };
    if path.is_dir() {
        std::fs::read_dir(&path).map(|mut entries| entries.next().is_none()).unwrap_or(false)
    } else {
        std::fs::metadata(&path).map(|m| m.len() == 0).unwrap_or(false)
    }
}

/// Byte index of the first unrendered jinja marker (`{{`, `{%`, `{#`) in `s` that is *not* part of a
/// GitHub Actions `${{ … }}` expression (i.e. not immediately preceded by `$`). `None` if clean.
pub fn first_marker(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'{' && matches!(b[i + 1], b'{' | b'%' | b'#') {
            let preceded_by_dollar = i > 0 && b[i - 1] == b'$';
            if !preceded_by_dollar {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Every leftover-template-marker offender under `root` — an unrendered `{{`/`{%`/`{#` in a file's
/// contents (reported as `relpath:line: snippet`) or in a path segment (`relpath (unrendered path
/// segment)`). Binary/unreadable files are skipped. A missing `root` is itself an offender.
pub fn unrendered_markers(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if !root.exists() {
        return vec![format!("{}: path does not exist", root.display())];
    }
    let scan_file = |path: &Path, rel: &Path, out: &mut Vec<String>| {
        if let Ok(contents) = std::fs::read_to_string(path) {
            if let Some(idx) = first_marker(&contents) {
                let line = contents[..idx].matches('\n').count() + 1;
                let snippet: String = contents[idx..].lines().next().unwrap_or("").trim().chars().take(60).collect();
                out.push(format!("{}:{line}: {snippet}", rel.display()));
            }
        }
    };
    if root.is_file() {
        scan_file(root, Path::new(root.file_name().unwrap_or_default()), &mut out);
        return out;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            // An unrendered *name* (only the segment's own name, so a bad parent isn't re-reported
            // for every child).
            if first_marker(&entry.file_name().to_string_lossy()).is_some() {
                out.push(format!("{} (unrendered path segment)", rel.display()));
            }
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                scan_file(&path, &rel, &mut out);
            }
        }
    }
    out.sort();
    out
}

pub fn contains(subject: &Value, needle: &Value) -> bool {
    match subject {
        Value::String(s) => match needle {
            Value::String(n) => s.to_string_lossy().contains(&*n.to_string_lossy()),
            _ => false,
        },
        Value::Table(t) => {
            for (_, v) in t.clone().pairs::<Value, Value>().flatten() {
                if values_equal(&v, needle) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

/// Render a string subject for a `contains` diagnostic without dumping it whole. Small subjects
/// print verbatim (unchanged behavior); large ones show a window — around the first match when
/// there is one (the `never()` polarity: WHERE it matched is the actionable part), else the head
/// and tail (the plain polarity: the subject's edges, since no middle is more relevant than any
/// other). Field-reported: a `contains` against a captured CLI transcript dumped ~3KB into every
/// diagnostic line, burying the needle it was about.
pub fn display_windowed(subject: &str, needle: &str) -> String {
    const LIMIT: usize = 600; // below this, verbatim
    const WINDOW: usize = 240; // bytes shown per side of a cut
    if subject.len() <= LIMIT {
        return format!("{subject:?}");
    }
    // Nearest char boundary at-or-before `i`, so a cut never lands mid-UTF-8.
    let clamp = |mut i: usize| -> usize {
        i = i.min(subject.len());
        while !subject.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let elide = |n: usize| format!(" …[{n} bytes elided]… ");
    if let Some(at) = (!needle.is_empty()).then(|| subject.find(needle)).flatten() {
        let start = clamp(at.saturating_sub(WINDOW));
        let end = clamp((at + needle.len() + WINDOW).min(subject.len()));
        let mut out = String::new();
        if start > 0 {
            out.push_str(&elide(start));
        }
        out.push_str(&format!("{:?}", &subject[start..end]));
        if end < subject.len() {
            out.push_str(&elide(subject.len() - end));
        }
        out
    } else {
        let head = clamp(WINDOW);
        let tail = clamp(subject.len() - WINDOW);
        format!("{:?}{}{:?}", &subject[..head], elide(tail - head), &subject[tail..])
    }
}

pub fn display(v: &Value) -> String {
    match v {
        Value::Nil => "nil".into(),
        Value::Boolean(b) => b.to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("{:?}", s.to_string_lossy()),
        Value::Table(_) => "<table>".into(),
        Value::Function(_) => "<function>".into(),
        other => format!("<{}>", other.type_name()),
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    /// A clock that moves only when `:eventually` sleeps on it, by exactly what it asked.
    #[cfg(feature = "eventually")]
    struct VirtualWaiter {
        now_ms: std::sync::atomic::AtomicU64,
        sleeps: std::sync::atomic::AtomicUsize,
    }

    #[cfg(feature = "eventually")]
    impl Waiter for VirtualWaiter {
        fn now(&self) -> Duration {
            Duration::from_millis(self.now_ms.load(std::sync::atomic::Ordering::SeqCst))
        }
        fn sleep(&self, d: Duration) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
            let ms = u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
            self.now_ms.fetch_add(ms, std::sync::atomic::Ordering::SeqCst);
            self.sleeps.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(std::future::ready(()))
        }
    }

    /// `:eventually` reads the time and waits only through the host's waiter (`set_waiter`), so a
    /// host on a manual or injected clock drives it by that clock: a 30 s timeout polled every
    /// second times out after 30 s of ITS time, in a moment of real time, having slept 30 times.
    #[cfg(feature = "eventually")]
    #[tokio::test]
    async fn eventually_waits_on_the_hosts_clock_not_the_real_one() {
        let lua = Lua::new();
        let waiter = Arc::new(VirtualWaiter {
            now_ms: std::sync::atomic::AtomicU64::new(0),
            sleeps: std::sync::atomic::AtomicUsize::new(0),
        });
        set_waiter(&lua, waiter.clone());
        let run = new_run();
        let never: mlua::Function = lua.load("return function() return 1 end").eval().unwrap();
        let m = lua
            .create_userdata(Matcher {
                subject: Value::Function(never),
                label: None,
                negated: false,
                run: run.clone(),
                probe: None,
            })
            .unwrap();
        lua.globals().set("m", m).unwrap();
        let began = std::time::Instant::now();
        let outcome =
            lua.load(r#"return m:eventually({ timeout = "30s", every = "1s" }):equals(2)"#).call_async::<()>(()).await;
        assert!(began.elapsed() < Duration::from_secs(5), "waited for real: {:?}", began.elapsed());
        assert_eq!(
            waiter.sleeps.load(std::sync::atomic::Ordering::SeqCst),
            30,
            "one sleep per poll, on the host's clock"
        );
        let failure = lock(&run).failure.clone().or_else(|| outcome.err().map(|e| e.to_string())).unwrap_or_default();
        assert!(failure.contains("timed out after 30s"), "the timeout is the host clock's 30 s: {failure}");
    }

    fn lua_table(lua: &Lua, pairs: &[(&str, Value)]) -> Table {
        let t = lua.create_table().unwrap();
        for (k, v) in pairs {
            t.set(*k, v.clone()).unwrap();
        }
        t
    }

    /// The equality every matcher leaf stands on: int↔float coercion holds (a Lua `1` and a
    /// JSON-decoded `1.0` are the same fact), strings compare by content, and cross-type never
    /// silently coerces.
    #[test]
    fn values_equal_coerces_numbers_and_nothing_else() {
        let lua = Lua::new();
        assert!(values_equal(&Value::Integer(1), &Value::Number(1.0)));
        assert!(!values_equal(&Value::Integer(1), &Value::Number(1.5)));
        let a = lua.create_string("x").unwrap();
        let b = lua.create_string("x").unwrap();
        assert!(values_equal(&Value::String(a), &Value::String(b)));
        assert!(!values_equal(&Value::Integer(1), &Value::Boolean(true)));
        assert!(!values_equal(&Value::Nil, &Value::Boolean(false)));
    }

    /// A cyclic structure must produce a VERDICT, not kill the process.
    ///
    /// Measured before the guard: `t:expect(a):equals(b)` on two self-referencing tables walked the
    /// cycle until the stack died — `fatal runtime error: stack overflow`, exit 134, taking down
    /// the whole run. Every test in that run lost its result, not just this assertion. An
    /// assertion's job is to answer; a dead process answers nothing.
    #[test]
    fn cyclic_tables_are_compared_without_walking_forever() {
        let lua = Lua::new();
        let a = lua.create_table().unwrap();
        a.set("self", a.clone()).unwrap();
        let b = lua.create_table().unwrap();
        b.set("self", b.clone()).unwrap();

        // Two DISTINCT infinite structures: the depth cap answers rather than aborting.
        assert!(!values_equal(&Value::Table(a.clone()), &Value::Table(b)));

        // The same table is equal to itself — identity short-circuits before any walk, which is
        // both correct and what makes a self-cycle terminate at all.
        assert!(values_equal(&Value::Table(a.clone()), &Value::Table(a)));
    }

    /// The guard must not change ordinary answers: real payloads are shallow, and a cap that
    /// fired on them would turn equal things unequal — a worse bug, and a silent one.
    #[test]
    fn ordinary_nesting_is_unaffected_by_the_depth_guard() {
        let lua = Lua::new();
        let deep = |leaf: i64| {
            let mut t = lua.create_table().unwrap();
            t.set("leaf", leaf).unwrap();
            for _ in 0..30 {
                let outer = lua.create_table().unwrap();
                outer.set("inner", t).unwrap();
                t = outer;
            }
            t
        };
        assert!(values_equal(&Value::Table(deep(1)), &Value::Table(deep(1))), "30 deep still compares");
        assert!(!values_equal(&Value::Table(deep(1)), &Value::Table(deep(2))), "…and still discriminates");
    }

    /// The structural-subset walk behind `:matches` and the §6 journal filter: shape keys must
    /// match, extra subject keys are unconstrained, and the FIRST mismatch names its dotted path
    /// — the diff a failing assertion prints.
    #[test]
    fn subset_mismatch_ignores_extras_and_names_the_path() {
        let lua = Lua::new();
        let inner_shape = lua_table(&lua, &[("status", Value::Integer(200))]);
        let shape = lua_table(&lua, &[("reply", Value::Table(inner_shape))]);

        let inner_ok = lua_table(&lua, &[("status", Value::Integer(200)), ("extra", Value::Boolean(true))]);
        let subject = lua_table(&lua, &[("reply", Value::Table(inner_ok)), ("noise", Value::Integer(9))]);
        assert_eq!(subset_mismatch(&shape, &subject, &mut Vec::new()), None);

        let inner_bad = lua_table(&lua, &[("status", Value::Integer(500))]);
        let subject = lua_table(&lua, &[("reply", Value::Table(inner_bad))]);
        let msg = subset_mismatch(&shape, &subject, &mut Vec::new()).unwrap();
        assert!(msg.contains("reply.status"), "names the dotted path: {msg}");
        assert!(msg.contains("200") && msg.contains("500"), "shows both sides: {msg}");

        let subject = lua_table(&lua, &[]);
        let msg = subset_mismatch(&shape, &subject, &mut Vec::new()).unwrap();
        assert!(msg.contains("got nothing"), "absence reads as absence: {msg}");
    }

    /// `contains` is content for strings, membership for tables — and membership uses the same
    /// coercing equality as everything else.
    #[test]
    fn contains_is_substring_or_membership() {
        let lua = Lua::new();
        let s = Value::String(lua.create_string("hello world").unwrap());
        let needle = Value::String(lua.create_string("lo wo").unwrap());
        assert!(contains(&s, &needle));

        let arr = lua.create_table().unwrap();
        arr.push(1).unwrap();
        arr.push(2.0).unwrap();
        assert!(contains(&Value::Table(arr.clone()), &Value::Number(2.0)));
        assert!(contains(&Value::Table(arr.clone()), &Value::Integer(2)), "membership coerces int↔float");
        assert!(!contains(&Value::Table(arr), &Value::Integer(3)));
        assert!(!contains(&Value::Integer(5), &Value::Integer(5)), "a scalar contains nothing");
    }

    /// `has_length`'s substrate: strings measure in BYTES (what wire assertions need), tables by
    /// raw sequence length, and unmeasurable values answer None rather than 0.
    #[test]
    fn value_length_measures_bytes_and_rows() {
        let lua = Lua::new();
        let s = Value::String(lua.create_string("héllo").unwrap());
        assert_eq!(value_length(&s), Some(6), "é is two bytes — bytes, not chars");
        let arr = lua.create_table().unwrap();
        arr.push("a").unwrap();
        arr.push("b").unwrap();
        assert_eq!(value_length(&Value::Table(arr)), Some(2));
        assert_eq!(value_length(&Value::Integer(7)), None);
    }

    /// The diff-path rendering a subset mismatch reports: named keys join with dots, indices
    /// append bracketed, and an empty path names the root.
    #[test]
    fn diff_paths_render_keys_dots_and_indices() {
        let lua = Lua::new();
        assert_eq!(key_segment(&Value::Integer(3)), "[3]");
        assert_eq!(key_segment(&Value::String(lua.create_string("type").unwrap())), "type");
        assert_eq!(key_segment(&Value::Boolean(true)), "[true]");
        assert_eq!(path_str(&[]), "(root)");
        assert_eq!(
            path_str(&["status".into(), "conditions".into(), "[1]".into(), "type".into()]),
            "status.conditions[1].type"
        );
    }

    /// Deep table equality is exact on BOTH sides: a matched subset with extra keys on either
    /// table is not equality, and nesting recurses through values_equal's number coercion.
    #[test]
    fn tables_equal_is_exact_both_ways() {
        let lua = Lua::new();
        let a = lua_table(&lua, &[("x", Value::Integer(1))]);
        let b = lua_table(&lua, &[("x", Value::Number(1.0))]);
        assert!(tables_equal_at(&a, &b, 0), "coerced numbers are equal values");
        let extra = lua_table(&lua, &[("x", Value::Integer(1)), ("y", Value::Integer(2))]);
        assert!(!tables_equal_at(&a, &extra, 0), "an extra key on the right is inequality");
        assert!(!tables_equal_at(&extra, &a, 0), "and on the left");

        assert_eq!(as_number(&Value::Integer(2)), Some(2.0));
        assert_eq!(as_number(&Value::Number(2.5)), Some(2.5));
        assert_eq!(as_number(&Value::Boolean(true)), None);
    }

    /// The jinja-marker scan behind `is_rendered`: each marker form is found by byte offset,
    /// GitHub Actions' `${{ … }}` is NOT an offender, and clean text is None.
    #[test]
    fn first_marker_finds_jinja_but_spares_actions_expressions() {
        assert_eq!(first_marker("hello {{ name }}"), Some(6));
        assert_eq!(first_marker("{% if x %}"), Some(0));
        assert_eq!(first_marker("a {# note #}"), Some(2));
        assert_eq!(first_marker("run: ${{ github.sha }}"), None, "$-prefixed is Actions, not jinja");
        assert_eq!(first_marker("plain text { brace }"), None);
        assert_eq!(first_marker("${{ ok }} but {{ bad }}"), Some(14), "the real one still reports");
    }

    /// The render-tree sweep: offenders are named as relpath:line: snippet, an unrendered path
    /// SEGMENT is its own offender (once, not per child), clean trees answer empty, and a
    /// missing root is itself the finding.
    #[test]
    fn unrendered_markers_name_every_offender_once() {
        let root = std::env::temp_dir().join(format!("prova-markers-ut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(root.join("README.md"), "# {{ project_name }}\n").unwrap();
        std::fs::create_dir_all(root.join("{{ crate_dir }}")).unwrap();
        std::fs::write(root.join("{{ crate_dir }}/lib.rs"), "clean\n").unwrap();

        let found = unrendered_markers(&root);
        assert_eq!(
            found,
            vec![
                "README.md:1: {{ project_name }}".to_string(),
                "{{ crate_dir }} (unrendered path segment)".to_string(),
            ],
            "one finding per offender, sorted; the bad dir is not re-reported per child"
        );

        assert!(unrendered_markers(&root.join("src")).is_empty(), "a clean tree answers empty");
        let missing = root.join("gone");
        let found = unrendered_markers(&missing);
        assert_eq!(found.len(), 1);
        assert!(found[0].ends_with("path does not exist"), "{found:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `is_empty` on filesystem subjects: an empty dir and a zero-byte file are empty; a
    /// populated dir, a non-empty file, and a missing path are not.
    #[test]
    fn path_emptiness_is_a_filesystem_fact() {
        let lua = Lua::new();
        let root = std::env::temp_dir().join(format!("prova-empty-ut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("empty-dir")).unwrap();
        std::fs::write(root.join("zero.txt"), "").unwrap();
        std::fs::write(root.join("full.txt"), "x").unwrap();

        let path_value = |p: &Path| Value::String(lua.create_string(p.to_str().unwrap()).unwrap());
        assert!(path_is_empty(&path_value(&root.join("empty-dir"))));
        assert!(path_is_empty(&path_value(&root.join("zero.txt"))));
        assert!(!path_is_empty(&path_value(&root)), "a dir with entries is not empty");
        assert!(!path_is_empty(&path_value(&root.join("full.txt"))));
        assert!(!path_is_empty(&path_value(&root.join("absent"))), "missing is not empty");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Small subjects print whole — the windowing must not touch the common case, where the
    /// diagnostic IS the value.
    #[test]
    fn a_small_subject_is_rendered_verbatim() {
        let s = "just a line";
        assert_eq!(display_windowed(s, "a"), format!("{s:?}"));
        let at_limit = "x".repeat(600);
        assert_eq!(display_windowed(&at_limit, "x"), format!("{at_limit:?}"));
    }

    /// For a `never():contains` failure, WHERE it matched is the actionable part, so a large
    /// subject is windowed around the first match rather than dumped. Reported from the field: a
    /// `contains` against a captured CLI transcript put ~3KB on every diagnostic line and buried
    /// the needle it was about.
    #[test]
    fn a_large_subject_is_windowed_around_the_match() {
        let subject = format!("{}NEEDLE{}", "a".repeat(1000), "b".repeat(1000));
        let out = display_windowed(&subject, "NEEDLE");

        assert!(out.contains("NEEDLE"), "the window keeps what the assertion was about");
        assert!(out.len() < subject.len() / 2, "and it is much shorter than the subject");
        assert!(out.contains("bytes elided"), "the cut is declared, not silent");
        // Both sides were cut, and each elision counts the bytes it stands for.
        assert!(out.starts_with(" …[760 bytes elided]… "), "{out}");
        assert!(out.ends_with(" …[760 bytes elided]… "), "{out}");
    }

    /// With no match, no middle is more relevant than any other, so the edges are shown — the
    /// head and tail are where a transcript says what it was and how it ended.
    #[test]
    fn a_large_subject_with_no_match_shows_its_edges() {
        let subject = format!("{}{}", "head".repeat(200), "tail".repeat(200));
        let out = display_windowed(&subject, "absent");
        assert!(out.starts_with("\"head"), "{out}");
        assert!(out.ends_with("tail\""), "{out}");
        assert!(out.contains("bytes elided"));

        // An empty needle has nothing to centre on and takes the same path.
        assert_eq!(display_windowed(&subject, ""), out);
    }

    /// Every cut slides to a char boundary. Slicing a `str` mid-UTF-8 PANICS, and this code runs
    /// while a failure is being reported — so the bug would replace an assertion's diagnostic
    /// with a dead runner, which is the one outcome an assertion must never produce.
    #[test]
    fn cuts_never_land_mid_character() {
        // A one-byte lead-in makes every 3-byte char start at an offset the window lands inside.
        let subject = format!("x{}", "日".repeat(400));
        let out = display_windowed(&subject, "absent");
        assert!(out.contains("bytes elided"));

        // …and the same with a match, where both cuts are computed from the needle's position.
        let around = format!("x{}NEEDLE{}", "日".repeat(400), "日".repeat(400));
        assert!(display_windowed(&around, "NEEDLE").contains("NEEDLE"));
    }
}
