//! Text rules applied to recognised speech before it is typed: Persian writing rules and the
//! personal dictionary.

use crate::config::{Replacement, WritingConfig};

/// Everything a dictated sentence goes through before it is inserted: whitespace, the Persian
/// writing rules, then the personal dictionary (last, so what the user wrote there is kept as is).
pub fn process(sentence: &str, writing: &WritingConfig, rules: &[Replacement]) -> String {
    let normalized = dicte_text::normalize(&tidy(sentence), &writing.options());
    apply_replacements(&normalized, rules)
}

/// Writes keywords the way the user typed them ("kubernetes" -> "Kubernetes"): the recogniser
/// matches them in lower case.
pub fn keyword_casing(text: &str, keywords: &[String]) -> String {
    let rules: Vec<Replacement> = keywords.iter().map(|k| Replacement { from: k.clone(), to: k.clone() }).collect();
    apply_replacements(text, &rules)
}

/// Folds a character for comparison: lower case, the Arabic forms of Yeh and Kaf onto the
/// Persian ones, and a half-space onto a space, so a rule typed either way matches.
fn fold(c: char) -> char {
    match c {
        'ي' | 'ى' => 'ی',
        'ك' => 'ک',
        '\u{200c}' => ' ',
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

fn is_word_char(c: char) -> bool {
    // U+200C (zero-width non-joiner) sits inside Persian words.
    c.is_alphanumeric() || c == '\u{200c}' || c == '_'
}

/// Replaces every whole-word occurrence of each rule's `from` with its `to`, ignoring case.
/// Rules are applied in order; empty rules are skipped.
pub fn apply_replacements(text: &str, rules: &[Replacement]) -> String {
    let mut current: Vec<char> = text.chars().collect();
    for rule in rules {
        let needle: Vec<char> = rule.from.trim().chars().map(fold).collect();
        if needle.is_empty() {
            continue;
        }
        let folded: Vec<char> = current.iter().copied().map(fold).collect();
        let mut out: Vec<char> = Vec::with_capacity(current.len());
        let mut i = 0;
        while i < current.len() {
            let end = i + needle.len();
            let hit = end <= current.len()
                && folded[i..end] == needle[..]
                && (i == 0 || !is_word_char(current[i - 1]))
                && (end == current.len() || !is_word_char(current[end]));
            if hit {
                out.extend(rule.to.chars());
                i = end;
            } else {
                out.push(current[i]);
                i += 1;
            }
        }
        current = out;
    }
    current.into_iter().collect()
}

/// Punctuation that does not count when comparing words.
const EDGE_MARKS: &[char] = &['.', ',', '،', '?', '؟', '!', ':', ';', '؛', '"', '«', '»', '(', ')'];

fn bare(word: &str) -> String {
    word.trim_matches(EDGE_MARKS).chars().map(fold).collect()
}

/// What the user changed when correcting `before` into `after`, as (old words, new words) pairs
/// worth turning into dictionary rules: a word-level diff, where each run of changed words is one
/// pair. Pure punctuation or case changes, and long rewrites (more than 3 words on a side), are
/// left out.
pub fn corrections(before: &str, after: &str) -> Vec<(String, String)> {
    let a: Vec<&str> = before.split_whitespace().collect();
    let b: Vec<&str> = after.split_whitespace().collect();
    let (ka, kb): (Vec<String>, Vec<String>) = (a.iter().map(|w| bare(w)).collect(), b.iter().map(|w| bare(w)).collect());
    // longest common subsequence of the bare words
    let mut lcs = vec![vec![0usize; kb.len() + 1]; ka.len() + 1];
    for i in (0..ka.len()).rev() {
        for j in (0..kb.len()).rev() {
            lcs[i][j] = if ka[i] == kb[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    let (mut old, mut new): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
    let mut flush = |old: &mut Vec<&str>, new: &mut Vec<&str>| {
        let strip = |ws: &[&str]| ws.join(" ").trim_matches(EDGE_MARKS).to_string();
        let (o, n) = (strip(old), strip(new));
        if !o.is_empty() && !n.is_empty() && old.len() <= 3 && new.len() <= 3 && bare(&o) != bare(&n) {
            out.push((o, n));
        }
        old.clear();
        new.clear();
    };
    while i < ka.len() || j < kb.len() {
        if i < ka.len() && j < kb.len() && ka[i] == kb[j] {
            flush(&mut old, &mut new);
            i += 1;
            j += 1;
        } else if j < kb.len() && (i == ka.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
            new.push(b[j]);
            j += 1;
        } else {
            old.push(a[i]);
            i += 1;
        }
    }
    flush(&mut old, &mut new);
    out
}

/// Collapses runs of whitespace and trims the ends.
pub fn tidy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(from: &str, to: &str) -> Replacement {
        Replacement { from: from.into(), to: to.into() }
    }

    #[test]
    fn replaces_whole_words_ignoring_case() {
        let rules = [rule("github", "GitHub")];
        assert_eq!(apply_replacements("Push it to Github, then githubs.", &rules), "Push it to GitHub, then githubs.");
    }

    #[test]
    fn expands_a_phrase() {
        let rules = [rule("my email", "someone@example.com")];
        assert_eq!(apply_replacements("Send it to my email.", &rules), "Send it to someone@example.com.");
    }

    #[test]
    fn matches_persian_across_keyboard_layouts() {
        // The rule is typed with Arabic Yeh/Kaf, the model writes the Persian letters.
        let rules = [rule("كتابي", "کتاب من")];
        assert_eq!(apply_replacements("این کتابی است", &rules), "این کتاب من است");
    }

    #[test]
    fn does_not_match_inside_a_persian_word() {
        let rules = [rule("کار", "شغل")];
        assert_eq!(apply_replacements("کارخانه و کار", &rules), "کارخانه و شغل");
    }

    #[test]
    fn matches_across_half_spaces() {
        // The rule was typed with a space; the normaliser writes a half-space.
        let rules = [rule("می رود", "می‌رود (verb)")];
        assert_eq!(apply_replacements("او می\u{200c}رود", &rules), "او می‌رود (verb)");
    }

    #[test]
    fn process_normalises_then_applies_the_dictionary() {
        let rules = [rule("کتاب‌ها", "کتب")];
        assert_eq!(process("  این کتاب ها را میخوانم  ", &WritingConfig::default(), &rules), "این کتب را می\u{200c}خوانم");
    }

    #[test]
    fn restores_keyword_casing() {
        let keywords = vec!["Kubernetes".to_string(), "Dicte".to_string()];
        assert_eq!(keyword_casing("deploy dicte on kubernetes.", &keywords), "deploy Dicte on Kubernetes.");
    }

    #[test]
    fn collects_keywords_from_the_list_and_the_dictionary() {
        let mut c = crate::config::Config::default();
        c.recognition.keywords = vec!["Slint".into(), "dicte".into()];
        c.replacements.push(rule("dick tea", "Dicte"));
        assert_eq!(c.all_keywords(), vec!["Slint", "dicte", "dick tea"]);
    }

    #[test]
    fn finds_the_words_the_user_corrected() {
        assert_eq!(corrections("send it to Nicamura today.", "send it to Nakamura today."), vec![("Nicamura".to_string(), "Nakamura".to_string())]);
        assert_eq!(
            corrections("من در مورد فشار خوم با دکتر حرف زدم", "من در مورد فشار خون با پزشک حرف زدم"),
            vec![("خوم".to_string(), "خون".to_string()), ("دکتر".to_string(), "پزشک".to_string())]
        );
        // two words become one
        assert_eq!(corrections("deploy dick tea now", "deploy Dicte now"), vec![("dick tea".to_string(), "Dicte".to_string())]);
    }

    #[test]
    fn ignores_punctuation_case_and_rewrites() {
        assert!(corrections("hello world", "Hello, world!").is_empty());
        assert!(corrections("a b", "a b c").is_empty()); // only an addition
        assert!(corrections("one two three four five", "six seven eight nine ten").is_empty());
    }

    #[test]
    fn tidies_whitespace() {
        assert_eq!(tidy("  a   b \n c "), "a b c");
    }
}
