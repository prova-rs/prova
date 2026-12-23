# prova-clock

prova's one clock. Every read of time in [prova](https://github.com/prova-rs/prova) goes through a
`Clock` its caller hands in, and this crate is the one place that reads the system's time directly.

- `Clock::system()` — the real time, made once in the binary's `main` and handed down.
- `ManualClock` — a clock a test moves by hand (`advance`), so a bound passes when the test says
  so and never by waiting it out. `wait_for_sleepers` moves the hand only once the code under test
  is waiting, and `settle` makes sure that code saw one move before the next.
- Two readings and nothing more: `Mono`, the monotonic now that bounds and elapsed times are
  measured on, and `Wall`, the wall-clock now a record is stamped with.
- `sleep_until` / `sleep` for a thread, `sleep_until_async` / `sleep_async` for a task, on
  either kind of clock.

Code that takes a `Clock` never knows, and never asks, which one it holds. The design is
[docs/design/clock.md](../../docs/design/clock.md).
