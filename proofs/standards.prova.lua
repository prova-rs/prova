--- This repository judged by a project-standards package, when one is handed to the run.
---
--- The package is not a dependency of this repository: an organisation keeps its standards in a
--- package of its own, and prova's suite takes none on every run. Hand one in ad hoc and this file
--- applies it to this tree, profiles detected from what is on disk:
---
---   prova -P project-standards=<path or git source> proofs/standards.prova.lua
---
--- Without one, the file says so as a skip rather than vanishing. A package handed in that fails to
--- load is red with its error, never that skip: only "not found" means none was handed in.

local ok, standards = pcall(require, "project-standards")
local absent = not ok and tostring(standards):find("module 'project-standards' not found", 1, true) ~= nil

if ok then
  -- Profiles are detected from what is on disk. A deliberate exception is a waiver with its
  -- reason (`except = { ["<rule>"] = "why" }`), reported as a skip rather than vanishing.
  standards.check {}
elseif absent then
  prova.test("the project standards hold", function(t)
    t:skip("no project-standards package in this run: hand one in with -P project-standards=<source>")
  end)
else
  prova.test("the project standards hold", function()
    error("the project-standards package handed in doesn't load: " .. tostring(standards), 0)
  end)
end
