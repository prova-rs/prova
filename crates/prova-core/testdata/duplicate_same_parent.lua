-- Two tests with one full name under one parent: the second is refused at collection.
prova.describe("checkout", function()
  prova.test("totals the cart", function(t) t:expect(1):equals(1) end)
  prova.test("totals the cart", function(t) t:expect(2):equals(2) end)
end)
