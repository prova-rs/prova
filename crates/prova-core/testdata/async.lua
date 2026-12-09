-- Proves the async spine: bodies can await I/O (here, prova.sleep), independent tests overlap
-- concurrently, and a timeout cancels an over-budget body.
--
-- The overlap is proven by value, never by wall clock: the two bodies meet at a barrier, and
-- reaching its far side means both were in flight at once. Run one after the other, the first
-- waits alone for a party that never comes, and its barrier times out (red). A loaded host only
-- makes the meeting later, never a failure (the macOS runner's 2.996 s against a 2.9 s bound,
-- prova 23a6a58c0c9d).

prova.test("awaits a sleep", function(t)
  prova.sleep(100)
  prova.barrier("async-overlap", 2, { timeout = "20s" })
  t:expect(true):is_true()
end)

prova.test("also sleeps concurrently", function(t)
  prova.sleep(100)
  prova.barrier("async-overlap", 2, { timeout = "20s" })
  t:expect(1):equals(1)
end)

prova.test("times out", { timeout = "50ms" }, function(t)
  prova.sleep(2000) -- far exceeds the 50ms budget → cancelled and failed
  t:expect(true):is_true()
end)
