//! TinyASR backend: small Zipformer2 models that run fully on the CPU, with built-in voice
//! activity detection, punctuation and live streaming.
//!
//! Model files are `<id>.tzf` or `<id>.tzf.gz`; the voice-activity model `silero_vad.onnx`
//! (or `.gz`) must sit in one of the model folders too.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(feature = "download")]
use anyhow::bail;
use anyhow::{anyhow, Context, Result};
use dicte_core::engine::{Engine, EngineEvent, EngineSession, ModelFile, RecognizedWord, Segment, SessionOptions};

pub const ENGINE_NAME: &str = "tinyasr";
const VAD_FILE: &str = "silero_vad.onnx";

/// A model published in the TinyASR repository.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CatalogEntry {
    pub id: &'static str,
    /// Language codes it recognises.
    pub languages: &'static [&'static str],
    /// Size of the gzipped file.
    pub size_bytes: u64,
}

/// The models Dicte can fetch on request. Anything else can be dropped into the models folder.
pub const CATALOG: &[CatalogEntry] = &[
    CatalogEntry { id: "en-fa", languages: &["en", "fa"], size_bytes: 30_111_631 },
    CatalogEntry { id: "ar", languages: &["ar"], size_bytes: 31_301_696 },
    CatalogEntry { id: "en-ru-uk", languages: &["en", "ru", "uk"], size_bytes: 33_400_935 },
    CatalogEntry { id: "en-es-it-pt", languages: &["en", "es", "it", "pt"], size_bytes: 32_201_841 },
    CatalogEntry { id: "fr-de", languages: &["fr", "de"], size_bytes: 32_274_593 },
    CatalogEntry { id: "zh", languages: &["zh"], size_bytes: 37_248_441 },
    CatalogEntry { id: "id-ms", languages: &["id", "ms"], size_bytes: 31_307_751 },
    CatalogEntry { id: "en-km", languages: &["en", "km"], size_bytes: 30_127_841 },
    CatalogEntry { id: "uz", languages: &["uz"], size_bytes: 34_192_850 },
];

/// The model to use when none was chosen (or the chosen one is gone): Korsi, the English +
/// Persian model fine-tuned for Dicte, when it is there; otherwise the first one.
pub fn default_model(models: &[ModelFile]) -> Option<&ModelFile> {
    models.iter().find(|m| is_korsi(&m.id)).or(models.first())
}

/// Korsi: the fine-tuned English + Persian model (`en-fa-korsi-v4` and later versions).
pub fn is_korsi(id: &str) -> bool {
    id.contains("korsi")
}

/// Where catalog models are downloaded from.
pub const MODEL_BASE_URL: &str = "https://raw.githubusercontent.com/dkaraush/tinyasr/main/models/";

/// Downloads a catalog model (and the voice-activity model, if it is missing) into `dir`.
/// `progress(received, total)` is called as the recogniser arrives. This is the only place
/// Dicte touches the network, and it runs only when the user asks for a model.
#[cfg(feature = "download")]
pub fn download(id: &str, dir: &Path, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf> {
    let entry = CATALOG.iter().find(|e| e.id == id).ok_or_else(|| anyhow!("{id} is not a known model"))?;
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let agent = ureq::AgentBuilder::new()
        .try_proxy_from_env(true)
        .timeout_connect(std::time::Duration::from_secs(20))
        .timeout_read(std::time::Duration::from_secs(60))
        .build();

    let fetch = |name: &str, expected: u64, progress: &mut dyn FnMut(u64, u64)| -> Result<PathBuf> {
        let target = dir.join(name);
        let part = dir.join(format!("{name}.part"));
        let response = agent
            .get(&format!("{MODEL_BASE_URL}{name}"))
            .call()
            .with_context(|| format!("cannot download {name}"))?;
        let total = response.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(expected);
        let mut reader = response.into_reader();
        let mut file = std::fs::File::create(&part).with_context(|| format!("cannot write {}", part.display()))?;
        let mut buffer = vec![0u8; 64 * 1024];
        let mut received = 0u64;
        let mut magic = [0u8; 2];
        loop {
            let n = reader.read(&mut buffer).with_context(|| format!("the download of {name} was interrupted"))?;
            if n == 0 {
                break;
            }
            if received < 2 {
                for (i, b) in buffer[..n].iter().enumerate().take(2 - received as usize) {
                    magic[received as usize + i] = *b;
                }
            }
            std::io::Write::write_all(&mut file, &buffer[..n])?;
            received += n as u64;
            progress(received, total.max(received));
        }
        drop(file);
        // A proxy error page or a cut-off transfer must not be taken for a model.
        if magic != [0x1f, 0x8b] || received < total {
            let _ = std::fs::remove_file(&part);
            bail!("the download of {name} is incomplete");
        }
        std::fs::rename(&part, &target).with_context(|| format!("cannot save {}", target.display()))?;
        Ok(target)
    };

    if find_vad(&[dir.to_path_buf()]).is_none() {
        fetch(&format!("{VAD_FILE}.gz"), 0, &mut |_, _| {})?;
    }
    fetch(&format!("{id}.tzf.gz"), entry.size_bytes, progress)
}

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

impl TinyAsrEngine {
    /// The languages to recognise in. "Automatic" makes the recogniser decode in every language it
    /// is allowed and keep the best, so it is offered one entry per language: a model that lists
    /// a dozen regional variants of the same language (Arabic, Uzbek) would otherwise run a dozen
    /// times slower.
    fn langs<'a>(&'a self, options: &'a SessionOptions) -> Vec<&'a str> {
        if options.languages.is_empty() {
            one_per_language(&self.models.langs())
        } else {
            options.languages.iter().map(String::as_str).collect()
        }
    }

    /// The keywords, ready for the beam search; None without any.
    fn bias(&self, options: &SessionOptions) -> Option<Arc<tinyasr::Bias>> {
        let keywords: Vec<&str> = options.keywords.iter().map(String::as_str).filter(|k| !k.trim().is_empty()).collect();
        if keywords.is_empty() || options.keyword_weight <= 0.0 {
            return None;
        }
        let bias = tinyasr::Bias::new(&self.models, &keywords, options.keyword_weight);
        log::info!("favouring {} of {} keywords", bias.len(), keywords.len());
        (!bias.is_empty()).then(|| Arc::new(bias))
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
        let langs = self.langs(options);
        let opts = tinyasr::Options {
            start_lang: options.languages.first().cloned().unwrap_or_default(),
            bias: self.bias(options),
            ..Default::default()
        };
        Box::new(Session { inner: tinyasr::Session::new(&self.models, &langs, opts) })
    }

    fn transcribe<'a>(&'a self, pcm: &[f32], options: &SessionOptions) -> Box<dyn Iterator<Item = Segment> + 'a> {
        let langs = self.langs(options);
        let inner = tinyasr::Transcription::new(&self.models, pcm, &langs, tinyasr::DEFAULT_BEAM).with_bias(self.bias(options));
        Box::new(inner.filter(|words| !words.is_empty()).map(|words| Segment {
            start: words.first().map_or(0.0, |w| w.start),
            end: words.last().map_or(0.0, |w| w.end),
            text: join(&words),
            words: recognized(&words),
        }))
    }
}

/// The first code of each base language (`ar` for `ar`, `ar-EG`, `ar-MA`, ...).
fn one_per_language<'a>(codes: &[&'a str]) -> Vec<&'a str> {
    let base = |code: &str| code.split(['-', '_']).next().unwrap_or(code).to_ascii_lowercase();
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for code in codes {
        let b = base(code);
        if !seen.contains(&b) {
            seen.push(b);
            out.push(*code);
        }
    }
    out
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

fn recognized(words: &[tinyasr::Word]) -> Vec<RecognizedWord> {
    words
        .iter()
        .map(|w| RecognizedWord { text: w.text.clone(), confidence: w.logp.exp(), start: w.start, end: w.end })
        .collect()
}

fn convert(events: Vec<tinyasr::Event>) -> Vec<EngineEvent> {
    events
        .into_iter()
        .filter_map(|e| match e {
            tinyasr::Event::Commit(words) => Some(EngineEvent::Commit { text: join(&words), words: recognized(&words) }),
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
        tinyasr::Word { text: text.into(), start: 0.0, end: 0.0, join, logp: 0.0 }
    }

    #[test]
    fn automatic_uses_one_code_per_language() {
        assert_eq!(one_per_language(&["en", "fa"]), vec!["en", "fa"]);
        assert_eq!(one_per_language(&["ar", "ar-EG", "ar-MA"]), vec!["ar"]);
        assert_eq!(one_per_language(&["uz_latin", "uz_mixed", "uz_cyrillic"]), vec!["uz_latin"]);
    }

    #[test]
    fn joins_words_with_spaces_unless_flagged() {
        assert_eq!(join(&[word("Hello", false), word("world.", false)]), "Hello world.");
        assert_eq!(join(&[word("你", false), word("好", true)]), "你好");
    }

    #[test]
    fn models_can_be_shared_between_threads() {
        fn sync<T: Sync + Send>() {}
        sync::<tinyasr::Models>();
    }

    #[test]
    fn confidence_is_the_probability() {
        let w = tinyasr::Word { logp: (0.25f32).ln(), ..word("x", false) };
        assert!((recognized(&[w])[0].confidence - 0.25).abs() < 1e-6);
    }
}