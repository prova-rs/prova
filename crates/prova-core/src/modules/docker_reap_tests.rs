//! The reaper's decision, on a ManualClock: what goes by age, what goes by the image budget, what
//! never goes, and when a pass is due.

use std::time::Duration;

use prova_clock::{ManualClock, Wall};

use super::*;

const HOUR: Duration = Duration::from_secs(3600);
const GIB: u64 = 1 << 30;

fn made(kind: Kind, id: &str, at: Wall, bytes: u64, in_use: bool) -> Made {
    Made { kind, id: id.into(), at, bytes, in_use }
}

fn ids(gone: &[&Made]) -> Vec<String> {
    gone.iter().map(|m| m.id.clone()).collect()
}

/// A thing unused for a day goes, one younger stays, and one in use stays however old: a running
/// container, an image a container was made from, a network with a container on it. Red with the
/// age or the use left out.
#[test]
fn what_is_unused_for_a_day_goes_and_what_is_in_use_never_does() {
    let manual = ManualClock::starting_at_unix_secs(1_800_000_000);
    let clock = manual.clock();
    let born = clock.now_wall();
    manual.advance(20 * HOUR);
    let young = clock.now_wall();
    let all = [
        made(Kind::Container, "old-exited", born, 0, false),
        made(Kind::Container, "old-running", born, 0, true),
        made(Kind::Container, "young-exited", young, 0, false),
        made(Kind::Image, "old-image", born, GIB, false),
        made(Kind::Image, "old-image-used", born, GIB, true),
        made(Kind::Network, "old-net", born, 0, false),
        made(Kind::Network, "old-net-joined", born, 0, true),
    ];
    assert!(ids(&reaped(&all, clock.now_wall(), &POLICY)).is_empty(), "20 h on, nothing is a day old");
    manual.advance(4 * HOUR);
    assert_eq!(
        ids(&reaped(&all, clock.now_wall(), &POLICY)),
        ["old-exited", "old-image", "old-net"],
        "a day on: the unused old ones, containers first, then images, then networks"
    );
}

/// Past the image budget, the unused images that are left go oldest first until the made images
/// fit; an image in use counts toward the budget and never goes. Red with the budget unread, or
/// with the newest taken first.
#[test]
fn past_the_image_budget_the_oldest_unused_images_go_first() {
    let manual = ManualClock::starting_at_unix_secs(1_800_000_000);
    let clock = manual.clock();
    let policy = Policy { older_than: 24 * HOUR, image_budget: 10 * GIB };
    let mut all = Vec::new();
    for (n, id) in ["first", "second", "third", "fourth"].iter().enumerate() {
        all.push(made(Kind::Image, id, clock.now_wall(), 4 * GIB, n == 0));
        manual.advance(HOUR);
    }
    // 16 GiB made, 10 kept: "first" is in use, so "second" and then "third" go, and 8 GiB stay.
    assert_eq!(ids(&reaped(&all, clock.now_wall(), &policy)), ["second", "third"]);
    let within = Policy { image_budget: 16 * GIB, ..policy };
    assert!(reaped(&all, clock.now_wall(), &within).is_empty(), "within its budget, nothing young goes");
}

/// An image rebuilt from its cache is tagged again, and that tag is its use: dated from the tag, it
/// stays. Read by the reaper's own date of it. Red with an image dated from its creation.
#[test]
fn an_image_tagged_again_is_dated_from_its_tag() {
    assert_eq!(wall_of(Some("0001-01-01T00:00:00Z")), None, "the daemon's zero time reads as none");
    assert_eq!(wall_of(None), None);
    let tagged = wall_of(Some("2027-01-01T00:00:00.5Z")).expect("reads");
    assert_eq!(tagged.unix_millis(), 1_798_761_600_500);
    assert_eq!(image_at(1_700_000_000, None), secs(1_700_000_000), "never tagged: its creation");
    let image = [made(Kind::Image, "rebuilt", image_at(1_700_000_000, Some(tagged)), GIB, false)];
    let now = tagged.plus(HOUR);
    assert!(reaped(&image, now, &POLICY).is_empty(), "made long ago, tagged an hour ago: kept");
}

/// A pass is due at first, then not again for an hour; a stamp from the future is due, so a clock
/// set back never stops passes for good. Red with a stamp past now read as recent.
#[test]
fn a_pass_is_due_once_an_hour() {
    let manual = ManualClock::starting_at_unix_secs(1_800_000_000);
    let clock = manual.clock();
    let stamp = clock.now_wall();
    assert!(due(None, stamp), "never stamped: due");
    assert!(!due(Some(stamp), stamp), "just stamped: not due");
    manual.advance(HOUR - Duration::from_secs(1));
    assert!(!due(Some(stamp), clock.now_wall()), "a second short of an hour: not due");
    manual.advance(Duration::from_secs(1));
    assert!(due(Some(stamp), clock.now_wall()), "an hour on: due");
    assert!(due(Some(clock.now_wall().plus(HOUR)), clock.now_wall()), "a stamp from the future: due");
}

/// The stamp is written whole and read back as the instant it says; a stamp that doesn't read is
/// none, so the pass is due.
#[test]
fn the_stamp_reads_back_what_was_written() {
    let dir = crate::engine::make_tempdir().expect("a dir");
    let path = dir.join("docker-reap.stamp");
    assert_eq!(read_stamp(&path), None);
    let at = ManualClock::starting_at_unix_secs(1_800_000_000).clock().now_wall();
    write_stamp(&path, at).expect("written");
    assert_eq!(read_stamp(&path), Some(at));
    std::fs::write(&path, "not a time").expect("written");
    assert_eq!(read_stamp(&path), None);
    assert_eq!(std::fs::read_dir(&dir).expect("reads").count(), 1, "no temp file left beside it");
    let _ = std::fs::remove_dir_all(&dir);
}
