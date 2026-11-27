//! Dicte desktop: a floating bar, a global shortcut and a small window for history and settings.
//!
//! Threads: the user interface runs on the main thread; the keyboard hook and the dictation
//! worker have their own. They talk to the interface by posting [`UiEvent`]s to it.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod i18n;
mod tray;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dicte_core::config::{Config, HotkeyMode, InsertMethod, Replacement};
use dicte_core::dictation::{Dictation, DictationEvent};
use dicte_core::engine::{Engine, ModelFile, SessionOptions};
use dicte_core::history::{History, NewEntry};
use dicte_core::{audio, paths, text};
use dicte_engine_tinyasr::TinyAsrEngine;
use dicte_platform::{keys, overlay, AppInfo, Hotkey, HotkeyEvent};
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
    Finished { text: String, duration_ms: u64, cancelled: bool },
    Error(String),
    ModelLoaded { models: Vec<ModelFile>, id: String, languages: Vec<String> },
    ModelMissing { models: Vec<ModelFile> },
    ModelFailed { models: Vec<ModelFile>, message: String },
    DownloadProgress { id: String, percent: u32 },
    DownloadDone { id: String },
    DownloadFailed { message: String },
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
    search: String,
    bar_handle: Option<isize>,
    shown_level: f32,
    rev: i32,
    error_serial: u32,
}

struct App {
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
            post(UiEvent::Started);
        }
        DictationEvent::Level(level) => shared.level.store(level.to_bits(), Ordering::Relaxed),
        DictationEvent::Partial(t) => post(UiEvent::Partial(t)),
        DictationEvent::Language(code) => *shared.language.lock().unwrap() = code,
        DictationEvent::Commit(sentence) => {
            let config = shared.config();
            let sentence = text::apply_replacements(&text::tidy(&sentence), &config.replacements);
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
            post(UiEvent::Finished { text, duration_ms, cancelled });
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
        let Some(model) = models.iter().find(|m| &m.id == wanted).or(models.first()).cloned() else {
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
            UiEvent::Finished { text, duration_ms, cancelled } => {
                self.bar.set_partial("".into());
                if self.bar.get_state() != BAR_ERROR {
                    self.set_bar_state(BAR_IDLE);
                }
                if !cancelled && !text.trim().is_empty() && self.shared.config().history.enabled {
                    self.add_history(text, duration_ms);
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

    /// Sizes the bar's window to what it shows and keeps it at the bottom centre of the screen.
    fn layout_bar(&self) {
        let Some(handle) = self.state.borrow().bar_handle else { return };
        let state = self.bar.get_state();
        let (width, height) = match state {
            BAR_LISTENING | BAR_FINISHING if !self.bar.get_partial().is_empty() => (462.0, 140.0),
            BAR_LISTENING | BAR_FINISHING => (266.0, 54.0),
            BAR_LOADING => (204.0, 38.0),
            BAR_ERROR => (420.0, 38.0),
            _ => (100.0, 38.0),
        };
        let visible = state != BAR_IDLE || self.shared.config().ui.show_bar;
        let scale = self.bar.window().scale_factor();
        let (w, h) = ((width * scale).round() as i32, (height * scale).round() as i32);
        let (ax, ay, aw, ah) = overlay::work_area();
        let margin = (10.0 * scale).round() as i32;
        overlay::place(handle, ax + (aw - w) / 2, ay + ah - h - margin, w, h);
        overlay::set_visible(handle, visible);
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
        self.dictation.set_options(
            SessionOptions { languages: config.recognition.languages.clone() },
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
        let items: Vec<HistoryItem> = history
            .list(&search, 300)
            .unwrap_or_default()
            .into_iter()
            .map(|e| {
                let when = chrono::DateTime::from_timestamp(e.timestamp, 0)
                    .map(|t| t.with_timezone(&chrono::Local))
                    .map(|t| {
                        let days = (today - t.date_naive()).num_days();
                        let clock = t.format("%H:%M").to_string();
                        match days {
                            0 => format!("{} {clock}", i18n.t("Today")),
                            1 => format!("{} {clock}", i18n.t("Yesterday")),
                            _ => format!("{} {clock}", t.format("%Y-%m-%d")),
                        }
                    })
                    .unwrap_or_default();
                let mut meta = vec![when];
                if !e.app.is_empty() {
                    meta.push(e.app.trim_end_matches(".exe").to_string());
                }
                if !e.language.is_empty() {
                    meta.push(e.language.to_uppercase());
                }
                meta.push(format!("{} {}", (e.duration_ms as f64 / 1000.0).round() as i64, i18n.t("s")));
                HistoryItem {
                    id: e.id as i32,
                    rtl: i18n::is_rtl_text(&e.text),
                    text: e.text.into(),
                    // In a right-to-left interface a mark on each side of the separator keeps
                    // numbers and Latin names from being reordered into one left-to-right run.
                    meta: i18n.digits(&meta.join(if i18n.rtl() { "  \u{200F}·\u{200F}  " } else { "  ·  " })).into(),
                }
            })
            .collect();
        self.main.set_history(ModelRc::new(VecModel::from(items)));
        let (count, words, ms) = history.totals().unwrap_or_default();
        self.main.set_stat_count(i18n.digits(&count.to_string()).into());
        self.main.set_stat_words(i18n.digits(&words.to_string()).into());
        self.main.set_stat_minutes(i18n.digits(&format!("{:.1}", ms as f64 / 60_000.0)).into());
    }

    fn add_history(&self, text: String, duration_ms: u64) {
        let Some(history) = &self.history else { return };
        let target = self.shared.target.lock().unwrap().clone();
        let config = self.shared.config();
        let mut language = self.shared.language.lock().unwrap().clone();
        if language.is_empty() {
            language = config.recognition.languages.first().cloned().unwrap_or_default();
        }
        let entry = NewEntry {
            timestamp: chrono::Utc::now().timestamp(),
            text,
            app: target.exe,
            window_title: target.window_title,
            language,
            duration_ms: duration_ms as i64,
            model: config.recognition.model,
        };
        if let Err(e) = history.add(&entry) {
            log::error!("cannot store the dictation: {e:#}");
        }
        self.refresh_history();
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
        m.set_rec_languages(strings(languages));
        let selected = config.recognition.languages.first().and_then(|c| st.engine_languages.iter().position(|l| l == c));
        m.set_rec_language_index(selected.map_or(0, |i| i as i32 + 1));

        let mut mics = vec![i18n.t("System default")];
        mics.extend(st.mics.iter().cloned());
        m.set_mics(strings(mics));
        let mic = st.mics.iter().position(|n| *n == config.audio.input_device);
        m.set_mic_index(mic.map_or(0, |i| i as i32 + 1));

        m.set_method_index(if config.output.method == InsertMethod::Type { 0 } else { 1 });
        m.set_live(config.output.live);
        m.set_trailing_space(config.output.trailing_space);
        m.set_history_enabled(config.history.enabled);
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
            other => log::warn!("unknown setting {other}"),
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
                app.update_config(|c| c.replacements.push(rule));
                app.refresh_rules();
            }
        }));
        m.on_delete_rule(with_app!(|app, index| {
            app.update_config(|c| {
                if (index as usize) < c.replacements.len() {
                    c.replacements.remove(index as usize);
                }
            });
            app.refresh_rules();
        }));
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
            search: String::new(),
            bar_handle: None,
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
    app.apply_theme();
    app.apply_language();
    app.refresh_rules();
    app.apply_session_options(&config);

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
