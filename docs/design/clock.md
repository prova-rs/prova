# One clock

<!-- claim: one-clock -->
prova reads time through one type, `prova_clock::Clock`, handed in by its caller. The binary makes the
system's clock once, in `main`, and hands it down; a test makes a `ManualClock` and moves it by hand, so a
bound passes when the test says so, never by waiting it out. Production and tests take the same `Clock`:
the system's clock and a manual one are two values of one type, never two code paths, and code that
takes a clock never asks which one it holds.

`crates/prova-clock` is the one place that reads the system's time directly. Everywhere else, a direct
read (`Instant::now()`, `SystemTime::now()`) is counted per crate by `proofs/quality/clock_test.lua` and
ratcheted toward zero: a change that moves a read onto a handed-in clock lowers the floor, and a new
direct read is red.

A `Clock` answers the monotonic now (`now_mono`, a `Mono`: what bounds and elapsed times are measured
on) and the wall now (`now_wall`, a `Wall`: what a record is stamped with), and nothing more: no backoff,
no host time, no lease bounds. prova times runs and stamps evidence; anything more belongs elsewhere.
