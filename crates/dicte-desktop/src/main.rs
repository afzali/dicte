//! Dicte desktop: a floating bar, a global shortcut and a small window for history and settings.
//!
//! Threads: the user interface runs on the main thread; the keyboard hook and the dictation
//! worker have their own. They talk to the interface by posting [`UiEvent`]s to it.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod i18n;
mod transcripts;
mod tray;
mod voice;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dicte_core::config::{Config, HotkeyMode, InsertMethod, Replacement, BAR_POSITIONS};
use dicte_core::dictation::{Dictation, DictationEvent};
use dicte_core::engine::{Engine, ModelFile, SessionOptions};
use dicte_core::history::{History, NewEntry};
use dicte_core::{audio, paths, text};
use dicte_engine_tinyasr::TinyAsrEngine;
use dicte_platform::{autostart, keys, overlay, AppInfo, Hotkey, HotkeyEvent};
use i18n::I18n;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

slint::include_modules!();

const BAR_IDLE: i32 = 0;
const BAR_LISTENING: i32 = 1;
const BAR_FINISHING: i32 = 2;
const BAR_LOADING: i32 = 3;
const BAR_ERROR: i32 = 4;

/// State shared with the hotkey and dictation threads.
struct Shared {
    config: Mutex<Config>,
    dictating: AtomicBool,
    hotkey_held: AtomicBool,
    /// Latest microphone loudness, as `f32` bits.
    level: AtomicU32,
    /// Finished sentences waiting to be typed.
    pending: Mutex<Vec<String>>,
    /// Every sentence of the running dictation, for the history.
    spoken: Mutex<Vec<String>>,
    /// The words of the running dictation the recogniser was unsure of.
    uncertain: Mutex<Vec<String>>,
    /// The application that had the focus when the dictation began.
    target: Mutex<AppInfo>,
    language: Mutex<String>,
}

impl Shared {
    fn config(&self) -> Config {
        self.config.lock().unwrap().clone()
    }
}

enum UiEvent {
    Started,
    Stopping,
    Partial(String),
    Finished { text: String, duration_ms: u64, cancelled: bool, uncertain: Vec<String> },
    Error(String),
    ModelLoaded { models: Vec<ModelFile>, id: String, languages: Vec<String> },
    ModelMissing { models: Vec<ModelFile> },
    ModelFailed { models: Vec<ModelFile>, message: String },
    DownloadProgress { id: String, percent: u32 },
    DownloadDone { id: String },
    DownloadFailed { message: String },
    FileProgress { done: f64, total: Option<f64> },
    /// The file job moved on to another step (a text to translate).
    FileStage(String),
    FileDone(Box<transcripts::FileResult>),
    FileFailed { message: String },
    SpeakerDownload(voice::DownloadEvent),
    Enroll(voice::EnrollEvent),
    Tray(tray::TrayAction),
}

#[derive(Clone, PartialEq)]
enum ModelState {
    Loading,
    Ready,
    Missing,
    Failed(String),
}

struct UiState {
    models: Vec<ModelFile>,
    engine_languages: Vec<String>,
    model: ModelState,
    mics: Vec<String>,
    shortcuts: Vec<Vec<String>>,
    /// The entries of the model list: id and whether the file is on disk.
    model_rows: Vec<(String, bool)>,
    /// The model being downloaded, if any.
    downloading: Option<String>,
    /// Corrections waiting to be offered as dictionary rules.
    suggestions: Vec<(String, String)>,
    /// The audio file chosen for transcription, its job and its result.
    file_path: Option<std::path::PathBuf>,
    file_cancel: Option<Arc<AtomicBool>>,
    file_started: Option<std::time::Instant>,
    /// The open transcript and its id in the history (None: not stored).
    transcript: Option<(Option<i64>, dicte_core::transcript::Transcript)>,
    /// Show speaker names in the open transcript.
    transcript_names: bool,
    /// The open transcript's recording, its paragraphs as shown, and the one being played.
    player: Option<dicte_core::player::Player>,
    paragraph_model: Option<Rc<VecModel<ParagraphItem>>>,
    playing_paragraph: i32,
    /// The voice-embedding model, loaded on first need.
    voice_model: Option<Arc<dicte_core::speaker::VoiceModel>>,
    /// The voice recording in progress: set to stop it, and whether it was cancelled.
    enroll: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
    speaker_downloading: bool,
    /// The worker counts offered.
    worker_choices: Vec<usize>,
    search: String,
    bar_handle: Option<isize>,
    /// Where the bar's window is on screen (x, y, width, height, physical pixels).
    bar_rect: Option<(i32, i32, i32, i32)>,
    /// Counts layout changes, so a delayed shrink that has been overtaken is dropped.
    layout_serial: u32,
    shown_level: f32,
    rev: i32,
    error_serial: u32,
}

struct App {
    /// The user's vocabulary, for spelling suggestions.
    lexicon: RefCell<dicte_text::Lexicon>,
    main: MainWindow,
    bar: BarWindow,
    shared: Arc<Shared>,
    dictation: Arc<Dictation>,
    history: Option<History>,
    i18n: Rc<RefCell<I18n>>,
    state: RefCell<UiState>,
    tray: RefCell<Option<tray::Tray>>,
    _hotkey: RefCell<Option<Hotkey>>,
    _timers: RefCell<Vec<slint::Timer>>,
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

/// Hands an event to the interface thread.
fn post(event: UiEvent) {
    let _ = slint::invoke_from_event_loop(move || {
        let app = APP.with(|a| a.borrow().clone());
        if let Some(app) = app {
            app.handle(event);
        }
    });
}

// ------------------------------------------------------------------ dictation control

fn start_dictation(shared: &Shared, dictation: &Dictation) {
    if !shared.dictating.swap(true, Ordering::SeqCst) {
        dictation.start();
    }
}

fn stop_dictation(shared: &Shared, dictation: &Dictation) {
    if shared.dictating.load(Ordering::SeqCst) {
        post(UiEvent::Stopping);
        dictation.stop();
    }
}

fn toggle_dictation(shared: &Shared, dictation: &Dictation) {
    if shared.dictating.load(Ordering::SeqCst) {
        stop_dictation(shared, dictation);
    } else {
        start_dictation(shared, dictation);
    }
}

/// Types the sentences that are waiting. Runs on the dictation thread.
fn flush_pending(shared: &Shared) {
    let sentences: Vec<String> = std::mem::take(&mut *shared.pending.lock().unwrap());
    if sentences.is_empty() {
        return;
    }
    let config = shared.config();
    let mut out = sentences.join(" ");
    if config.output.trailing_space {
        out.push(' ');
    }
    let result = match config.output.method {
        InsertMethod::Type => dicte_platform::type_text(&out),
        InsertMethod::Paste => dicte_platform::paste_text(&out),
    };
    if let Err(e) = result {
        post(UiEvent::Error(format!("{e:#}")));
    }
}

/// Called by the dictation worker, on its thread.
fn on_dictation_event(shared: &Shared, event: DictationEvent) {
    match event {
        DictationEvent::Started => {
            *shared.target.lock().unwrap() = dicte_platform::foreground_app();
            shared.pending.lock().unwrap().clear();
            shared.spoken.lock().unwrap().clear();
            shared.uncertain.lock().unwrap().clear();
            shared.language.lock().unwrap().clear();
            post(UiEvent::Started);
        }
        DictationEvent::Level(level) => shared.level.store(level.to_bits(), Ordering::Relaxed),
        DictationEvent::Partial(t) => post(UiEvent::Partial(t)),
        DictationEvent::Language(code) => *shared.language.lock().unwrap() = code,
        DictationEvent::Commit { text: sentence, uncertain } => {
            let config = shared.config();
            // Uncertain words are shown as they appear in the typed text. A keyword is not
            // uncertain: the model alone was unsure of it, which is why it is a keyword.
            let marks: &[char] = &['.', ',', '،', '?', '؟', '!', ':', ';', '؛', '"', '«', '»'];
            let keywords = config.all_keywords();
            shared.uncertain.lock().unwrap().extend(
                uncertain
                    .iter()
                    .map(|w| text::process(w, &config.writing, &[]).trim_matches(marks).to_string())
                    .filter(|w| !w.is_empty() && !keywords.iter().any(|k| k.eq_ignore_ascii_case(w))),
            );
            let sentence = text::process(&sentence, &config.writing, &config.replacements);
            let sentence = text::keyword_casing(&sentence, &config.recognition.keywords);
            if sentence.is_empty() {
                return;
            }
            shared.spoken.lock().unwrap().push(sentence.clone());
            shared.pending.lock().unwrap().push(sentence);
            // While the shortcut is held the keys would turn typed text into shortcuts.
            if config.output.live && !shared.hotkey_held.load(Ordering::SeqCst) {
                flush_pending(shared);
            }
        }
        DictationEvent::Finished { duration_ms, cancelled, .. } => {
            if cancelled {
                shared.pending.lock().unwrap().clear();
            } else {
                dicte_platform::wait_modifiers_released(Duration::from_millis(1500));
                flush_pending(shared);
            }
            shared.dictating.store(false, Ordering::SeqCst);
            shared.level.store(0f32.to_bits(), Ordering::Relaxed);
            let text = std::mem::take(&mut *shared.spoken.lock().unwrap()).join(" ");
            let uncertain = std::mem::take(&mut *shared.uncertain.lock().unwrap());
            post(UiEvent::Finished { text, duration_ms, cancelled, uncertain });
        }
        DictationEvent::Error(message) => {
            shared.dictating.store(false, Ordering::SeqCst);
            post(UiEvent::Error(message));
        }
    }
}

/// Finds the models and loads the configured one on a background thread.
fn load_model(shared: Arc<Shared>, dictation: Arc<Dictation>) {
    std::thread::spawn(move || {
        let dirs = paths::model_dirs();
        let models = dicte_engine_tinyasr::discover(&dirs);
        let config = shared.config();
        let wanted = &config.recognition.model;
        let Some(model) = models.iter().find(|m| &m.id == wanted).or(dicte_engine_tinyasr::default_model(&models)).cloned() else {
            dictation.set_engine(None);
            post(UiEvent::ModelMissing { models });
            return;
        };
        match TinyAsrEngine::load(&model, &dirs, config.recognition.threads) {
            Ok(engine) => {
                let languages = engine.languages();
                dictation.set_engine(Some(Box::new(engine)));
                post(UiEvent::ModelLoaded { models, id: model.id, languages });
            }
            Err(e) => {
                dictation.set_engine(None);
                post(UiEvent::ModelFailed { models, message: format!("{e:#}") });
            }
        }
    });
}

// ------------------------------------------------------------------ helpers

fn language_name(code: &str) -> &str {
    match code.split(['_', '-']).next().unwrap_or(code) {
        "en" => "English",
        "fa" => "Persian",
        "ar" => "Arabic",
        "ru" => "Russian",
        "uk" => "Ukrainian",
        "es" => "Spanish",
        "it" => "Italian",
        "pt" => "Portuguese",
        "fr" => "French",
        "de" => "German",
        "zh" => "Chinese",
        "id" => "Indonesian",
        "ms" => "Malay",
        "km" => "Khmer",
        "uz" => "Uzbek",
        _ => code,
    }
}

/// How a model appears in the settings list: its languages, plus its size if it has to be
/// downloaded first.
fn model_label(i18n: &I18n, id: &str, installed: bool) -> String {
    let entry = dicte_engine_tinyasr::CATALOG.iter().find(|e| e.id == id);
    let name = match entry {
        Some(e) => e.languages.iter().map(|code| i18n.t(language_name(code))).collect::<Vec<_>>().join(" + "),
        // the fine-tuned English + Persian model
        None if dicte_engine_tinyasr::is_korsi(id) => format!("{}  ·  {} + {}", i18n.t("Korsi"), i18n.t("English"), i18n.t("Persian")),
        None => id.to_string(),
    };
    match entry {
        Some(e) if !installed => {
            let size = i18n.digits(&format!("{:.0}", e.size_bytes as f64 / 1_048_576.0));
            format!("{name}  ·  {} {size} MB", i18n.t("Download"))
        }
        _ => name,
    }
}

/// Workers for a file when the setting is automatic: half the processor's threads, 1 to 4.
fn default_workers() -> usize {
    (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) / 2).clamp(1, 4)
}

/// "1:05" or "1:02:03" for a number of seconds.
fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    let (h, m, sec) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") }
}

/// How many days in a row, up to today (or up to yesterday when nothing was dictated today yet),
/// have at least one dictation. `days` may hold repeats, in any order.
fn day_streak(days: &[chrono::NaiveDate], today: chrono::NaiveDate) -> u32 {
    let has = |d: chrono::NaiveDate| days.contains(&d);
    let mut day = if has(today) { today } else { today - chrono::Duration::days(1) };
    let mut streak = 0;
    while has(day) {
        streak += 1;
        day -= chrono::Duration::days(1);
    }
    streak
}

/// Names of the bar positions, in the order of [`BAR_POSITIONS`].
fn bar_position_names(i18n: &I18n) -> Vec<String> {
    ["Bottom center", "Top center", "Bottom left", "Bottom right", "Top left", "Top right"]
        .iter()
        .map(|key| i18n.t(key))
        .collect()
}

/// `text` cut to at most `max` characters, with "…" where it was cut.
fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

/// The end of a long text, cut at a word, for the bar's preview.
fn tail(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    let mut start = chars.len() - max_chars;
    while start < chars.len() && !chars[start].is_whitespace() {
        start += 1;
    }
    format!("…{}", chars[start..].iter().collect::<String>().trim_start())
}

fn strings(items: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(items.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

fn window_handle(window: &slint::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window_handle();
    let handle = handle.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

// ------------------------------------------------------------------ the interface

impl App {
    fn tr(&self, key: &str) -> String {
        self.i18n.borrow().t(key)
    }

    /// Changes the settings, saves them and shares them with the other threads.
    fn update_config(&self, change: impl FnOnce(&mut Config)) -> Config {
        let config = {
            let mut guard = self.shared.config.lock().unwrap();
            change(&mut guard);
            guard.clone()
        };
        if let Err(e) = config.save(&paths::config_file()) {
            log::error!("cannot save settings: {e:#}");
        }
        config
    }

    fn handle(self: &Rc<Self>, event: UiEvent) {
        match event {
            UiEvent::Started => {
                self.bar.set_partial("".into());
                self.set_bar_state(BAR_LISTENING);
                self.refresh_status();
            }
            UiEvent::Stopping => {
                if self.bar.get_state() == BAR_LISTENING {
                    self.set_bar_state(BAR_FINISHING);
                }
            }
            UiEvent::Partial(t) => {
                let had_text = !self.bar.get_partial().is_empty();
                self.bar.set_partial_rtl(i18n::is_rtl_text(&t));
                self.bar.set_partial(tail(&t, 110).into());
                if had_text != !t.is_empty() {
                    self.layout_bar();
                }
            }
            UiEvent::Finished { text, duration_ms, cancelled, uncertain } => {
                self.bar.set_partial("".into());
                if self.bar.get_state() != BAR_ERROR {
                    self.set_bar_state(BAR_IDLE);
                }
                if !cancelled && !text.trim().is_empty() && self.shared.config().history.enabled {
                    self.add_history(text, duration_ms, uncertain);
                }
                self.refresh_status();
            }
            UiEvent::Error(message) => {
                log::error!("{message}");
                self.show_error(&message);
                self.refresh_status();
            }
            UiEvent::ModelLoaded { models, id, languages } => {
                {
                    let mut st = self.state.borrow_mut();
                    st.models = models;
                    st.engine_languages = languages.clone();
                    st.model = ModelState::Ready;
                }
                // Languages remembered for another model do not apply to this one.
                let config = self.update_config(|c| {
                    c.recognition.model = id;
                    c.recognition.languages.retain(|l| languages.contains(l));
                });
                self.apply_session_options(&config);
                self.refresh_settings();
                self.refresh_status();
                self.set_bar_state(BAR_IDLE);
            }
            UiEvent::ModelMissing { models } => {
                {
                    let mut st = self.state.borrow_mut();
                    st.models = models;
                    st.engine_languages.clear();
                    st.model = ModelState::Missing;
                }
                self.refresh_settings();
                self.refresh_status();
                self.show_error("No speech model found");
            }
            UiEvent::ModelFailed { models, message } => {
                log::error!("{message}");
                {
                    let mut st = self.state.borrow_mut();
                    st.models = models;
                    st.engine_languages.clear();
                    st.model = ModelState::Failed(message);
                }
                self.refresh_settings();
                self.refresh_status();
                self.show_error("Could not load the model");
            }
            UiEvent::DownloadProgress { id, percent } => {
                let i18n = self.i18n.borrow();
                let note = i18n
                    .t("Downloading {model}… {percent}%")
                    .replace("{model}", &model_label(&i18n, &id, true))
                    .replace("{percent}", &percent.to_string());
                let mark = if i18n.rtl() { "\u{200F}" } else { "" };
                self.main.set_model_note(format!("{mark}{}", i18n.digits(&note)).into());
            }
            UiEvent::DownloadDone { id } => {
                self.state.borrow_mut().downloading = None;
                self.main.set_model_note("".into());
                self.update_config(|c| c.recognition.model = id);
                self.state.borrow_mut().model = ModelState::Loading;
                self.set_bar_state(BAR_LOADING);
                self.refresh_status();
                load_model(self.shared.clone(), self.dictation.clone());
            }
            UiEvent::DownloadFailed { message } => {
                log::error!("{message}");
                self.state.borrow_mut().downloading = None;
                self.main.set_model_note(format!("{}: {message}", self.tr("Download failed")).into());
                // The list goes back to the model that is actually in use.
                self.apply_selections();
            }
            UiEvent::FileProgress { done, total } => {
                let Some(started) = self.state.borrow().file_started else { return };
                let i18n = self.i18n.borrow();
                let elapsed = started.elapsed().as_secs_f64();
                let status = match total {
                    Some(total) if total > 0.0 => {
                        let fraction = (done / total).min(1.0);
                        self.main.set_file_progress(fraction as f32);
                        let left = if fraction > 0.0 { elapsed / fraction - elapsed } else { 0.0 };
                        i18n.t("{percent}% · {elapsed} elapsed · about {left} left")
                            .replace("{percent}", &format!("{:.0}", fraction * 100.0))
                            .replace("{elapsed}", &clock(elapsed))
                            .replace("{left}", &clock(left))
                    }
                    _ => format!("{} · {}", clock(done), clock(elapsed)),
                };
                self.main.set_file_status(i18n.digits(&status).into());
            }
            UiEvent::FileStage(text) => {
                self.main.set_file_status(self.tr(&text).into());
            }
            UiEvent::FileDone(result) => {
                {
                    let mut st = self.state.borrow_mut();
                    st.file_cancel = None;
                    st.file_started = None;
                }
                self.main.set_file_running(false);
                self.main.set_file_progress(1.0);
                let i18n = self.i18n.borrow();
                let status = i18n
                    .t("Done: {audio} of audio in {took}.")
                    .replace("{audio}", &clock(result.duration as f64))
                    .replace("{took}", &clock(result.took));
                let mut status = i18n.digits(&status);
                if let Some(note) = &result.note {
                    status = format!("{status} {}", i18n.t(note));
                }
                self.main.set_file_status(status.into());
                drop(i18n);
                self.finish_file(*result);
            }
            UiEvent::SpeakerDownload(e) => self.on_speaker_download(e),
            UiEvent::Enroll(e) => self.on_enroll(e),
            UiEvent::FileFailed { message } => {
                {
                    let mut st = self.state.borrow_mut();
                    st.file_cancel = None;
                    st.file_started = None;
                }
                self.main.set_file_running(false);
                self.main.set_file_progress(0.0);
                let text = if message == "cancelled" { self.tr("Cancelled.") } else { message };
                self.main.set_file_status(text.into());
            }
            UiEvent::Tray(tray::TrayAction::Open) => self.open_main(),
            UiEvent::Tray(tray::TrayAction::Quit) => {
                let _ = slint::quit_event_loop();
            }
        }
    }

    fn open_main(&self) {
        let _ = self.main.show();
        self.main.window().set_minimized(false);
        if let Some(handle) = window_handle(self.main.window()) {
            overlay::bring_to_front(handle);
        }
    }

    // ---- floating bar

    fn set_bar_state(&self, state: i32) {
        self.bar.set_state(state);
        self.layout_bar();
    }

    /// Shows a message in the bar for a few seconds.
    fn show_error(self: &Rc<Self>, message: &str) {
        let serial = {
            let mut st = self.state.borrow_mut();
            st.error_serial += 1;
            st.error_serial
        };
        self.bar.set_message(self.tr(message).into());
        self.set_bar_state(BAR_ERROR);
        let app = Rc::downgrade(self);
        slint::Timer::single_shot(Duration::from_secs(5), move || {
            let Some(app) = app.upgrade() else { return };
            if app.state.borrow().error_serial == serial && app.bar.get_state() == BAR_ERROR {
                app.set_bar_state(BAR_IDLE);
            }
        });
    }

    /// Sizes the bar's window to what it shows and keeps it at the screen edge or corner chosen
    /// in the settings. The window grows away from that edge, so the capsule itself stays put.
    fn layout_bar(&self) {
        let Some(handle) = self.state.borrow().bar_handle else { return };
        let config = self.shared.config();
        let position = config.ui.bar_position.as_str();
        let at_top = position.starts_with("top");
        let align = if position.ends_with("left") { 1 } else if position.ends_with("right") { 2 } else { 0 };
        self.bar.set_at_top(at_top);
        self.bar.set_align(align);

        let state = self.bar.get_state();
        let (width, height) = match state {
            BAR_LISTENING | BAR_FINISHING if !self.bar.get_partial().is_empty() => (462.0, 140.0),
            BAR_LISTENING | BAR_FINISHING => (266.0, 54.0),
            BAR_LOADING => (204.0, 38.0),
            BAR_ERROR => (420.0, 38.0),
            _ if self.bar.get_hovered() => (400.0, 76.0),
            // Room around the thin capsule makes it easy to reach with the mouse.
            _ => (72.0, 20.0),
        };
        let visible = state != BAR_IDLE || config.ui.show_bar;
        let scale = self.bar.window().scale_factor();
        let (w, h) = ((width * scale).round() as i32, (height * scale).round() as i32);
        let (ax, ay, aw, ah) = overlay::work_area();
        let margin = (if at_top { 6.0 } else { 10.0 } * scale).round() as i32;
        let side = (16.0 * scale).round() as i32;
        let x = match align {
            1 => ax + side,
            2 => ax + aw - w - side,
            _ => ax + (aw - w) / 2,
        };
        let y = if at_top { ay + margin } else { ay + ah - h - margin };
        let serial = {
            let mut st = self.state.borrow_mut();
            st.layout_serial += 1;
            st.layout_serial
        };
        // Growing: the window grows at once and the capsule animates inside it. Shrinking: the
        // capsule animates first, then the window follows, so the animation is not cut off.
        let shrinking = matches!(self.state.borrow().bar_rect, Some((_, _, cw, ch)) if w < cw || h < ch);
        if shrinking && visible {
            slint::Timer::single_shot(Duration::from_millis(200), move || {
                let Some(app) = APP.with(|a| a.borrow().clone()) else { return };
                if app.state.borrow().layout_serial == serial {
                    overlay::place(handle, x, y, w, h);
                    app.state.borrow_mut().bar_rect = Some((x, y, w, h));
                }
            });
        } else {
            overlay::place(handle, x, y, w, h);
            self.state.borrow_mut().bar_rect = visible.then_some((x, y, w, h));
        }
        overlay::set_visible(handle, visible);
        if !visible {
            self.state.borrow_mut().bar_rect = None;
        }
    }

    /// Grows the idle bar while the mouse is over it and shrinks it again when the mouse leaves.
    fn track_hover(&self) {
        let idle = self.bar.get_state() == BAR_IDLE;
        let rect = self.state.borrow().bar_rect;
        let inside = match rect {
            Some((x, y, w, h)) if idle => {
                let (cx, cy) = dicte_platform::cursor_pos();
                cx >= x && cx < x + w && cy >= y && cy < y + h
            }
            _ => false,
        };
        if inside != self.bar.get_hovered() {
            self.bar.set_hovered(inside);
            self.layout_bar();
        }
    }

    fn bar_language_label(&self) -> String {
        let config = self.shared.config();
        let st = self.state.borrow();
        match config.recognition.languages.first() {
            Some(code) => code.to_uppercase(),
            None if st.engine_languages.len() == 1 => st.engine_languages[0].to_uppercase(),
            None if st.engine_languages.is_empty() => String::new(),
            None => "AUTO".into(),
        }
    }

    /// The bar's language chip: automatic, then each language of the model in turn.
    fn cycle_language(&self) {
        let languages = self.state.borrow().engine_languages.clone();
        if languages.len() < 2 {
            return;
        }
        let config = self.update_config(|c| {
            let next = match c.recognition.languages.first() {
                None => Some(languages[0].clone()),
                Some(current) => languages.iter().position(|l| l == current).and_then(|i| languages.get(i + 1)).cloned(),
            };
            c.recognition.languages = next.into_iter().collect();
        });
        self.apply_session_options(&config);
        self.refresh_settings();
    }

    fn apply_session_options(&self, config: &Config) {
        {
            let mut lexicon = self.lexicon.borrow_mut();
            for k in config.all_keywords() {
                lexicon.add_known(&k);
            }
        }
        self.dictation.set_options(
            SessionOptions {
                languages: config.recognition.languages.clone(),
                keywords: config.all_keywords(),
                keyword_weight: dicte_core::engine::keyword_weight(config.recognition.keyword_strength),
            },
            config.audio.input_device.clone(),
        );
    }

    // ---- main window

    fn refresh_status(&self) {
        let config = self.shared.config();
        let keys = keys::describe(&config.hotkey.keys);
        let model = self.state.borrow().model.clone();
        let (kind, title, body) = if self.shared.dictating.load(Ordering::SeqCst) {
            (1, self.tr("Listening…"), self.tr("Your words appear where the cursor is."))
        } else {
            match model {
                ModelState::Loading => (2, self.tr("Loading model…"), self.tr("Loading the speech model, one moment.")),
                ModelState::Missing => (
                    3,
                    self.tr("No speech model found"),
                    self.tr("Put a model file (for example en-fa.tzf.gz) and silero_vad.onnx.gz in the models folder, then restart Dicte."),
                ),
                ModelState::Failed(message) => (3, self.tr("Could not load the model"), message),
                ModelState::Ready => {
                    let hint = match config.hotkey.mode {
                        HotkeyMode::Hold => self.tr("Hold {keys} and speak. The text is typed wherever your cursor is."),
                        HotkeyMode::Toggle => {
                            self.tr("Press {keys}, speak, then press it again. The text is typed wherever your cursor is.")
                        }
                    };
                    (0, self.tr("Ready"), hint.replace("{keys}", &keys))
                }
            }
        };
        // The bar's hover hint, split around the keys so they can be highlighted.
        let template = match config.hotkey.mode {
            HotkeyMode::Hold => self.tr("Click or hold {keys} to start dictating"),
            HotkeyMode::Toggle => self.tr("Click or press {keys} to start dictating"),
        };
        let (before, after) = template.split_once("{keys}").unwrap_or((template.as_str(), ""));
        self.bar.set_hint_before(before.trim().into());
        self.bar.set_hint_keys(keys.clone().into());
        self.bar.set_hint_after(after.trim().into());

        // A sentence that starts with Latin key names would otherwise be laid out left to right.
        let body = if self.i18n.borrow().rtl() { format!("\u{200F}{body}") } else { body };
        self.main.set_status_kind(kind);
        self.main.set_status_title(title.into());
        self.main.set_status_text(body.into());
    }

    fn refresh_history(&self) {
        let Some(history) = &self.history else { return };
        let i18n = self.i18n.borrow();
        let search = self.state.borrow().search.clone();
        let today = chrono::Local::now().date_naive();
        let local = |ts: i64| chrono::DateTime::from_timestamp(ts, 0).map(|t| t.with_timezone(&chrono::Local));
        let day_name = |date: chrono::NaiveDate| match (today - date).num_days() {
            0 => i18n.t("Today"),
            1 => i18n.t("Yesterday"),
            _ if i18n.rtl() => i18n.digits(&date.format("%Y/%m/%d").to_string()),
            _ => date.format("%B %-d, %Y").to_string(),
        };
        let mut previous_day = None;
        let items: Vec<HistoryItem> = history
            .list(&search, 300)
            .unwrap_or_default()
            .into_iter()
            .map(|e| {
                let when = local(e.timestamp);
                // A heading above the first (newest) dictation of each day.
                let date = when.map(|t| t.date_naive());
                let day = if date != previous_day { date.map(day_name).unwrap_or_default() } else { String::new() };
                previous_day = date;
                let time = when.map(|t| i18n.digits(&t.format("%H:%M").to_string())).unwrap_or_default();
                let mut meta = Vec::new();
                if !e.app.is_empty() {
                    meta.push(e.app.trim_end_matches(".exe").to_string());
                }
                if !e.language.is_empty() {
                    meta.push(e.language.to_uppercase());
                }
                meta.push(format!("{} {}", (e.duration_ms as f64 / 1000.0).round() as i64, i18n.t("s")));
                let unsure = if e.uncertain.is_empty() {
                    String::new()
                } else {
                    let lexicon = self.lexicon.borrow();
                    let suggest = self.shared.config().writing.suggestions;
                    let marked: Vec<String> = e
                        .uncertain
                        .iter()
                        .map(|w| match lexicon.suggest(w).filter(|_| suggest) {
                            Some(s) => format!("{w} ({s}?)"),
                            None => w.clone(),
                        })
                        .collect();
                    format!("{}: {}", i18n.t("Check"), marked.join(if i18n.rtl() { "، " } else { ", " }))
                };
                HistoryItem {
                    id: e.id as i32,
                    unsure: unsure.into(),
                    day: day.to_uppercase().into(),
                    time: time.into(),
                    rtl: i18n::is_rtl_text(&e.text),
                    text: e.text.into(),
                    // In a right-to-left interface a mark on each side of the separator keeps
                    // numbers and Latin names from being reordered into one left-to-right run.
                    meta: i18n.digits(&meta.join(if i18n.rtl() { "  \u{200F}·\u{200F}  " } else { "  ·  " })).into(),
                }
            })
            .collect();
        self.main.set_history(ModelRc::new(VecModel::from(items)));
        // Words often marked uncertain, offered as keywords.
        let config = self.shared.config();
        let known = config.all_keywords();
        let suggested: Vec<String> = history
            .uncertain_counts()
            .unwrap_or_default()
            .into_iter()
            .filter(|(w, n)| {
                *n >= 2
                    && w.chars().count() >= 3
                    && !known.iter().any(|k| k.eq_ignore_ascii_case(w))
                    && !config.learning.dismissed_keywords.iter().any(|k| k.eq_ignore_ascii_case(w))
            })
            .map(|(w, _)| w)
            .take(8)
            .collect();
        self.main.set_keyword_suggestions(strings(suggested));
        let (_, words, ms) = history.totals().unwrap_or_default();
        let wpm = if ms > 0 { (words as f64 / (ms as f64 / 60_000.0)).round() as i64 } else { 0 };
        let days: Vec<chrono::NaiveDate> =
            history.timestamps().unwrap_or_default().into_iter().filter_map(|ts| local(ts).map(|t| t.date_naive())).collect();
        self.main.set_stat_words(i18n.digits(&words.to_string()).into());
        self.main.set_stat_wpm(i18n.digits(&wpm.to_string()).into());
        self.main.set_stat_streak(i18n.digits(&day_streak(&days, today).to_string()).into());
    }

    fn add_history(&self, text: String, duration_ms: u64, uncertain: Vec<String>) {
        let Some(history) = &self.history else { return };
        let target = self.shared.target.lock().unwrap().clone();
        let config = self.shared.config();
        // The language the recogniser reported switching to, else the one chosen in the
        // settings, else (automatic, no switch reported) judged from the script of the text.
        let mut language = self.shared.language.lock().unwrap().clone();
        if language.is_empty() {
            language = config.recognition.languages.first().cloned().unwrap_or_default();
        }
        if language.is_empty() {
            let persian = dicte_text::is_persian_text(&text);
            let st = self.state.borrow();
            language = st.engine_languages.iter().find(|l| (l.as_str() == "fa") == persian).cloned().unwrap_or_default();
        }
        let entry = NewEntry {
            timestamp: chrono::Utc::now().timestamp(),
            text,
            app: target.exe,
            window_title: target.window_title,
            language,
            duration_ms: duration_ms as i64,
            model: config.recognition.model,
            uncertain,
        };
        self.lexicon.borrow_mut().learn_text(&entry.text);
        if let Err(e) = history.add(&entry) {
            log::error!("cannot store the dictation: {e:#}");
        }
        self.refresh_history();
    }

    /// Builds the vocabulary from everything the user dictated or corrected, the words learned
    /// from their text files, the keywords and the dictionary.
    fn rebuild_lexicon(&self) {
        let config = self.shared.config();
        let mut lexicon = dicte_text::Lexicon::new(2);
        if let Some(history) = &self.history {
            for text in history.all_texts().unwrap_or_default() {
                lexicon.learn_text(&text);
            }
        }
        if let Ok(saved) = std::fs::read_to_string(paths::vocabulary_file()) {
            for line in saved.lines() {
                if let Some((word, count)) = line.split_once('\t') {
                    for _ in 0..count.trim().parse::<u32>().unwrap_or(1).min(50) {
                        lexicon.learn_text(word);
                    }
                }
            }
        }
        for k in config.all_keywords() {
            lexicon.add_known(&k);
        }
        log::info!("vocabulary: {} words", lexicon.len());
        *self.lexicon.borrow_mut() = lexicon;
    }

    /// Learns the words of text files the user picks (their own writing): saved in the data
    /// folder, so they count from then on.
    fn learn_from_files(&self) {
        let Some(files) = rfd::FileDialog::new()
            .set_title(self.tr("Learn words from your texts"))
            .add_filter(self.tr("Text"), &["txt", "md"])
            .pick_files()
        else {
            return;
        };
        let mut counts: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        if let Ok(saved) = std::fs::read_to_string(paths::vocabulary_file()) {
            for line in saved.lines() {
                if let Some((w, n)) = line.split_once('\t') {
                    counts.insert(w.to_string(), n.trim().parse().unwrap_or(1));
                }
            }
        }
        let before = counts.len();
        for file in &files {
            let Ok(text) = std::fs::read_to_string(file) else { continue };
            let text = dicte_text::normalize(&text, &self.shared.config().writing.options());
            for w in dicte_text::words(&text) {
                *counts.entry(w.to_string()).or_insert(0) += 1;
            }
        }
        let mut lines: Vec<(String, u32)> = counts.into_iter().collect();
        lines.sort_by(|a, b| b.1.cmp(&a.1));
        lines.truncate(50_000);
        let body: String = lines.iter().map(|(w, n)| format!("{w}\t{n}\n")).collect();
        let _ = std::fs::create_dir_all(paths::data_dir());
        let note = match std::fs::write(paths::vocabulary_file(), body) {
            Ok(()) => {
                self.rebuild_lexicon();
                let i18n = self.i18n.borrow();
                i18n.digits(&i18n.t("{new} new words learned; {total} in your vocabulary.").replace("{new}", &(lines.len().saturating_sub(before)).to_string()).replace("{total}", &self.lexicon.borrow().len().to_string()))
            }
            Err(e) => format!("{e:#}"),
        };
        self.main.set_vocabulary_note(note.into());
    }

    /// Shows the first correction waiting to be offered as a dictionary rule, or hides the offer.
    fn show_suggestion(&self) {
        let first = self.state.borrow().suggestions.first().cloned();
        let (from, to) = first.unwrap_or_default();
        self.main.set_suggestion_from(from.into());
        self.main.set_suggestion_to(to.into());
    }

    /// The user corrected a dictation: save it and offer what changed as dictionary rules.
    fn edit_entry(&self, id: i64, text: String) {
        let Some(history) = &self.history else { return };
        let text = text::tidy(&text);
        let Ok(before) = history.text(id) else { return };
        if text.is_empty() || text == before {
            return;
        }
        if let Err(e) = history.update_text(id, &text) {
            log::error!("cannot save the correction: {e:#}");
            return;
        }
        // what the user wrote themselves is known straight away
        self.lexicon.borrow_mut().add_known(&text);
        let config = self.shared.config();
        let fresh: Vec<(String, String)> = text::corrections(&before, &text)
            .into_iter()
            .filter(|(from, to)| {
                let same = |r: &Replacement| r.from.eq_ignore_ascii_case(from) && r.to == *to;
                !config.replacements.iter().any(|r| same(r)) && !config.learning.rejected_rules.iter().any(|r| same(r))
            })
            .collect();
        {
            let mut st = self.state.borrow_mut();
            for s in fresh {
                if !st.suggestions.contains(&s) {
                    st.suggestions.push(s);
                }
            }
        }
        self.show_suggestion();
        self.refresh_history();
    }

    /// The answer to a correction offer: 0 add the rule, 1 not now, 2 never.
    fn answer_suggestion(&self, answer: i32) {
        let first = {
            let mut st = self.state.borrow_mut();
            if st.suggestions.is_empty() {
                None
            } else {
                Some(st.suggestions.remove(0))
            }
        };
        if let Some((from, to)) = first {
            let rule = Replacement { from, to };
            match answer {
                0 => {
                    let config = self.update_config(|c| c.replacements.push(rule));
                    self.apply_session_options(&config);
                    self.refresh_rules();
                }
                2 => {
                    self.update_config(|c| c.learning.rejected_rules.push(rule));
                }
                _ => {}
            }
        }
        self.show_suggestion();
    }

    fn refresh_rules(&self) {
        let rules: Vec<RuleItem> = self
            .shared
            .config()
            .replacements
            .into_iter()
            .map(|r| RuleItem { from: r.from.into(), to: r.to.into() })
            .collect();
        self.main.set_rules(ModelRc::new(VecModel::from(rules)));
        self.main.set_keywords(strings(self.shared.config().recognition.keywords));
    }

    /// Fills the settings page (and the bar's language chip) from the current settings.
    fn refresh_settings(&self) {
        let config = self.shared.config();
        let i18n = self.i18n.borrow();
        let mut st = self.state.borrow_mut();
        let m = &self.main;

        m.set_ui_languages(strings(i18n.locales().iter().map(|l| l.name.clone())));
        m.set_ui_language_index(i18n.current_index() as i32);
        m.set_theme_index(match config.ui.theme.as_str() {
            "dark" => 1,
            "light" => 2,
            _ => 0,
        });
        m.set_show_bar(config.ui.show_bar);
        m.set_start_with_system(config.ui.start_with_system);
        m.set_bar_positions(strings(bar_position_names(&i18n)));
        m.set_bar_position_index(BAR_POSITIONS.iter().position(|p| *p == config.ui.bar_position).unwrap_or(0) as i32);

        let mut shortcuts = keys::presets();
        if !shortcuts.contains(&config.hotkey.keys) {
            shortcuts.insert(0, config.hotkey.keys.clone());
        }
        m.set_shortcuts(strings(shortcuts.iter().map(|k| keys::describe(k))));
        m.set_shortcut_index(shortcuts.iter().position(|k| *k == config.hotkey.keys).unwrap_or(0) as i32);
        st.shortcuts = shortcuts;
        m.set_mode_index(if config.hotkey.mode == HotkeyMode::Hold { 0 } else { 1 });

        // Installed models first, then the ones that can be downloaded.
        let mut rows: Vec<(String, bool)> = st.models.iter().map(|x| (x.id.clone(), true)).collect();
        for entry in dicte_engine_tinyasr::CATALOG {
            if !rows.iter().any(|(id, _)| id == entry.id) {
                rows.push((entry.id.to_string(), false));
            }
        }
        m.set_models(strings(rows.iter().map(|(id, installed)| model_label(&i18n, id, *installed))));
        m.set_model_index(rows.iter().position(|(id, _)| *id == config.recognition.model).unwrap_or(0) as i32);
        st.model_rows = rows;

        let mut languages = vec![i18n.t("Automatic")];
        languages.extend(st.engine_languages.iter().map(|code| {
            // A regional variant keeps its tag so the entries can be told apart: "Arabic (EG)".
            let name = i18n.t(language_name(code));
            match code.split_once(['-', '_']) {
                Some((_, variant)) => format!("{name} ({variant})"),
                None => name,
            }
        }));
        m.set_rec_languages(strings(languages.clone()));
        let selected = config.recognition.languages.first().and_then(|c| st.engine_languages.iter().position(|l| l == c));
        m.set_rec_language_index(selected.map_or(0, |i| i as i32 + 1));
        // Files: the same list, "automatic" warned about (slower, may miss short quiet parts).
        let mut file_languages = languages.clone();
        file_languages[0] = i18n.t("Automatic (slower)");
        m.set_file_languages(strings(file_languages));
        m.set_file_language_index(config.files.language_index(&st.engine_languages, &config.recognition.languages) as i32);

        let mut mics = vec![i18n.t("System default")];
        // Device names can be long ("Microphone Array (Intel® Smart Sound Technology for Digital
        // Microphones)"); the list keeps them short enough to fit, the setting keeps the full name.
        mics.extend(st.mics.iter().map(|name| ellipsize(name, 38)));
        m.set_mics(strings(mics));
        let mic = st.mics.iter().position(|n| *n == config.audio.input_device);
        m.set_mic_index(mic.map_or(0, |i| i as i32 + 1));

        m.set_keyword_strength(config.recognition.keyword_strength.min(3) as i32);
        m.set_method_index(if config.output.method == InsertMethod::Type { 0 } else { 1 });
        m.set_live(config.output.live);
        m.set_trailing_space(config.output.trailing_space);
        m.set_history_enabled(config.history.enabled);
        m.set_verb_zwnj(config.writing.verb_zwnj);
        m.set_suffix_zwnj(config.writing.suffix_zwnj);
        m.set_persian_punctuation(config.writing.persian_punctuation);
        m.set_persian_digits(config.writing.persian_digits);
        m.set_suggestions(config.writing.suggestions);
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        let choices: Vec<usize> = [1, 2, 4, 8].into_iter().filter(|&w| w == 1 || w <= cores).collect();
        let workers = if config.files.workers == 0 { default_workers() } else { config.files.workers };
        m.set_worker_options(strings(choices.iter().map(|w| i18n.digits(&w.to_string()))));
        m.set_worker_index(choices.iter().rposition(|&w| w <= workers).unwrap_or(0) as i32);
        st.worker_choices = choices;
        m.set_file_timestamps(config.files.timestamps);
        m.set_file_marks(config.files.mark_uncertain);
        m.set_file_speakers(config.files.speakers);
        drop(st);
        drop(i18n);
        self.bar.set_lang(self.bar_language_label().into());
        // A drop-down goes back to its first entry when its list is replaced, and does so after
        // this function returns; select the right entries again once it has.
        // (It does so when it next processes its own change notifications, which can be a few
        // frames away, hence the second, later pass.)
        for delay in [1, 250] {
            slint::Timer::single_shot(Duration::from_millis(delay), || {
                if let Some(app) = APP.with(|a| a.borrow().clone()) {
                    app.apply_selections();
                }
            });
        }
    }

    /// Points every drop-down of the settings page at the current setting.
    fn apply_selections(&self) {
        let config = self.shared.config();
        let st = self.state.borrow();
        let m = &self.main;
        m.set_ui_language_index(self.i18n.borrow().current_index() as i32);
        m.set_bar_position_index(BAR_POSITIONS.iter().position(|p| *p == config.ui.bar_position).unwrap_or(0) as i32);
        m.set_shortcut_index(st.shortcuts.iter().position(|k| *k == config.hotkey.keys).unwrap_or(0) as i32);
        m.set_model_index(st.model_rows.iter().position(|(id, _)| *id == config.recognition.model).unwrap_or(0) as i32);
        let language = config.recognition.languages.first().and_then(|c| st.engine_languages.iter().position(|l| l == c));
        m.set_rec_language_index(language.map_or(0, |i| i as i32 + 1));
        let mic = st.mics.iter().position(|n| *n == config.audio.input_device);
        m.set_mic_index(mic.map_or(0, |i| i as i32 + 1));
    }

    fn apply_theme(&self) {
        let dark = match self.shared.config().ui.theme.as_str() {
            "dark" => true,
            "light" => false,
            _ => dicte_platform::system_prefers_dark(),
        };
        self.main.global::<Theme>().set_dark(dark);
        self.main.invoke_set_dark(dark);
    }

    /// Makes every text pick up the selected interface language.
    fn apply_language(&self) {
        let rev = {
            let mut st = self.state.borrow_mut();
            st.rev += 1;
            st.rev
        };
        let rtl = self.i18n.borrow().rtl();
        self.main.global::<Tr>().set_rtl(rtl);
        self.main.global::<Tr>().set_rev(rev);
        self.bar.global::<Tr>().set_rtl(rtl);
        self.bar.global::<Tr>().set_rev(rev);
        if let Some(tray) = self.tray.borrow().as_ref() {
            tray.set_labels(&self.tr("Open Dicte"), &self.tr("Quit"));
        }
        self.refresh_settings();
        self.refresh_status();
        self.refresh_history();
        self.refresh_transcripts();
        self.refresh_voice();
        self.render_transcript();
    }

    fn setting_changed(self: &Rc<Self>, key: &str, value: i32) {
        let index = value.max(0) as usize;
        let on = value != 0;
        match key {
            "ui-language" => {
                let code = self.i18n.borrow().locales().get(index).map(|l| l.code.clone()).unwrap_or_default();
                self.i18n.borrow_mut().select(&code);
                self.update_config(|c| c.ui.language = code);
                self.apply_language();
            }
            "theme" => {
                self.update_config(|c| c.ui.theme = ["system", "dark", "light"][index.min(2)].into());
                self.apply_theme();
            }
            "show-bar" => {
                self.update_config(|c| c.ui.show_bar = on);
                self.layout_bar();
            }
            "start-with-system" => {
                if let Err(e) = autostart::set(on) {
                    log::error!("{e:#}");
                    self.main.set_start_with_system(!on);
                    self.show_error(&format!("{e:#}"));
                    return;
                }
                self.update_config(|c| c.ui.start_with_system = on);
            }
            "bar-position" => {
                let position = BAR_POSITIONS.get(index).copied().unwrap_or("bottom");
                self.update_config(|c| c.ui.bar_position = position.into());
                self.layout_bar();
            }
            "shortcut" => {
                let Some(keys) = self.state.borrow().shortcuts.get(index).cloned() else { return };
                Hotkey::set_keys_global(&keys);
                self.update_config(|c| c.hotkey.keys = keys);
                self.refresh_status();
            }
            "mode" => {
                self.update_config(|c| c.hotkey.mode = if index == 0 { HotkeyMode::Hold } else { HotkeyMode::Toggle });
                self.refresh_status();
            }
            "model" => {
                let Some((id, installed)) = self.state.borrow().model_rows.get(index).cloned() else { return };
                if !installed {
                    self.start_download(id);
                    return;
                }
                if id == self.shared.config().recognition.model {
                    return;
                }
                self.update_config(|c| c.recognition.model = id);
                self.state.borrow_mut().model = ModelState::Loading;
                self.set_bar_state(BAR_LOADING);
                self.refresh_status();
                load_model(self.shared.clone(), self.dictation.clone());
            }
            "rec-language" => {
                let code = index.checked_sub(1).and_then(|i| self.state.borrow().engine_languages.get(i).cloned());
                let config = self.update_config(|c| c.recognition.languages = code.into_iter().collect());
                self.apply_session_options(&config);
                self.bar.set_lang(self.bar_language_label().into());
            }
            "mic" => {
                let name = index.checked_sub(1).and_then(|i| self.state.borrow().mics.get(i).cloned());
                let config = self.update_config(|c| c.audio.input_device = name.unwrap_or_default());
                self.apply_session_options(&config);
            }
            "method" => {
                self.update_config(|c| c.output.method = if index == 0 { InsertMethod::Type } else { InsertMethod::Paste });
            }
            "live" => {
                self.update_config(|c| c.output.live = on);
            }
            "trailing-space" => {
                self.update_config(|c| c.output.trailing_space = on);
            }
            "history-enabled" => {
                self.update_config(|c| c.history.enabled = on);
            }
            "keyword-strength" => {
                let config = self.update_config(|c| c.recognition.keyword_strength = index.min(3) as u8);
                self.apply_session_options(&config);
            }
            "verb-zwnj" => {
                self.update_config(|c| c.writing.verb_zwnj = on);
            }
            "suffix-zwnj" => {
                self.update_config(|c| c.writing.suffix_zwnj = on);
            }
            "persian-punctuation" => {
                self.update_config(|c| c.writing.persian_punctuation = on);
            }
            "persian-digits" => {
                self.update_config(|c| c.writing.persian_digits = on);
            }
            "file-workers" => {
                let workers = self.state.borrow().worker_choices.get(index).copied().unwrap_or(1);
                self.update_config(|c| c.files.workers = workers);
            }
            "file-timestamps" => {
                self.update_config(|c| c.files.timestamps = on);
                self.render_transcript();
            }
            "file-marks" => {
                self.update_config(|c| c.files.mark_uncertain = on);
                self.render_transcript();
            }
            "file-speakers" => {
                self.update_config(|c| c.files.speakers = on);
            }
            "file-language" => {
                let code = index.checked_sub(1).and_then(|i| self.state.borrow().engine_languages.get(i).cloned());
                self.update_config(|c| c.files.language = Some(code.unwrap_or_default()));
            }
            "only-mine" => {
                self.update_config(|c| c.voice.only_mine = index.min(2) as u8);
                if index > 0 && voice::load_voiceprint().is_none() && self.speaker_models().is_some() {
                    self.record_voice();
                }
                self.apply_voice_filter();
                self.refresh_voice();
            }
            "suggestions" => {
                self.update_config(|c| c.writing.suggestions = on);
                self.refresh_history();
            }
            other => log::warn!("unknown setting {other}"),
        }
    }

    /// Saves the settings and dictionary to a file the user picks.
    fn export_settings(&self) {
        let date = chrono::Local::now().format("%Y-%m-%d");
        let Some(path) = rfd::FileDialog::new()
            .set_title(self.tr("Dicte settings"))
            .set_file_name(format!("dicte-settings-{date}.toml"))
            .add_filter(self.tr("Dicte settings"), &["toml"])
            .save_file()
        else {
            return;
        };
        let header = format!("# Dicte settings, exported {date}. Import them under Settings > Backup.\n\n");
        let result = self.shared.config().to_toml().and_then(|text| Ok(std::fs::write(&path, header + &text)?));
        let note = match result {
            Ok(()) => self.tr("Settings saved to {file}").replace("{file}", &path.display().to_string()),
            Err(e) => format!("{}: {e:#}", self.tr("Could not save the settings")),
        };
        self.main.set_backup_note(note.into());
    }

    /// Loads settings and dictionary from a file the user picks and applies them at once.
    fn import_settings(self: &Rc<Self>) {
        let Some(path) = rfd::FileDialog::new()
            .set_title(self.tr("Dicte settings"))
            .add_filter(self.tr("Dicte settings"), &["toml"])
            .pick_file()
        else {
            return;
        };
        let file = path.display().to_string();
        let loaded = std::fs::read_to_string(&path).map_err(anyhow::Error::from).and_then(|text| Config::from_toml(&text));
        match loaded {
            Ok(config) => {
                self.apply_config(config);
                self.main.set_backup_note(self.tr("Settings loaded from {file}").replace("{file}", &file).into());
            }
            Err(e) => {
                self.main.set_backup_note(format!("{}: {e:#}", self.tr("Could not load {file}").replace("{file}", &file)).into());
            }
        }
    }

    /// Replaces every setting at once (after an import) and brings everything in line with them.
    fn apply_config(self: &Rc<Self>, config: Config) {
        let previous = self.shared.config();
        self.update_config(|c| *c = config.clone());
        self.i18n.borrow_mut().select(&config.ui.language);
        self.apply_theme();
        self.apply_language();
        Hotkey::set_keys_global(&config.hotkey.keys);
        self.refresh_rules();
        self.apply_session_options(&config);
        if let Err(e) = autostart::set(config.ui.start_with_system) {
            log::error!("{e:#}");
        }
        self.layout_bar();
        if config.recognition.model != previous.recognition.model {
            self.state.borrow_mut().model = ModelState::Loading;
            self.set_bar_state(BAR_LOADING);
            self.refresh_status();
            load_model(self.shared.clone(), self.dictation.clone());
        }
    }

    // ---- transcribing a file

    fn choose_file(&self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title(self.tr("Transcribe a file"))
            .add_filter(self.tr("Audio files"), dicte_core::files::AUDIO_EXTENSIONS)
            .pick_file()
        else {
            return;
        };
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) as f64 / 1_048_576.0;
        let mut info = format!("{size:.1} MB");
        if let Some(seconds) = dicte_core::files::duration(&path) {
            info = format!("{} · {info}", clock(seconds));
        }
        self.main.set_file_name(name.into());
        self.main.set_file_info(self.i18n.borrow().digits(&info).into());
        self.main.set_file_status("".into());
        self.main.set_file_progress(0.0);
        self.state.borrow_mut().file_path = Some(path);
    }

    fn start_file(&self) {
        let Some(path) = self.state.borrow().file_path.clone() else {
            self.choose_file();
            return;
        };
        if self.state.borrow().file_cancel.is_some() {
            return;
        }
        let config = self.shared.config();
        let dirs = paths::model_dirs();
        let models = dicte_engine_tinyasr::discover(&dirs);
        let Some(model) = models.iter().find(|m| m.id == config.recognition.model).or(dicte_engine_tinyasr::default_model(&models)).cloned() else {
            self.main.set_file_status(self.tr("No speech model found").into());
            return;
        };
        let mut options = SessionOptions {
            languages: Vec::new(),
            keywords: config.all_keywords(),
            keyword_weight: dicte_core::engine::keyword_weight(config.recognition.keyword_strength),
        };
        let (files, dictation_languages) = (config.files.clone(), config.recognition.languages.clone());
        let workers = if config.files.workers == 0 { default_workers() } else { config.files.workers };
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut st = self.state.borrow_mut();
            st.file_cancel = Some(cancel.clone());
            st.file_started = Some(std::time::Instant::now());
        }
        // Speakers: the models, and the user's voice to find them among the speakers.
        let speakers = if config.files.speakers { dicte_core::speaker::find_models(&dirs) } else { None };
        let me = speakers.as_ref().and_then(|_| self.voice_model().zip(voice::load_voiceprint()));
        self.main.set_file_running(true);
        self.main.set_file_progress(0.0);
        self.main.set_file_status(self.tr("Loading the speech model…").into());
        std::thread::Builder::new()
            .name("dicte-file".into())
            .spawn(move || {
                let started = std::time::Instant::now();
                // One recognition thread per worker: the workers are the parallelism.
                let result = TinyAsrEngine::load(&model, &dirs, 1).and_then(|engine| {
                    // files have their own language (by default one, not automatic)
                    options.languages = files.languages(&engine.languages(), &dictation_languages);
                    log::info!("transcribing {} in {:?}", path.display(), options.languages);
                    post(UiEvent::FileProgress { done: 0.0, total: dicte_core::files::duration(&path) });
                    dicte_core::files::transcribe_file(&engine, &path, &options, workers, &cancel, &|done, total| {
                        post(UiEvent::FileProgress { done, total })
                    })
                });
                let segments = match result {
                    Ok(s) => s,
                    Err(e) => return post(UiEvent::FileFailed { message: format!("{e:#}") }),
                };
                let mut note = None;
                let found = speakers.and_then(|dir| {
                    post(UiEvent::FileStage("Telling the speakers apart…".into()));
                    let found = dicte_core::files::decode_all(&path, &cancel).and_then(|pcm| {
                        dicte_core::speaker::diarize(&dir, &pcm, me.as_ref().map(|(m, v)| (m.as_ref(), v)))
                    });
                    match found {
                        Ok(s) => Some(s),
                        Err(e) => {
                            log::error!("speakers: {e:#}");
                            note = Some("The speakers could not be told apart.".to_string());
                            None
                        }
                    }
                });
                if cancel.load(Ordering::Relaxed) {
                    return post(UiEvent::FileFailed { message: "cancelled".into() });
                }
                let duration = dicte_core::files::duration(&path).map(|d| d as f32).unwrap_or_else(|| segments.last().map_or(0.0, |s| s.end));
                post(UiEvent::FileDone(Box::new(transcripts::FileResult {
                    path,
                    segments,
                    speakers: found,
                    duration,
                    took: started.elapsed().as_secs_f64(),
                    note,
                })));
            })
            .ok();
    }

    fn cancel_file(&self) {
        if let Some(cancel) = &self.state.borrow().file_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Fetches a catalog model in the background; it is loaded when the download finishes.
    fn start_download(&self, id: String) {
        if self.state.borrow().downloading.is_some() {
            self.apply_selections();
            return;
        }
        self.state.borrow_mut().downloading = Some(id.clone());
        post(UiEvent::DownloadProgress { id: id.clone(), percent: 0 });
        std::thread::spawn(move || {
            let mut last = 0;
            let result = dicte_engine_tinyasr::download(&id, &paths::default_models_dir(), &mut |received, total| {
                let percent = (received * 100 / total.max(1)) as u32;
                if percent != last {
                    last = percent;
                    post(UiEvent::DownloadProgress { id: id.clone(), percent });
                }
            });
            match result {
                Ok(_) => post(UiEvent::DownloadDone { id }),
                Err(e) => post(UiEvent::DownloadFailed { message: format!("{e:#}") }),
            }
        });
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        macro_rules! with_app {
            (|$app:ident $(, $arg:ident)*| $body:block) => {{
                let weak = weak.clone();
                move |$($arg),*| {
                    if let Some($app) = weak.upgrade() $body
                }
            }};
        }

        for tr in [self.main.global::<Tr>(), self.bar.global::<Tr>()] {
            let i18n = self.i18n.clone();
            tr.on_lookup(move |key, _| i18n.borrow().t(&key).into());
        }

        let m = &self.main;
        m.on_changed(with_app!(|app, key, value| { app.setting_changed(&key, value) }));
        m.on_search_changed(with_app!(|app, query| {
            app.state.borrow_mut().search = query.to_string();
            app.refresh_history();
        }));
        m.on_copy_entry(with_app!(|app, id| {
            let Some(history) = &app.history else { return };
            if let Some(e) = history.list("", 100_000).unwrap_or_default().into_iter().find(|e| e.id == id as i64) {
                let _ = dicte_platform::copy_to_clipboard(&e.text);
            }
        }));
        m.on_delete_entry(with_app!(|app, id| {
            if let Some(history) = &app.history {
                let _ = history.delete(id as i64);
            }
            app.refresh_history();
        }));
        m.on_clear_history(with_app!(|app| {
            if let Some(history) = &app.history {
                let _ = history.clear();
            }
            app.refresh_history();
        }));
        m.on_add_rule(with_app!(|app, from, to| {
            let rule = Replacement { from: from.trim().to_string(), to: to.trim().to_string() };
            if !rule.from.is_empty() && !rule.to.is_empty() {
                let config = app.update_config(|c| c.replacements.push(rule));
                app.apply_session_options(&config);
                app.refresh_rules();
            }
        }));
        m.on_delete_rule(with_app!(|app, index| {
            let config = app.update_config(|c| {
                if (index as usize) < c.replacements.len() {
                    c.replacements.remove(index as usize);
                }
            });
            app.apply_session_options(&config);
            app.refresh_rules();
        }));
        m.on_edit_entry(with_app!(|app, id, text| { app.edit_entry(id as i64, text.to_string()) }));
        m.on_suggestion_answer(with_app!(|app, answer| { app.answer_suggestion(answer) }));
        m.on_keyword_suggestion(with_app!(|app, word, add| {
            let word = word.to_string();
            let config = app.update_config(|c| {
                if add {
                    c.recognition.keywords.push(word);
                } else {
                    c.learning.dismissed_keywords.push(word);
                }
            });
            app.apply_session_options(&config);
            app.refresh_rules();
            app.refresh_history();
        }));
        m.on_add_keyword(with_app!(|app, word| {
            let word = word.trim().to_string();
            if word.is_empty() {
                return;
            }
            let config = app.update_config(|c| {
                if !c.recognition.keywords.iter().any(|k| k.eq_ignore_ascii_case(&word)) {
                    c.recognition.keywords.push(word);
                }
            });
            app.apply_session_options(&config);
            app.refresh_rules();
            app.refresh_history();
        }));
        m.on_delete_keyword(with_app!(|app, index| {
            let config = app.update_config(|c| {
                if (index as usize) < c.recognition.keywords.len() {
                    c.recognition.keywords.remove(index as usize);
                }
            });
            app.apply_session_options(&config);
            app.refresh_rules();
        }));
        m.on_learn_from_files(with_app!(|app| {
            app.learn_from_files();
            app.refresh_history();
        }));
        m.on_choose_file(with_app!(|app| { app.choose_file() }));
        m.on_start_file(with_app!(|app| { app.start_file() }));
        m.on_cancel_file(with_app!(|app| { app.cancel_file() }));
        m.on_open_transcript(with_app!(|app, id| { app.open_transcript(id as i64) }));
        m.on_delete_transcript(with_app!(|app, id| { app.delete_transcript(id as i64) }));
        m.on_tr_option(with_app!(|app, key, value| { app.transcript_option(&key, value) }));
        m.on_tr_copy(with_app!(|app| { app.copy_transcript() }));
        m.on_tr_save(with_app!(|app, markdown| { app.save_transcript(markdown) }));
        m.on_tr_save_nepi(with_app!(|app| { app.save_transcript_nepi() }));
        m.on_tr_delete(with_app!(|app| { app.delete_open_transcript() }));
        m.on_tr_edit(with_app!(|app, index, text| { app.edit_paragraph(index as usize, text.to_string()) }));
        m.on_tr_rename(with_app!(|app, index, name| { app.rename_speaker(index as usize, name.to_string()) }));
        m.on_tr_assign(with_app!(|app, paragraph, speaker| { app.assign_speaker(paragraph as usize, speaker) }));
        m.on_tr_play(with_app!(|app, index| { app.play_paragraph(index) }));
        m.on_tr_seek(with_app!(|app, fraction| { app.seek_player(fraction) }));
        m.on_tr_apply_dictionary(with_app!(|app| { app.apply_dictionary() }));
        {
            let weak = weak.clone();
            m.on_tr_fix(move |text, from, to, everywhere, remember| {
                let Some(app) = weak.upgrade() else { return text };
                app.fix_word(text.to_string(), from.to_string(), to.to_string(), everywhere, remember).into()
            });
        }
        m.on_record_voice(with_app!(|app| { app.record_voice() }));
        m.on_delete_voice(with_app!(|app| { app.delete_voice() }));
        m.on_my_name_edited(with_app!(|app, name| {
            app.update_config(|c| c.voice.name = name.trim().to_string());
        }));
        m.on_download_speaker_models(with_app!(|app| { app.download_speaker_models() }));
        m.on_enroll_start(with_app!(|app| { app.enroll_start() }));
        m.on_enroll_stop(with_app!(|app| { app.enroll_stop() }));
        m.on_enroll_cancel(with_app!(|app| { app.enroll_cancel() }));
        m.on_export_settings(with_app!(|app| { app.export_settings() }));
        m.on_import_settings(with_app!(|app| { app.import_settings() }));
        m.on_open_data_dir(|| {
            let _ = std::fs::create_dir_all(paths::data_dir());
            dicte_platform::open_folder(&paths::data_dir());
        });
        m.on_open_models_dir(|| {
            if let Some(dir) = paths::model_dirs().first() {
                dicte_platform::open_folder(dir);
            }
        });

        let b = &self.bar;
        b.on_clicked(with_app!(|app| {
            app.shared.hotkey_held.store(false, Ordering::SeqCst);
            toggle_dictation(&app.shared, &app.dictation);
        }));
        b.on_lang_clicked(with_app!(|app| { app.cycle_language() }));
        // Raising another window from inside the bar's own mouse handler leaves the bar deaf to
        // later clicks, so do it once the handler has returned.
        b.on_open_main(|| {
            slint::Timer::single_shot(Duration::from_millis(30), || {
                if let Some(app) = APP.with(|a| a.borrow().clone()) {
                    app.open_main();
                }
            });
        });
    }

    /// Animates the level meter and, once the bar's window exists, turns it into an overlay.
    fn start_timers(self: &Rc<Self>) {
        let meter = slint::Timer::default();
        let weak = Rc::downgrade(self);
        meter.start(slint::TimerMode::Repeated, Duration::from_millis(33), move || {
            let Some(app) = weak.upgrade() else { return };
            if app.state.borrow().bar_handle.is_none() {
                if let Some(handle) = window_handle(app.bar.window()) {
                    overlay::make_overlay(handle);
                    app.state.borrow_mut().bar_handle = Some(handle);
                    app.layout_bar();
                }
            }
            app.track_hover();
            if app.bar.get_state() != BAR_LISTENING {
                return;
            }
            let level = f32::from_bits(app.shared.level.load(Ordering::Relaxed));
            // Speech sits around 0.02-0.2 RMS; the square root spreads that over the meter.
            let target = (level.sqrt() * 2.4).clamp(0.0, 1.0);
            let shown = {
                let mut st = app.state.borrow_mut();
                st.shown_level = if target > st.shown_level { target } else { st.shown_level * 0.86 + target * 0.14 };
                st.shown_level
            };
            app.bar.set_level(shown);
        });
        self._timers.borrow_mut().push(meter);
        // the transcript player's seek bar and current paragraph
        let player = slint::Timer::default();
        let weak = Rc::downgrade(self);
        player.start(slint::TimerMode::Repeated, Duration::from_millis(200), move || {
            if let Some(app) = weak.upgrade() {
                app.tick_player();
            }
        });
        self._timers.borrow_mut().push(player);
    }
}

struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info && metadata.target().starts_with("dicte")
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("[{}] {}", record.level(), record.args());
        }
    }

    fn flush(&self) {}
}

fn main() -> anyhow::Result<()> {
    let _ = log::set_logger(&StderrLog).map(|()| log::set_max_level(log::LevelFilter::Info));
    if !dicte_platform::single_instance("Dicte.SingleInstance") {
        log::info!("Dicte is already running");
        return Ok(());
    }

    let config = Config::load(&paths::config_file()).unwrap_or_else(|e| {
        log::error!("{e:#}; using default settings");
        Config::default()
    });
    let exe_locales = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("locales")));
    let data_locales = paths::data_dir().join("locales");
    let mut locale_dirs: Vec<&std::path::Path> = vec![data_locales.as_path()];
    if let Some(dir) = &exe_locales {
        locale_dirs.push(dir.as_path());
    }
    let mut i18n = I18n::load(&locale_dirs);
    i18n.select(&config.ui.language);

    let history = match History::open(&paths::history_file()) {
        Ok(h) => Some(h),
        Err(e) => {
            log::error!("history is unavailable: {e:#}");
            None
        }
    };

    let shared = Arc::new(Shared {
        config: Mutex::new(config.clone()),
        dictating: AtomicBool::new(false),
        hotkey_held: AtomicBool::new(false),
        level: AtomicU32::new(0),
        pending: Mutex::new(Vec::new()),
        spoken: Mutex::new(Vec::new()),
        uncertain: Mutex::new(Vec::new()),
        target: Mutex::new(AppInfo::default()),
        language: Mutex::new(String::new()),
    });

    let dictation = {
        let shared = shared.clone();
        Arc::new(Dictation::spawn(move |event| on_dictation_event(&shared, event)))
    };

    let main = MainWindow::new()?;
    let bar = BarWindow::new()?;
    main.set_version(env!("CARGO_PKG_VERSION").into());
    main.set_data_dir(paths::data_dir().display().to_string().into());
    main.set_models_dir(paths::model_dirs().first().map(|d| d.display().to_string()).unwrap_or_default().into());

    let app = Rc::new(App {
        lexicon: RefCell::new(dicte_text::Lexicon::new(2)),
        main,
        bar,
        shared: shared.clone(),
        dictation: dictation.clone(),
        history,
        i18n: Rc::new(RefCell::new(i18n)),
        state: RefCell::new(UiState {
            models: Vec::new(),
            engine_languages: Vec::new(),
            model: ModelState::Loading,
            mics: audio::input_devices(),
            shortcuts: Vec::new(),
            model_rows: Vec::new(),
            downloading: None,
            suggestions: Vec::new(),
            file_path: None,
            file_cancel: None,
            file_started: None,
            transcript: None,
            transcript_names: true,
            player: None,
            paragraph_model: None,
            playing_paragraph: -1,
            voice_model: None,
            enroll: None,
            speaker_downloading: false,
            worker_choices: Vec::new(),
            search: String::new(),
            bar_handle: None,
            bar_rect: None,
            layout_serial: 0,
            shown_level: 0.0,
            rev: 0,
            error_serial: 0,
        }),
        tray: RefCell::new(None),
        _hotkey: RefCell::new(None),
        _timers: RefCell::new(Vec::new()),
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));

    app.connect();
    app.rebuild_lexicon();
    app.apply_theme();
    app.apply_language();
    app.refresh_rules();
    app.apply_session_options(&config);
    app.refresh_transcripts();
    app.refresh_voice();
    app.apply_voice_filter();

    match tray::Tray::new(&app.main, &app.tr("Open Dicte"), &app.tr("Quit"), |action| post(UiEvent::Tray(action))) {
        Ok(tray) => *app.tray.borrow_mut() = Some(tray),
        Err(e) => log::error!("no tray icon: {e:#}"),
    }

    let hotkey = {
        let shared = shared.clone();
        let dictation = dictation.clone();
        Hotkey::install(&config.hotkey.keys, move |event| {
            let mode = shared.config.lock().unwrap().hotkey.mode;
            match (mode, event) {
                (HotkeyMode::Hold, HotkeyEvent::Pressed) => {
                    shared.hotkey_held.store(true, Ordering::SeqCst);
                    start_dictation(&shared, &dictation);
                }
                (HotkeyMode::Hold, HotkeyEvent::Released) => {
                    shared.hotkey_held.store(false, Ordering::SeqCst);
                    stop_dictation(&shared, &dictation);
                }
                (HotkeyMode::Hold, HotkeyEvent::Interrupted) => {
                    shared.hotkey_held.store(false, Ordering::SeqCst);
                    dictation.cancel();
                }
                (HotkeyMode::Toggle, HotkeyEvent::Pressed) => {
                    shared.hotkey_held.store(false, Ordering::SeqCst);
                    toggle_dictation(&shared, &dictation);
                }
                (HotkeyMode::Toggle, _) => {}
            }
        })
    };
    match hotkey {
        Ok(h) => *app._hotkey.borrow_mut() = Some(h),
        Err(e) => {
            log::error!("{e:#}");
            app.show_error("The shortcut could not be registered");
        }
    }

    // Re-registering also follows the executable if the portable folder was moved.
    if config.ui.start_with_system || autostart::is_enabled() {
        if let Err(e) = autostart::set(config.ui.start_with_system) {
            log::error!("{e:#}");
        }
    }

    load_model(shared, dictation);

    app.bar.show()?;
    if !std::env::args().any(|a| a == "--hidden") {
        app.main.show()?;
    }
    app.start_timers();
    slint::run_event_loop_until_quit()?;

    APP.with(|a| *a.borrow_mut() = None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_consecutive_days_up_to_today_or_yesterday() {
        let d = |day: u32| chrono::NaiveDate::from_ymd_opt(2026, 11, day).unwrap();
        assert_eq!(day_streak(&[], d(28)), 0);
        assert_eq!(day_streak(&[d(28), d(28), d(27), d(26), d(24)], d(28)), 3);
        // Nothing yet today: the streak up to yesterday still counts.
        assert_eq!(day_streak(&[d(27), d(26)], d(28)), 2);
        assert_eq!(day_streak(&[d(25)], d(28)), 0);
    }

    #[test]
    fn shortens_long_names() {
        assert_eq!(ellipsize("Headset", 38), "Headset");
        let long = "Microphone Array (Intel® Smart Sound Technology for Digital Microphones)";
        let short = ellipsize(long, 38);
        assert!(short.chars().count() <= 38);
        assert!(short.starts_with("Microphone Array (Intel® Smart Sound") && short.ends_with('…'));
    }
}