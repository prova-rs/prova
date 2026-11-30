-- Under `prova tests falsify --patch` the plant is the falsifier (tests/falsify_planted.rs): every
-- selected leaf inverts, whether or not it declares `falsified_by`, and no Lua falsifier runs.
prova.test("goes red under the plant", function(t)
  t:expect(1):equals(2)
end)

prova.test("survives the plant", function(t)
  t:expect(1):equals(1)
end)

prova.test("carries its own falsifier", {
  falsified_by = function(t) error("the Lua falsifier ran under a plant") end,
}, function(t)
  t:expect(1):equals(1)
end)
