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
