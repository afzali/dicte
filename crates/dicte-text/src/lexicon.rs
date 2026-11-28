//! A vocabulary learned from the user's own text, and spelling suggestions from it.
//!
//! Ported from nepi (`autocorrect-lexicon.js`): words are counted as they are seen; a word
//! counts as known once it has been seen `min_count` times (or was added by hand). Suggestions
//! come from a SymSpell index of depth 1 (each known word with one letter deleted), which finds
//! every known word within one edit directly, plus the same-length words for two substitutions.
//!
//! The safety rules are nepi's, learned the hard way:
//! - a known word is never "corrected" (otherwise «گفت» became «گفتم» because the latter was
//!   more frequent);
//! - nothing is corrected into a word shorter than 3 letters («دره» → «در»);
//! - a word seen a few times (but not yet known) is only replaced by a clearly more frequent one.

use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
struct Entry {
    /// The word as it was last written (with its casing).
    word: String,
    count: u32,
    pinned: bool,
}

/// Words and how often they were seen.
#[derive(Clone, Debug)]
pub struct Lexicon {
    entries: HashMap<String, Entry>,
    /// "known word with one letter deleted" → known words.
    deletions: HashMap<String, HashSet<String>>,
    /// Known words by length (in characters).
    by_length: HashMap<usize, HashSet<String>>,
    min_count: u32,
}

/// The form words are compared in: Arabic Yeh/Kaf as Persian, no diacritics, lower case.
pub fn fold_word(word: &str) -> String {
    word.trim()
        .chars()
        .filter(|c| !matches!(c, '\u{064B}'..='\u{0652}' | '\u{0670}' | '\u{0640}'))
        .map(|c| match c {
            'ي' | 'ى' => 'ی',
            'ك' => 'ک',
            'ة' => 'ه',
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

/// The words of a text: runs of letters, digits and half-spaces (ends trimmed of half-spaces).
pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == crate::ZWNJ))
        .map(|w| w.trim_matches(crate::ZWNJ))
        .filter(|w| !w.is_empty())
}

fn deletions_of(word: &str) -> Vec<String> {
    let chars: Vec<char> = word.chars().collect();
    (0..chars.len()).map(|i| chars[..i].iter().chain(&chars[i + 1..]).collect()).collect()
}

fn edit_distance(a: &str, b: &str, max: usize) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > max {
        return max + 1;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        let mut row_min = i;
        for j in 1..=b.len() {
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            row_min = row_min.min(cur[j]);
        }
        if row_min > max {
            return max + 1;
        }
        prev = cur;
    }
    prev[b.len()]
}

impl Lexicon {
    /// `min_count`: how often a word must be seen before it counts as known.
    pub fn new(min_count: u32) -> Lexicon {
        Lexicon { entries: HashMap::new(), deletions: HashMap::new(), by_length: HashMap::new(), min_count: min_count.max(1) }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn known(&self, e: &Entry) -> bool {
        e.pinned || e.count >= self.min_count
    }

    fn index(&mut self, key: &str) {
        for d in deletions_of(key) {
            self.deletions.entry(d).or_default().insert(key.to_string());
        }
        self.by_length.entry(key.chars().count()).or_default().insert(key.to_string());
    }

    fn add(&mut self, word: &str, times: u32, pinned: bool) {
        let key = fold_word(word);
        if key.chars().count() < 2 || key.chars().all(|c| c.is_ascii_digit()) {
            return;
        }
        let was_known = self.entries.get(&key).is_some_and(|e| self.known(e));
        let entry = self.entries.entry(key.clone()).or_insert_with(|| Entry { word: word.to_string(), count: 0, pinned: false });
        entry.count = entry.count.saturating_add(times);
        entry.pinned |= pinned;
        entry.word = word.to_string();
        let now_known = { let e = &self.entries[&key]; self.known(e) };
        if !was_known && now_known {
            self.index(&key);
        }
    }

    /// Counts every word of `text` once.
    pub fn learn_text(&mut self, text: &str) {
        for w in words(text) {
            self.add(w, 1, false);
        }
    }

    /// Adds a word as known straight away (keywords, dictionary rules, corrections).
    pub fn add_known(&mut self, word: &str) {
        for w in words(word) {
            self.add(w, 1, true);
        }
    }

    /// Whether the word is known.
    pub fn contains(&self, word: &str) -> bool {
        self.entries.get(&fold_word(word)).is_some_and(|e| self.known(e))
    }

    /// The most likely intended known word for `word`, within two edits, or None (also when the
    /// word is itself known, or nothing is close enough).
    pub fn suggest(&self, word: &str) -> Option<String> {
        let key = fold_word(word);
        let own = self.entries.get(&key);
        if own.is_some_and(|e| self.known(e)) || key.chars().count() < 2 {
            return None;
        }
        let mut candidates: HashSet<&String> = HashSet::new();
        if let Some(set) = self.deletions.get(&key) {
            candidates.extend(set);
        }
        for d in deletions_of(&key) {
            if let Some(set) = self.deletions.get(&d) {
                candidates.extend(set);
            }
            // a known word one letter shorter (the typed word has an extra letter)
            if let Some((k, e)) = self.entries.get_key_value(&d) {
                if self.known(e) {
                    candidates.insert(k);
                }
            }
        }
        // two substitutions keep the length: only those words are scanned
        if let Some(set) = self.by_length.get(&key.chars().count()) {
            candidates.extend(set);
        }
        // Two edits turn too many short words into each other ("for" → "you", "next" → "test"):
        // up to four letters, one edit only.
        let max_distance = if key.chars().count() <= 4 { 1 } else { 2 };
        let mut best: Option<(i64, &Entry)> = None;
        for cand in candidates {
            if *cand == key || cand.chars().count() < 3 {
                continue;
            }
            let Some(entry) = self.entries.get(cand).filter(|e| self.known(e)) else { continue };
            if own.is_some_and(|o| entry.count < o.count.saturating_mul(3)) {
                continue;
            }
            let distance = edit_distance(&key, cand, max_distance);
            if distance > max_distance {
                continue;
            }
            let length_gap = cand.chars().count().abs_diff(key.chars().count()) as i64;
            let score = entry.count.min(10_000) as i64 * 12 - distance as i64 * 32 - length_gap * 7;
            if best.as_ref().is_none_or(|(s, _)| score > *s) {
                best = Some((score, entry));
            }
        }
        best.map(|(_, e)| e.word.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lexicon() -> Lexicon {
        let mut l = Lexicon::new(2);
        for _ in 0..3 {
            l.learn_text("فشار خون بالا است و دانشگاه تهران کتاب گفت گفتم گفتم گفتم");
        }
        l
    }

    #[test]
    fn suggests_the_closest_known_word() {
        let l = lexicon();
        assert_eq!(l.suggest("خوم").as_deref(), Some("خون"));
        assert_eq!(l.suggest("دانسگاه").as_deref(), Some("دانشگاه"));
        assert_eq!(l.suggest("دانشگا").as_deref(), Some("دانشگاه"));
    }

    #[test]
    fn known_words_are_never_corrected() {
        let l = lexicon();
        // «گفتم» is far more frequent, but «گفت» is a known word of its own.
        assert_eq!(l.suggest("گفت"), None);
        assert_eq!(l.suggest("خون"), None);
    }

    #[test]
    fn short_words_allow_one_edit_only() {
        let mut l = Lexicon::new(1);
        l.learn_text("you test hear خون");
        assert_eq!(l.suggest("for"), None);
        assert_eq!(l.suggest("next"), None);
        assert_eq!(l.suggest("help"), None);
        assert_eq!(l.suggest("خوم").as_deref(), Some("خون"));
    }

    #[test]
    fn nothing_short_and_nothing_far() {
        let mut l = lexicon();
        l.learn_text("در در در");
        assert_eq!(l.suggest("دره"), None); // never corrected into a two-letter word
        assert_eq!(l.suggest("هواپیما"), None); // nothing close
    }

    #[test]
    fn words_count_once_known() {
        let mut l = Lexicon::new(3);
        l.learn_text("Kubernetes");
        assert!(!l.contains("kubernetes"));
        l.learn_text("kubernetes kubernetes");
        assert!(l.contains("Kubernetes"));
        l.add_known("Okonkwo");
        assert!(l.contains("okonkwo"));
        assert_eq!(l.suggest("okonkw").as_deref(), Some("Okonkwo"));
    }

    #[test]
    fn arabic_letters_and_half_spaces() {
        let mut l = Lexicon::new(1);
        l.learn_text("کتاب\u{200c}ها");
        assert!(l.contains("كتاب\u{200c}ها"));
        assert_eq!(words("سلام، کتاب\u{200c}ها!").collect::<Vec<_>>(), vec!["سلام", "کتاب\u{200c}ها"]);
    }
}
