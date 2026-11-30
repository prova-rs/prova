//! The plant's unified-diff applier (`prova tests falsify --patch`): exact or nothing.
//!
//! A plant is evidence only when the defect planted is the defect the author wrote, so this applier
//! has no fuzz and no offset search: every hunk's context and removed lines must equal the file's
//! bytes at the stated position, terminators included, or the WHOLE plant is refused before any file
//! is written, naming the file and the hunk. It reads bytes, never text, so a file that is not UTF-8
//! is planted (and restored) as exactly what it is. Modify, create (`--- /dev/null`) and delete
//! (`+++ /dev/null`) are the three shapes; a file named twice in one patch is refused as ambiguous.

use std::path::{Component, Path, PathBuf};

/// One file's planned change: its bytes before (`None`: the plant creates it) and after (`None`:
/// the plant deletes it), relative to the tree's root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    pub path: PathBuf,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

/// One line of a hunk: what it says, and the bytes it stands for (its terminator included, unless a
/// `\ No newline at end of file` marker followed it).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Context(Vec<u8>),
    Removed(Vec<u8>),
    Added(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Hunk {
    old_start: usize,
    old_count: usize,
    lines: Vec<Line>,
}

/// One file's section of the patch.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FilePatch {
    old: Option<String>,
    new: Option<String>,
    hunks: Vec<Hunk>,
}

/// Plan every change `patch` makes under `root`, reading the current bytes; `Err` names the file and
/// the hunk that does not match, and nothing has been written.
pub(crate) fn plan(root: &Path, patch: &[u8]) -> Result<Vec<Change>, String> {
    let files = parse(patch)?;
    if files.is_empty() {
        return Err("the patch has no file sections (no `--- a/…` / `+++ b/…` headers)".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for fp in &files {
        let rel = target_path(fp)?;
        if !seen.insert(rel.clone()) {
            return Err(format!("{}: named twice in one patch — plant it as one section", rel.display()));
        }
        no_symlink(root, &rel)?;
        out.push(plan_file(root, &rel, fp)?);
    }
    Ok(out)
}

/// The tree-relative path a section changes, refused when it could leave the tree.
fn target_path(fp: &FilePatch) -> Result<PathBuf, String> {
    let name = fp.new.as_deref().or(fp.old.as_deref()).ok_or("a section with both sides /dev/null")?;
    let path = PathBuf::from(name);
    let escapes = path.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
    if escapes || name.is_empty() {
        return Err(format!("{name}: a plant only touches files inside the tree (no absolute path, no `..`)"));
    }
    if let (Some(old), Some(new)) = (&fp.old, &fp.new) {
        if old != new {
            return Err(format!("{old} → {new}: a rename is not planted — plant a delete and a create"));
        }
    }
    Ok(path)
}

/// Refuse a path with a symlink in any component: what it names may lie outside the tree, and a plant
/// would replace the link (or write through it) where a restore could not put it back.
fn no_symlink(root: &Path, rel: &Path) -> Result<(), String> {
    let mut at = root.to_path_buf();
    for part in rel.components() {
        at.push(part);
        if std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
            let link = at.strip_prefix(root).unwrap_or(&at).display();
            return Err(format!(
                "{}: {link} is a symlink, and a plant only writes the tree's own files — plant the file it points to",
                rel.display()
            ));
        }
    }
    Ok(())
}

fn plan_file(root: &Path, rel: &Path, fp: &FilePatch) -> Result<Change, String> {
    let abs = root.join(rel);
    let shown = rel.display();
    let before = match std::fs::read(&abs) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{shown}: cannot be read: {e}")),
    };
    match (&fp.old, &fp.new, &before) {
        (None, _, Some(_)) => return Err(format!("{shown}: the patch creates it, and it already exists")),
        (Some(_), _, None) => return Err(format!("{shown}: the patch changes it, and it does not exist")),
        _ => {}
    }
    let after =
        apply_hunks(before.as_deref().unwrap_or_default(), &fp.hunks).map_err(|why| format!("{shown}: {why}"))?;
    let after = match fp.new {
        Some(_) => Some(after),
        None if after.is_empty() => None,
        None => return Err(format!("{shown}: the patch deletes it, and its hunks do not remove every byte")),
    };
    Ok(Change { path: rel.to_path_buf(), before, after })
}

/// `bytes` split into lines, each keeping its terminator (the last may have none).
fn lines_of(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|b| *b == b'\n').collect()
}

/// Apply `hunks` to `bytes` exactly: each hunk's old side must equal the file at its stated line.
fn apply_hunks(bytes: &[u8], hunks: &[Hunk]) -> Result<Vec<u8>, String> {
    let file = lines_of(bytes);
    let mut out = Vec::with_capacity(bytes.len());
    let mut cursor = 0usize;
    for (i, h) in hunks.iter().enumerate() {
        let n = i + 1;
        // `-0,0` inserts after line 0; `-l,0` inserts after line l; `-l,c` replaces from line l.
        let at = if h.old_count == 0 { h.old_start } else { h.old_start.saturating_sub(1) };
        if at < cursor || at > file.len() {
            return Err(format!(
                "hunk {n} (@@ -{},{} @@) starts at line {} — outside the file or before the hunk above it",
                h.old_start,
                h.old_count,
                at + 1
            ));
        }
        file[cursor..at].iter().for_each(|l| out.extend_from_slice(l));
        let mut pos = at;
        for line in &h.lines {
            match line {
                Line::Context(want) | Line::Removed(want) => {
                    let got = file.get(pos).copied();
                    if got != Some(want.as_slice()) {
                        return Err(mismatch(n, pos + 1, want, got));
                    }
                    if let Line::Context(_) = line {
                        out.extend_from_slice(want);
                    }
                    pos += 1;
                }
                Line::Added(new) => out.extend_from_slice(new),
            }
        }
        cursor = pos;
    }
    file[cursor..].iter().for_each(|l| out.extend_from_slice(l));
    Ok(out)
}

fn mismatch(hunk: usize, line: usize, want: &[u8], got: Option<&[u8]>) -> String {
    let got = match got {
        Some(g) => format!("{:?}", String::from_utf8_lossy(g)),
        None => "the end of the file".into(),
    };
    format!(
        "hunk {hunk} does not match at line {line}: the patch expects {:?}, the file has {got} \
         (a plant applies exactly — no fuzz, no offset; regenerate the patch against this tree)",
        String::from_utf8_lossy(want)
    )
}

/// Parse a unified diff into its file sections. Anything before a `--- ` header (`diff --git`,
/// `index`, mode lines, prose) is skipped; a hunk is read by its counts, never by guessing.
fn parse(patch: &[u8]) -> Result<Vec<FilePatch>, String> {
    let lines = lines_of(patch);
    let mut files = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let (Some(old), Some(new)) = (header(lines[i], b"--- "), lines.get(i + 1).and_then(|l| header(l, b"+++ ")))
        else {
            i += 1;
            continue;
        };
        i += 2;
        let mut hunks = Vec::new();
        while let Some(range) = lines.get(i).and_then(|l| hunk_range(l)) {
            let range = range.map_err(|why| format!("line {}: {why}", i + 1))?;
            let (hunk, next) = read_hunk(&lines, i + 1, range)?;
            hunks.push(hunk);
            i = next;
        }
        if hunks.is_empty() {
            return Err(format!("line {i}: a file section with no hunk (`@@ -l,c +l,c @@`)"));
        }
        let (old, new) = strip_prefixes(old, new);
        files.push(FilePatch { old, new, hunks });
    }
    Ok(files)
}

/// The name a `--- `/`+++ ` header gives (`None` for `/dev/null`), the timestamp after a tab cut.
fn header(line: &[u8], tag: &[u8]) -> Option<Option<String>> {
    let rest = line.strip_prefix(tag)?;
    let text = String::from_utf8_lossy(rest);
    let name = text.trim_end_matches(['\n', '\r']).split('\t').next().unwrap_or_default().to_string();
    Some(if name == "/dev/null" { None } else { Some(name) })
}

/// git's `a/` and `b/` prefixes, stripped only when the headers carry them.
fn strip_prefixes(old: Option<String>, new: Option<String>) -> (Option<String>, Option<String>) {
    let git = old.as_deref().is_none_or(|o| o.starts_with("a/")) && new.as_deref().is_none_or(|n| n.starts_with("b/"));
    if !git {
        return (old, new);
    }
    let cut = |s: Option<String>| s.map(|s| s[2..].to_string());
    (cut(old), cut(new))
}

/// `(old_start, old_count, new_count)` of an `@@ -l[,c] +l[,c] @@` line; `None` when it is not one.
type Range = (usize, usize, usize);

fn hunk_range(line: &[u8]) -> Option<Result<Range, String>> {
    let text = String::from_utf8_lossy(line.strip_prefix(b"@@ ")?).into_owned();
    let spec = text.split(" @@").next().unwrap_or_default();
    let mut parts = spec.split(' ');
    let side = |p: Option<&str>, sign: char| -> Result<(usize, usize), String> {
        let p = p.and_then(|p| p.strip_prefix(sign)).ok_or_else(|| format!("{text:?} is not a hunk header"))?;
        let mut it = p.splitn(2, ',');
        let num = |s: Option<&str>, default: usize| match s {
            None => Ok(default),
            Some(s) => s.parse::<usize>().map_err(|_| format!("{text:?} is not a hunk header")),
        };
        Ok((num(it.next(), 0)?, num(it.next(), 1)?))
    };
    Some((|| {
        let (old_start, old_count) = side(parts.next(), '-')?;
        let (_, new_count) = side(parts.next(), '+')?;
        Ok((old_start, old_count, new_count))
    })())
}

/// Read one hunk's body from `start`, by its counts. Returns the hunk and the line after it.
fn read_hunk(lines: &[&[u8]], start: usize, (old_start, old_count, new_count): Range) -> Result<(Hunk, usize), String> {
    let (mut old_left, mut new_left) = (old_count, new_count);
    let mut body: Vec<Line> = Vec::new();
    let mut i = start;
    while old_left > 0 || new_left > 0 || lines.get(i).is_some_and(|l| l.starts_with(b"\\")) {
        let Some(raw) = lines.get(i) else {
            return Err(format!("the patch ends inside a hunk (@@ -{old_start},{old_count} @@): {old_left} old and {new_left} new line(s) missing"));
        };
        i += 1;
        if raw.starts_with(b"\\") {
            strip_newline(body.last_mut(), i)?;
            continue;
        }
        let (tag, text) = match raw.split_first() {
            Some((b'\n', _)) | None => (b' ', &b"\n"[..]),
            Some((t, rest)) => (*t, rest),
        };
        let line = match tag {
            b' ' if old_left > 0 && new_left > 0 => Line::Context(text.to_vec()),
            b'-' if old_left > 0 => Line::Removed(text.to_vec()),
            b'+' if new_left > 0 => Line::Added(text.to_vec()),
            _ => {
                return Err(format!(
                    "line {i}: {:?} does not fit the hunk's counts (@@ -{old_start},{old_count} @@)",
                    String::from_utf8_lossy(raw)
                ))
            }
        };
        match line {
            Line::Context(_) => (old_left, new_left) = (old_left - 1, new_left - 1),
            Line::Removed(_) => old_left -= 1,
            Line::Added(_) => new_left -= 1,
        }
        body.push(line);
    }
    Ok((Hunk { old_start, old_count, lines: body }, i))
}

/// `\ No newline at end of file`: the line above it stands for its bytes without the terminator.
fn strip_newline(last: Option<&mut Line>, at: usize) -> Result<(), String> {
    let bytes = match last {
        Some(Line::Context(b) | Line::Removed(b) | Line::Added(b)) => b,
        None => return Err(format!("line {at}: `\\ No newline at end of file` with no line above it")),
    };
    // A CRLF line keeps its `\r`: only the `\n` is the missing terminator.
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &[u8])]) -> PathBuf {
        crate::plant::test_tree("plant-patch", files)
    }

    fn apply(root: &Path, patch: &str) -> Result<Vec<Change>, String> {
        plan(root, patch.as_bytes())
    }

    #[test]
    fn a_matching_hunk_plans_the_exact_new_bytes() {
        let root = tree(&[("src/a.rs", b"one\ntwo\nthree\n")]);
        let patch = "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";
        let changes = apply(&root, patch).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, PathBuf::from("src/a.rs"));
        assert_eq!(changes[0].before.as_deref(), Some(&b"one\ntwo\nthree\n"[..]));
        assert_eq!(changes[0].after.as_deref(), Some(&b"one\nTWO\nthree\n"[..]));
    }

    #[test]
    fn a_mismatched_context_refuses_the_whole_plant_naming_file_and_hunk() {
        let root = tree(&[("a.txt", b"one\ntwo\n"), ("b.txt", b"x\ny\n")]);
        let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n-one\n+ONE\n two\n--- a/b.txt\n+++ b/b.txt\n@@ -1,2 +1,2 @@\n x\n-Y\n+z\n";
        let err = apply(&root, patch).unwrap_err();
        assert!(err.contains("b.txt") && err.contains("hunk 1") && err.contains("line 2"), "{err}");
        // An offset or fuzz would find "two" one line down; an exact applier never looks.
        let shifted = "--- a/a.txt\n+++ b/a.txt\n@@ -2,1 +2,1 @@\n-one\n+ONE\n";
        assert!(apply(&root, shifted).unwrap_err().contains("hunk 1"));
        // A trailing-whitespace difference is a mismatch, byte for byte.
        let spaced = "--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-one \n+ONE\n";
        assert!(apply(&root, spaced).is_err());
    }

    #[test]
    fn a_create_needs_the_file_absent_and_plans_its_bytes() {
        let root = tree(&[("keep.txt", b"k\n")]);
        let patch = "--- /dev/null\n+++ b/new/file.txt\n@@ -0,0 +1,2 @@\n+hello\n+world\n";
        let changes = apply(&root, patch).unwrap();
        assert_eq!(changes[0].before, None);
        assert_eq!(changes[0].after.as_deref(), Some(&b"hello\nworld\n"[..]));
        let exists = "--- /dev/null\n+++ b/keep.txt\n@@ -0,0 +1 @@\n+k\n";
        assert!(apply(&root, exists).unwrap_err().contains("already exists"));
    }

    #[test]
    fn a_delete_must_remove_every_byte() {
        let root = tree(&[("gone.txt", b"a\nb\n")]);
        let patch = "--- a/gone.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-a\n-b\n";
        let changes = apply(&root, patch).unwrap();
        assert_eq!(changes[0].before.as_deref(), Some(&b"a\nb\n"[..]));
        assert_eq!(changes[0].after, None);
        let partial = "--- a/gone.txt\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-a\n";
        assert!(apply(&root, partial).unwrap_err().contains("every byte"));
    }

    #[test]
    fn several_hunks_apply_in_order_and_an_insertion_lands_after_its_line() {
        let root = tree(&[("m.txt", b"1\n2\n3\n4\n5\n6\n")]);
        let patch = "--- a/m.txt\n+++ b/m.txt\n@@ -1,2 +1,2 @@\n-1\n+one\n 2\n@@ -4,0 +5,1 @@\n+inserted\n@@ -6,1 +7,1 @@\n-6\n+six\n";
        let changes = apply(&root, patch).unwrap();
        assert_eq!(changes[0].after.as_deref(), Some(&b"one\n2\n3\n4\ninserted\n5\nsix\n"[..]));
        let backwards = "--- a/m.txt\n+++ b/m.txt\n@@ -5,1 +5,1 @@\n-5\n+five\n@@ -1,1 +1,1 @@\n-1\n+one\n";
        assert!(apply(&root, backwards).unwrap_err().contains("hunk 2"));
    }

    #[test]
    fn no_trailing_newline_is_planted_and_matched_exactly() {
        let root = tree(&[("n.txt", b"a\nlast")]);
        let patch = "--- a/n.txt\n+++ b/n.txt\n@@ -1,2 +1,2 @@\n a\n-last\n\\ No newline at end of file\n+LAST\n\\ No newline at end of file\n";
        assert_eq!(apply(&root, patch).unwrap()[0].after.as_deref(), Some(&b"a\nLAST"[..]));
        // The marker is part of the match: the same hunk without it expects a terminator the file lacks.
        let unmarked = "--- a/n.txt\n+++ b/n.txt\n@@ -1,2 +1,2 @@\n a\n-last\n+LAST\n";
        assert!(apply(&root, unmarked).unwrap_err().contains("hunk 1"));
        // Adding the missing terminator is its own exact change.
        let terminate = "--- a/n.txt\n+++ b/n.txt\n@@ -2,1 +2,1 @@\n-last\n\\ No newline at end of file\n+last\n";
        assert_eq!(apply(&root, terminate).unwrap()[0].after.as_deref(), Some(&b"a\nlast\n"[..]));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_through_a_symlink_is_refused_by_name() {
        let root = tree(&[("real/a.txt", b"a\n")]);
        let outside = tree(&[("a.txt", b"a\n")]);
        std::os::unix::fs::symlink(&outside, root.join("dir")).unwrap();
        std::os::unix::fs::symlink(root.join("real/a.txt"), root.join("file.txt")).unwrap();
        for (path, link) in [("dir/a.txt", "dir"), ("file.txt", "file.txt"), ("dir/new.txt", "dir")] {
            let patch = match path {
                "dir/new.txt" => format!("--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+n\n"),
                _ => format!("--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-a\n+b\n"),
            };
            let err = apply(&root, &patch).unwrap_err();
            assert!(err.contains(&format!("{path}: {link} is a symlink")), "{err}");
        }
    }

    #[test]
    fn a_path_leaving_the_tree_or_a_truncated_hunk_is_refused() {
        let root = tree(&[("a.txt", b"a\n")]);
        let up = "--- a/../x\n+++ b/../x\n@@ -1 +1 @@\n-a\n+b\n";
        assert!(apply(&root, up).unwrap_err().contains("inside the tree"));
        let short = "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n-a\n";
        assert!(apply(&root, short).unwrap_err().contains("ends inside a hunk"));
        assert!(apply(&root, "just prose\n").unwrap_err().contains("no file sections"));
    }
}
