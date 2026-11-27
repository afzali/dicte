//! Platform-independent heart of Dicte.
//!
//! Nothing in this crate touches the network. Audio comes from the microphone, goes through a
//! local [`engine::Engine`], and the resulting text is handed back to the host application.

pub mod audio;
pub mod config;
pub mod dictation;
pub mod engine;
pub mod history;
pub mod paths;
pub mod resample;
pub mod text;

/// Sample rate every engine receives (mono `f32` in `[-1, 1]`).
pub const SAMPLE_RATE: u32 = 16_000;
