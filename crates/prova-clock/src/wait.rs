//! The wait a task takes on a [`Clock`]: [`Clock::sleep_until_async`], the async twin of
//! [`Clock::sleep_until`]. On the system's clock, tokio's timer; on a manual one, a wait the hand wakes, counted
//! as a sleeper as a thread's wait is, so [`crate::ManualClock::wait_for_sleepers`] and
//! [`crate::ManualClock::settle`] see a task as they see a thread.

use std::future::Future;
use std::pin::Pin;
use std::sync::PoisonError;
use std::task::{Context, Poll};
use std::time::Duration;

use crate::{origin, Clock, Mono, Source};

impl Clock {
    /// Wait, in a task, until the monotonic now reaches `at`, and resolve to the now it woke at (at its first poll
    /// when it already has). On the system's clock, tokio's timer; on a manual one, each
    /// [`crate::ManualClock::advance`] wakes it and one whose `at` has come resolves. Dropped before then, it
    /// leaves the clock as if it never waited.
    pub fn sleep_until_async(&self, at: Mono) -> Sleep {
        let system = match &*self.0 {
            Source::System => {
                let at = tokio::time::Instant::from_std(origin()) + at.offset();
                Some(Box::pin(tokio::time::sleep_until(at)))
            }
            Source::Manual(..) => None,
        };
        Sleep { clock: self.clone(), at, system, waiting: None }
    }

    /// [`Clock::sleep_until_async`] `duration` from now.
    pub fn sleep_async(&self, duration: Duration) -> Sleep {
        self.sleep_until_async(self.now_mono() + duration)
    }
}

/// A task's wait on a [`Clock`] ([`Clock::sleep_until_async`]).
#[derive(Debug)]
#[must_use = "a sleep waits only when awaited"]
pub struct Sleep {
    clock: Clock,
    at: Mono,
    /// The system's timer, on the system's clock.
    system: Option<Pin<Box<tokio::time::Sleep>>>,
    /// On a manual clock, once it waits: its id among the clock's wakers, and the last move it looked at.
    waiting: Option<(u64, u64)>,
}

impl Future for Sleep {
    type Output = Mono;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Mono> {
        let this = &mut *self;
        if let Some(timer) = this.system.as_mut() {
            return timer.as_mut().poll(cx).map(|()| this.clock.now_mono());
        }
        let Source::Manual(moved, woken) = &*this.clock.0 else { return Poll::Ready(this.clock.now_mono()) };
        let mut m = moved.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, seen)) = this.waiting.as_mut() {
            if *seen != m.moves {
                // This sleeper has looked at the latest move: the hand may be settling.
                *seen = m.moves;
                m.unseen = m.unseen.saturating_sub(1);
                woken.notify_all();
            }
        }
        let now = Mono::from_offset(m.by);
        if now >= this.at {
            if let Some((id, _)) = this.waiting.take() {
                m.wakers.retain(|(waiter, _)| *waiter != id);
                m.sleepers -= 1;
            }
            return Poll::Ready(now);
        }
        match this.waiting {
            Some((id, _)) => {
                if let Some((_, waker)) = m.wakers.iter_mut().find(|(waiter, _)| *waiter == id) {
                    waker.clone_from(cx.waker());
                }
            }
            None => {
                let id = m.next_waiter;
                m.next_waiter += 1;
                m.wakers.push((id, cx.waker().clone()));
                m.sleepers += 1;
                this.waiting = Some((id, m.moves));
                // The hand may be waiting for this sleeper to park ([`crate::ManualClock::wait_for_sleepers`]).
                woken.notify_all();
            }
        }
        Poll::Pending
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        let Some((id, seen)) = self.waiting.take() else { return };
        if let Source::Manual(moved, woken) = &*self.clock.0 {
            let mut m = moved.lock().unwrap_or_else(PoisonError::into_inner);
            m.wakers.retain(|(waiter, _)| *waiter != id);
            m.sleepers -= 1;
            if seen != m.moves {
                // Dropped before it looked at the latest move: it never will, so the hand settles without it.
                m.unseen = m.unseen.saturating_sub(1);
            }
            woken.notify_all();
        }
    }
}
