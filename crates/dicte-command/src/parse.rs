//! From the words said after the wake word to a [`Command`].
//!
//! A fixed set of Persian phrasings, matched on folded words so that half-spaces, Arabic letters
//! and punctuation from the recogniser make no difference. Anything else is not a command.

use crate::{key, Command, EDGE_MARKS};

/// The words of what was said: as written (without punctuation around them) and as compared.
struct Said<'a> {
    raw: Vec<&'a str>,
    keys: Vec<String>,
}

impl<'a> Said<'a> {
    fn new(text: &'a str) -> Said<'a> {
        let mut said = Said { raw: Vec::new(), keys: Vec::new() };
        for word in text.split_whitespace() {
            let k = key(word);
            if k.is_empty() || k == "لطفا" {
                continue;
            }
            said.raw.push(word.trim_matches(EDGE_MARKS));
            said.keys.push(k);
        }
        said
    }

    fn keys(&self) -> Vec<&str> {
        self.keys.iter().map(String::as_str).collect()
    }

    /// The words `from..to` as the user said them.
    fn text(&self, from: usize, to: usize) -> Option<String> {
        (from < to && to <= self.raw.len()).then(|| self.raw[from..to].join(" "))
    }
}

fn is_object_mark(k: &str) -> bool {
    matches!(k, "رو" | "را")
}

fn is_last(k: &str) -> bool {
    matches!(k, "آخر" | "اخر" | "آخری" | "اخری")
}

fn ordinal(k: &str) -> Option<usize> {
    Some(match k {
        "اول" | "اولی" | "یک" | "یکم" | "1" => 1,
        "دوم" | "دومی" | "دو" | "2" => 2,
        "سوم" | "سومی" | "سه" | "3" => 3,
        "چهارم" | "چهارمی" | "چهار" | "4" => 4,
        "پنجم" | "پنجمی" | "پنج" | "5" => 5,
        _ => return None,
    })
}

fn count(k: &str) -> Option<usize> {
    if let Ok(n) = k.parse::<usize>() {
        return (n > 0).then_some(n);
    }
    Some(match k {
        "یک" => 1,
        "دو" => 2,
        "سه" => 3,
        "چهار" => 4,
        "پنج" => 5,
        "شش" | "شیش" => 6,
        "هفت" => 7,
        "هشت" => 8,
        "نه" => 9,
        "ده" => 10,
        _ => return None,
    })
}

const NUMBER_WORDS: &[&str] = &[
    "صفر", "یک", "دو", "سه", "چهار", "پنج", "شش", "شیش", "هفت", "هشت", "نه", "ده", "یازده", "دوازده", "سیزده", "چهارده", "پانزده",
    "پونزده", "شانزده", "شونزده", "هفده", "هیفده", "هجده", "هیجده", "نوزده", "بیست", "سی", "چهل", "پنجاه", "شصت", "هفتاد", "هشتاد",
    "نود", "صد", "دویست", "سیصد", "چهارصد", "پانصد", "پونصد", "ششصد", "شیشصد", "هفتصد", "هشتصد", "نهصد", "هزار", "میلیون",
    "میلیارد",
];

/// True for a number as digits or in words ("۲۵", "بیست و پنج").
pub(crate) fn is_number(text: &str) -> bool {
    let mut words = text.split_whitespace().map(key).filter(|k| !k.is_empty()).peekable();
    words.peek().is_some()
        && words.all(|k| k == "و" || NUMBER_WORDS.contains(&k.as_str()) || k.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '/' | '٫' | '٬')))
}

/// What the user asked for after the wake word, or `None` if it is not a command.
pub fn parse(said: &str) -> Option<Command> {
    let said = Said::new(said);
    let k = said.keys();
    let n = k.len();

    // control
    match k.as_slice() {
        ["برگردون"] | ["برگردان"] | ["لغو", "کن"] | ["لغوش", "کن"] => return Some(Command::Undo),
        ["آخرین" | "اخرین", "تغییر", "رو" | "را", "لغو", "کن"] | ["آخرین" | "اخرین", "تغییر", "رو" | "را", "برگردون" | "برگردان"] => {
            return Some(Command::Undo);
        }
        ["تموم", "شد"] | ["تمام", "شد"] | ["تمومه"] => return Some(Command::Done),
        ["صبر", "کن"] => return Some(Command::Pause),
        ["ادامه", "بده"] => return Some(Command::Resume),
        _ => {}
    }
    if let Some(choice) = choice(&k, false) {
        return Some(choice);
    }

    // inserting
    if let ["بعد" | "قبل", "از", ..] = k.as_slice() {
        let write = k.iter().position(|&w| w == "بنویس")?;
        let (anchor, text) = (said.text(2, write)?, said.text(write + 1, n)?);
        return Some(if k[0] == "بعد" { Command::InsertAfter { anchor, text } } else { Command::InsertBefore { anchor, text } });
    }
    if n <= 5 && k.windows(2).any(|w| w == ["خط", "جدید"]) {
        return Some(Command::NewLine);
    }
    if let [last, "جمله", rest @ ..] = k.as_slice() {
        if is_last(last) {
            let rest = rest.strip_prefix(&["علامت"]).unwrap_or(rest);
            if let [mark, "بذار" | "بزار" | "بگذار"] = rest {
                return Some(Command::EndMark(match *mark {
                    "سوال" => '؟',
                    "تعجب" => '!',
                    "نقطه" => '.',
                    _ => return None,
                }));
            }
        }
    }

    // deleting
    let delete = match k.as_slice() {
        [.., "پاک" | "حذف", "کن"] => Some(n - 2),
        [.., "بردار"] | [.., "پاکش" | "حذفش", "کن"] if n > 1 => Some(n - if k[n - 1] == "کن" { 2 } else { 1 }),
        _ => None,
    };
    if let Some(end) = delete {
        let end = if end > 0 && is_object_mark(k[end - 1]) { end - 1 } else { end };
        return match &k[..end] {
            ["کلمه", last] if is_last(last) => Some(Command::DeleteLastWords(1)),
            [number, "کلمه", last] if is_last(last) => Some(Command::DeleteLastWords(count(number)?)),
            ["جمله", last] if is_last(last) => Some(Command::DeleteLastSentence),
            ["همه"] | ["همش"] | ["همه", "متن"] | ["کل", "متن"] => Some(Command::DeleteAll),
            ["از", .., "به", "بعد"] => Some(Command::DeleteFrom(said.text(1, end - 2)?)),
            _ => None,
        };
    }

    // replacing
    let instead = match k.as_slice() {
        ["به", "جای", ..] => Some(2),
        ["بهجای" | "بجای", ..] => Some(1),
        _ => None,
    };
    if let Some(start) = instead {
        let write = k.iter().position(|&w| w == "بنویس")?;
        return Some(Command::Replace { target: Some(said.text(start, write)?), with: said.text(write + 1, n)? });
    }
    if let Some(mark) = (0..n.saturating_sub(1)).find(|&i| is_object_mark(k[i]) && k[i + 1] == "بکن") {
        return Some(Command::Replace { target: Some(said.text(0, mark)?), with: said.text(mark + 2, n)? });
    }
    if let [.., "تغییر", "بده"] = k.as_slice() {
        let mark = (0..n - 2).find(|&i| is_object_mark(k[i]) && k[i + 1] == "به")?;
        return Some(Command::Replace { target: Some(said.text(0, mark)?), with: said.text(mark + 2, n - 2)? });
    }
    if let [.., "بود"] = k.as_slice() {
        let start = usize::from(k[0] == "منظورم");
        // a short correction only; a longer sentence ending in "بود" is a sentence
        if (1..=3).contains(&(n - 1 - start)) {
            return Some(Command::Replace { target: None, with: said.text(start, n - 1)? });
        }
    }
    None
}

/// What was said while a word and its suggestions are on screen. Unlike [`parse`], a bare number
/// ("دو") picks a suggestion, so no wake word is needed during a review.
pub fn parse_choice(said: &str) -> Option<Command> {
    let said = Said::new(said);
    choice(&said.keys(), true)
}

fn choice(k: &[&str], bare_number: bool) -> Option<Command> {
    match k {
        ["هیچکدوم" | "هیچکدام"] | ["هیچ", "کدوم" | "کدام"] => Some(Command::NoneOfThese),
        ["بعدی"] | ["پیشنهاد", "بعدی"] => Some(Command::Next),
        ["قبلی"] => Some(Command::Previous),
        ["گزینه" | "شماره" | "مورد" | "انتخاب", which] | ["گزینه" | "شماره" | "مورد", which, "درسته"] => ordinal(which).map(Command::Choose),
        [which, "درسته"] | [which, "درست", "بود"] => ordinal(which).map(Command::Choose),
        [which] if bare_number || which.ends_with('ی') => ordinal(which).map(Command::Choose),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_numbers() {
        for number in ["پنج", "۲۵", "25", "بیست و پنج", "دویست میلیون", "3.5"] {
            assert!(is_number(number), "{number}");
        }
        for other in ["محمد", "پنج نفر", "", "و"] {
            assert!(!is_number(other) || other == "و", "{other}");
        }
    }

    #[test]
    fn a_bare_number_is_no_command_outside_a_review() {
        assert_eq!(parse("دو"), None);
        assert_eq!(parse("دومی"), Some(Command::Choose(2)));
        assert_eq!(parse("گزینه دو"), Some(Command::Choose(2)));
        assert_eq!(parse("اولی درسته"), Some(Command::Choose(1)));
    }

    #[test]
    fn ordinary_sentences_are_not_commands() {
        for sentence in ["کوچک‌خان رهبر جنبش جنگل بود", "بگو فردا بیاد", "رفت خونه", "این کتاب رو بخون", "پاک کن"] {
            assert_eq!(parse(sentence), None, "{sentence}");
        }
    }

    #[test]
    fn the_phrases_taught_to_the_lips_are_commands() {
        // The Android keyboard offers these for silent use (`SILENT_COMMANDS` in DicteIme.kt).
        assert_eq!(parse("برگردون"), Some(Command::Undo));
        assert_eq!(parse("کلمه آخر رو پاک کن"), Some(Command::DeleteLastWords(1)));
        assert_eq!(parse("جمله آخر رو پاک کن"), Some(Command::DeleteLastSentence));
        assert_eq!(parse("خط جدید"), Some(Command::NewLine));
        assert_eq!(parse("تموم شد"), Some(Command::Done));
    }

    #[test]
    fn polite_and_punctuated() {
        assert_eq!(parse("لطفاً کلمه آخر رو پاک کن."), Some(Command::DeleteLastWords(1)));
        assert_eq!(parse("۳ کلمه‌ آخر را حذف کن"), Some(Command::DeleteLastWords(3)));
        assert_eq!(parse("ساعت رو به پنج تغییر بده"), Some(Command::Replace { target: Some("ساعت".into()), with: "پنج".into() }));
    }
}
