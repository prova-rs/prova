//! A run's worker count inside a machine slot.
//!
//! A host that hands its build work out in slots tells each child how many cores its slot owns,
//! in `ANEMNEZ_SLOT_JOBS`, beside `CARGO_BUILD_JOBS` and `NEXTEST_TEST_THREADS`. A prova run inside
//! such a slot keeps to that share: a profile's `jobs = 8` in a two-core slot would otherwise put
//! eight workers on cores another slot owns. An explicit `--jobs` is kept as asked, and the run
//! says that it is wider than its slot.

/// The variable a slotting host sets on each child: the slot's share of the cores.
pub const SLOT_JOBS_ENV: &str = "ANEMNEZ_SLOT_JOBS";

/// The slot's share, when the variable holds a whole number of at least one. Anything else
/// (unset, empty, zero, not a number) is no slot, and is said by [`resolve`]'s caller only when set.
pub fn parse(raw: Option<&str>) -> Option<usize> {
    raw.and_then(|v| v.trim().parse::<usize>().ok()).filter(|&n| n >= 1)
}

/// The run's jobs and, when the slot changed or was overridden, the line that says so.
///
/// `cli` is `--jobs`, `declared` the manifest's or profile's `jobs`, `slot` [`parse`]'s answer.
pub fn resolve(cli: Option<usize>, declared: Option<usize>, slot: Option<usize>) -> (usize, Option<String>) {
    match (cli, slot) {
        (Some(asked), Some(share)) if asked > share => {
            (asked, Some(format!("prova: --jobs {asked} is wider than its slot's share of {share} ({SLOT_JOBS_ENV})")))
        }
        (Some(asked), _) => (asked, None),
        (None, Some(share)) => {
            let want = declared.unwrap_or(1);
            if want > share {
                (share, Some(format!("prova: jobs {want} → {share}, its slot's share ({SLOT_JOBS_ENV})")))
            } else {
                (want, None)
            }
        }
        (None, None) => (declared.unwrap_or(1), None),
    }
}

/// The default parallelism of a verb that otherwise takes the host's width (`prova stress`).
pub fn width(host: usize, slot: Option<usize>) -> usize {
    slot.unwrap_or(host).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_narrows_what_the_profile_declares() {
        let (jobs, said) = resolve(None, Some(8), Some(2));
        assert_eq!(jobs, 2);
        assert_eq!(said.as_deref(), Some("prova: jobs 8 → 2, its slot's share (ANEMNEZ_SLOT_JOBS)"));
    }

    #[test]
    fn a_profile_narrower_than_its_slot_keeps_its_jobs() {
        assert_eq!(resolve(None, Some(2), Some(8)), (2, None));
        assert_eq!(resolve(None, None, Some(8)), (1, None));
    }

    #[test]
    fn an_explicit_jobs_is_kept_and_said_when_wider() {
        let (jobs, said) = resolve(Some(12), Some(8), Some(2));
        assert_eq!(jobs, 12);
        assert!(said.unwrap().contains("wider than its slot's share of 2"));
        assert_eq!(resolve(Some(2), Some(8), Some(4)), (2, None));
    }

    #[test]
    fn no_slot_is_the_declared_jobs() {
        assert_eq!(resolve(None, Some(8), None), (8, None));
        assert_eq!(resolve(None, None, None), (1, None));
    }

    #[test]
    fn only_a_whole_number_of_at_least_one_is_a_slot() {
        assert_eq!(parse(Some("3")), Some(3));
        assert_eq!(parse(Some(" 4\n")), Some(4));
        for bad in [None, Some(""), Some("0"), Some("-2"), Some("two"), Some("1.5")] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn stress_takes_the_slot_over_the_host() {
        assert_eq!(width(28, Some(4)), 4);
        assert_eq!(width(28, None), 28);
    }
}
