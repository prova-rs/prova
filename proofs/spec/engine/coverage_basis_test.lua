-- The coverage gate's basis check (.prova/packages/coverage_basis), without a conduct: proofs/coverage/ is a full
-- instrumented rebuild, and what it says when a layer's line count moved is judged here over counts alone.
local basis = require("coverage_basis")

local BANKED = { unit = 1000, blackbox = 500, merged = 1000 }

prova.test("every coverage layer whose basis moved is named in one failure, with the values to bank", {
  proves = "unit's drift hid blackbox's in a release sweep, and it took a second full conduct to learn of it",
}, function(t)
  local moved, notes = basis.judge(BANKED, { { "unit", 1030 }, { "blackbox", 485 }, { "merged", 1010 } }, 0.02)
  t:expect(moved):contains("unit: 1030 lines counted, 1000 banked (+3.0%)")
  t:expect(moved):contains("blackbox: 485 lines counted, 500 banked (-3.0%)")
  t:expect(moved, "what to write"):contains("unit = 1030, blackbox = 485")
  t:expect(moved, "a layer inside the tolerance isn't said"):never():contains("merged:")
  t:expect(notes):has_length(0)
end)

prova.test("a basis within its tolerance says nothing, and one never banked is a note", function(t)
  local moved, notes = basis.judge({ unit = 1000 }, { { "unit", 1020 }, { "blackbox", 485 } }, 0.02)
  t:expect(moved):is_nil()
  t:expect(notes):has_length(1)
  t:expect(notes[1]):contains("blackbox")
  t:expect(notes[1]):contains("NOT BANKED")
end)
