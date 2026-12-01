-- A held topology re-collected warm: the same file collected again is a NEW collection.
prova.topology("dupwarm", function() return { ok = true } end)
prova.test("totals the cart", function(t) t:expect(1):equals(1) end)
