-- A test_each whose template names two cases alike: the second case is refused.
prova.test_each("parses {kind}", {
  { kind = "csv", input = "a,b" },
  { kind = "csv", input = "a;b" },
}, function(t, case) t:expect(case.input ~= nil):equals(true) end)
