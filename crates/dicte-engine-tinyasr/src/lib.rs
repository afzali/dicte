//! TinyASR backend: small Zipformer2 models that run fully on the CPU, with built-in voice
//! activity detection, punctuation and live streaming.
//!
//! Model files are `<id>.tzf` or `<id>.tzf.gz`; the voice-activity model `silero_vad.onnx`
//! (or `.gz`) must sit in one of the model folders too.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use dicte_core::engine::{Engine, EngineEvent, EngineSession, ModelFile, SessionOptions};

pub const ENGINE_NAME: &str = "tinyasr";
const VAD_FILE: &str = "silero_vad.onnx";

/// Lists the TinyASR models in the given folders. A model present both packed and unpacked is
/// listed once (the unpacked file loads faster).
pub fn discover(dirs: &[PathBuf]) -> Vec<ModelFile> {
    let mut found: Vec<ModelFile> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            let (id, packed) = if let Some(id) = name.strip_suffix(".tzf") {
                (id, false)
            } else if let Some(id) = name.strip_suffix(".tzf.gz") {
                (id, true)
            } else {
                continue;
            };
            let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let model = ModelFile { id: id.to_string(), engine: ENGINE_NAME.into(), path: path.clone(), size_bytes };
            match found.iter_mut().find(|m| m.id == id) {
                Some(existing) if !packed && existing.path.extension().is_some_and(|e| e == "gz") => *existing = model,
                Some(_) => {}
                None => found.push(model),
            }
        }
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

fn find_vad(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .flat_map(|d| [d.join(VAD_FILE), d.join(format!("{VAD_FILE}.gz"))])
        .find(|p| p.is_file())
}

/// Reads a file, unpacking it when its name ends in `.gz`.
fn read_maybe_gz(path: &Path) -> Result<Vec<u8>> {
    let raw = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    if path.extension().is_some_and(|e| e == "gz") {
        let mut out = Vec::with_capacity(raw.len() * 2);
        flate2::read::GzDecoder::new(&raw[..])
            .read_to_end(&mut out)
            .with_context(|| format!("cannot unpack {}", path.display()))?;
        Ok(out)
    } else {
        Ok(raw)
    }
}

pub struct TinyAsrEngine {
    models: tinyasr::Models,
}

impl TinyAsrEngine {
    /// Loads a model. `threads` 0 picks a sensible number for this machine.
    pub fn load(model: &ModelFile, model_dirs: &[PathBuf], threads: usize) -> Result<TinyAsrEngine> {
        let vad_path = find_vad(model_dirs)
            .ok_or_else(|| anyhow!("{VAD_FILE} (or {VAD_FILE}.gz) is missing from the models folder"))?;
        let asr = read_maybe_gz(&model.path)?;
        let vad = read_maybe_gz(&vad_path)?;
        let mut models = tinyasr::Models::load(tinyasr::Files { asr: &asr, vad: &vad })
            .map_err(|e| anyhow!("cannot load model {}: {e}", model.id))?;
        let threads = if threads == 0 {
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4)
        } else {
            threads
        };
        models.set_threads(threads);
        log::info!("loaded TinyASR model {} ({:?}), {threads} threads", model.id, models.langs());
        Ok(TinyAsrEngine { models })
    }
}

impl Engine for TinyAsrEngine {
    fn name(&self) -> &str {
        ENGINE_NAME
    }

    fn languages(&self) -> Vec<String> {
        self.models.langs().into_iter().map(String::from).collect()
    }

    fn start<'a>(&'a self, options: &SessionOptions) -> Box<dyn EngineSession + 'a> {
        let langs: Vec<&str> = options.languages.iter().map(String::as_str).collect();
        let opts = tinyasr::Options { start_lang: options.languages.first().cloned().unwrap_or_default(), ..Default::default() };
        Box::new(Session { inner: tinyasr::Session::new(&self.models, &langs, opts) })
    }
}

struct Session<'m> {
    inner: tinyasr::Session<'m>,
}

/// Joins recognised words into text; words flagged `join` attach to the previous one.
fn join(words: &[tinyasr::Word]) -> String {
    let mut out = String::new();
    for w in words {
        if !out.is_empty() && !w.join {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}

fn convert(events: Vec<tinyasr::Event>) -> Vec<EngineEvent> {
    events
        .into_iter()
        .filter_map(|e| match e {
            tinyasr::Event::Commit(words) => Some(EngineEvent::Commit(join(&words))),
            tinyasr::Event::Partial { open, tail } => {
                let all: Vec<tinyasr::Word> = open.into_iter().chain(tail).collect();
                Some(EngineEvent::Partial(join(&all)))
            }
            tinyasr::Event::Language(code) => Some(EngineEvent::Language(code)),
            tinyasr::Event::Eou { .. } => None,
        })
        .collect()
}

impl EngineSession for Session<'_> {
    fn push(&mut self, pcm: &[f32]) -> Vec<EngineEvent> {
        convert(self.inner.push(pcm))
    }

    fn finish(&mut self) -> Vec<EngineEvent> {
        convert(self.inner.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, join: bool) -> tinyasr::Word {
        tinyasr::Word { text: text.into(), start: 0.0, end: 0.0, join }
    }

    #[test]
    fn joins_words_with_spaces_unless_flagged() {
        assert_eq!(join(&[word("Hello", false), word("world.", false)]), "Hello world.");
        assert_eq!(join(&[word("你", false), word("好", true)]), "你好");
    }
}
