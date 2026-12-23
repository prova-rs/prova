--- What each coverage layer was measured against, judged for every layer at once (proofs/coverage/coverage.prova.lua).
---
--- A percentage measured over a different count of lines isn't comparable to its floor, so a layer whose count moved is
--- said before any ratchet. All of them in one failure: each conduct is a full instrumented rebuild, and a check that
--- stopped at the first moved layer cost another conduct to learn of the second.
local M = {}

--- Judge `counts` (`{ { layer, lines }, … }`, in the order to say them) against `banked` (lines by layer). A layer moved
--- when it is further than `tolerance` (a fraction) from its bank. Answers the one failure naming every layer that moved
--- with the values to bank, or nil when none did; and a note for each layer nothing is banked for.
---@param banked table<string, integer>
---@param counts { [1]: string, [2]: integer }[]
---@param tolerance number
---@return string? moved
---@return string[] notes
function M.judge(banked, counts, tolerance)
  local said, values, notes = {}, {}, {}
  for _, c in ipairs(counts) do
    local layer, measured, bank = c[1], c[2], banked[c[1]]
    if not bank then
      notes[#notes + 1] = string.format("  basis      %-9s %6d lines measured, NOT BANKED — bank it in coverage.prova.lua's "
        .. "BASIS table alongside the floor", layer, measured)
    elseif math.abs(measured - bank) / bank > tolerance then
      said[#said + 1] = string.format("%s: %d lines counted, %d banked (%+.1f%%)", layer, measured, bank,
        100 * (measured - bank) / bank)
      values[#values + 1] = string.format("%s = %d", layer, measured)
    end
  end
  if #said == 0 then return nil, notes end
  return "the measurement basis moved — " .. table.concat(said, "; ") .. ". A percentage measured against a different "
    .. "basis is NOT comparable to a floor measured against this one: `cargo llvm-cov report` counts whatever "
    .. "instrumented objects are in the scan dir, so the denominator is build state, not source. Find what changed the "
    .. "object population, or re-bank the floor AND the basis together, in coverage.prova.lua's BASIS table: "
    .. table.concat(values, ", "), notes
end

return M
