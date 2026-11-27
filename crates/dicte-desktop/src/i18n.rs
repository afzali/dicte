//! Interface translations.
//!
//! English is the source language: its strings are the lookup keys. Every other language is a
//! TOML file (see `locales/fa.toml`), either built in or found in a `locales` folder next to the
//! executable, so a translation can be added without rebuilding Dicte.

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;

#[derive(Deserialize, Default)]
#[serde(default)]
struct LocaleFile {
    name: String,
    rtl: bool,
    digits: String,
    strings: HashMap<String, String>,
}

pub struct Locale {
    pub code: String,
    pub name: String,
    pub rtl: bool,
    digits: Vec<char>,
    strings: HashMap<String, String>,
}

pub struct I18n {
    locales: Vec<Locale>,
    current: usize,
}

const BUILT_IN: &[(&str, &str)] = &[("fa", include_str!("../locales/fa.toml"))];

fn parse(code: &str, text: &str) -> Option<Locale> {
    match toml::from_str::<LocaleFile>(text) {
        Ok(f) => Some(Locale {
            code: code.to_string(),
            name: if f.name.is_empty() { code.to_string() } else { f.name },
            rtl: f.rtl,
            digits: f.digits.chars().collect(),
            strings: f.strings,
        }),
        Err(e) => {
            log::warn!("translation {code} is not valid: {e}");
            None
        }
    }
}

impl I18n {
    /// Loads the built-in languages, then any `*.toml` in `extra_dirs` (which replace built-in
    /// ones with the same code).
    pub fn load(extra_dirs: &[&Path]) -> I18n {
        let mut locales = vec![Locale {
            code: "en".into(),
            name: "English".into(),
            rtl: false,
            digits: Vec::new(),
            strings: HashMap::new(),
        }];
        let mut add = |locale: Locale| match locales.iter_mut().find(|l| l.code == locale.code) {
            Some(existing) => *existing = locale,
            None => locales.push(locale),
        };
        for (code, text) in BUILT_IN {
            if let Some(l) = parse(code, text) {
                add(l);
            }
        }
        for dir in extra_dirs {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "toml") {
                    let code = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
                    if let Some(l) = std::fs::read_to_string(&path).ok().and_then(|t| parse(&code, &t)) {
                        add(l);
                    }
                }
            }
        }
        I18n { locales, current: 0 }
    }

    pub fn locales(&self) -> &[Locale] {
        &self.locales
    }

    pub fn current_index(&self) -> usize {
        self.current
    }

    pub fn rtl(&self) -> bool {
        self.locales[self.current].rtl
    }

    /// Switches language; an unknown code selects English.
    pub fn select(&mut self, code: &str) {
        self.current = self.locales.iter().position(|l| l.code == code).unwrap_or(0);
    }

    /// The translation of `key`, or `key` itself when there is none.
    pub fn t(&self, key: &str) -> String {
        self.locales[self.current].strings.get(key).cloned().unwrap_or_else(|| key.to_string())
    }

    /// Replaces ASCII digits with the language's own (e.g. Persian ۰-۹).
    pub fn digits(&self, text: &str) -> String {
        let digits = &self.locales[self.current].digits;
        if digits.len() != 10 {
            return text.to_string();
        }
        text.chars().map(|c| c.to_digit(10).map_or(c, |d| digits[d as usize])).collect()
    }
}

/// Whether text should be laid out right to left: decided by its first letter.
pub fn is_rtl_text(text: &str) -> bool {
    for c in text.chars() {
        if matches!(c, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}') {
            return true;
        }
        if c.is_alphabetic() {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persian_is_built_in_and_falls_back_to_english() {
        let mut i = I18n::load(&[]);
        assert_eq!(i.t("History"), "History");
        i.select("fa");
        assert!(i.rtl());
        assert_eq!(i.t("History"), "تاریخچه");
        assert_eq!(i.t("A string nobody translated"), "A string nobody translated");
        assert_eq!(i.digits("12:05"), "۱۲:۰۵");
        i.select("xx");
        assert_eq!(i.t("History"), "History");
    }

    #[test]
    fn every_interface_string_has_a_persian_translation() {
        let mut i = I18n::load(&[]);
        i.select("fa");
        let ui = [include_str!("../ui/app.slint"), include_str!("../ui/bar.slint")].join("\n");
        let mut missing = Vec::new();
        for part in ui.split("Tr.t(\"").skip(1) {
            let key = part.split("\")").next().unwrap();
            if i.t(key) == key {
                missing.push(key.to_string());
            }
        }
        assert!(missing.is_empty(), "untranslated: {missing:#?}");
    }

    #[test]
    fn detects_text_direction() {
        assert!(is_rtl_text("سلام world"));
        assert!(!is_rtl_text("hello سلام"));
        assert!(is_rtl_text("123 سلام"));
        assert!(!is_rtl_text(""));
    }
}
