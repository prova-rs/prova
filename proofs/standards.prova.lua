--- This repository judged by a project-standards package, when one is handed to the run.
---
--- The package is not a dependency of this repository: an organisation keeps its standards in a
--- package of its own, and prova's suite takes none on every run. Hand one in ad hoc and this file
--- applies it to this tree, profiles detected from what is on disk:
---
---   prova -P project-standards=<path or git source> proofs/standards.prova.lua
---
--- Without one, the file says so as a skip rather than vanishing.

local ok, standards = pcall(require, "project-standards")

if ok then
  -- Profiles are detected from what is on disk. A deliberate exception is a waiver with its
  -- reason (`except = { ["<rule>"] = "why" }`), reported as a skip rather than vanishing.
  standards.check {}
else
  prova.test("the project standards hold", function(t)
    t:skip("no project-standards package in this run: hand one in with -P project-standards=<source>")
  end)
end
