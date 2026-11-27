//! Text rules applied to recognised speech before it is typed: the personal dictionary.

use crate::config::Replacement;

/// Folds a character for comparison: lower case, and the Arabic forms of Yeh and Kaf onto the
/// Persian ones, so a rule typed on either keyboard layout matches what the model writes.
fn fold(c: char) -> char {
    match c {
        'ي' | 'ى' => 'ی',
        'ك' => 'ک',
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
    fn tidies_whitespace() {
        assert_eq!(tidy("  a   b \n c "), "a b c");
    }
}
