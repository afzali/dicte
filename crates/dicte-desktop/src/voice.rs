//! The user's voice: recording it once, the speaker models, and the live filter that keeps only
//! the user's words while dictating.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dicte_core::dictation::VoiceFilter;
use dicte_core::speaker::{self, Enrollment, Strictness, VoiceModel, Voiceprint};
use dicte_core::{audio, paths};

use crate::{post, App, UiEvent};

/// Where the voiceprint is kept: a few hundred numbers, not a recording.
pub fn voiceprint_file() -> std::path::PathBuf {
    paths::data_dir().join("voiceprint.bin")
}

pub fn load_voiceprint() -> Option<Voiceprint> {
    let path = voiceprint_file();
    if !path.is_file() {
        return None;
    }
    match Voiceprint::load(&path) {
        Ok(v) => Some(v),
        Err(e) => {
            log::error!("{e:#}");
            None
        }
    }
}

pub enum DownloadEvent {
    Progress(u32),
    Done,
    Failed(String),
}

pub enum EnrollEvent {
    /// Seconds recorded, loudness 0..1.
    Progress(f32, f32),
    Working,
    Done(Result<Enrollment, String>),
}

/// How long a reading may last, and how long is enough.
const READING_MAX: f32 = 30.0;
const READING_GOAL: f32 = 22.0;

const PASSAGE_FA: &str = "امروز صبح زود از خواب بیدار شدم و پنجره را باز کردم. هوا کمی سرد بود، اما آفتاب از پشت کوه‌ها بالا می‌آمد. یک لیوان چای داغ ریختم و برنامهٔ روزم را مرور کردم: چند نامه باید بنویسم، ساعت ده جلسه دارم و عصر به کتابخانه می‌روم. دوست دارم کارهایم را با حوصله و دقت انجام بدهم، چون عجله معمولاً همه‌چیز را خراب می‌کند. شاید آخر هفته با خانواده به سفری کوتاه برویم و کمی استراحت کنیم.";
const PASSAGE_EN: &str = "This morning I woke up early and opened the window. The air was a little cold, but the sun was rising behind the hills. I poured a cup of hot tea and went over my plans for the day: a few letters to write, a meeting at ten, and a visit to the library in the afternoon. I like to do things carefully and without hurry, because rushing usually spoils everything. Maybe at the weekend we will take a short trip with the family and get some rest.";

impl App {
    /// The `speaker` models folder, if the models are there.
    pub(crate) fn speaker_models(&self) -> Option<std::path::PathBuf> {
        speaker::find_models(&paths::model_dirs())
    }

    /// The voice model, loaded once.
    pub(crate) fn voice_model(&self) -> Option<Arc<VoiceModel>> {
        if let Some(m) = &self.state.borrow().voice_model {
            return Some(m.clone());
        }
        let dir = self.speaker_models()?;
        match VoiceModel::load(&dir) {
            Ok(m) => {
                let m = Arc::new(m);
                self.state.borrow_mut().voice_model = Some(m.clone());
                Some(m)
            }
            Err(e) => {
                log::error!("{e:#}");
                None
            }
        }
    }

    /// The voice section of the settings.
    pub(crate) fn refresh_voice(&self) {
        let config = self.shared.config();
        let i18n = self.i18n.borrow();
        let recorded = voiceprint_file().is_file();
        let models = self.speaker_models().is_some();
        let m = &self.main;
        m.set_voice_recorded(recorded);
        let note = if recorded {
            let when = std::fs::metadata(voiceprint_file())
                .and_then(|m| m.modified())
                .ok()
                .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y/%m/%d").to_string())
                .unwrap_or_default();
            i18n.digits(&i18n.t("Recorded on {date}. Only a voice signature is kept, on this computer.").replace("{date}", &when))
        } else if models {
            i18n.t("Not recorded yet. Needed for \"Only my voice\" and to find you among the speakers of a recording.")
        } else {
            i18n.t("Not recorded yet. Download the speaker recognition model first.")
        };
        m.set_voice_note(note.into());
        m.set_only_mine_index(config.voice.only_mine.min(2) as i32);
        m.set_my_name(config.voice.name.clone().into());
        m.set_speaker_models(models);
        if !self.state.borrow().speaker_downloading {
            let size = format!("{:.0}", speaker::models_size() as f64 / 1_048_576.0);
            let note = if models {
                i18n.t("Installed. Voices are recognised on this computer (polyvoice: WeSpeaker and pyannote models).")
            } else {
                i18n.digits(&i18n.t("Not installed: about {size} MB, downloaded once.").replace("{size}", &size))
            };
            m.set_speaker_model_note(note.into());
        }
    }

    /// Hands the dictation worker the live filter, or takes it away, as the settings say.
    pub(crate) fn apply_voice_filter(&self) {
        let config = self.shared.config();
        let filter = match config.voice.only_mine {
            0 => None,
            level => load_voiceprint().and_then(|voiceprint| {
                let model = self.voice_model()?;
                let strictness = if level >= 2 { Strictness::Strict } else { Strictness::Normal };
                Some(VoiceFilter { model, voiceprint, strictness })
            }),
        };
        log::info!("only my voice: {}", if filter.is_some() { "on" } else { "off" });
        self.dictation.set_filter(filter);
    }

    pub(crate) fn download_speaker_models(&self) {
        if self.state.borrow().speaker_downloading {
            return;
        }
        self.state.borrow_mut().speaker_downloading = true;
        self.on_speaker_download(DownloadEvent::Progress(0));
        std::thread::spawn(move || {
            let mut last = u32::MAX;
            let result = speaker::download(&paths::default_models_dir(), &mut |received, total| {
                let percent = (received * 100 / total.max(1)) as u32;
                if percent != last {
                    last = percent;
                    post(UiEvent::SpeakerDownload(DownloadEvent::Progress(percent)));
                }
            });
            post(UiEvent::SpeakerDownload(match result {
                Ok(_) => DownloadEvent::Done,
                Err(e) => DownloadEvent::Failed(format!("{e:#}")),
            }));
        });
    }

    pub(crate) fn on_speaker_download(&self, event: DownloadEvent) {
        match event {
            DownloadEvent::Progress(percent) => {
                let i18n = self.i18n.borrow();
                let note = i18n.digits(&i18n.t("Downloading… {percent}%").replace("{percent}", &percent.to_string()));
                self.main.set_speaker_model_note(note.into());
            }
            DownloadEvent::Done => {
                self.state.borrow_mut().speaker_downloading = false;
                self.refresh_voice();
                self.apply_voice_filter();
            }
            DownloadEvent::Failed(message) => {
                log::error!("{message}");
                self.state.borrow_mut().speaker_downloading = false;
                self.refresh_voice();
                self.main.set_speaker_model_note(format!("{}: {message}", self.tr("Download failed")).into());
            }
        }
    }

    // ---- recording the voice

    pub(crate) fn record_voice(&self) {
        if self.speaker_models().is_none() {
            self.main.set_voice_note(self.tr("Download the speaker recognition model first.").into());
            return;
        }
        let rtl = self.i18n.borrow().rtl();
        let m = &self.main;
        m.set_enroll_passage((if rtl { PASSAGE_FA } else { PASSAGE_EN }).into());
        m.set_enroll_rtl(rtl);
        m.set_enroll_state(0);
        m.set_enroll_progress(0.0);
        m.set_enroll_level(0.0);
        m.set_enroll_message(self.tr("Press Start recording, then read the text at your normal pace.").into());
        m.set_enroll_open(true);
    }

    pub(crate) fn enroll_start(&self) {
        if self.state.borrow().enroll.is_some() {
            return;
        }
        let Some(model) = self.voice_model() else {
            self.main.set_enroll_state(4);
            self.main.set_enroll_message(self.tr("The speaker recognition model could not be loaded.").into());
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        self.state.borrow_mut().enroll = Some((stop.clone(), cancelled.clone()));
        self.main.set_enroll_state(1);
        self.main.set_enroll_message(self.tr("Recording… read the text aloud.").into());
        let device = self.shared.config().audio.input_device;
        std::thread::spawn(move || {
            let (capture, chunks) = match audio::Capture::start(&device) {
                Ok(c) => c,
                Err(e) => return post(UiEvent::Enroll(EnrollEvent::Done(Err(format!("{e:#}"))))),
            };
            let mut pcm: Vec<f32> = Vec::new();
            let mut shown = 0usize;
            while !stop.load(Ordering::Relaxed) && pcm.len() < (READING_MAX * 16_000.0) as usize {
                match chunks.recv_timeout(Duration::from_millis(200)) {
                    Ok(chunk) => {
                        pcm.extend(&chunk.pcm);
                        if pcm.len() - shown >= 1600 {
                            shown = pcm.len();
                            post(UiEvent::Enroll(EnrollEvent::Progress(pcm.len() as f32 / 16_000.0, chunk.level)));
                        }
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                    Err(_) => break,
                }
            }
            drop(capture);
            if cancelled.load(Ordering::Relaxed) {
                return;
            }
            post(UiEvent::Enroll(EnrollEvent::Working));
            let result = model.enroll(&pcm).map_err(|e| format!("{e:#}"));
            post(UiEvent::Enroll(EnrollEvent::Done(result)));
        });
    }

    pub(crate) fn enroll_stop(&self) {
        if let Some((stop, _)) = &self.state.borrow().enroll {
            stop.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn enroll_cancel(&self) {
        if let Some((stop, cancelled)) = self.state.borrow_mut().enroll.take() {
            cancelled.store(true, Ordering::Relaxed);
            stop.store(true, Ordering::Relaxed);
        }
        self.main.set_enroll_open(false);
    }

    pub(crate) fn on_enroll(&self, event: EnrollEvent) {
        let running = self.state.borrow().enroll.as_ref().is_some_and(|(_, c)| !c.load(Ordering::Relaxed));
        if !running {
            return;
        }
        let m = &self.main;
        match event {
            EnrollEvent::Progress(seconds, level) => {
                m.set_enroll_progress(seconds / READING_GOAL);
                m.set_enroll_level((level.sqrt() * 2.4).clamp(0.0, 1.0));
                let i18n = self.i18n.borrow();
                let note = if seconds < READING_GOAL {
                    i18n.t("Recording… {s} s").replace("{s}", &format!("{seconds:.0}"))
                } else {
                    i18n.t("That is enough. Press Done when you finish the sentence.")
                };
                m.set_enroll_message(i18n.digits(&note).into());
            }
            EnrollEvent::Working => {
                m.set_enroll_state(2);
                m.set_enroll_level(0.0);
                m.set_enroll_message(self.tr("Working out your voice signature…").into());
            }
            EnrollEvent::Done(result) => {
                self.state.borrow_mut().enroll = None;
                match result.and_then(|e| e.voiceprint.save(&voiceprint_file()).map(|_| e).map_err(|x| format!("{x:#}"))) {
                    Ok(e) => {
                        log::info!("voice recorded: {:.0} s of speech, consistency {:.2}", e.speech_seconds, e.consistency);
                        m.set_enroll_state(3);
                        m.set_enroll_progress(1.0);
                        let mut note = self.tr("Done. Dicte now knows your voice.");
                        if e.consistency < 0.6 {
                            note = format!("{note} {}", self.tr("The recording sounded noisy; recording again somewhere quieter may work better."));
                        }
                        m.set_enroll_message(note.into());
                        self.refresh_voice();
                        self.apply_voice_filter();
                    }
                    Err(message) => {
                        m.set_enroll_state(4);
                        let message = if message.contains("too little speech") || message.contains("no speech") {
                            self.tr("Too little speech was heard. Read for at least 15 seconds, close to the microphone.")
                        } else {
                            message
                        };
                        m.set_enroll_message(message.into());
                    }
                }
            }
        }
    }

    pub(crate) fn delete_voice(&self) {
        let _ = std::fs::remove_file(voiceprint_file());
        self.refresh_voice();
        self.apply_voice_filter();
    }
}
