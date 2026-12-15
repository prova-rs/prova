-- The runner's bound is read on the clock the run was handed (docs/design/clock.md#one-clock). The hand starts at a
-- known wall and the runner says it ends the run 10 s after it, so the row's 30 s bound is not the sooner one: its
-- time left is the runner's 10, read on the handed wall, never the system's (which is long past that moment).

prova.test("the runner's bound is read on the run's clock", { timeout = "30s" }, function(t)
  t:expect(prova.time_left()):equals(10)
end)
