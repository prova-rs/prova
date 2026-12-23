use super::*;

fn s(pid: i32, id: u64) -> Survivor {
    Survivor { pid, id, command: format!("daemon-{pid}"), from: None }
}

#[test]
fn each_survivor_is_asked_once_then_ended_after_its_grace() {
    let t0 = prova_clock::ManualClock::new().now();
    let mut e = Ending::new(t0);
    assert_eq!(e.look(Ok(vec![s(10, 1)]), t0), Then::Signal(vec![Act::Term { pid: 10, id: 1 }]));
    assert_eq!(e.look(Ok(vec![s(10, 1)]), t0 + Duration::from_secs(1)), Then::Signal(vec![]), "asked once");
    let late = t0 + KILL_AFTER;
    assert_eq!(e.look(Ok(vec![s(10, 1)]), late), Then::Signal(vec![Act::Kill { pid: 10, id: 1 }]));
    assert_eq!(e.look(Ok(vec![s(10, 1)]), late + Duration::from_millis(50)), Then::Signal(vec![]), "killed once");
    assert_eq!(e.look(Ok(vec![]), late + Duration::from_millis(100)), Then::Ended { ended: vec![s(10, 1)] });
}

#[test]
fn a_child_born_while_the_line_ends_is_asked_with_its_own_grace() {
    let t0 = prova_clock::ManualClock::new().now();
    let mut e = Ending::new(t0);
    let _ = e.look(Ok(vec![s(10, 1)]), t0);
    let t1 = t0 + Duration::from_secs(2);
    assert_eq!(e.look(Ok(vec![s(10, 1), s(11, 2)]), t1), Then::Signal(vec![Act::Term { pid: 11, id: 2 }]));
    let t2 = t0 + KILL_AFTER;
    assert_eq!(e.look(Ok(vec![s(11, 2)]), t2), Then::Signal(vec![]), "its grace runs from when it was asked");
    assert_eq!(e.look(Ok(vec![s(11, 2)]), t1 + KILL_AFTER), Then::Signal(vec![Act::Kill { pid: 11, id: 2 }]));
}

#[test]
fn a_pid_found_under_another_identity_is_another_process() {
    let t0 = prova_clock::ManualClock::new().now();
    let mut e = Ending::new(t0);
    let _ = e.look(Ok(vec![s(10, 1)]), t0);
    assert_eq!(
        e.look(Ok(vec![s(10, 9)]), t0 + Duration::from_secs(1)),
        Then::Signal(vec![Act::Term { pid: 10, id: 9 }]),
        "asked as itself, never killed on the first one's grace"
    );
}

#[test]
fn what_still_runs_at_the_bound_is_said_beside_what_ended() {
    let t0 = prova_clock::ManualClock::new().now();
    let mut e = Ending::new(t0);
    let _ = e.look(Ok(vec![s(10, 1), s(11, 2)]), t0);
    assert_eq!(
        e.look(Ok(vec![s(11, 2)]), t0 + GIVE_UP_AFTER),
        Then::Left { ended: vec![s(10, 1)], left: vec![s(11, 2)] }
    );
}

#[test]
fn a_host_that_wont_say_is_never_nothing_left() {
    let t0 = prova_clock::ManualClock::new().now();
    let mut e = Ending::new(t0);
    let _ = e.look(Ok(vec![s(10, 1)]), t0);
    assert_eq!(
        e.look(Err("no listing".into()), t0),
        Then::Unread { ended: vec![s(10, 1)], why: "no listing".into() }
    );
}

#[test]
fn nothing_found_is_nothing_signalled() {
    let t0 = prova_clock::ManualClock::new().now();
    assert_eq!(Ending::new(t0).look(Ok(vec![]), t0), Then::Ended { ended: vec![] });
}

#[test]
fn the_grace_fits_inside_the_bound() {
    assert!(KILL_AFTER < GIVE_UP_AFTER, "a KILL is sent before what still runs is said");
}
