//! The interface every speech-recognition backend implements.
//!
//! Dicte ships with one backend (TinyASR) but the rest of the application only ever talks to
//! these traits, so another local model can be added as a new crate without touching the UI.

use std::path::PathBuf;

/// A model file found on disk that some engine can load.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelFile {
    /// Stable identifier shown in settings and stored in the config (e.g. `en-fa`).
    pub id: String,
    /// Name of the engine that can load it (e.g. `tinyasr`).
    pub engine: String,
    pub path: PathBuf,
    pub size_bytes: u64,
}

/// Below this confidence (0..1) a recognised word counts as uncertain and is marked for review.
/// Misrecognised names scored 0.2-0.45 in tests, while correct words mostly stay above 0.4;
/// the two overlap, so this is a compromise that keeps false alarms rare.
pub const UNCERTAIN_BELOW: f32 = 0.4;

/// A recognised word and how sure the model is of it.
#[derive(Clone, Debug, PartialEq)]
pub struct RecognizedWord {
    pub text: String,
    /// 0..1: the probability the model gave its least certain piece.
    pub confidence: f32,
    /// Seconds from the start of the audio.
    pub start: f32,
    pub end: f32,
}

impl RecognizedWord {
    pub fn is_uncertain(&self) -> bool {
        self.confidence < UNCERTAIN_BELOW
    }
}

/// What a session reports while audio is being pushed into it.
#[derive(Clone, Debug, PartialEq)]
pub enum EngineEvent {
    /// Final text, never changes again. Emitted sentence by sentence.
    Commit { text: String, words: Vec<RecognizedWord> },
    /// Text that is still being refined; replaces the previous `Partial`.
    Partial(String),
    /// The recogniser switched to this language code.
    Language(String),
}

#[derive(Clone, Debug)]
pub struct SessionOptions {
    /// Language codes to recognise in. Empty means "let the model pick among all it knows".
    pub languages: Vec<String>,
    /// Words and phrases to favour (names, terms, the user's dictionary).
    pub keywords: Vec<String>,
    /// How strongly to favour them; see [`keyword_weight`].
    pub keyword_weight: f32,
}

/// Bias per keyword token for a strength setting (0 off, 1 gentle, 2 normal, 3 strong). Measured
/// with the en-fa model: 4.5 recognised a set of unusual names without disturbing other text;
/// around 6 keywords start to replace words that merely sound alike, so "strong" stays below.
pub fn keyword_weight(strength: u8) -> f32 {
    match strength {
        0 => 0.0,
        1 => 3.5,
        3 => 5.0,
        _ => 4.5,
    }
}

impl Default for SessionOptions {
    fn default() -> Self {
        SessionOptions { languages: Vec::new(), keywords: Vec::new(), keyword_weight: keyword_weight(2) }
    }
}

/// A sentence of a transcribed recording.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    /// Seconds from the start of the recording.
    pub start: f32,
    pub end: f32,
    pub text: String,
    pub words: Vec<RecognizedWord>,
}

/// A loaded model. Read-only, so it can serve one session after another.
pub trait Engine: Send + Sync {
    /// Engine name, e.g. `tinyasr`.
    fn name(&self) -> &str;
    /// Language codes the loaded model understands.
    fn languages(&self) -> Vec<String>;
    /// Begin recognising a new stretch of live audio.
    fn start<'a>(&'a self, options: &SessionOptions) -> Box<dyn EngineSession + 'a>;
    /// Recognise a whole recording (16 kHz mono), sentence by sentence, as fast as possible.
    fn transcribe<'a>(&'a self, pcm: &[f32], options: &SessionOptions) -> Box<dyn Iterator<Item = Segment> + 'a>;
}

/// One stretch of live audio, from pressing the hotkey to releasing it.
pub trait EngineSession {
    /// Feed 16 kHz mono audio of any length.
    fn push(&mut self, pcm: &[f32]) -> Vec<EngineEvent>;
    /// No more audio: everything still open becomes final.
    fn finish(&mut self) -> Vec<EngineEvent>;
}
