-- The run reads its time from the clock it was handed (docs/design/clock.md#one-clock). Run on a manual
-- clock nobody moves, a row's time left is its whole bound however long the body took, and its run took none.

prova.test("a row's time left is read on the run's clock", { timeout = "30s" }, function(t)
  prova.sleep(20)
  t:expect(prova.time_left()):equals(30)
end)
