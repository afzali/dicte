//! The user's own examples of each silent phrase, and telling which one a clip is.

use crate::{Clip, Frame, BASE};

/// A clip must be this much closer to the best phrase than to the next one (0.8: at least 20%).
const MARGIN: f32 = 0.8;
/// How far from a phrase's examples a clip may be, relative to how far they are from each other.
const SLACK: f32 = 1.5;
/// Examples kept per phrase; the oldest goes when another is added.
pub const EXAMPLES_PER_PHRASE: usize = 8;

const MAGIC: &[u8; 5] = b"DLIP1";

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    phrase: String,
    examples: Vec<Clip>,
}

impl Entry {
    /// How far a clip is from this phrase: the average of its two nearest examples, so one odd
    /// recording neither makes nor breaks a match.
    fn distance(&self, clip: &Clip) -> f32 {
        let mut distances: Vec<f32> = self.examples.iter().map(|e| e.distance(clip)).collect();
        distances.sort_by(f32::total_cmp);
        match distances.as_slice() {
            [] => f32::INFINITY,
            [only] => *only,
            [first, second, ..] => (first + second) / 2.0,
        }
    }

    /// How far this phrase's examples are from each other on average: its own looseness.
    /// `None` with fewer than two examples.
    fn spread(&self) -> Option<f32> {
        let mut sum = 0f32;
        let mut pairs = 0;
        for (i, a) in self.examples.iter().enumerate() {
            for b in &self.examples[i + 1..] {
                sum += a.distance(b);
                pairs += 1;
            }
        }
        (pairs > 0).then(|| sum / pairs as f32)
    }
}

/// What a clip was recognised as.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub phrase: String,
    /// Distance to that phrase, and to the next best one (infinite if there is no other).
    pub distance: f32,
    pub next: f32,
    /// False when the clip is merely nearest to this phrase, not safely it: too far from its
    /// examples, or nearly as close to another phrase.
    pub accepted: bool,
}

/// The phrases the user recorded, each with a few silent examples.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lexicon {
    entries: Vec<Entry>,
}

impl Lexicon {
    pub fn new() -> Lexicon {
        Lexicon::default()
    }

    /// The phrases and how many examples each has, in the order they were first recorded.
    pub fn phrases(&self) -> Vec<(&str, usize)> {
        self.entries.iter().map(|e| (e.phrase.as_str(), e.examples.len())).collect()
    }

    /// Records one more example of a phrase; returns how many it has now.
    pub fn add(&mut self, phrase: &str, clip: Clip) -> usize {
        let phrase = phrase.trim();
        let index = self.entries.iter().position(|e| e.phrase == phrase).unwrap_or_else(|| {
            self.entries.push(Entry { phrase: phrase.to_string(), examples: Vec::new() });
            self.entries.len() - 1
        });
        let entry = &mut self.entries[index];
        if entry.examples.len() == EXAMPLES_PER_PHRASE {
            entry.examples.remove(0);
        }
        entry.examples.push(clip);
        entry.examples.len()
    }

    /// Forgets a phrase and its examples. Returns false if it was not there.
    pub fn remove(&mut self, phrase: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.phrase != phrase.trim());
        self.entries.len() != before
    }

    /// The nearest phrase and whether the clip can safely be taken for it. `None` when nothing
    /// was recorded yet.
    ///
    /// A match is accepted when the clip is within the phrase's own looseness (so a movement that
    /// is none of the phrases is refused even if only one phrase exists) and clearly nearer to it
    /// than to any other phrase. A phrase with a single example has no looseness to go by and is
    /// held to the loosest of the others, or accepted on the margin alone.
    pub fn recognise(&self, clip: &Clip) -> Option<Match> {
        let mut ranked: Vec<(&Entry, f32)> = self.entries.iter().filter(|e| !e.examples.is_empty()).map(|e| (e, e.distance(clip))).collect();
        ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
        let (best, distance) = *ranked.first()?;
        let next = ranked.get(1).map_or(f32::INFINITY, |r| r.1);
        let spread = best.spread().or_else(|| self.entries.iter().filter_map(Entry::spread).max_by(f32::total_cmp));
        let near_enough = spread.is_none_or(|s| distance <= s * SLACK);
        // With one phrase only there is no rival to compare with: its looseness must be known.
        let clear = if next.is_finite() { distance <= next * MARGIN } else { best.spread().is_some() };
        Some(Match { phrase: best.phrase.clone(), distance, next, accepted: near_enough && clear })
    }

    /// For storing: the lexicon as bytes. Features only; no picture can be made from them.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend((self.entries.len() as u32).to_le_bytes());
        for entry in &self.entries {
            out.extend((entry.phrase.len() as u32).to_le_bytes());
            out.extend(entry.phrase.as_bytes());
            out.extend((entry.examples.len() as u32).to_le_bytes());
            for clip in &entry.examples {
                out.extend((clip.frames.len() as u32).to_le_bytes());
                for frame in &clip.frames {
                    for value in frame {
                        out.extend(value.to_le_bytes());
                    }
                }
            }
        }
        out
    }

    /// Reads what [`Lexicon::to_bytes`] wrote. `None` for anything else, including a file cut short.
    pub fn from_bytes(bytes: &[u8]) -> Option<Lexicon> {
        let mut rest = bytes.strip_prefix(MAGIC.as_slice())?;
        let mut take = |n: usize| -> Option<&[u8]> {
            let (head, tail) = rest.split_at_checked(n)?;
            rest = tail;
            Some(head)
        };
        let number = |bytes: &[u8]| u32::from_le_bytes(bytes.try_into().unwrap()) as usize;
        let mut entries = Vec::new();
        for _ in 0..number(take(4)?) {
            let length = number(take(4)?);
            let phrase = String::from_utf8(take(length)?.to_vec()).ok()?;
            let mut examples = Vec::new();
            for _ in 0..number(take(4)?) {
                let count = number(take(4)?);
                let raw = take(count.checked_mul(BASE * 4)?)?;
                let frames: Vec<Frame> = raw
                    .chunks_exact(BASE * 4)
                    .map(|chunk| {
                        let mut frame = [0f32; BASE];
                        for (value, four) in frame.iter_mut().zip(chunk.chunks_exact(4)) {
                            *value = f32::from_le_bytes(four.try_into().unwrap());
                        }
                        frame
                    })
                    .collect();
                if frames.iter().flatten().any(|v| !v.is_finite()) {
                    return None;
                }
                examples.push(Clip { frames });
            }
            entries.push(Entry { phrase, examples });
        }
        Some(Lexicon { entries })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    /// A lexicon with `examples` recordings of each made-up word, at varying speed and light.
    fn recorded(examples: usize, random: &mut Random) -> Lexicon {
        let mut lexicon = Lexicon::new();
        for (i, shapes) in WORDS.iter().enumerate() {
            for take in 0..examples {
                lexicon.add(&format!("word {i}"), clip(&word(shapes, 6 + take, 4.0, take as f32 * 10.0, random)));
            }
        }
        lexicon
    }

    #[test]
    fn recognises_each_word_said_again() {
        let mut random = Random(11);
        let lexicon = recorded(3, &mut random);
        for (i, shapes) in WORDS.iter().enumerate() {
            for speed in [5, 7, 10] {
                let found = lexicon.recognise(&clip(&word(shapes, speed, 4.0, 25.0, &mut random))).unwrap();
                assert_eq!(found.phrase, format!("word {i}"), "{found:?}");
                assert!(found.accepted, "speed {speed}: {found:?}");
            }
        }
    }

    #[test]
    fn refuses_a_movement_that_is_none_of_them() {
        let mut random = Random(12);
        let lexicon = recorded(3, &mut random);
        let unknown: &[(f32, f32)] = &[REST, (0.3, 0.6), (0.9, 0.9), (0.9, 0.1), (0.3, 0.4), (0.8, 0.5), REST];
        let found = lexicon.recognise(&clip(&word(unknown, 7, 4.0, 0.0, &mut random))).unwrap();
        assert!(!found.accepted, "{found:?}");
        // even when only one phrase was recorded
        let mut one = Lexicon::new();
        for take in 0..3 {
            one.add("only", clip(&word(WORDS[0], 6 + take, 4.0, 0.0, &mut random)));
        }
        assert!(!one.recognise(&clip(&word(unknown, 7, 4.0, 0.0, &mut random))).unwrap().accepted);
        assert!(one.recognise(&clip(&word(WORDS[0], 8, 4.0, 0.0, &mut random))).unwrap().accepted);
    }

    #[test]
    fn one_example_alone_is_not_trusted() {
        let mut random = Random(13);
        let mut lexicon = Lexicon::new();
        assert_eq!(lexicon.recognise(&clip(&word(WORDS[0], 7, 4.0, 0.0, &mut random))), None);
        assert_eq!(lexicon.add("a", clip(&word(WORDS[0], 7, 4.0, 0.0, &mut random))), 1);
        let found = lexicon.recognise(&clip(&word(WORDS[0], 7, 4.0, 0.0, &mut random))).unwrap();
        assert!(!found.accepted && found.phrase == "a", "{found:?}");
        // a rival to compare with makes the margin usable
        lexicon.add("b", clip(&word(WORDS[1], 7, 4.0, 0.0, &mut random)));
        assert!(lexicon.recognise(&clip(&word(WORDS[0], 8, 4.0, 0.0, &mut random))).unwrap().accepted);
    }

    #[test]
    fn keeps_the_latest_examples_and_forgets_on_request() {
        let mut random = Random(14);
        let mut lexicon = Lexicon::new();
        for _ in 0..EXAMPLES_PER_PHRASE + 3 {
            lexicon.add(" a ", clip(&word(WORDS[0], 7, 4.0, 0.0, &mut random)));
        }
        lexicon.add("b", clip(&word(WORDS[1], 7, 4.0, 0.0, &mut random)));
        assert_eq!(lexicon.phrases(), vec![("a", EXAMPLES_PER_PHRASE), ("b", 1)]);
        assert!(lexicon.remove("a") && !lexicon.remove("a"));
        assert_eq!(lexicon.phrases(), vec![("b", 1)]);
    }

    #[test]
    fn survives_storing() {
        let mut random = Random(15);
        let lexicon = recorded(2, &mut random);
        let bytes = lexicon.to_bytes();
        assert_eq!(Lexicon::from_bytes(&bytes), Some(lexicon));
        assert_eq!(Lexicon::from_bytes(&bytes[..bytes.len() - 7]), None);
        assert_eq!(Lexicon::from_bytes(b"something else"), None);
        assert_eq!(Lexicon::from_bytes(&Lexicon::new().to_bytes()), Some(Lexicon::new()));
    }
}
