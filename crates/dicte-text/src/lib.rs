//! Persian text normalisation for dictated text.
//!
//! Every step is a pure function on a sentence, safe to run twice (the output of a step is a
//! fixed point of it), and errs on the side of leaving text alone: a missing half-space is
//! cosmetic, a broken word changes the meaning. The rules come from nepi, where they have been
//! in daily use.
//!
//! The Persian-specific steps run only on sentences written mostly in Persian script.

mod lexicon;
mod tables;
mod verbs;

pub use lexicon::{fold_word, words, Lexicon};

pub use verbs::is_verb_form;

pub const ZWNJ: char = '\u{200C}';

/// Which steps run. Character clean-up and spacing always run.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// «می رود»، «میرود» → «می‌رود» (verbs only, decided by stem).
    pub verb_zwnj: bool,
    /// «کتاب ها» → «کتاب‌ها», «بزرگ ترین» → «بزرگ‌ترین», «رفته ام» → «رفته‌ام».
    pub suffix_zwnj: bool,
    /// `,` `?` `;` → `،` `؟` `؛` in Persian sentences.
    pub persian_punctuation: bool,
    /// Digits as ۰-۹ in Persian sentences. Off: digits are written 0-9.
    pub persian_digits: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { verb_zwnj: true, suffix_zwnj: true, persian_punctuation: true, persian_digits: false }
    }
}

/// Normalises one sentence (or any short text).
pub fn normalize(text: &str, options: &Options) -> String {
    let mut text = clean(text);
    if is_persian_text(&text) {
        if options.verb_zwnj {
            text = verb_zwnj(&text);
        }
        if options.suffix_zwnj {
            text = suffix_zwnj(&text);
        }
        if options.persian_punctuation {
            text = persian_punctuation(&text);
        }
        text = digits(&text, options.persian_digits);
    }
    spacing(&text)
}

// ------------------------------------------------------------------ character classes

/// A letter of the Persian/Arabic alphabet (not digits, punctuation or marks).
pub fn is_persian_letter(c: char) -> bool {
    matches!(c,
        '\u{0621}'..='\u{063A}' | '\u{0641}'..='\u{064A}' | '\u{066E}'..='\u{066F}' | '\u{0671}'..='\u{06D3}'
        | '\u{06D5}' | '\u{06EE}'..='\u{06EF}' | '\u{06FA}'..='\u{06FC}' | '\u{06FF}')
}

fn is_latin_letter(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '\u{00C0}'..='\u{024F}')
}

/// Whether text is written mostly in Persian script (more Persian letters than Latin ones).
pub fn is_persian_text(text: &str) -> bool {
    let (mut persian, mut latin) = (0usize, 0usize);
    for c in text.chars() {
        if is_persian_letter(c) {
            persian += 1;
        } else if is_latin_letter(c) {
            latin += 1;
        }
    }
    persian > 0 && persian >= latin
}

// ------------------------------------------------------------------ clean-up

fn map_letter(c: char) -> char {
    match tables::ARABIC_TO_PERSIAN.binary_search_by_key(&c, |&(from, _)| from) {
        Ok(i) => tables::ARABIC_TO_PERSIAN[i].1,
        Err(_) => c,
    }
}

/// Invisible characters, Arabic letter forms and stray half-spaces.
fn clean(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        match c {
            // A direction mark between two Persian letters was meant as a half-space (common in
            // text from Word and the web); elsewhere it is removed.
            '\u{200E}' | '\u{200F}' => {
                let before = i > 0 && is_persian_letter(chars[i - 1]);
                let after = chars.get(i + 1).is_some_and(|&n| is_persian_letter(n));
                if before && after {
                    out.push(ZWNJ);
                }
            }
            '\u{200B}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{0640}' => {}
            '\u{202F}' => out.push(' '),
            _ => out.push(map_letter(c)),
        }
    }

    // A half-space belongs only between two letters, and once.
    let mut cleaned: Vec<char> = Vec::with_capacity(out.len());
    for (i, &c) in out.iter().enumerate() {
        if c == ZWNJ {
            let prev_letter = cleaned.last().is_some_and(|&p| is_persian_letter(p));
            let next_letter = out[i + 1..].iter().find(|&&n| n != ZWNJ).is_some_and(|&n| is_persian_letter(n));
            if !prev_letter || !next_letter || cleaned.last() == Some(&ZWNJ) {
                continue;
            }
        }
        cleaned.push(c);
    }

    // The same Persian letter three or more times in a row: twice.
    let mut result = String::with_capacity(text.len());
    let mut run = 0usize;
    let mut last = '\0';
    for c in cleaned {
        run = if c == last { run + 1 } else { 1 };
        last = c;
        if run > 2 && is_persian_letter(c) && c != 'ء' {
            continue;
        }
        result.push(c);
    }
    result
}

// ------------------------------------------------------------------ words

/// Text cut into runs of Persian letters (`true`) and everything else (`false`).
fn split_words(text: &str) -> Vec<(bool, String)> {
    let mut parts: Vec<(bool, String)> = Vec::new();
    for c in text.chars() {
        let letter = is_persian_letter(c);
        match parts.last_mut() {
            Some((is_word, s)) if *is_word == letter => s.push(c),
            _ => parts.push((letter, c.to_string())),
        }
    }
    parts
}

/// «می»/«نمی» joined to a verb («میرود») or written apart («می رود») → with a half-space.
fn verb_zwnj(text: &str) -> String {
    let mut parts = split_words(text);

    // Joined: only when the rest of the word is a verb form, and the word is not the second half
    // of something already joined with a half-space.
    for i in 0..parts.len() {
        let (is_word, word) = &parts[i];
        if !*is_word {
            continue;
        }
        let after_zwnj = i > 0 && parts[i - 1].1.ends_with(ZWNJ);
        if after_zwnj {
            continue;
        }
        for prefix in ["نمی", "می"] {
            if let Some(rest) = word.strip_prefix(prefix) {
                if !rest.is_empty() && is_verb_form(rest) {
                    parts[i].1 = format!("{prefix}{ZWNJ}{rest}");
                    break;
                }
            }
        }
    }

    // Apart: «می» standing alone before a Persian word is, in dictated prose, the verb prefix.
    // Exceptions: «ماه می» (the month May) and the poetic «می» (wine) after «جام»/«ساغر».
    for i in 0..parts.len() {
        if !(parts[i].0 && (parts[i].1 == "می" || parts[i].1 == "نمی")) {
            continue;
        }
        let standalone = i == 0 || !parts[i - 1].1.ends_with(ZWNJ);
        let gap_is_space = parts.get(i + 1).is_some_and(|(w, s)| !*w && s == " ");
        let next_is_word = parts.get(i + 2).is_some_and(|(w, s)| *w && s.chars().count() >= 2);
        let previous_word = if i >= 2 && parts[i - 1].1 == " " { parts[i - 2].1.as_str() } else { "" };
        let exception = matches!(previous_word, "ماه" | "جام" | "ساغر" | "پیمانه");
        if standalone && gap_is_space && next_is_word && !exception {
            parts[i + 1].1 = ZWNJ.to_string();
        }
    }
    parts.into_iter().map(|(_, s)| s).collect()
}

/// Suffixes written apart from their word.
fn suffix_zwnj(text: &str) -> String {
    // Safe after any word.
    const ALWAYS: &[&str] = &["هایی", "های", "ها", "ترین", "تر"];
    // Only after a word ending in a silent «ه» («رفته ام»، «خانه ای»): elsewhere «ام»، «ای»،
    // «اش» can be words of their own. «است» is never joined.
    const AFTER_HEH: &[&str] = &["ایم", "اید", "اند", "ام", "ای", "اش", "مان", "تان", "شان"];

    let mut parts = split_words(text);
    for i in 2..parts.len() {
        let (is_word, suffix) = (&parts[i].0, parts[i].1.as_str());
        if !*is_word || parts[i - 1].1 != " " || !parts[i - 2].0 {
            continue;
        }
        let word = parts[i - 2].1.as_str();
        if word.chars().count() < 2 {
            continue;
        }
        let join = ALWAYS.contains(&suffix) || (AFTER_HEH.contains(&suffix) && word.ends_with('ه'));
        if join {
            parts[i - 1].1 = ZWNJ.to_string();
        }
    }
    parts.into_iter().map(|(_, s)| s).collect()
}

// ------------------------------------------------------------------ punctuation, digits, spacing

/// `,` `?` `;` → `،` `؟` `؛`, except a comma between digits (1,000).
fn persian_punctuation(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars
        .iter()
        .enumerate()
        .map(|(i, &c)| match c {
            ',' => {
                let digit_before = i > 0 && chars[i - 1].is_ascii_digit();
                let digit_after = chars.get(i + 1).is_some_and(|n| n.is_ascii_digit());
                if digit_before && digit_after {
                    ','
                } else {
                    '،'
                }
            }
            '?' => '؟',
            ';' => '؛',
            _ => c,
        })
        .collect()
}

/// Digits as ۰-۹ (`persian`) or 0-9. Digits attached to Latin letters (mp3, B2) stay Latin.
fn digits(text: &str, persian: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (i, &c) in chars.iter().enumerate() {
        let value = match c {
            '0'..='9' => Some(c as u32 - '0' as u32),
            '۰'..='۹' => Some(c as u32 - '۰' as u32),
            '٠'..='٩' => Some(c as u32 - '٠' as u32),
            _ => None,
        };
        let Some(v) = value else {
            out.push(c);
            continue;
        };
        // The whole run of digits around this one, and what touches it.
        let is_digit = |x: char| x.is_ascii_digit() || ('۰'..='۹').contains(&x) || ('٠'..='٩').contains(&x);
        let mut a = i;
        while a > 0 && is_digit(chars[a - 1]) {
            a -= 1;
        }
        let mut b = i;
        while b + 1 < chars.len() && is_digit(chars[b + 1]) {
            b += 1;
        }
        let latin_neighbour = (a > 0 && is_latin_letter(chars[a - 1])) || chars.get(b + 1).is_some_and(|&n| is_latin_letter(n));
        let target = if persian && !latin_neighbour { '۰' } else { '0' };
        out.push(char::from_u32(target as u32 + v).unwrap_or(c));
    }
    out
}

/// One space between words, none before a punctuation mark, one after a run of marks when a
/// Persian word follows. Decimal numbers and times («۳.۱۴»، «12:30») are left alone.
fn spacing(text: &str) -> String {
    const MARKS: &[char] = &['.', ',', '،', ':', ';', '؛', '!', '؟', '?'];
    let collapsed: String = text.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if c == ' ' && chars.get(i + 1).is_some_and(|n| MARKS.contains(n)) {
            continue;
        }
        out.push(c);
        let ends_run = MARKS.contains(&c) && !chars.get(i + 1).is_some_and(|n| MARKS.contains(n));
        if ends_run {
            if let Some(&next) = chars.get(i + 1) {
                if is_persian_letter(next) || next == '«' || next == '(' {
                    out.push(' ');
                }
            }
        }
    }
    out.into_iter().collect::<String>().trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const Z: char = ZWNJ;

    fn n(text: &str) -> String {
        normalize(text, &Options::default())
    }

    // ---- «می» joined (from nepi's persian-mi-prefix tests)

    #[test]
    fn joined_verbs_get_a_half_space() {
        for (input, expected) in [
            ("میرود", format!("می{Z}رود")),
            ("میکنیم", format!("می{Z}کنیم")),
            ("میخواهد", format!("می{Z}خواهد")),
            ("نمیشود", format!("نمی{Z}شود")),
            ("نمیدانم", format!("نمی{Z}دانم")),
            ("میرفت", format!("می{Z}رفت")),
            ("میآمد", format!("می{Z}آمد")),
            ("نمیدانست", format!("نمی{Z}دانست")),
        ] {
            assert_eq!(n(input), expected, "{input}");
        }
    }

    #[test]
    fn ordinary_words_starting_with_mi_are_untouched() {
        for word in [
            "میسر", "میان", "میانه", "میدان", "میزان", "میهن", "میوه", "میراث", "میلاد", "میمون", "میگو", "میکده",
            "میهمان", "میثاق", "میعاد", "میخانه", "میلیون", "میترا", "میکروب", "میخک", "مینا", "میرزا", "میناکاری",
            "میعادگاه", "میگون",
        ] {
            assert_eq!(n(word), word, "{word}");
        }
    }

    #[test]
    fn only_verbs_in_a_sentence() {
        assert_eq!(
            n("او در میدان میدود و میگوید که این میسر نیست"),
            format!("او در میدان می{Z}دود و می{Z}گوید که این میسر نیست")
        );
        assert_eq!(n("گرمی و قدیمی"), "گرمی و قدیمی");
    }

    // ---- «می» apart

    #[test]
    fn verb_prefix_written_apart_is_joined() {
        assert_eq!(n("من می روم"), format!("من می{Z}روم"));
        assert_eq!(n("او نمی خواهد"), format!("او نمی{Z}خواهد"));
        assert_eq!(n("گفت، می آیم"), format!("گفت، می{Z}آیم"));
    }

    #[test]
    fn may_and_wine_are_left_apart() {
        assert_eq!(n("ماه می گذشت"), "ماه می گذشت");
        assert_eq!(n("جام می بیاور"), "جام می بیاور");
    }

    // ---- suffixes (from nepi's persian-zwnj tests)

    #[test]
    fn suffixes_written_apart_are_joined() {
        assert_eq!(n("کتاب ها"), format!("کتاب{Z}ها"));
        assert_eq!(n("کتاب هایی"), format!("کتاب{Z}هایی"));
        assert_eq!(n("کتاب های خوب"), format!("کتاب{Z}های خوب"));
        assert_eq!(n("بزرگ ترین"), format!("بزرگ{Z}ترین"));
        assert_eq!(n("رفته ام"), format!("رفته{Z}ام"));
        assert_eq!(n("خانه ای"), format!("خانه{Z}ای"));
    }

    #[test]
    fn risky_suffixes_and_ast_are_left_apart() {
        assert_eq!(n("کتاب است"), "کتاب است");
        assert_eq!(n("کتابها"), "کتابها");
        assert_eq!(n("کتاب خوب"), "کتاب خوب");
        // «ام» after a word that does not end in a silent «ه» is not joined.
        assert_eq!(n("نام ام"), "نام ام");
    }

    // ---- characters, punctuation, digits, spacing

    #[test]
    fn arabic_letters_become_persian() {
        assert_eq!(n("كتاب علي"), "کتاب علی");
    }

    #[test]
    fn invisible_characters_are_cleaned() {
        assert_eq!(n("سلام\u{200B}دنیا"), "سلامدنیا");
        assert_eq!(n("می\u{200F}رود"), format!("می{Z}رود"));
        assert_eq!(n(&format!("کتاب {Z}ها")), format!("کتاب{Z}ها"));
        assert_eq!(n(&format!("سلام{Z}{Z}دنیا")), format!("سلام{Z}دنیا"));
    }

    #[test]
    fn persian_punctuation_and_spacing() {
        assert_eq!(n("سلام , خوبی ?"), "سلام، خوبی؟");
        assert_eq!(n("قیمت 1,000 تومان است."), "قیمت 1,000 تومان است.");
        assert_eq!(n("چرا؟!"), "چرا؟!");
        assert_eq!(n("سلام.خوبی"), "سلام. خوبی");
    }

    #[test]
    fn digits_are_latin_by_default_and_persian_on_request() {
        assert_eq!(n("ساعت ۱۲:۳۰ است"), "ساعت 12:30 است");
        let persian = Options { persian_digits: true, ..Options::default() };
        assert_eq!(normalize("ساعت 12:30 است", &persian), "ساعت ۱۲:۳۰ است");
        assert_eq!(normalize("فایل mp3 را بفرست", &persian), "فایل mp3 را بفرست");
    }

    #[test]
    fn english_text_is_left_alone() {
        assert_eq!(n("Hello, how are you? 12 items."), "Hello, how are you? 12 items.");
    }

    #[test]
    fn every_step_is_idempotent() {
        for text in [
            "من می روم و کتاب ها را میخوانم , چرا ?",
            "او در میدان میدود و میگوید که این میسر نیست",
            "رفته ام خانه ای بزرگ ترین ۱۲:۳۰",
            "Hello, world 3.14",
        ] {
            for options in [Options::default(), Options { persian_digits: true, ..Options::default() }] {
                let once = normalize(text, &options);
                assert_eq!(normalize(&once, &options), once, "{text}");
            }
        }
    }

    #[test]
    fn letter_table_is_sorted_and_without_duplicates() {
        assert!(tables::ARABIC_TO_PERSIAN.windows(2).all(|w| w[0].0 < w[1].0));
    }
}
