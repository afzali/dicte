//! Transcripts of recordings: turning a finished file job into a transcript, the list of saved
//! transcripts, and the page that shows one for reading, correcting and exporting.

use std::path::PathBuf;

use dicte_core::engine::Segment;
use dicte_core::speaker::Speakers;
use dicte_core::text;
use dicte_core::transcript::{self, Check, Layout, Line, Transcript, DIRECTION_AUTO, DIRECTION_LTR, DIRECTION_RTL};
use slint::{ModelRc, VecModel};

use std::rc::Rc;

use dicte_core::config::Replacement;
use slint::Model;

use crate::{clock, i18n, strings, App, CheckItem, ParagraphItem, SpeakerChip, TranscriptItem};

/// What a file job hands back to the interface.
pub struct FileResult {
    pub path: PathBuf,
    pub segments: Vec<Segment>,
    pub speakers: Option<Speakers>,
    /// Length of the recording (s).
    pub duration: f32,
    /// How long the job took (s).
    pub took: f64,
    /// Something to add to the status line (a text to translate).
    pub note: Option<String>,
}

impl App {
    /// "Speaker 3", in the interface language.
    fn speaker_label(&self, n: usize) -> String {
        let i18n = self.i18n.borrow();
        i18n.digits(&i18n.t("Speaker {n}").replace("{n}", &n.to_string()))
    }

    /// The user's name in transcripts.
    fn my_name(&self) -> String {
        let name = self.shared.config().voice.name;
        if name.trim().is_empty() { self.tr("Me") } else { name }
    }

    /// Builds the transcript of a finished job, stores it and shows it.
    pub(crate) fn finish_file(&self, result: FileResult) {
        let config = self.shared.config();
        let keywords = config.all_keywords();
        let lexicon = self.lexicon.borrow();
        let marks: &[char] = &['.', ',', '،', '?', '؟', '!', ':', ';', '؛', '"', '«', '»'];
        let speakers = result.speakers.as_ref().filter(|s| s.count > 0);
        let pieces: Vec<(Segment, Option<u32>)> = match speakers {
            Some(s) => dicte_core::files::split_by_speaker(result.segments, |t| s.at(t)),
            None => result.segments.into_iter().map(|s| (s, None)).collect(),
        };
        // The writing rules, dictionary and keyword casing applied; the words to check with a
        // suggestion from the user's vocabulary (shown or not, as the user likes).
        let lines: Vec<Line> = pieces
            .into_iter()
            .map(|(s, speaker)| {
                let text = text::keyword_casing(&text::process(&s.text, &config.writing, &config.replacements), &config.recognition.keywords);
                let check = s
                    .words
                    .iter()
                    .filter(|w| w.is_uncertain())
                    .map(|w| (text::process(&w.text, &config.writing, &[]).trim_matches(marks).to_string(), w.confidence))
                    .filter(|(w, _)| !w.is_empty() && !keywords.iter().any(|k| k.eq_ignore_ascii_case(w)))
                    .map(|(w, confidence)| {
                        let suggestion = lexicon.suggest(&w).filter(|_| config.writing.suggestions);
                        Check::new(w, suggestion, Some(confidence))
                    })
                    .collect();
                Line { start: s.start, end: s.end, text, speaker, check }
            })
            .filter(|l| !l.text.trim().is_empty())
            .collect();
        drop(lexicon);
        // Names: the user by voice, the others numbered in order of appearance.
        let mut names = Vec::new();
        let mut me = None;
        if let Some(s) = speakers {
            let mut n = 0;
            for k in 0..s.count {
                if Some(k) == s.me {
                    me = Some(k);
                    names.push(self.my_name());
                } else {
                    n += 1;
                    names.push(self.speaker_label(n));
                }
            }
        }
        let title = result.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let t = Transcript {
            title,
            source: result.path.display().to_string(),
            created: chrono::Utc::now().timestamp(),
            duration: result.duration,
            paragraphs: transcript::paragraphs(&lines),
            speakers: names,
            me,
            direction: DIRECTION_AUTO,
        };
        // With history off the transcript is only kept while it is open; with it on, the oldest
        // make room once they take more than the space allowed.
        let history = self.history.as_ref().filter(|_| config.history.enabled);
        let id = history.and_then(|h| match h.add_transcript(&t) {
            Ok(id) => Some(id),
            Err(e) => {
                log::error!("cannot store the transcript: {e:#}");
                None
            }
        });
        if let (Some(h), Some(_)) = (history, id) {
            match h.trim_transcripts(u64::from(config.history.transcripts_mb) * 1_000_000) {
                Ok(0) => {}
                Ok(n) => log::info!("deleted the {n} oldest transcripts to stay within {} MB", config.history.transcripts_mb),
                Err(e) => log::error!("cannot trim the transcripts: {e:#}"),
            }
        }
        self.state.borrow_mut().transcript = Some((id, t));
        self.open_player();
        self.refresh_transcripts();
        self.render_transcript();
        self.main.set_page(5);
    }

    /// The saved transcripts, newest first, on the file page.
    pub(crate) fn refresh_transcripts(&self) {
        let Some(history) = &self.history else { return };
        let i18n = self.i18n.borrow();
        let sep = if i18n.rtl() { "  \u{200F}·\u{200F}  " } else { "  ·  " };
        let items: Vec<TranscriptItem> = history
            .transcripts()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, t)| TranscriptItem { id: id as i32, title: t.title.clone().into(), meta: i18n.digits(&self.meta(&t, &i18n).join(sep)).into() })
            .collect();
        self.main.set_transcripts(ModelRc::new(VecModel::from(items)));
    }

    /// Date, length, words and speakers of a transcript.
    fn meta(&self, t: &Transcript, i18n: &i18n::I18n) -> Vec<String> {
        let when = chrono::DateTime::from_timestamp(t.created, 0).map(|d| d.with_timezone(&chrono::Local));
        let mut meta = Vec::new();
        if let Some(when) = when {
            meta.push(when.format(if i18n.rtl() { "%Y/%m/%d  %H:%M" } else { "%b %-d, %Y  %H:%M" }).to_string());
        }
        meta.push(clock(t.duration as f64));
        meta.push(i18n.t("{n} words").replace("{n}", &t.words().to_string()));
        if !t.speakers.is_empty() {
            meta.push(i18n.t("{n} speakers").replace("{n}", &t.speakers.len().to_string()));
        }
        meta
    }

    pub(crate) fn open_transcript(&self, id: i64) {
        let Some(history) = &self.history else { return };
        match history.transcript(id) {
            Ok(t) => {
                self.state.borrow_mut().transcript = Some((Some(id), t));
                self.open_player();
                self.render_transcript();
                self.main.set_page(5);
            }
            Err(e) => log::error!("{e:#}"),
        }
    }

    pub(crate) fn delete_transcript(&self, id: i64) {
        if let Some(history) = &self.history {
            if let Err(e) = history.delete_transcript(id) {
                log::error!("{e:#}");
            }
        }
        let open = self.state.borrow().transcript.as_ref().is_some_and(|(i, _)| *i == Some(id));
        if open {
            self.state.borrow_mut().transcript = None;
            self.state.borrow_mut().player = None;
            if self.main.get_page() == 5 {
                self.main.set_page(4);
            }
        }
        self.refresh_transcripts();
    }

    pub(crate) fn delete_open_transcript(&self) {
        let id = self.state.borrow().transcript.as_ref().map(|(id, _)| *id);
        match id {
            Some(Some(id)) => self.delete_transcript(id),
            _ => {
                self.state.borrow_mut().transcript = None;
                self.main.set_page(4);
            }
        }
    }

    fn layout(&self, markdown: bool) -> Layout {
        let config = self.shared.config();
        Layout {
            timestamps: config.files.timestamps,
            speakers: self.state.borrow().transcript_names,
            marks: config.files.mark_uncertain,
            markdown,
            persian_digits: config.writing.persian_digits,
        }
    }

    /// Shows the open transcript on its page.
    pub(crate) fn render_transcript(&self) {
        let st = self.state.borrow();
        let Some((_, t)) = &st.transcript else { return };
        let config = self.shared.config();
        let i18n = self.i18n.borrow();
        let sep = if i18n.rtl() { "  \u{200F}·\u{200F}  " } else { "  ·  " };
        let names = st.transcript_names && !t.speakers.is_empty();
        let items: Vec<ParagraphItem> = t
            .paragraphs
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let shown = if config.files.mark_uncertain { transcript::mark(&p.text, &p.check, false) } else { p.text.clone() };
                let rtl = match t.direction {
                    DIRECTION_RTL => true,
                    DIRECTION_LTR => false,
                    _ => i18n::is_rtl_text(&p.text),
                };
                // the words still in the paragraph, with a suggestion or how sure the recogniser was
                let checks: Vec<CheckItem> = p
                    .check
                    .iter()
                    .filter(|c| transcript::replace_word(&p.text, &c.word, &c.word).1 > 0)
                    .map(|c| {
                        let hint = match (&c.suggestion, c.confidence) {
                            (Some(s), _) => format!("{} {s}", if i18n.rtl() { "←" } else { "→" }),
                            (None, Some(conf)) => i18n.digits(&format!("{:.0}%", conf * 100.0)),
                            (None, None) => "?".into(),
                        };
                        CheckItem { word: c.word.clone().into(), hint: hint.into(), fix: c.suggestion.clone().unwrap_or_else(|| c.word.clone()).into() }
                    })
                    .collect();
                ParagraphItem {
                    index: i as i32,
                    time: i18n.digits(&transcript::time_label(p.start, false)).into(),
                    speaker_index: if names { p.speaker.map_or(-1, |s| s as i32) } else { -1 },
                    speaker: if names { t.speaker_name(p.speaker).into() } else { "".into() },
                    text: shown.into(),
                    raw: p.text.clone().into(),
                    rtl,
                    playing: i as i32 == st.playing_paragraph,
                    checks: ModelRc::new(VecModel::from(checks)),
                }
            })
            .collect();
        let m = &self.main;
        m.set_tr_title(t.title.clone().into());
        m.set_tr_meta(i18n.digits(&self.meta(t, &i18n).join(sep)).into());
        m.set_tr_speakers(strings(t.speakers.iter().cloned()));
        // In a right-to-left interface the first speaker sits on the right.
        let mut chips: Vec<SpeakerChip> = t.speakers.iter().enumerate().map(|(i, n)| SpeakerChip { index: i as i32, name: n.clone().into() }).collect();
        if i18n.rtl() {
            chips.reverse();
        }
        m.set_tr_speaker_chips(ModelRc::new(VecModel::from(chips)));
        let model = Rc::new(VecModel::from(items));
        m.set_tr_paragraphs(ModelRc::from(model.clone()));
        m.set_tr_has_audio(st.player.is_some());
        m.set_tr_times(config.files.timestamps);
        m.set_tr_marks(config.files.mark_uncertain);
        m.set_tr_names(st.transcript_names);
        m.set_tr_direction(t.direction.min(2) as i32);
        drop(st);
        self.state.borrow_mut().paragraph_model = Some(model);
    }

    // ---- playing the recording

    /// Gets the recording of the open transcript ready to play, if the file is still there.
    pub(crate) fn open_player(&self) {
        let source = self.state.borrow().transcript.as_ref().map(|(_, t)| t.source.clone()).unwrap_or_default();
        let path = std::path::PathBuf::from(&source);
        let mut st = self.state.borrow_mut();
        if st.player.as_ref().is_some_and(|p| p.path() == path) {
            return;
        }
        st.player = (!source.is_empty() && path.is_file()).then(|| dicte_core::player::Player::open(&path));
        st.playing_paragraph = -1;
    }

    /// Plays from the start of a paragraph, or (with -1) pauses or resumes.
    pub(crate) fn play_paragraph(&self, index: i32) {
        let start = self.state.borrow().transcript.as_ref().and_then(|(_, t)| t.paragraphs.get(index.max(0) as usize).map(|p| p.start));
        let mut st = self.state.borrow_mut();
        let Some(player) = st.player.as_mut() else { return };
        let result = match (index, start) {
            (i, Some(s)) if i >= 0 => player.play_from(s as f64),
            _ if player.is_playing() => {
                player.pause();
                Ok(())
            }
            _ => player.play(),
        };
        if let Err(e) = result {
            log::error!("{e:#}");
            drop(st);
            self.main.set_tr_clock(format!("{e:#}").into());
            return;
        }
        drop(st);
        self.tick_player();
    }

    pub(crate) fn seek_player(&self, fraction: f32) {
        let st = self.state.borrow();
        if let Some(player) = &st.player {
            let d = player.duration();
            if d > 0.0 {
                player.seek(fraction.clamp(0.0, 1.0) as f64 * d);
            }
        }
    }

    /// Moves the seek bar along and marks the paragraph being played. Called a few times a second.
    pub(crate) fn tick_player(&self) {
        let (position, duration, playing) = {
            let st = self.state.borrow();
            let Some(player) = &st.player else { return };
            (player.position(), player.duration(), player.is_playing())
        };
        // Nothing plays behind another page.
        if playing && self.main.get_page() != 5 {
            if let Some(p) = &self.state.borrow().player {
                p.pause();
            }
        }
        let i18n = self.i18n.borrow();
        let m = &self.main;
        m.set_tr_playing(playing);
        if duration > 0.0 {
            m.set_tr_position((position / duration) as f32);
            m.set_tr_clock(i18n.digits(&format!("{} / {}", transcript::time_label(position as f32, false), transcript::time_label(duration as f32, false))).into());
        } else if let Some(e) = self.state.borrow().player.as_ref().and_then(|p| p.error()) {
            m.set_tr_clock(e.into());
        } else {
            m.set_tr_clock(i18n.t("Loading the recording…").into());
        }
        drop(i18n);
        // the paragraph the position falls in
        let current = if playing || position > 0.0 {
            self.state.borrow().transcript.as_ref().map_or(-1, |(_, t)| {
                t.paragraphs.iter().rposition(|p| (p.start as f64) <= position + 0.05).map_or(-1, |i| i as i32)
            })
        } else {
            -1
        };
        let mut st = self.state.borrow_mut();
        if current == st.playing_paragraph {
            return;
        }
        let previous = std::mem::replace(&mut st.playing_paragraph, current);
        if let Some(model) = &st.paragraph_model {
            for index in [previous, current] {
                if index >= 0 && (index as usize) < model.row_count() {
                    let mut row = model.row_data(index as usize).unwrap();
                    row.playing = index == current;
                    model.set_row_data(index as usize, row);
                }
            }
        }
    }

    // ---- correcting words

    /// Corrects a word in the paragraph being edited (`text`) and, with `everywhere`, in every
    /// paragraph; with `remember` it also goes into the dictionary, so later dictations and
    /// recordings get it right. Returns the editor's new text.
    pub(crate) fn fix_word(&self, text: String, from: String, to: String, everywhere: bool, remember: bool) -> String {
        let (from, to) = (from.trim().to_string(), to.trim().to_string());
        if from.is_empty() || to.is_empty() || from == to {
            return text;
        }
        if remember {
            let config = self.update_config(|c| {
                if !c.replacements.iter().any(|r| r.from == from) {
                    c.replacements.push(Replacement { from: from.clone(), to: to.clone() });
                }
            });
            self.apply_session_options(&config);
            self.refresh_rules();
        }
        if everywhere {
            self.change_transcript(|t| {
                for p in &mut t.paragraphs {
                    let (new, n) = transcript::replace_word(&p.text, &from, &to);
                    if n > 0 {
                        p.text = new;
                        p.check.retain(|c| c.word != from);
                    }
                }
            });
        }
        transcript::replace_word(&text, &from, &to).0
    }

    /// Applies every dictionary rule to the open transcript.
    pub(crate) fn apply_dictionary(&self) {
        let rules = self.shared.config().replacements;
        if rules.is_empty() {
            return;
        }
        self.change_transcript(|t| {
            for p in &mut t.paragraphs {
                let new = text::apply_replacements(&p.text, &rules);
                if new != p.text {
                    p.check.retain(|c| transcript::replace_word(&new, &c.word, &c.word).1 > 0);
                    p.text = new;
                }
            }
        });
    }

    /// Changes the open transcript, stores it and shows it again.
    fn change_transcript(&self, change: impl FnOnce(&mut Transcript)) {
        {
            let mut st = self.state.borrow_mut();
            let Some((id, t)) = st.transcript.as_mut() else { return };
            change(t);
            if let (Some(id), Some(history)) = (id, &self.history) {
                if let Err(e) = history.update_transcript(*id, t) {
                    log::error!("cannot save the transcript: {e:#}");
                }
            }
        }
        self.render_transcript();
        self.refresh_transcripts();
    }

    pub(crate) fn transcript_option(&self, key: &str, value: i32) {
        let on = value != 0;
        match key {
            "times" => {
                self.update_config(|c| c.files.timestamps = on);
                self.main.set_file_timestamps(on);
                self.render_transcript();
            }
            "marks" => {
                self.update_config(|c| c.files.mark_uncertain = on);
                self.main.set_file_marks(on);
                self.render_transcript();
            }
            "names" => {
                self.state.borrow_mut().transcript_names = on;
                self.render_transcript();
            }
            "direction" => self.change_transcript(|t| t.direction = value.clamp(0, 2) as u8),
            _ => {}
        }
    }

    pub(crate) fn edit_paragraph(&self, index: usize, text: String) {
        let text = text.trim().to_string();
        self.change_transcript(|t| {
            if index >= t.paragraphs.len() {
                return;
            }
            if text.is_empty() {
                t.paragraphs.remove(index);
            } else if t.paragraphs[index].text != text {
                // the marks follow the words that are still there
                let p = &mut t.paragraphs[index];
                p.check.retain(|c| text.contains(c.word.as_str()));
                p.text = text;
            }
        });
    }

    pub(crate) fn rename_speaker(&self, index: usize, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        self.change_transcript(|t| {
            if let Some(n) = t.speakers.get_mut(index) {
                *n = name;
            }
        });
    }

    /// Gives a paragraph to another speaker; -1 makes a new one.
    pub(crate) fn assign_speaker(&self, paragraph: usize, speaker: i32) {
        let new_name = {
            let st = self.state.borrow();
            let Some((_, t)) = &st.transcript else { return };
            let others = t.speakers.len() - usize::from(t.me.is_some());
            self.speaker_label(others + 1)
        };
        self.change_transcript(|t| {
            if paragraph >= t.paragraphs.len() {
                return;
            }
            let speaker = if speaker < 0 || speaker as usize >= t.speakers.len() {
                t.speakers.push(new_name);
                t.speakers.len() - 1
            } else {
                speaker as usize
            };
            t.paragraphs[paragraph].speaker = Some(speaker as u32);
        });
    }

    fn transcript_text(&self, markdown: bool) -> Option<String> {
        let layout = self.layout(markdown);
        self.state.borrow().transcript.as_ref().map(|(_, t)| t.write(&layout))
    }

    pub(crate) fn copy_transcript(&self) {
        if let Some(text) = self.transcript_text(false) {
            let _ = dicte_platform::copy_to_clipboard(&text);
        }
    }

    pub(crate) fn save_transcript(&self, markdown: bool) {
        let stem = {
            let st = self.state.borrow();
            let Some((_, t)) = &st.transcript else { return };
            std::path::Path::new(&t.title).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "transcript".into())
        };
        let ext = if markdown { "md" } else { "txt" };
        let Some(path) = rfd::FileDialog::new().set_file_name(format!("{stem}.{ext}")).add_filter(ext, &[ext]).save_file() else {
            return;
        };
        let Some(text) = self.transcript_text(markdown) else { return };
        if let Err(e) = std::fs::write(&path, text) {
            log::error!("cannot save {}: {e:#}", path.display());
            self.main.set_tr_meta(format!("{e:#}").into());
        }
    }

    /// Saves the open transcript as a book nepi can import (nepi's backup format, one book),
    /// with times and speaker names as the page shows them.
    pub(crate) fn save_transcript_nepi(&self) {
        let stem = {
            let st = self.state.borrow();
            let Some((_, t)) = &st.transcript else { return };
            std::path::Path::new(&t.title).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "transcript".into())
        };
        let Some(path) = rfd::FileDialog::new().set_file_name(format!("{stem}.nepi.json")).add_filter("JSON", &["json"]).save_file() else {
            return;
        };
        let layout = self.layout(false);
        let generator = format!("Dicte {}", env!("CARGO_PKG_VERSION"));
        let Some(json) = self.state.borrow().transcript.as_ref().map(|(_, t)| t.to_nepi_json(&layout, &generator)) else { return };
        if let Err(e) = std::fs::write(&path, json) {
            log::error!("cannot save {}: {e:#}", path.display());
            self.main.set_tr_meta(format!("{e:#}").into());
        }
    }
}
