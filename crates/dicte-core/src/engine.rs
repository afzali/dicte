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

/// What a session reports while audio is being pushed into it.
#[derive(Clone, Debug, PartialEq)]
pub enum EngineEvent {
    /// Final text, never changes again. Emitted sentence by sentence.
    Commit(String),
    /// Text that is still being refined; replaces the previous `Partial`.
    Partial(String),
    /// The recogniser switched to this language code.
    Language(String),
}

#[derive(Clone, Debug, Default)]
pub struct SessionOptions {
    /// Language codes to recognise in. Empty means "let the model pick among all it knows".
    pub languages: Vec<String>,
}

/// A loaded model. Read-only, so it can serve one session after another.
pub trait Engine: Send {
    /// Engine name, e.g. `tinyasr`.
    fn name(&self) -> &str;
    /// Language codes the loaded model understands.
    fn languages(&self) -> Vec<String>;
    /// Begin recognising a new stretch of live audio.
    fn start<'a>(&'a self, options: &SessionOptions) -> Box<dyn EngineSession + 'a>;
}

/// One stretch of live audio, from pressing the hotkey to releasing it.
pub trait EngineSession {
    /// Feed 16 kHz mono audio of any length.
    fn push(&mut self, pcm: &[f32]) -> Vec<EngineEvent>;
    /// No more audio: everything still open becomes final.
    fn finish(&mut self) -> Vec<EngineEvent>;
}
