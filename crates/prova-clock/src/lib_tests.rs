use super::*;

#[test]
fn a_manual_clock_stands_still_until_moved_and_its_clones_agree() {
    let hand = ManualClock::new();
    let clock = hand.clock();
    let other = clock.clone();
    let began = clock.now_mono();
    assert_eq!(clock.now_mono(), began, "a manual clock never moves by itself");
    assert_eq!(clock.now_wall().unix_nanos(), 0);

    hand.advance(Duration::from_secs(5));
    assert_eq!(clock.now_mono().saturating_since(began), Duration::from_secs(5));
    assert_eq!(other.now_mono() - began, Duration::from_secs(5), "a clone reads the same source");
    assert_eq!(other.now_wall().unix_secs(), 5, "both readings move together");
    assert_eq!(hand.now(), clock.now_mono());
}

#[test]
fn a_deadline_passes_when_the_hand_moves_past_it_and_not_before() {
    let hand = ManualClock::new();
    let clock = hand.clock();
    let deadline = clock.now_mono() + Duration::from_secs(10);
    hand.advance(Duration::from_secs(9));
    assert!(clock.now_mono() < deadline);
    hand.advance(Duration::from_secs(1));
    assert!(clock.now_mono() >= deadline, "at the deadline is past it");
}

#[test]
fn since_an_instant_ahead_is_zero_or_none() {
    let hand = ManualClock::new();
    let now = hand.now();
    let ahead = now + Duration::from_secs(3);
    assert_eq!(now.saturating_since(ahead), Duration::ZERO);
    assert_eq!(now.checked_since(ahead), None);
    assert_eq!(now.checked_sub(Duration::from_secs(1)), None, "nothing before the clock began");
    assert_eq!(ahead.checked_sub(Duration::from_secs(3)), Some(now));
}

#[test]
fn a_manual_clock_starts_its_wall_where_it_is_told() {
    let hand = ManualClock::starting_at_unix_secs(1_800_000_000);
    hand.advance(Duration::from_millis(250));
    let wall = hand.clock().now_wall();
    assert_eq!(wall.unix_millis(), 1_800_000_000_250);
    assert_eq!(wall.to_system_time(), SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_000_250));
}

#[test]
fn a_wall_before_the_epoch_rounds_down_and_round_trips() {
    let wall = Wall::from_wire_millis(-1);
    assert_eq!(wall.unix_secs(), -1);
    assert_eq!(wall.unix_millis(), -1);
    assert_eq!(Wall::from_system_time(wall.to_system_time()), wall);
    assert_eq!(Wall::from_wire_nanos(wall.unix_nanos()), wall);
}

#[test]
fn the_system_clock_moves_forward() {
    let clock = Clock::system();
    let a = clock.now_mono();
    let b = clock.now_mono();
    assert!(b >= a);
    assert!(clock.now_wall().unix_secs() > 1_700_000_000);
}

/// A wait the hand wakes (a bounded wait moves onto the clock only with one): a sleeper on a manual clock returns
/// once the hand moves it to its deadline, at the now it woke at, and never earlier; one whose deadline has passed
/// returns at once. RED with a sleeper that looks at its deadline only once (it wakes at the first move, 9 s, short of 10 s).
#[test]
fn a_sleeper_on_a_manual_clock_wakes_when_the_hand_reaches_its_deadline() {
    let hand = ManualClock::new();
    let clock = hand.clock();
    let deadline = clock.now_mono() + Duration::from_secs(10);
    let sleeper = {
        let clock = clock.clone();
        std::thread::spawn(move || clock.sleep_until(deadline))
    };
    hand.wait_for_sleepers(1);
    hand.advance(Duration::from_secs(9));
    hand.settle();
    hand.advance(Duration::from_secs(3));
    let woke = sleeper.join().expect("the sleeper ends");
    assert!(woke >= deadline, "woke at {woke:?}, before its deadline {deadline:?}");
    assert_eq!(clock.sleep_until(deadline), clock.now_mono(), "a deadline already passed returns at once");
    assert_eq!(clock.sleep(Duration::ZERO), clock.now_mono());
}

#[test]
fn the_system_clocks_sleep_ends_at_its_deadline() {
    let clock = Clock::system();
    let deadline = clock.now_mono() + Duration::from_millis(5);
    assert!(clock.sleep_until(deadline) >= deadline);
}

/// A task's wait the hand wakes (docs/design/clock.md#a-wait-the-hand-wakes): a task sleeping on a manual clock is a
/// sleeper as a thread is, resolves once the hand reaches its deadline, at the now it woke at, and never earlier,
/// and is seen by `settle` between two moves. RED with `advance` waking threads alone: the task never wakes and
/// `settle` never returns.
#[tokio::test]
async fn a_task_on_a_manual_clock_wakes_when_the_hand_reaches_its_deadline() {
    let hand = std::sync::Arc::new(ManualClock::new());
    let clock = hand.clock();
    let deadline = clock.now_mono() + Duration::from_secs(10);
    let sleeper = tokio::spawn(clock.sleep_until_async(deadline));
    let moved = std::sync::Arc::clone(&hand);
    let moves = tokio::task::spawn_blocking(move || {
        moved.wait_for_sleepers(1);
        moved.advance(Duration::from_secs(9));
        moved.settle();
        moved.advance(Duration::from_secs(3));
    });
    moves.await.expect("the hand moves");
    let woke = sleeper.await.expect("the task ends");
    assert!(woke >= deadline, "woke at {woke:?}, before its deadline {deadline:?}");
    assert_eq!(clock.sleep_until_async(deadline).await, clock.now_mono(), "a deadline already passed resolves at once");
    assert_eq!(clock.sleep_async(Duration::ZERO).await, clock.now_mono());
}

/// A task's sleep dropped before its deadline (a wait another branch won, as a bound races its work) leaves the clock as if
/// it never waited: no sleeper counted, and a move after it settles without it. RED with a drop that leaves its count.
#[tokio::test]
async fn a_tasks_sleep_dropped_before_its_deadline_leaves_no_sleeper() {
    let hand = std::sync::Arc::new(ManualClock::new());
    let clock = hand.clock();
    let raced = tokio::time::timeout(Duration::from_millis(1), clock.sleep_async(Duration::from_secs(10))).await;
    assert!(raced.is_err(), "the hand never moved, so the sleep never resolved");
    let moved = std::sync::Arc::clone(&hand);
    tokio::task::spawn_blocking(move || {
        moved.advance(Duration::from_secs(1));
        moved.settle();
    })
    .await
    .expect("a move with no sleeper settles at once");
    let kept = clock.sleep_async(Duration::from_secs(5));
    let parked = tokio::spawn(kept);
    let moved = std::sync::Arc::clone(&hand);
    tokio::task::spawn_blocking(move || {
        moved.wait_for_sleepers(1);
        moved.advance(Duration::from_secs(5));
    })
    .await
    .expect("one sleeper, the live one");
    assert!(parked.await.expect("the live one ends") >= clock.now_mono());
}

#[tokio::test]
async fn the_system_clocks_task_sleep_ends_at_its_deadline() {
    let clock = Clock::system();
    let deadline = clock.now_mono() + Duration::from_millis(5);
    assert!(clock.sleep_until_async(deadline).await >= deadline);
}
