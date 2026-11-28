//! Who is speaking, on this computer.
//!
//! * [`VoiceModel`] turns a stretch of speech into a voice embedding (WeSpeaker ResNet34, INT8),
//!   and a reading of about 20 seconds into the user's [`Voiceprint`].
//! * [`Gate`] runs beside a live dictation and tells, word by word, whether the user said it, so
//!   the words of other people nearby can be left out.
//! * [`diarize`] labels the speakers of a recording ("speaker 1", "speaker 2", ...) and, given the
//!   user's voiceprint, tells which of them is the user.
//!
//! Models come from the polyvoice project and live in a `speaker` folder beside the speech
//! models. Measured on 40 LibriSpeech speakers: with 1.5 s of speech the right voice is told from
//! another 99% of the time; speech of two people at once is the weak spot.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use polyvoice::models::ModelRegistry;
use polyvoice::types::SampleRate;
use polyvoice::{Embedder, Pipeline, PipelineConfig, ResNet34Native};

const SR: usize = 16_000;

/// The folder (inside a models folder) holding the speaker models.
pub const MODELS_SUBDIR: &str = "speaker";

/// The model files: name, size in bytes, and where they are published.
pub const MODEL_FILES: &[(&str, u64, &str)] = &[
    ("resnet34_int8.onnx", 6_765_058, "https://github.com/ekhodzitsky/polyvoice/releases/download/models-int8-v2/resnet34_int8.onnx"),
    ("powerset_int8.onnx", 1_649_256, "https://github.com/ekhodzitsky/polyvoice/releases/download/models-int8-v2/powerset_int8.onnx"),
    ("plda_transform.npy", 131_200, "https://raw.githubusercontent.com/ekhodzitsky/polyvoice/0623ae0b6773db7731f0fb3e75d8950347be94db/fixtures/vbx-plda/plda_transform.npy"),
    ("plda_phi_computed.npy", 1_152, "https://raw.githubusercontent.com/ekhodzitsky/polyvoice/0623ae0b6773db7731f0fb3e75d8950347be94db/fixtures/vbx-plda/plda_phi_computed.npy"),
    ("plda_mean1.npy", 2_176, "https://raw.githubusercontent.com/ekhodzitsky/polyvoice/0623ae0b6773db7731f0fb3e75d8950347be94db/fixtures/vbx-plda/plda_mean1.npy"),
    ("plda_mean2.npy", 640, "https://raw.githubusercontent.com/ekhodzitsky/polyvoice/0623ae0b6773db7731f0fb3e75d8950347be94db/fixtures/vbx-plda/plda_mean2.npy"),
    ("plda_lda.npy", 131_200, "https://raw.githubusercontent.com/ekhodzitsky/polyvoice/0623ae0b6773db7731f0fb3e75d8950347be94db/fixtures/vbx-plda/plda_lda.npy"),
    ("plda_mu.npy", 1_152, "https://raw.githubusercontent.com/ekhodzitsky/polyvoice/0623ae0b6773db7731f0fb3e75d8950347be94db/fixtures/vbx-plda/plda_mu.npy"),
];

/// Total size of the speaker models, for the download button.
pub fn models_size() -> u64 {
    MODEL_FILES.iter().map(|f| f.1).sum()
}

/// The first `speaker` folder, under the given models folders, that holds every model file.
pub fn find_models(model_dirs: &[PathBuf]) -> Option<PathBuf> {
    model_dirs
        .iter()
        .map(|d| d.join(MODELS_SUBDIR))
        .find(|d| MODEL_FILES.iter().all(|(name, size, _)| d.join(name).metadata().is_ok_and(|m| m.len() == *size)))
}

/// Downloads the speaker models into `models_dir/speaker`. `progress(received, total)`.
#[cfg(feature = "download")]
pub fn download(models_dir: &Path, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf> {
    use std::io::Read;
    let dir = models_dir.join(MODELS_SUBDIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let agent = ureq::AgentBuilder::new()
        .try_proxy_from_env(true)
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .build();
    let total = models_size();
    let mut done = 0u64;
    for (name, size, url) in MODEL_FILES {
        let target = dir.join(name);
        if target.metadata().is_ok_and(|m| m.len() == *size) {
            done += size;
            continue;
        }
        let part = dir.join(format!("{name}.part"));
        let response = agent.get(url).call().with_context(|| format!("cannot download {name}"))?;
        let mut reader = response.into_reader();
        let mut file = std::fs::File::create(&part).with_context(|| format!("cannot write {}", part.display()))?;
        let mut buffer = vec![0u8; 64 * 1024];
        let mut received = 0u64;
        loop {
            let n = reader.read(&mut buffer).with_context(|| format!("the download of {name} was interrupted"))?;
            if n == 0 {
                break;
            }
            std::io::Write::write_all(&mut file, &buffer[..n])?;
            received += n as u64;
            progress(done + received, total);
        }
        drop(file);
        if received != *size {
            let _ = std::fs::remove_file(&part);
            bail!("the download of {name} is incomplete");
        }
        std::fs::rename(&part, &target).with_context(|| format!("cannot save {}", target.display()))?;
        done += size;
    }
    Ok(dir)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn normalize(mut v: Vec<f32>) -> Vec<f32> {
    let n = dot(&v, &v).sqrt().max(1e-9);
    v.iter_mut().for_each(|x| *x /= n);
    v
}

/// Below this loudness (RMS) a window is taken for silence and not compared.
const QUIET: f32 = 0.004;

// ------------------------------------------------------------------ voiceprints

/// The user's voice: the mean embedding of a reading, L2-normalised.
#[derive(Clone, Debug, PartialEq)]
pub struct Voiceprint(pub Vec<f32>);

impl Voiceprint {
    /// Cosine similarity with an embedding, -1..1 (the same voice scores about 0.5 and up).
    pub fn similarity(&self, embedding: &[f32]) -> f32 {
        dot(&self.0, embedding)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut bytes = b"DVP1".to_vec();
        bytes.extend((self.0.len() as u32).to_le_bytes());
        for v in &self.0 {
            bytes.extend(v.to_le_bytes());
        }
        std::fs::write(path, bytes).with_context(|| format!("cannot write {}", path.display()))
    }

    pub fn load(path: &Path) -> Result<Voiceprint> {
        let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        if bytes.len() < 8 || &bytes[..4] != b"DVP1" {
            bail!("{} is not a voiceprint", path.display());
        }
        let n = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        if bytes.len() != 8 + 4 * n || n == 0 {
            bail!("{} is damaged", path.display());
        }
        Ok(Voiceprint(bytes[8..].chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()))
    }
}

/// What came of a reading: the voiceprint, the seconds of speech it used, and how alike its
/// parts sounded (0..1; under about 0.6 the recording was noisy or several people spoke).
#[derive(Clone, Debug)]
pub struct Enrollment {
    pub voiceprint: Voiceprint,
    pub speech_seconds: f32,
    pub consistency: f32,
}

/// The voice-embedding model. Shareable between threads.
pub struct VoiceModel {
    embedder: ResNet34Native,
    dir: PathBuf,
}

impl VoiceModel {
    /// Loads the embedding model from a `speaker` models folder (see [`find_models`]).
    pub fn load(dir: &Path) -> Result<VoiceModel> {
        let embedder = ResNet34Native::from_onnx_path(dir.join("resnet34_int8.onnx"))
            .map_err(|e| anyhow!("cannot load the speaker model: {e}"))?;
        Ok(VoiceModel { embedder, dir: dir.to_path_buf() })
    }

    /// The folder the model was loaded from.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Embedding of 16 kHz mono speech (0.5 s or more works; 1.5 s and more is reliable).
    pub fn embed(&self, pcm: &[f32]) -> Result<Vec<f32>> {
        self.embedder.embed(pcm).map_err(|e| anyhow!("speaker model: {e}"))
    }

    /// The mean embedding of 3 s windows (every 1.5 s) over the loud parts of `pcm`.
    fn mean_embedding(&self, pcm: &[f32]) -> Result<(Vec<f32>, Vec<Vec<f32>>)> {
        let (win, hop) = (3 * SR, 3 * SR / 2);
        let mut parts = Vec::new();
        let mut start = 0;
        while start + win <= pcm.len() {
            let w = &pcm[start..start + win];
            if rms(w) >= QUIET * 2.0 {
                parts.push(self.embed(w)?);
            }
            start += hop;
        }
        if parts.is_empty() && pcm.len() >= SR && rms(pcm) >= QUIET {
            parts.push(self.embed(pcm)?);
        }
        if parts.is_empty() {
            bail!("no speech");
        }
        let mut mean = vec![0f32; parts[0].len()];
        for p in &parts {
            mean.iter_mut().zip(p).for_each(|(m, x)| *m += x);
        }
        Ok((normalize(mean), parts))
    }

    /// The user's voiceprint from a reading (16 kHz mono). Needs at least 8 s of speech.
    pub fn enroll(&self, pcm: &[f32]) -> Result<Enrollment> {
        let (mean, parts) = self.mean_embedding(pcm).map_err(|_| anyhow!("no speech was heard"))?;
        let speech_seconds = 1.5 * parts.len() as f32 + 1.5;
        if parts.len() < 5 {
            bail!("too little speech: read for at least 10 seconds");
        }
        let consistency = parts.iter().map(|p| dot(p, &mean)).sum::<f32>() / parts.len() as f32;
        Ok(Enrollment { voiceprint: Voiceprint(mean), speech_seconds, consistency })
    }
}

// ------------------------------------------------------------------ the live filter

/// How strictly the live filter keeps only the user's words.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Strictness {
    /// When in doubt, keep: few of the user's words are lost, quiet voices nearby are dropped.
    Normal,
    /// Drop anything that does not clearly sound like the user: for noisy rooms full of people.
    Strict,
}

impl Strictness {
    /// Similarity a word's audio needs to count as the user's. Tuned on 20 LibriSpeech
    /// conversations (`examples/gate.rs`), the other person 6 dB quieter:
    /// normal keeps 99.8% of the user's words (95% with someone talking underneath) and drops
    /// 94% of the other person's; strict keeps 99.6% (89%) and drops 99%.
    pub fn threshold(self) -> f32 {
        match self {
            Strictness::Normal => 0.30,
            Strictness::Strict => 0.40,
        }
    }
}

/// Window and step of the live comparison.
const GATE_WINDOW: usize = SR * 3 / 2;
const GATE_HOP: usize = SR * 3 / 4;

struct GateState {
    /// (start s, end s, similarity) of every window compared so far.
    scores: Vec<(f32, f32, f32)>,
    /// Audio up to this time (s) has been looked at.
    until: f32,
    finished: bool,
}

enum GateMsg {
    Audio(Vec<f32>),
    Flush,
}

/// Compares the live audio with the user's voiceprint on its own thread, and decides for each
/// recognised word whether the user said it.
pub struct Gate {
    tx: Option<std::sync::mpsc::Sender<GateMsg>>,
    state: Arc<(Mutex<GateState>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
    threshold: f32,
}

impl Gate {
    pub fn start(model: Arc<VoiceModel>, voiceprint: Voiceprint, strictness: Strictness) -> Gate {
        let (tx, rx) = std::sync::mpsc::channel::<GateMsg>();
        let state = Arc::new((Mutex::new(GateState { scores: Vec::new(), until: 0.0, finished: false }), Condvar::new()));
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("dicte-voice-gate".into())
            .spawn(move || {
                let mut audio: Vec<f32> = Vec::new();
                let mut next_end = GATE_WINDOW;
                let score = |w: &[f32]| -> Option<f32> {
                    if rms(w) < QUIET {
                        return None;
                    }
                    model.embed(w).ok().map(|e| voiceprint.similarity(&e))
                };
                let publish = |entry: Option<(f32, f32, f32)>, until: f32, finished: bool| {
                    let (lock, cv) = &*shared;
                    let mut st = lock.lock().unwrap();
                    if let Some(e) = entry {
                        st.scores.push(e);
                    }
                    st.until = st.until.max(until);
                    st.finished |= finished;
                    cv.notify_all();
                };
                for msg in rx {
                    match msg {
                        GateMsg::Audio(pcm) => {
                            audio.extend(pcm);
                            while audio.len() >= next_end {
                                let start = next_end - GATE_WINDOW;
                                let entry = score(&audio[start..next_end])
                                    .map(|s| (start as f32 / SR as f32, next_end as f32 / SR as f32, s));
                                publish(entry, next_end as f32 / SR as f32, false);
                                next_end += GATE_HOP;
                            }
                        }
                        GateMsg::Flush => {
                            // The tail no full window has covered yet.
                            let covered = if next_end > GATE_WINDOW { next_end - GATE_HOP } else { 0 };
                            let entry = if audio.len() > covered && audio.len() >= SR / 2 {
                                let start = audio.len().saturating_sub(GATE_WINDOW);
                                score(&audio[start..]).map(|s| (start as f32 / SR as f32, audio.len() as f32 / SR as f32, s))
                            } else {
                                None
                            };
                            publish(entry, audio.len() as f32 / SR as f32, true);
                        }
                    }
                }
            })
            .expect("cannot start the voice filter thread");
        Gate { tx: Some(tx), state, thread: Some(thread), threshold: strictness.threshold() }
    }

    /// Feed the same 16 kHz audio the recogniser gets.
    pub fn push(&self, pcm: &[f32]) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(GateMsg::Audio(pcm.to_vec()));
        }
    }

    /// No more audio: the last bit is compared too.
    pub fn flush(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(GateMsg::Flush);
        }
    }

    /// For each word (start s, end s): did the user say it? Waits (up to `wait`) for the
    /// comparison to catch up with the last word. A word no window has judged (silence, or the
    /// comparison is late) is kept.
    pub fn keep(&self, words: &[(f32, f32)], wait: Duration) -> Vec<bool> {
        self.scores(words, wait).into_iter().map(|s| s.is_none_or(|s| s >= self.threshold)).collect()
    }

    /// For each word, the best similarity of the windows covering its middle (None: not judged).
    pub fn scores(&self, words: &[(f32, f32)], wait: Duration) -> Vec<Option<f32>> {
        let last = words.iter().map(|w| w.1).fold(0.0f32, f32::max);
        let (lock, cv) = &*self.state;
        let deadline = Instant::now() + wait;
        let mut st = lock.lock().unwrap();
        while st.until < last + 0.4 && !st.finished {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            st = cv.wait_timeout(st, deadline - now).unwrap().0;
        }
        words.iter().map(|&(a, b)| best_score(&st.scores, a, b)).collect()
    }
}

/// The best similarity among the windows that cover the middle of a word.
fn best_score(scores: &[(f32, f32, f32)], start: f32, end: f32) -> Option<f32> {
    let mid = (start + end) / 2.0;
    scores.iter().filter(|&&(a, b, _)| a <= mid && mid <= b).map(|s| s.2).fold(None, |best, s| Some(best.map_or(s, |x: f32| x.max(s))))
}

#[cfg(test)]
fn judge(scores: &[(f32, f32, f32)], start: f32, end: f32, threshold: f32) -> bool {
    best_score(scores, start, end).is_none_or(|s| s >= threshold)
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ------------------------------------------------------------------ speaker labels

/// A stretch of a recording and who spoke in it (0, 1, 2... in order of first appearance).
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub start: f32,
    pub end: f32,
    pub speaker: u32,
}

/// Who spoke when in a recording.
#[derive(Clone, Debug, Default)]
pub struct Speakers {
    pub turns: Vec<Turn>,
    pub count: u32,
    /// The speaker whose voice matches the user's voiceprint, if any.
    pub me: Option<u32>,
}

impl Speakers {
    /// The speaker at a moment: the turn containing it, else the nearest one.
    pub fn at(&self, t: f32) -> Option<u32> {
        if let Some(turn) = self.turns.iter().find(|x| x.start <= t && t <= x.end) {
            return Some(turn.speaker);
        }
        self.turns
            .iter()
            .min_by(|a, b| {
                let da = (a.start - t).abs().min((a.end - t).abs());
                let db = (b.start - t).abs().min((b.end - t).abs());
                da.partial_cmp(&db).unwrap()
            })
            .map(|x| x.speaker)
    }
}

/// Similarity a speaker's voice needs with the user's voiceprint to be labelled as the user.
const ME_THRESHOLD: f32 = 0.45;

/// Labels the speakers of a recording (16 kHz mono). With the user's voiceprint (and the voice
/// model), the speaker who sounds like the user is reported as `me`.
pub fn diarize(dir: &Path, pcm: &[f32], me: Option<(&VoiceModel, &Voiceprint)>) -> Result<Speakers> {
    let mut config = PipelineConfig::default();
    config.vbx_plda_dir = Some(dir.to_path_buf());
    config.max_audio_samples = config.max_audio_samples.max(pcm.len() + SR);
    let registry = ModelRegistry::with_local_dir(dir).map_err(|e| anyhow!("speaker models: {e}"))?;
    let pipeline = Pipeline::builder()
        .config(config)
        .with_models_from(registry)
        .build()
        .map_err(|e| anyhow!("speaker models: {e}"))?;
    let result = pipeline.run(pcm, SampleRate::new(SR as u32).unwrap()).map_err(|e| anyhow!("finding speakers: {e}"))?;

    // Number the speakers in order of appearance.
    let mut order: Vec<u32> = Vec::new();
    let mut turns: Vec<Turn> = result
        .turns
        .iter()
        .map(|t| {
            let id = t.speaker.0;
            let n = order.iter().position(|&x| x == id).unwrap_or_else(|| {
                order.push(id);
                order.len() - 1
            }) as u32;
            Turn { start: t.time.start as f32, end: t.time.end as f32, speaker: n }
        })
        .collect();
    turns.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
    let count = order.len() as u32;

    let me = match me {
        Some((model, print)) if count > 0 => {
            let mut best: Option<(u32, f32)> = None;
            for speaker in 0..count {
                let mut theirs: Vec<&Turn> = turns.iter().filter(|t| t.speaker == speaker && t.end - t.start >= 1.5).collect();
                theirs.sort_by(|a, b| (b.end - b.start).partial_cmp(&(a.end - a.start)).unwrap());
                let mut sum = vec![0f32; print.0.len()];
                let mut n = 0;
                for t in theirs.iter().take(12) {
                    let a = (t.start * SR as f32) as usize;
                    let b = ((t.end * SR as f32) as usize).min(pcm.len()).min(a + 10 * SR);
                    if b > a + SR {
                        if let Ok(e) = model.embed(&pcm[a..b]) {
                            sum.iter_mut().zip(&e).for_each(|(s, x)| *s += x);
                            n += 1;
                        }
                    }
                }
                if n == 0 {
                    continue;
                }
                let score = print.similarity(&normalize(sum));
                log::info!("speaker {} sounds {score:.2} like the user", speaker + 1);
                if score >= ME_THRESHOLD && best.is_none_or(|(_, s)| score > s) {
                    best = Some((speaker, score));
                }
            }
            best.map(|b| b.0)
        }
        _ => None,
    };
    Ok(Speakers { turns, count, me })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voiceprints_round_trip() {
        let path = std::env::temp_dir().join(format!("dicte-vp-{}.bin", std::process::id()));
        let v = Voiceprint(vec![0.6, -0.8, 0.0]);
        v.save(&path).unwrap();
        assert_eq!(Voiceprint::load(&path).unwrap(), v);
        std::fs::write(&path, b"nonsense").unwrap();
        assert!(Voiceprint::load(&path).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn words_without_a_window_are_kept() {
        let scores = [(0.0, 1.5, 0.6), (0.75, 2.25, 0.1), (1.5, 3.0, 0.05)];
        assert!(judge(&scores, 0.2, 0.5, 0.3)); // only the first window: the user
        assert!(judge(&scores, 1.0, 1.2, 0.3)); // first (0.6) and second (0.1): best wins
        assert!(!judge(&scores, 2.4, 2.8, 0.3)); // only the third: someone else
        assert!(judge(&scores, 5.0, 5.5, 0.3)); // nothing judged it
    }

    #[test]
    fn speaker_at_a_moment() {
        let s = Speakers {
            turns: vec![Turn { start: 0.0, end: 2.0, speaker: 0 }, Turn { start: 3.0, end: 5.0, speaker: 1 }],
            count: 2,
            me: None,
        };
        assert_eq!(s.at(1.0), Some(0));
        assert_eq!(s.at(4.0), Some(1));
        assert_eq!(s.at(2.8), Some(1)); // between turns: the nearer one
        assert_eq!(Speakers::default().at(1.0), None);
    }
}
