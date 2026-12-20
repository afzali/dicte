//! Editing a dictation by voice.
//!
//! Everything the user says is text, unless a sentence starts with the wake word ("میرزا" by
//! default): then the rest of the sentence is a command for the text dictated so far.
//!
//! * [`Draft`] holds the text before it is inserted, applies commands and can undo them.
//! * [`parse`] turns what was said after the wake word into a [`Command`].
//! * [`split`] finds the wake word in a recognised sentence.
//!
//! The rules err on the safe side, like the writing rules in `dicte-text`: a sentence that does
//! not parse as a command stays text, a word that occurs more than once is not guessed at, and a
//! large deletion asks first. The recogniser's output is the only input, so the same code serves
//! speech today and lip reading later.

mod parse;

pub use parse::{parse, parse_choice};

/// The wake word used when the user has not chosen one.
pub const DEFAULT_WAKE_WORD: &str = "میرزا";

/// Deleting more words than this in one command needs a confirmation.
pub const CONFIRM_ABOVE_WORDS: usize = 10;

const UNDO_STEPS: usize = 50;

/// Punctuation that does not count when comparing words.
const EDGE_MARKS: &[char] = &['.', ',', '،', '?', '؟', '!', ':', ';', '؛', '"', '«', '»', '(', ')'];
/// What ends a sentence.
const SENTENCE_END: &[char] = &['.', '?', '؟', '!', '\n'];

/// What the user asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Write `with` in place of `target`. Without a target ("پنج بود") it is the word being
    /// reviewed, or else the only number in the draft when `with` is a number.
    Replace { target: Option<String>, with: String },
    /// Take the n-th suggestion (1-based) for the word being reviewed.
    Choose(usize),
    /// None of the suggestions is right.
    NoneOfThese,
    /// Review the next / previous uncertain word.
    Next,
    Previous,
    DeleteLastWords(usize),
    DeleteLastSentence,
    /// Delete from this word to the end.
    DeleteFrom(String),
    DeleteAll,
    InsertAfter { anchor: String, text: String },
    InsertBefore { anchor: String, text: String },
    NewLine,
    /// End the last sentence with this mark.
    EndMark(char),
    Undo,
    Pause,
    Resume,
    /// The user is finished: insert the draft.
    Done,
}

/// Why a command was not carried out.
#[derive(Clone, Debug, PartialEq)]
pub enum Unclear {
    /// The wake word was followed by something that is not a command.
    NotUnderstood,
    /// The word to change is not in the draft.
    NotFound(String),
    /// The word occurs this many times; the user has to point at one.
    Ambiguous(String, usize),
    /// "X بود" with nothing under review to apply it to.
    NoTarget,
    /// No word is under review, or it has no such suggestion.
    NoSuchChoice,
    NothingToUndo,
}

/// What happened to something the user said.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// It was dictation and is now part of the draft.
    Text,
    /// A command changed the draft.
    Edited,
    /// Only the wake word was said; the next sentence is the command.
    Listening,
    /// The command is understood but deletes a lot: run it with [`Draft::confirm`].
    Confirm(Command),
    /// The command is for the host application: [`Command::Next`], [`Command::Previous`],
    /// [`Command::NoneOfThese`], [`Command::Pause`], [`Command::Resume`] or [`Command::Done`].
    Host(Command),
    Unclear(Unclear),
}

/// The text dictated so far, before it is inserted anywhere.
#[derive(Clone, Debug, Default)]
pub struct Draft {
    text: String,
    undo: Vec<String>,
    /// The word under review (index among the words of `text`) and its suggestions.
    focus: Option<(usize, Vec<String>)>,
    listening: bool,
    /// The next sentence is the word under review, said again.
    respeaking: bool,
}

impl Draft {
    pub fn new() -> Draft {
        Draft::default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The words of the draft, as the indices of [`Draft::review`] count them.
    pub fn words(&self) -> Vec<&str> {
        spans(&self.text).into_iter().map(|(s, e)| &self.text[s..e]).collect()
    }

    /// True after the wake word was said on its own.
    pub fn is_listening(&self) -> bool {
        self.listening
    }

    /// Puts a word under review, with the suggestions shown for it. Any change to the draft ends
    /// the review, since word positions move.
    pub fn review(&mut self, word: usize, suggestions: Vec<String>) {
        self.focus = (word < spans(&self.text).len()).then_some((word, suggestions));
    }

    pub fn reviewed(&self) -> Option<(usize, &[String])> {
        self.focus.as_ref().map(|(i, s)| (*i, s.as_slice()))
    }

    /// The next sentence is a command, as if the wake word had been said (the command button).
    pub fn listen(&mut self) {
        self.listening = true;
        self.respeaking = false;
    }

    /// Puts a word under review to be said again: the next sentence replaces it. Returns false
    /// when there is no such word.
    pub fn respeak(&mut self, word: usize) -> bool {
        self.review(word, Vec::new());
        self.respeaking = self.focus.is_some();
        self.listening = false;
        self.respeaking
    }

    /// True while the next sentence replaces the word under review.
    pub fn is_respeaking(&self) -> bool {
        self.respeaking
    }

    /// Ends a review, and waiting for a command or a word said again.
    pub fn cancel(&mut self) {
        self.focus = None;
        self.listening = false;
        self.respeaking = false;
    }

    /// Deletes one word (a touch on it). Returns false when there is no such word.
    pub fn delete_word(&mut self, word: usize) -> bool {
        let words = spans(&self.text);
        let Some(&(start, _)) = words.get(word) else {
            return false;
        };
        let next = match words.get(word + 1) {
            Some(&(following, _)) => format!("{}{}", &self.text[..start], &self.text[following..]),
            None => self.text[..start].trim_end_matches(' ').to_string(),
        };
        self.change(next);
        true
    }

    /// Empties the draft after its text was inserted. This cannot be undone.
    pub fn clear(&mut self) {
        *self = Draft::default();
    }

    /// Adds dictated text to the end.
    pub fn push(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let mut next = self.text.clone();
        if !next.is_empty() && !next.ends_with('\n') {
            next.push(' ');
        }
        next.push_str(text);
        self.change(next);
    }

    /// Takes one recognised sentence: dictation goes into the draft, a sentence that starts with
    /// a wake word is carried out as a command. A sentence that starts with the wake word but is
    /// not a command is kept as text, wake word included, so nothing the user said is lost.
    pub fn hear(&mut self, sentence: &str, wake_words: &[&str]) -> Outcome {
        if self.respeaking {
            self.respeaking = false;
            let said = sentence.trim().trim_matches(EDGE_MARKS).trim();
            let Some((word, _)) = self.focus.clone().filter(|_| !said.is_empty()) else {
                self.focus = None;
                return Outcome::Unclear(Unclear::NotUnderstood);
            };
            let next = self.replaced(&spans(&self.text), word, word, said);
            self.change(next);
            return Outcome::Edited;
        }
        if self.listening {
            self.listening = false;
            return match parse(sentence) {
                Some(command) => self.apply(&command),
                None => Outcome::Unclear(Unclear::NotUnderstood),
            };
        }
        let Some((before, said)) = split(sentence, wake_words) else {
            self.push(sentence);
            return Outcome::Text;
        };
        if said.is_empty() {
            self.push(before);
            self.listening = true;
            return Outcome::Listening;
        }
        let Some(command) = parse(said) else {
            self.push(sentence);
            return Outcome::Text;
        };
        let saved = self.clone();
        self.push(before);
        let outcome = self.apply(&command);
        if outcome == Outcome::Unclear(Unclear::NoTarget) {
            // "میرزا خوب بود." with nothing to correct was most likely just a sentence.
            *self = saved;
            self.push(sentence);
            return Outcome::Text;
        }
        outcome
    }

    /// Carries out a command, except that a large deletion is returned as [`Outcome::Confirm`].
    pub fn apply(&mut self, command: &Command) -> Outcome {
        self.run(command, false)
    }

    /// Carries out a command the user confirmed.
    pub fn confirm(&mut self, command: &Command) -> Outcome {
        self.run(command, true)
    }

    /// Takes back the last change (dictated text or a command).
    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(previous) => {
                self.text = previous;
                self.cancel();
                true
            }
            None => false,
        }
    }

    fn change(&mut self, next: String) {
        if next == self.text {
            return;
        }
        if self.undo.len() == UNDO_STEPS {
            self.undo.remove(0);
        }
        self.undo.push(std::mem::replace(&mut self.text, next));
        self.focus = None;
        self.respeaking = false;
    }

    fn run(&mut self, command: &Command, confirmed: bool) -> Outcome {
        let words = spans(&self.text);
        let next = match command {
            Command::Next | Command::Previous | Command::NoneOfThese | Command::Pause | Command::Resume | Command::Done => {
                return Outcome::Host(command.clone());
            }
            Command::Undo => {
                return if self.undo() { Outcome::Edited } else { Outcome::Unclear(Unclear::NothingToUndo) };
            }
            Command::Choose(n) => {
                let Some((word, suggestions)) = &self.focus else {
                    return Outcome::Unclear(Unclear::NoSuchChoice);
                };
                let Some(choice) = n.checked_sub(1).and_then(|i| suggestions.get(i)) else {
                    return Outcome::Unclear(Unclear::NoSuchChoice);
                };
                self.replaced(&words, *word, *word, choice)
            }
            Command::Replace { target: Some(target), with } => match self.find_one(&words, target) {
                Ok((first, last)) => self.replaced(&words, first, last, with),
                Err(unclear) => return Outcome::Unclear(unclear),
            },
            Command::Replace { target: None, with } => {
                let word = match &self.focus {
                    Some((word, _)) => *word,
                    None if parse::is_number(with) => {
                        let numbers: Vec<usize> =
                            (0..words.len()).filter(|&i| parse::is_number(&self.text[words[i].0..words[i].1])).collect();
                        match numbers.as_slice() {
                            [] => return Outcome::Unclear(Unclear::NoTarget),
                            [only] => *only,
                            many => return Outcome::Unclear(Unclear::Ambiguous(with.clone(), many.len())),
                        }
                    }
                    None => return Outcome::Unclear(Unclear::NoTarget),
                };
                self.replaced(&words, word, word, with)
            }
            Command::DeleteLastWords(n) => {
                let n = (*n).min(words.len());
                if n > CONFIRM_ABOVE_WORDS && !confirmed {
                    return Outcome::Confirm(command.clone());
                }
                match words.len() - n {
                    0 => String::new(),
                    keep => self.text[..words[keep - 1].1].to_string(),
                }
            }
            Command::DeleteAll => {
                if words.len() > CONFIRM_ABOVE_WORDS && !confirmed {
                    return Outcome::Confirm(command.clone());
                }
                String::new()
            }
            Command::DeleteLastSentence => {
                let body = self.text.trim_end_matches(|c: char| c.is_whitespace() || SENTENCE_END.contains(&c));
                let keep = body.rfind(SENTENCE_END).map_or(0, |i| i + body[i..].chars().next().map_or(0, char::len_utf8));
                let removed = spans(&self.text[keep..]).len();
                if removed > CONFIRM_ABOVE_WORDS && !confirmed {
                    return Outcome::Confirm(command.clone());
                }
                self.text[..keep].to_string()
            }
            Command::DeleteFrom(word) => match self.find_one(&words, word) {
                Ok((first, _)) => {
                    if words.len() - first > CONFIRM_ABOVE_WORDS && !confirmed {
                        return Outcome::Confirm(command.clone());
                    }
                    self.text[..words[first].0].trim_end().to_string()
                }
                Err(unclear) => return Outcome::Unclear(unclear),
            },
            Command::InsertAfter { anchor, text } => match self.find_one(&words, anchor) {
                Ok((_, last)) => format!("{} {}{}", &self.text[..words[last].1], text, &self.text[words[last].1..]),
                Err(unclear) => return Outcome::Unclear(unclear),
            },
            Command::InsertBefore { anchor, text } => match self.find_one(&words, anchor) {
                Ok((first, _)) => format!("{}{} {}", &self.text[..words[first].0], text, &self.text[words[first].0..]),
                Err(unclear) => return Outcome::Unclear(unclear),
            },
            Command::NewLine => format!("{}\n", self.text.trim_end_matches(' ')),
            Command::EndMark(mark) => {
                let body = self.text.trim_end().trim_end_matches(['.', '?', '؟', '!']);
                if body.is_empty() {
                    return Outcome::Unclear(Unclear::NoTarget);
                }
                format!("{body}{mark}")
            }
        };
        self.change(next);
        Outcome::Edited
    }

    /// The draft with words `first..=last` replaced. Punctuation around them stays.
    fn replaced(&self, words: &[(usize, usize)], first: usize, last: usize, with: &str) -> String {
        let (start, _) = core(&self.text, words[first]);
        let (_, end) = core(&self.text, words[last]);
        format!("{}{}{}", &self.text[..start], with, &self.text[end..])
    }

    /// Where a word or phrase is in the draft, if it is there exactly once.
    fn find_one(&self, words: &[(usize, usize)], phrase: &str) -> Result<(usize, usize), Unclear> {
        let needle: Vec<String> = phrase.split_whitespace().map(key).filter(|k| !k.is_empty()).collect();
        if needle.is_empty() {
            return Err(Unclear::NotFound(phrase.to_string()));
        }
        let keys: Vec<String> = words.iter().map(|&(s, e)| key(&self.text[s..e])).collect();
        let hits: Vec<usize> = keys.windows(needle.len()).enumerate().filter(|(_, w)| *w == needle.as_slice()).map(|(i, _)| i).collect();
        match hits.as_slice() {
            [] => Err(Unclear::NotFound(phrase.to_string())),
            [first] => Ok((*first, first + needle.len() - 1)),
            many => Err(Unclear::Ambiguous(phrase.to_string(), many.len())),
        }
    }
}

/// Finds a wake word at the start of a sentence: the text before it and what was said after it
/// (empty when the wake word was said alone). A wake word in the middle of a sentence ("به میرزا
/// بگو") is ordinary text.
pub fn split<'a>(sentence: &'a str, wake_words: &[&str]) -> Option<(&'a str, &'a str)> {
    let mut wake: Vec<Vec<String>> = wake_words.iter().map(|w| w.split_whitespace().map(key).collect()).filter(|w: &Vec<String>| !w.is_empty()).collect();
    // "میرزا جان" before "میرزا", so the longer one is not left in the command.
    wake.sort_by_key(|w| std::cmp::Reverse(w.len()));
    let words = spans(sentence);
    let keys: Vec<String> = words.iter().map(|&(s, e)| key(&sentence[s..e])).collect();
    for i in 0..words.len() {
        let starts_sentence = i == 0 || sentence[..words[i].0].trim_end().ends_with(SENTENCE_END);
        if !starts_sentence {
            continue;
        }
        if let Some(w) = wake.iter().find(|w| keys[i..].starts_with(w)) {
            let said = sentence[words[i + w.len() - 1].1..].trim();
            return Some((sentence[..words[i].0].trim_end(), said));
        }
    }
    None
}

/// Byte ranges of the whitespace-separated words of a text.
fn spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        match (c.is_whitespace(), start) {
            (true, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, text.len()));
    }
    out
}

/// The part of a word without the punctuation around it.
fn core(text: &str, (start, end): (usize, usize)) -> (usize, usize) {
    let word = &text[start..end];
    let lead = word.len() - word.trim_start_matches(EDGE_MARKS).len();
    let trail = word.len() - word.trim_end_matches(EDGE_MARKS).len();
    if lead == word.len() {
        (start, end)
    } else {
        (start + lead, end - trail)
    }
}

/// A word as it is compared: no punctuation around it, no half-space or vowel marks, lower case,
/// one form for the letters and digits that keyboards and recognisers write differently.
fn key(word: &str) -> String {
    word.trim_matches(EDGE_MARKS).chars().filter(|&c| c != '\u{200c}' && !('\u{64b}'..='\u{652}').contains(&c)).map(fold).collect()
}

fn fold(c: char) -> char {
    match c {
        'ي' | 'ى' => 'ی',
        'ك' => 'ک',
        'ؤ' => 'و',
        '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
        '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAKE: &[&str] = &["میرزا"];

    fn draft(text: &str) -> Draft {
        let mut d = Draft::new();
        d.push(text);
        d
    }

    fn after(text: &str, said: &str) -> String {
        let mut d = draft(text);
        assert_eq!(d.hear(said, WAKE), Outcome::Edited, "{said}");
        d.text().to_string()
    }

    #[test]
    fn dictation_is_text() {
        let mut d = Draft::new();
        assert_eq!(d.hear("سلام محسن جان،", WAKE), Outcome::Text);
        assert_eq!(d.hear("فردا ساعت شش میام دنبالت.", WAKE), Outcome::Text);
        assert_eq!(d.text(), "سلام محسن جان، فردا ساعت شش میام دنبالت.");
    }

    #[test]
    fn corrects_a_word_in_every_phrasing() {
        let text = "فردا ساعت شش میام دنبالت.";
        let fixed = "فردا ساعت پنج میام دنبالت.";
        for said in ["میرزا، پنج بود.", "میرزا، منظورم پنج بود.", "میرزا، شش رو بکن پنج.", "میرزا، به‌جای شش بنویس پنج.", "میرزا شش را به پنج تغییر بده"] {
            assert_eq!(after(text, said), fixed, "{said}");
        }
    }

    #[test]
    fn corrects_digits_too() {
        assert_eq!(after("فردا ساعت 6 میام دنبالت.", "میرزا، 5 بود."), "فردا ساعت 5 میام دنبالت.");
        assert_eq!(after("فردا ساعت ۶ میام.", "میرزا، 6 رو بکن ۵"), "فردا ساعت ۵ میام.");
    }

    #[test]
    fn a_command_after_dictation_in_one_utterance() {
        let mut d = Draft::new();
        assert_eq!(d.hear("سلام محسن جان. میرزا، محسن رو بکن محمد.", WAKE), Outcome::Edited);
        assert_eq!(d.text(), "سلام محمد جان.");
        // one step back is the text as it was dictated
        assert!(d.undo());
        assert_eq!(d.text(), "سلام محسن جان.");
    }

    #[test]
    fn the_wake_word_inside_a_sentence_is_text() {
        let mut d = Draft::new();
        assert_eq!(d.hear("به میرزا بگو فردا بیاد.", WAKE), Outcome::Text);
        assert_eq!(d.text(), "به میرزا بگو فردا بیاد.");
    }

    #[test]
    fn what_is_not_a_command_stays_text() {
        let mut d = Draft::new();
        assert_eq!(d.hear("میرزا کوچک‌خان رهبر جنبش جنگل بود.", WAKE), Outcome::Text);
        assert_eq!(d.text(), "میرزا کوچک‌خان رهبر جنبش جنگل بود.");
        // "X بود" with nothing to correct
        let mut d = draft("دیروز رفتم دیدنش.");
        assert_eq!(d.hear("میرزا خوب بود.", WAKE), Outcome::Text);
        assert_eq!(d.text(), "دیروز رفتم دیدنش. میرزا خوب بود.");
    }

    #[test]
    fn the_wake_word_alone_waits_for_the_command() {
        let mut d = draft("فردا ساعت شش میام.");
        assert_eq!(d.hear("میرزا.", WAKE), Outcome::Listening);
        assert!(d.is_listening());
        assert_eq!(d.hear("شش رو بکن هفت", WAKE), Outcome::Edited);
        assert_eq!(d.text(), "فردا ساعت هفت میام.");
        assert!(!d.is_listening());
        // after the wake word, something that is no command is not typed
        d.hear("میرزا", WAKE);
        assert_eq!(d.hear("هوا خوبه", WAKE), Outcome::Unclear(Unclear::NotUnderstood));
        assert_eq!(d.text(), "فردا ساعت هفت میام.");
    }

    #[test]
    fn a_longer_wake_word_wins() {
        assert_eq!(split("میرزا جان، برگردون", &["میرزا", "میرزا جان"]), Some(("", "برگردون")));
        assert_eq!(split("میرزا ، برگردون", &["میرزا"]), Some(("", "، برگردون")));
        assert_eq!(parse("، برگردون"), Some(Command::Undo));
    }

    #[test]
    fn does_not_guess_between_two_occurrences() {
        let mut d = draft("شش نفر ساعت شش میان.");
        assert_eq!(d.hear("میرزا، شش رو بکن پنج", WAKE), Outcome::Unclear(Unclear::Ambiguous("شش".into(), 2)));
        assert_eq!(d.hear("میرزا، هفت رو بکن پنج", WAKE), Outcome::Unclear(Unclear::NotFound("هفت".into())));
        assert_eq!(d.hear("میرزا، پنج بود", WAKE), Outcome::Unclear(Unclear::Ambiguous("پنج".into(), 2)));
        assert_eq!(d.text(), "شش نفر ساعت شش میان.");
    }

    #[test]
    fn chooses_a_suggestion_for_the_word_under_review() {
        let mut d = draft("فردا ساعت شش میام دنبالت.");
        d.review(2, vec!["شش".into(), "پنج".into(), "هشت".into()]);
        assert_eq!(d.hear("میرزا، گزینه دوم.", WAKE), Outcome::Edited);
        assert_eq!(d.text(), "فردا ساعت پنج میام دنبالت.");
        // the review ended with the change
        assert_eq!(d.hear("میرزا، اولی درسته", WAKE), Outcome::Unclear(Unclear::NoSuchChoice));
        d.review(2, vec!["شش".into()]);
        assert_eq!(d.apply(&Command::Choose(3)), Outcome::Unclear(Unclear::NoSuchChoice));
        // a correction without a target goes to the word under review
        assert_eq!(d.hear("میرزا، نه بود", WAKE), Outcome::Edited);
        assert_eq!(d.text(), "فردا ساعت نه میام دنبالت.");
    }

    #[test]
    fn review_mode_takes_a_bare_number() {
        assert_eq!(parse_choice("دو"), Some(Command::Choose(2)));
        assert_eq!(parse_choice("شماره ۳."), Some(Command::Choose(3)));
        assert_eq!(parse_choice("هیچ‌کدوم"), Some(Command::NoneOfThese));
        assert_eq!(parse_choice("بعدی"), Some(Command::Next));
        assert_eq!(parse_choice("سلام"), None);
    }

    #[test]
    fn deletes() {
        let text = "سلام دوست من. فردا ساعت شش میام دنبالت";
        assert_eq!(after(text, "میرزا، کلمه آخر رو پاک کن."), "سلام دوست من. فردا ساعت شش میام");
        assert_eq!(after(text, "میرزا، دو کلمه آخر رو حذف کن."), "سلام دوست من. فردا ساعت شش");
        assert_eq!(after(text, "میرزا، جمله آخر رو بردار."), "سلام دوست من.");
        assert_eq!(after(text, "میرزا، از «فردا» به بعد رو پاک کن."), "سلام دوست من.");
        assert_eq!(after(text, "میرزا، همه رو پاک کن"), "");
        assert_eq!(after("سلام. خوبی؟", "میرزا جمله آخر رو پاک کن"), "سلام.");
    }

    #[test]
    fn a_large_deletion_asks_first() {
        let text = "یک دو سه چهار پنج شش هفت هشت نه ده یازده دوازده";
        let mut d = draft(text);
        assert_eq!(d.hear("میرزا، همه رو پاک کن", WAKE), Outcome::Confirm(Command::DeleteAll));
        assert_eq!(d.text(), text);
        assert_eq!(d.confirm(&Command::DeleteAll), Outcome::Edited);
        assert_eq!(d.text(), "");
        assert!(d.undo());
        assert_eq!(d.text(), text);
    }

    #[test]
    fn inserts() {
        assert_eq!(after("سلام خوبی", "میرزا، بعد از سلام بنویس دوست عزیز."), "سلام دوست عزیز خوبی");
        assert_eq!(after("سلام احمدی", "میرزا، قبل از احمدی بنویس جناب"), "سلام جناب احمدی");
        assert_eq!(after("فردا میای.", "میرزا، آخر جمله علامت سؤال بذار."), "فردا میای؟");
        let mut d = draft("خط اول");
        assert_eq!(d.hear("میرزا، اینجا یک خط جدید برو.", WAKE), Outcome::Edited);
        d.push("خط دوم");
        assert_eq!(d.text(), "خط اول\nخط دوم");
    }

    #[test]
    fn undoes() {
        let mut d = draft("فردا ساعت شش میام.");
        d.hear("میرزا، شش رو بکن پنج", WAKE);
        assert_eq!(d.hear("میرزا، برگردون.", WAKE), Outcome::Edited);
        assert_eq!(d.text(), "فردا ساعت شش میام.");
        assert_eq!(d.hear("میرزا، آخرین تغییر رو لغو کن", WAKE), Outcome::Edited);
        assert_eq!(d.text(), "");
        assert_eq!(d.hear("میرزا، برگردون", WAKE), Outcome::Unclear(Unclear::NothingToUndo));
    }

    #[test]
    fn commands_for_the_host() {
        let mut d = draft("سلام");
        assert_eq!(d.hear("میرزا، تموم شد.", WAKE), Outcome::Host(Command::Done));
        assert_eq!(d.hear("میرزا، صبر کن", WAKE), Outcome::Host(Command::Pause));
        assert_eq!(d.hear("میرزا، ادامه بده", WAKE), Outcome::Host(Command::Resume));
        assert_eq!(d.hear("میرزا، بعدی", WAKE), Outcome::Host(Command::Next));
        assert_eq!(d.hear("میرزا، هیچ‌کدوم", WAKE), Outcome::Host(Command::NoneOfThese));
        assert_eq!(d.text(), "سلام");
    }

    #[test]
    fn touching_a_word() {
        let mut d = draft("سلام محسن جان، خوبی؟");
        // say it again: the next sentence replaces the word, punctuation around it stays
        assert!(d.respeak(1));
        assert_eq!(d.hear("محمد.", WAKE), Outcome::Edited);
        assert_eq!(d.text(), "سلام محمد جان، خوبی؟");
        assert!(!d.is_respeaking());
        assert!(d.respeak(2));
        assert_eq!(d.hear("عزیز", WAKE), Outcome::Edited);
        assert_eq!(d.text(), "سلام محمد عزیز، خوبی؟");
        // delete it
        assert!(d.delete_word(1));
        assert_eq!(d.text(), "سلام عزیز، خوبی؟");
        assert!(d.delete_word(2));
        assert_eq!(d.text(), "سلام عزیز،");
        assert!(!d.delete_word(5));
        assert!(!d.respeak(5));
        // cancelling a respeak makes the next sentence text again
        d.respeak(0);
        d.cancel();
        assert_eq!(d.hear("چطوری", WAKE), Outcome::Text);
        assert_eq!(d.text(), "سلام عزیز، چطوری");
    }

    #[test]
    fn the_command_button_stands_for_the_wake_word() {
        let mut d = draft("فردا ساعت شش میام.");
        d.listen();
        assert_eq!(d.hear("شش رو بکن پنج", WAKE), Outcome::Edited);
        assert_eq!(d.text(), "فردا ساعت پنج میام.");
        d.clear();
        assert!(d.is_empty() && !d.undo());
    }

    #[test]
    fn keeps_the_spelling_of_what_is_written() {
        // matching ignores half-spaces and Arabic letters; the new text is written as it was said
        assert_eq!(after("او میرود خانه", "میرزا، می‌رود رو بکن می‌آید"), "او می‌آید خانه");
        assert_eq!(after("deploy on Kubernetes now", "میرزا، kubernetes رو بکن Docker"), "deploy on Docker now");
    }
}
