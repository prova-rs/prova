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

## A wait the hand wakes

<!-- claim: a-wait-the-hand-wakes -->
A bounded wait moves onto the clock with its wait: `Clock::sleep_until(at)` (and `sleep(d)`) sleeps on the
system's clock and, on a manual one, waits until the hand moves it to `at`, woken by each
`ManualClock::advance`, never by polling. A test moves the hand only once the code under test waits
(`ManualClock::wait_for_sleepers`), and between two moves it lets every sleeper look at the first
(`ManualClock::settle`), so what the code saw is decided by the test, never by a race.

A task waits the same way: `Clock::sleep_until_async(at)` (and `sleep_async(d)`) is tokio's timer on the
system's clock and, on a manual one, a future each `ManualClock::advance` wakes. It counts as a sleeper as a
thread does, so `wait_for_sleepers` and `settle` see a task as they see a thread. Dropped before its moment
(a bound that lost its race), it leaves the clock as if it never waited. An async bound races its work against
this future, never against `tokio::time`, so its test moves the hand past it.

## Handed down from `main`

`main` makes `Clock::system()` once and hands it to every verb that reads time (`Run::Timed` in the verb
table); a verb moves from `Run::Args` to `Run::Timed` as its reads move onto the clock. The run path keeps it
on its parsed invocation, and the state store (`var::state`, `state_store::open`, `ServiceStore`) reads
its time through it (`state_time::ClockTime`). A row that never waits hands a `ManualClock`'s clock; one
that writes through a live state service hands the system's, made in the row.
