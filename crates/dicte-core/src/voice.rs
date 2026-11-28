//! Keeping only the user's words while dictating (the `speaker` feature).

use dicte_speaker::Gate;

use crate::engine::RecognizedWord;

/// The part of a sentence the user said, by voice: other people's words are left out. With all
/// words kept the text stays as recognised; otherwise it is rebuilt from the kept words.
pub fn only_mine(gate: &Gate, text: String, words: Vec<RecognizedWord>) -> (String, Vec<RecognizedWord>) {
    if words.is_empty() {
        return (text, words);
    }
    let spans: Vec<(f32, f32)> = words.iter().map(|w| (w.start, w.end)).collect();
    let keep = gate.keep(&spans, std::time::Duration::from_millis(1500));
    if keep.iter().all(|k| *k) {
        return (text, words);
    }
    let kept: Vec<RecognizedWord> = words.into_iter().zip(&keep).filter(|(_, k)| **k).map(|(w, _)| w).collect();
    log::info!("voice filter: left out {} of {} words", keep.len() - kept.len(), keep.len());
    let text = kept.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    (text, kept)
}