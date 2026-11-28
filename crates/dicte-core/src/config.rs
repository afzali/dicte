//! User settings, stored as a readable TOML file.

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub ui: UiConfig,
    pub hotkey: HotkeyConfig,
    pub recognition: RecognitionConfig,
    pub output: OutputConfig,
    pub audio: AudioConfig,
    pub history: HistoryConfig,
    pub writing: WritingConfig,
    pub learning: LearningConfig,
    pub files: FilesConfig,
    pub voice: VoiceConfig,
    /// Personal dictionary: spoken form -> written form.
    pub replacements: Vec<Replacement>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// Interface language code (`en`, `fa`, ...).
    pub language: String,
    /// `system`, `dark` or `light`.
    pub theme: String,
    /// Keep the floating bar on screen while idle.
    pub show_bar: bool,
    /// Where the floating bar sits: `bottom`, `top`, `bottom-left`, `bottom-right`, `top-left`
    /// or `top-right`.
    pub bar_position: String,
    /// Start Dicte (hidden) when the user signs in.
    pub start_with_system: bool,
}

/// The places the floating bar can sit, in the order the settings list shows them.
pub const BAR_POSITIONS: &[&str] = &["bottom", "top", "bottom-left", "bottom-right", "top-left", "top-right"];

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            language: "en".into(),
            theme: "system".into(),
            show_bar: true,
            bar_position: "bottom".into(),
            start_with_system: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HotkeyMode {
    /// Dictate while the keys are held down.
    Hold,
    /// Press once to start, again to stop.
    Toggle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    /// Key names that must all be down, e.g. `["Ctrl", "Win"]`.
    pub keys: Vec<String>,
    pub mode: HotkeyMode,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self { keys: vec!["Ctrl".into(), "Win".into()], mode: HotkeyMode::Hold }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecognitionConfig {
    /// Model id (file name without extension). Empty: the first model found.
    pub model: String,
    /// Language codes to recognise in. Empty: the model picks among all it knows.
    pub languages: Vec<String>,
    /// Worker threads. 0: decide automatically.
    pub threads: usize,
    /// Words and names the recogniser should favour (both sides of every dictionary rule are
    /// favoured too).
    pub keywords: Vec<String>,
    /// 0 off, 1 gentle, 2 normal, 3 strong.
    pub keyword_strength: u8,
}

impl Default for RecognitionConfig {
    fn default() -> Self {
        Self { model: String::new(), languages: Vec::new(), threads: 0, keywords: Vec::new(), keyword_strength: 2 }
    }
}

impl Config {
    /// Everything the recogniser should favour: the keyword list and both sides of every
    /// dictionary rule, without repeats.
    pub fn all_keywords(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let sources = self.recognition.keywords.iter().chain(self.replacements.iter().flat_map(|r| [&r.from, &r.to]));
        for k in sources {
            let k = k.trim();
            if !k.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(k)) {
                out.push(k.to_string());
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InsertMethod {
    /// Simulate typing, character by character. Leaves the clipboard alone but is slow: an
    /// application that cannot keep up with injected keys garbles them.
    Type,
    /// Put the text on the clipboard, press Ctrl+V, then put the previous text back. Instant and
    /// reliable everywhere; the default.
    Paste,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputConfig {
    pub method: InsertMethod,
    /// Add a space after each inserted piece so the next dictation continues naturally.
    pub trailing_space: bool,
    /// Insert each sentence as soon as it is final instead of waiting for the end.
    pub live: bool,
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self { method: InsertMethod::Paste, trailing_space: true, live: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    /// Microphone name. Empty: the system default.
    pub input_device: String,
}

/// Transcribing audio files.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilesConfig {
    /// Threads working on one file at once. 0: decide automatically.
    pub workers: usize,
    /// Each paragraph starts with its time.
    pub timestamps: bool,
    /// Point out words the recogniser was unsure of (with a suggestion where there is one).
    pub mark_uncertain: bool,
    /// Tell the speakers apart: "Speaker 1", "Speaker 2"... (and the user, by their voice).
    pub speakers: bool,
}

impl Default for FilesConfig {
    fn default() -> Self {
        Self { workers: 0, timestamps: true, mark_uncertain: false, speakers: true }
    }
}

/// The user's voice: telling it from other people's.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    /// While dictating, keep only the words spoken in the user's voice: 0 off, 1 normal,
    /// 2 strict. Needs a voice recording.
    pub only_mine: u8,
    /// The user's name in transcripts. Empty: "Me".
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryConfig {
    pub enabled: bool,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// What Dicte should not suggest again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LearningConfig {
    /// Corrections the user said "never" to: not offered as dictionary rules again.
    pub rejected_rules: Vec<Replacement>,
    /// Words the user dismissed as keyword suggestions.
    pub dismissed_keywords: Vec<String>,
}

/// Persian writing rules applied to every dictated sentence (see the `dicte-text` crate).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WritingConfig {
    /// «میرود»، «می رود» → «می‌رود».
    pub verb_zwnj: bool,
    /// «کتاب ها» → «کتاب‌ها».
    pub suffix_zwnj: bool,
    /// `,` `?` `;` → `،` `؟` `؛` in Persian sentences.
    pub persian_punctuation: bool,
    /// ۰-۹ instead of 0-9 in Persian sentences.
    pub persian_digits: bool,
    /// Suggest a likely word, from the user's own vocabulary, for each word the recogniser was
    /// unsure of. Shown only; nothing is changed automatically.
    pub suggestions: bool,
}

impl Default for WritingConfig {
    fn default() -> Self {
        let o = dicte_text::Options::default();
        Self {
            verb_zwnj: o.verb_zwnj,
            suffix_zwnj: o.suffix_zwnj,
            persian_punctuation: o.persian_punctuation,
            persian_digits: o.persian_digits,
            suggestions: true,
        }
    }
}

impl WritingConfig {
    pub fn options(&self) -> dicte_text::Options {
        dicte_text::Options {
            verb_zwnj: self.verb_zwnj,
            suffix_zwnj: self.suffix_zwnj,
            persian_punctuation: self.persian_punctuation,
            persian_digits: self.persian_digits,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Replacement {
    pub from: String,
    pub to: String,
}

impl Config {
    /// The settings as TOML text, as exported to a backup file.
    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Reads settings from TOML text; anything missing gets its default.
    pub fn from_toml(text: &str) -> Result<Config> {
        Ok(toml::from_str(text)?)
    }

    /// Reads the settings file; a missing file gives the defaults.
    pub fn load(path: &Path) -> Result<Config> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("invalid settings file {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    /// Writes the settings file, replacing it in one step so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let text = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("cannot replace {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_toml() {
        let mut c = Config::default();
        c.replacements.push(Replacement { from: "dicte".into(), to: "Dicte".into() });
        c.recognition.languages = vec!["fa".into()];
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
    }

    #[test]
    fn partial_file_falls_back_to_defaults() {
        let c: Config = toml::from_str("[ui]\nlanguage = \"fa\"\n").unwrap();
        assert_eq!(c.ui.language, "fa");
        assert_eq!(c.hotkey, HotkeyConfig::default());
    }
}
