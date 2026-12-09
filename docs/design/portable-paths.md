# Portable paths

Prova runs on Linux, macOS and Windows, and the same project must produce the same identities on
all three: a claim address, a proof directory, a report key, a baseline entry. A native path's
string form is `\`-separated on Windows, so any identity built from one differs by OS. That was the
largest group of Windows failures (prova#6).

## Two kinds of path

| Kind | Type | For | Form |
|---|---|---|---|
| Native | `Path` / `PathBuf` | the filesystem and processes | whatever the OS uses |
| Portable | `prova_core::portable::RelativePathBuf` | identities and anything that crosses machines | `/`-separated, relative to a stated root |

A native path never becomes an identity directly. The crossings live in `crates/prova-core/src/portable.rs`:

- `portable::relative(root, path)` and `portable::from_relative(rel)` make a portable path from a
  native one.
- `RelativePath::to_path(root)` turns a portable path back into a native one.
- `portable::emit_path(path)` is the one exit for an absolute path shown to people or to Lua:
  `/`-separated on Windows with no `\\?\` prefix, byte-exact on Unix, where a filename may contain
  `\`.
- `portable::file_url(path)` builds a `file://` URL (`file:///C:/…` on Windows).
- `portable::canonicalize(path)` canonicalizes without the Windows `\\?\` prefix, so a canonical
  path still strips and compares like the paths around it.

Never write `.replace('\\', "/")`. On Windows it misses the `\\?\` prefix; on Unix it corrupts a
filename that contains `\`.

The Lua surface already follows this rule: `fs.glob`, `ctx:tempdir` and `prova.path` emit `/` on
every OS, and `prova.path` accepts either separator on input. Lua code that reads paths from a
tool (cargo metadata, for example) normalizes them before comparing.

## Enforcement

- **Types.** `Claim.file` and other identities are `RelativePathBuf`. Comparing one with a native
  path, or joining it onto a root without `to_path`, does not compile.
- **A ratchet.** `proofs/quality/portable_paths_test.lua` counts `Path::to_string_lossy` and
  `Path::to_str` calls in library and binary code with clippy's type-aware `disallowed_methods`, and
  holds the count to `.prova/baselines/quality.json`. The config lives in
  `.prova/clippy-portable/clippy.toml` and is read only by that proof, so the main clippy gate is
  unaffected. New raw conversions are red; converting the remaining ones lowers the floor.
- **Windows CI.** The Windows job becomes a required check once prova#6 is closed.
