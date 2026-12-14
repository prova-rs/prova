//! Which place a pinned page is asked of next, and what each answer means. Pure: the host runs the commands, hashes
//! what they answer and hands it back as an [`Answer`].
//!
//! A digest is a page's identity, so where its bytes came from never matters, and bytes that don't match are never
//! used. What an answer means depends on what was asked:
//!
//! | Asked by | Answer | The page is |
//! |---|---|---|
//! | digest | its bytes | in hand, its version still to be checked |
//! | digest | other bytes | unread: that store is damaged |
//! | page and version | its bytes | in hand, its version checked |
//! | page and version | other bytes | wrong: the pin names a digest that version never had |
//! | either | nothing | unread, once every place was asked |
//!
//! So a pin whose digest is another version's bytes is wrong even where those bytes are at hand. A version no place
//! answers for is used unchecked: the digest binds the bytes, and a store that is down says nothing of the pin.
//!
//! Invariants: [`Step::Use`] only for bytes of the pinned digest; each place is asked at most once, in order, and by
//! digest only until the bytes are in hand; the current version of a page is never asked for; and no answer is never
//! read as a wrong pin.

/// How a place is asked for a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    Digest,
    Version,
}

/// What this host holds of a page before any place is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Held {
    Nothing,
    /// Its bytes, by their digest alone.
    Bytes,
    /// Its bytes, which a place gave for this page and version.
    Checked,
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
    /// The bytes in hand are the page; `checked` when a place gave them for its version.
    Use { checked: bool },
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
    held: Held,
    /// The place asked last, or the first one.
    at: usize,
    /// What each place that gave nothing to use said, by its index.
    misses: Vec<(usize, Miss)>,
}

impl Reading {
    /// Read the page whose bytes' digest is `pin`, of which this host has `held`, from `places`, in order.
    pub(crate) fn begin(pin: &str, places: Vec<Asked>, held: Held) -> (Reading, Step) {
        let mut reading = Reading { pin: pin.to_string(), places, held, at: 0, misses: Vec::new() };
        let first = reading.next(0);
        (reading, first)
    }

    /// The place last told to be asked has answered.
    pub(crate) fn answered(&mut self, answer: Answer) -> Step {
        let by_version = self.places.get(self.at) == Some(&Asked::Version);
        match answer {
            Answer::Bytes { sha256 } if sha256 == self.pin => {
                self.held = if by_version { Held::Checked } else { Held::Bytes };
            }
            Answer::Bytes { sha256 } if by_version => return Step::Wrong { by: self.at, sha256 },
            Answer::Bytes { sha256 } => self.misses.push((self.at, Miss::Damaged(sha256))),
            Answer::Nothing { why } => self.misses.push((self.at, Miss::Nothing(why))),
        }
        self.next(self.at + 1)
    }

    /// What each place that gave nothing to use said, by its index.
    pub(crate) fn misses(&self) -> &[(usize, Miss)] {
        &self.misses
    }

    /// Whether the bytes are in hand, so that any place asked now is asked only to check their version.
    pub(crate) fn in_hand(&self) -> bool {
        self.held != Held::Nothing
    }

    fn next(&mut self, from: usize) -> Step {
        let wanted = |asked: &Asked| match self.held {
            Held::Nothing => true,
            Held::Bytes => *asked == Asked::Version,
            Held::Checked => false,
        };
        match self.places.iter().enumerate().skip(from).find(|(_, asked)| wanted(asked)) {
            Some((at, _)) => {
                self.at = at;
                Step::Ask(at)
            }
            None if self.in_hand() => Step::Use { checked: self.held == Held::Checked },
            None => Step::Unread,
        }
    }
}

/// What a place asked by digest said of holding the bytes, when that is the question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Holds {
    /// Bytes, by their digest.
    Bytes { sha256: String },
    /// It holds no such bytes, by the exit code its source says that with.
    No,
    /// Anything else: it is down, or failed some other way.
    Unsaid,
}

/// Whether a digest is kept, by what the places asked said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kept {
    /// The one at `place` gave the digest's own bytes.
    By { place: usize },
    /// Every place said it holds none.
    Absent,
    /// None gave them, and not every one said it holds none.
    Unread,
}

/// Whether `pin` is kept, by what `said` each place, in order. Absent is only ever every place's own word: one that is
/// down, failed or answered other bytes may be the one that keeps it. No place at all is unread.
pub(crate) fn kept(pin: &str, said: &[Holds]) -> Kept {
    let has = |h: &Holds| matches!(h, Holds::Bytes { sha256 } if sha256 == pin);
    match said.iter().position(has) {
        Some(place) => Kept::By { place },
        None if !said.is_empty() && said.iter().all(|h| *h == Holds::No) => Kept::Absent,
        None => Kept::Unread,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIN: &str = "aa";

    /// Every answer of every two places: kept by the first that has the bytes, absent only by the word of both. Red
    /// with a place that is down, or damaged, read as one that holds none.
    #[test]
    fn absent_is_only_every_places_own_word() {
        let has = Holds::Bytes { sha256: PIN.into() };
        let all = [has.clone(), Holds::Bytes { sha256: "bb".into() }, Holds::No, Holds::Unsaid];
        for first in &all {
            for second in &all {
                let want = match (first == &has, second == &has) {
                    (true, _) => Kept::By { place: 0 },
                    (false, true) => Kept::By { place: 1 },
                    _ if *first == Holds::No && *second == Holds::No => Kept::Absent,
                    _ => Kept::Unread,
                };
                assert_eq!(kept(PIN, &[first.clone(), second.clone()]), want, "{first:?}, {second:?}");
            }
        }
        assert_eq!(kept(PIN, &[]), Kept::Unread, "no place said anything");
    }

    fn bytes(sha256: &str) -> Answer {
        Answer::Bytes { sha256: sha256.into() }
    }

    /// Every run of three answers (the page, other bytes, none) over every two places asked either way, from everything
    /// the host may hold, judged by the table and the invariants above.
    #[test]
    fn every_answer_from_every_place_is_read_by_the_table() {
        let kinds = [Asked::Digest, Asked::Version];
        let answers = [bytes(PIN), bytes("bb"), Answer::Nothing { why: "down".into() }];
        let mut seen = std::collections::BTreeSet::new();
        for held in [Held::Nothing, Held::Bytes, Held::Checked] {
            for places in kinds.iter().flat_map(|a| kinds.iter().map(|b| vec![*a, *b])) {
                for run in answers.iter().flat_map(|a| answers.iter().map(move |b| [a, b])) {
                    let (mut reading, mut step) = Reading::begin(PIN, places.clone(), held);
                    let mut asked: Vec<(usize, Answer)> = Vec::new();
                    while let Step::Ask(at) = step {
                        assert!(asked.last().is_none_or(|(before, _)| *before < at), "each place once, in order");
                        assert!(
                            !reading.in_hand() || places[at] == Asked::Version,
                            "in hand, only its version is asked"
                        );
                        asked.push((at, run[at].clone()));
                        step = reading.answered(run[at].clone());
                    }
                    let gave = |how: Asked, what: &Answer| asked.iter().any(|(at, a)| places[*at] == how && a == what);
                    let (checked, wrong) = (gave(Asked::Version, &bytes(PIN)), gave(Asked::Version, &bytes("bb")));
                    let in_hand = held != Held::Nothing || checked || gave(Asked::Digest, &bytes(PIN));
                    match &step {
                        Step::Use { checked: said } => {
                            assert!(in_hand && !wrong, "only the pinned bytes, and never over a wrong pin");
                            assert_eq!(*said, checked || held == Held::Checked);
                            let all = places.iter().enumerate().filter(|(_, how)| **how == Asked::Version);
                            assert!(*said || all.count() <= asked.len(), "unchecked only once every version was asked");
                        }
                        Step::Wrong { .. } => assert!(wrong && !checked, "a version answered, with other bytes"),
                        Step::Unread => {
                            assert!(!in_hand && !wrong, "no bytes, and the pin isn't wrong");
                            assert_eq!(reading.misses().len(), 2, "every place was asked");
                        }
                        Step::Ask(at) => panic!("asked place {at} and was never answered"),
                    }
                    seen.insert(format!("{step:?}").split(", sha256").next().unwrap().to_string());
                }
            }
        }
        let every = ["Unread", "Use { checked: false }", "Use { checked: true }", "Wrong { by: 0", "Wrong { by: 1"];
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), every, "every ending was reached");
    }

    /// A digest that is another version's is wrong wherever its bytes are already at hand: in this host's cache, or in
    /// a place asked by digest first. Red with bytes of the pinned digest used as soon as they are read.
    #[test]
    fn a_wrong_version_is_wrong_where_the_bytes_are_at_hand() {
        let (mut cached, step) = Reading::begin(PIN, vec![Asked::Digest, Asked::Version], Held::Bytes);
        assert_eq!(step, Step::Ask(1));
        assert_eq!(cached.answered(bytes("bb")), Step::Wrong { by: 1, sha256: "bb".into() });
        let (mut fresh, _) = Reading::begin(PIN, vec![Asked::Digest, Asked::Version], Held::Nothing);
        assert_eq!(fresh.answered(bytes(PIN)), Step::Ask(1));
        assert_eq!(fresh.answered(bytes("bb")), Step::Wrong { by: 1, sha256: "bb".into() });
    }

    /// No place to ask is unread at once, never a page with no bytes.
    #[test]
    fn a_page_with_no_place_to_ask_is_unread() {
        assert_eq!(Reading::begin(PIN, vec![], Held::Nothing).1, Step::Unread);
    }
}
