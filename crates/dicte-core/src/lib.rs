//! Platform-independent heart of Dicte.
//!
//! Nothing in this crate touches the network. Audio comes from the microphone, goes through a
//! local [`engine::Engine`], and the resulting text is handed back to the host application.

#[cfg(feature = "audio")]
pub mod audio;
pub mod config;
#[cfg(feature = "audio")]
pub mod dictation;
pub mod engine;
#[cfg(feature = "files")]
pub mod files;
#[cfg(feature = "history")]
pub mod history;
pub mod paths;
#[cfg(all(feature = "audio", feature = "files"))]
pub mod player;
pub mod resample;
pub mod text;
pub mod transcript;

#[cfg(feature = "speaker")]
pub use dicte_speaker as speaker;
#[cfg(feature = "speaker")]
pub mod voice;

/// Sample rate every engine receives (mono `f32` in `[-1, 1]`).
pub const SAMPLE_RATE: u32 = 16_000;
