//! Which place a pinned page is asked of next, and what each answer means. Pure: the host runs the commands, hashes
//! what they answer and hands it back as an [`Answer`].
//!
//! A digest is a page's identity, so where its bytes came from never matters, and bytes that don't match are never
//! used. What a miss means depends on what was asked:
//!
//! | Asked by | Answer | The page is |
//! |---|---|---|
//! | digest | other bytes | unread: that store is damaged |
//! | page and version | other bytes | wrong: the pin names a digest that version never had |
//! | either | nothing | unread, once every place was asked |
//!
//! Invariants: [`Step::Use`] only for bytes of the pinned digest; each place is asked at most once, in order; the
//! current version of a page is never asked for; and no answer is never read as a wrong pin.

/// How a place is asked for a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    Digest,
    Version,
}

/// What a place answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Bytes, by their digest.
    Bytes { sha256: String },
    /// None, and why.
    Nothing { why: String },
}

/// Why a place asked gave nothing to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Miss {
    Nothing(String),
    /// Asked by digest, it answered other bytes, of this digest.
    Damaged(String),
}

/// What the host does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    /// Ask this place, by its index.
    Ask(usize),
    /// The last answer's bytes are the page. The misses before it, by place, for the host to say.
    Use,
    /// The place at `by` holds this version, with other bytes: the pin is wrong.
    Wrong { by: usize, sha256: String },
    /// Every place was asked and none gave the page.
    Unread,
}

/// One page being read.
#[derive(Debug)]
pub(crate) struct Reading {
    pin: String,
    places: Vec<Asked>,
    /// What each place asked so far gave, in order; its length is the next place.
    misses: Vec<Miss>,
}

impl Reading {
    /// Read the page whose bytes' digest is `pin` from `places`, in order.
    pub(crate) fn begin(pin: &str, places: Vec<Asked>) -> (Reading, Step) {
        let reading = Reading { pin: pin.to_string(), places, misses: Vec::new() };
        let first = reading.next();
        (reading, first)
    }

    /// The place last told to be asked has answered.
    pub(crate) fn answered(&mut self, answer: Answer) -> Step {
        let by = self.misses.len();
        let miss = match (answer, self.places.get(by)) {
            (Answer::Bytes { sha256 }, _) if sha256 == self.pin => return Step::Use,
            (Answer::Bytes { sha256 }, Some(Asked::Version)) => return Step::Wrong { by, sha256 },
            (Answer::Bytes { sha256 }, _) => Miss::Damaged(sha256),
            (Answer::Nothing { why }, _) => Miss::Nothing(why),
        };
        self.misses.push(miss);
        self.next()
    }

    /// What each place asked before the last step gave, by its index.
    pub(crate) fn misses(&self) -> &[Miss] {
        &self.misses
    }

    fn next(&self) -> Step {
        if self.misses.len() < self.places.len() {
            Step::Ask(self.misses.len())
        } else {
            Step::Unread
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIN: &str = "aa";

    fn bytes(sha256: &str) -> Answer {
        Answer::Bytes { sha256: sha256.into() }
    }

    /// Every run of three answers (the page, other bytes, none) over every two places asked either way, judged by the
    /// table and the invariants above.
    #[test]
    fn every_answer_from_every_place_is_read_by_the_table() {
        let kinds = [Asked::Digest, Asked::Version];
        let answers = [bytes(PIN), bytes("bb"), Answer::Nothing { why: "down".into() }];
        let mut seen = std::collections::BTreeSet::new();
        for first in kinds {
            for second in kinds {
                for a in &answers {
                    for b in &answers {
                        let places = vec![first, second];
                        let (mut reading, mut step) = Reading::begin(PIN, places.clone());
                        let mut asked = Vec::new();
                        for answer in [a, b] {
                            let Step::Ask(at) = step else { break };
                            assert_eq!(at, asked.len(), "each place once, in order");
                            asked.push((places[at], answer.clone()));
                            step = reading.answered(answer.clone());
                        }
                        let last = asked.last().cloned().unwrap();
                        match &step {
                            Step::Use => assert_eq!(last.1, bytes(PIN), "only the pinned bytes are used"),
                            Step::Wrong { .. } => assert_eq!(last, (Asked::Version, bytes("bb"))),
                            Step::Unread => {
                                assert_eq!(reading.misses().len(), 2, "every place was asked");
                                assert!(asked.iter().all(|(_, a)| *a != bytes(PIN)), "and the page was in none");
                                assert!(!asked.contains(&(Asked::Version, bytes("bb"))), "nor was the pin wrong");
                            }
                            Step::Ask(at) => panic!("asked place {at} and was never answered"),
                        }
                        seen.insert(format!("{step:?}").split(' ').next().unwrap().to_string());
                    }
                }
            }
        }
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), ["Unread", "Use", "Wrong"], "every ending was reached");
    }

    /// No place to ask is unread at once, never a page with no bytes.
    #[test]
    fn a_page_with_no_place_to_ask_is_unread() {
        assert_eq!(Reading::begin(PIN, vec![]).1, Step::Unread);
    }
}
