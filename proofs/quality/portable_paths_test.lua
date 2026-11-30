-- Quality gate: native paths don't become strings outside the portable-path boundary.
--
-- `Path::to_string_lossy` / `Path::to_str` render `\` on Windows, which is how claim addresses,
-- proof dirs and keys came to differ by OS (prova#6). Identities go through prova_core::portable
-- (a `/`-separated RelativePathBuf); absolute paths shown to people or Lua leave through
-- `emit_path`; URLs through `file_url`. This counts the remaining raw conversions with clippy's
-- type-aware `disallowed_methods` (config in .prova/clippy-portable/, read only here, so the main
-- clippy gate is unaffected) and ratchets the count: no new ones, and paying them down is welcome.
--
-- HEAVY (a clippy pass of its own): behind the `quality` switch, like the other censuses.

prova.test("raw Path-to-string conversions do not multiply past the baseline", {
  switch = "quality",
  locks = { prova.writes("cargo") },
}, function(t)
  local r = shell.run(
    { "cargo", "clippy", "--workspace", "--lib", "--bins", "--all-features", "--",
      "-A", "clippy::all", "-W", "clippy::disallowed_methods" },
    { cwd = prova.root, merge_stderr = true, env = { CLIPPY_CONF_DIR = prova.root .. "/.prova/clippy-portable" } }
  )
  local out = r.stdout or ""
  t:expect(out, "clippy did not finish:\n" .. out):never():contains("could not compile")
  local _, n = out:gsub("use of a disallowed method", "")
  measure.ratchet(t, "rust.paths.raw_string_conversions", n, { set = "quality" })
end)
