//! A transcribed recording: paragraphs with their time and speaker, kept in the history so it can
//! be read, corrected and exported later, and written out as text or Markdown.

use serde::{Deserialize, Serialize};

/// A sentence ready to be written: its processed text, times, speaker, and the words to point
/// out with their suggestion (if any).
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub start: f32,
    pub end: f32,
    pub text: String,
    pub speaker: Option<u32>,
    pub check: Vec<Check>,
}

/// A word the recogniser was unsure of: a suggested spelling from the user's vocabulary, and how
/// sure the recogniser was (0..1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "CheckRepr")]
pub struct Check {
    pub word: String,
    pub suggestion: Option<String>,
    pub confidence: Option<f32>,
}

impl Check {
    pub fn new(word: impl Into<String>, suggestion: Option<String>, confidence: Option<f32>) -> Check {
        Check { word: word.into(), suggestion, confidence }
    }
}

/// Transcripts saved by 0.4.0 stored `[word, suggestion]` pairs.
#[derive(Deserialize)]
#[serde(untagged)]
enum CheckRepr {
    Pair(String, Option<String>),
    Full {
        word: String,
        #[serde(default)]
        suggestion: Option<String>,
        #[serde(default)]
        confidence: Option<f32>,
    },
}

impl From<CheckRepr> for Check {
    fn from(r: CheckRepr) -> Check {
        match r {
            CheckRepr::Pair(word, suggestion) => Check { word, suggestion, confidence: None },
            CheckRepr::Full { word, suggestion, confidence } => Check { word, suggestion, confidence },
        }
    }
}

/// Replaces whole-word occurrences of `from` with `to` (case-sensitive; a half-space counts as
/// part of a word). Returns the new text and how many were replaced.
pub fn replace_word(text: &str, from: &str, to: &str) -> (String, usize) {
    if from.is_empty() {
        return (text.to_string(), 0);
    }
    let is_letter = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '\u{200c}');
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut rest = 0;
    for (pos, _) in text.match_indices(from) {
        if pos < rest {
            continue;
        }
        if is_letter(text[..pos].chars().next_back()) || is_letter(text[pos + from.len()..].chars().next()) {
            continue;
        }
        out.push_str(&text[rest..pos]);
        out.push_str(to);
        rest = pos + from.len();
        count += 1;
    }
    out.push_str(&text[rest..]);
    (out, count)
}

/// A sentence of a paragraph with its own time, so a player (nepi) can jump to it and play it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sentence {
    pub start: f32,
    pub end: f32,
    pub text: String,
}

/// A paragraph of a transcript.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Paragraph {
    /// Seconds from the start of the recording.
    pub start: f32,
    pub end: f32,
    /// Index into [`Transcript::speakers`]; None without speaker labels.
    #[serde(default)]
    pub speaker: Option<u32>,
    pub text: String,
    /// Words the recogniser was unsure of, in order, with a suggested spelling.
    #[serde(default)]
    pub check: Vec<Check>,
    /// The sentences the paragraph is made of, joined by a space into `text`. Empty in
    /// transcripts saved before 0.5.1; once `text` is edited they no longer add up to it and
    /// are ignored (the paragraph then counts as one sentence).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sentences: Vec<Sentence>,
}

impl Paragraph {
    /// Byte ranges of `text` with their times: the sentences if they still add up to the
    /// text, otherwise the whole paragraph.
    pub fn timed_parts(&self) -> Vec<(usize, usize, f32, f32)> {
        let joined = self.sentences.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
        if self.sentences.is_empty() || joined != self.text {
            return vec![(0, self.text.len(), self.start, self.end.max(self.start))];
        }
        let mut at = 0;
        self.sentences
            .iter()
            .map(|s| {
                let part = (at, at + s.text.len(), s.start, s.end.max(s.start));
                at += s.text.len() + 1;
                part
            })
            .collect()
    }
}

/// How paragraphs are lined up on screen.
pub const DIRECTION_AUTO: u8 = 0;
pub const DIRECTION_RTL: u8 = 1;
pub const DIRECTION_LTR: u8 = 2;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Transcript {
    /// Usually the file name.
    pub title: String,
    /// The file it came from.
    pub source: String,
    /// Seconds since the Unix epoch.
    pub created: i64,
    /// Length of the recording in seconds.
    pub duration: f32,
    pub paragraphs: Vec<Paragraph>,
    /// Speaker names, by index. Empty when the speakers were not told apart.
    pub speakers: Vec<String>,
    /// The speaker who is the user, recognised by voice.
    pub me: Option<u32>,
    /// [`DIRECTION_AUTO`], [`DIRECTION_RTL`] or [`DIRECTION_LTR`].
    pub direction: u8,
}

/// Paragraphs break at a pause longer than this (s), or once they are this long (s), or when
/// someone else speaks.
const PARAGRAPH_PAUSE: f32 = 2.0;
const PARAGRAPH_LENGTH: f32 = 40.0;

/// Groups sentences into paragraphs.
pub fn paragraphs(lines: &[Line]) -> Vec<Paragraph> {
    let mut out: Vec<Paragraph> = Vec::new();
    for line in lines {
        let join = match out.last() {
            None => false,
            Some(p) => line.speaker == p.speaker && line.start - p.end <= PARAGRAPH_PAUSE && line.start - p.start < PARAGRAPH_LENGTH,
        };
        let sentence = Sentence { start: line.start, end: line.end, text: line.text.clone() };
        if join {
            let p = out.last_mut().unwrap();
            p.text.push(' ');
            p.text.push_str(&line.text);
            p.end = line.end;
            p.check.extend(line.check.iter().cloned());
            p.sentences.push(sentence);
        } else {
            out.push(Paragraph {
                start: line.start,
                end: line.end,
                speaker: line.speaker,
                text: line.text.clone(),
                check: line.check.clone(),
                sentences: vec![sentence],
            });
        }
    }
    out
}

/// How a transcript is written out.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// Each paragraph starts with its time («12:34»).
    pub timestamps: bool,
    /// Each paragraph starts with its speaker's name.
    pub speakers: bool,
    /// Point out the words to check.
    pub marks: bool,
    /// Markdown (title, bold times and names) rather than plain text.
    pub markdown: bool,
    /// Persian digits in the time labels.
    pub persian_digits: bool,
}

/// "12:34" or "1:02:03".
pub fn time_label(seconds: f32, persian_digits: bool) -> String {
    let s = seconds.max(0.0) as u64;
    let (h, m, sec) = (s / 3600, s / 60 % 60, s % 60);
    let label = if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m:02}:{sec:02}") };
    if persian_digits {
        label.chars().map(|c| c.to_digit(10).map_or(c, |d| char::from_u32('۰' as u32 + d).unwrap_or(c))).collect()
    } else {
        label
    }
}

/// Where the words to check sit in `text`, in order: (byte start, byte end, index into
/// `check`). Each is the next whole-word occurrence after the previous one, since the words come
/// in sentence order; a word that is no longer there is skipped.
pub fn find_checks(text: &str, check: &[Check]) -> Vec<(usize, usize, usize)> {
    let is_letter = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '\u{200c}');
    let mut out = Vec::new();
    let mut from = 0usize;
    for (i, c) in check.iter().enumerate() {
        if c.word.is_empty() {
            continue;
        }
        let found = text[from..].match_indices(c.word.as_str()).map(|(p, _)| p + from).find(|&p| {
            !is_letter(text[..p].chars().next_back()) && !is_letter(text[p + c.word.len()..].chars().next())
        });
        let Some(pos) = found else { continue };
        out.push((pos, pos + c.word.len(), i));
        from = pos + c.word.len();
    }
    out
}

/// Marks the words to check in a paragraph: «خوم» → «خوم (خون؟)», or «خوم (؟)» without a
/// suggestion.
pub fn mark(text: &str, check: &[Check], markdown: bool) -> String {
    let mut out = String::with_capacity(text.len() + check.len() * 8);
    let mut rest = 0;
    for (_, end, i) in find_checks(text, check) {
        let Check { word, suggestion, .. } = &check[i];
        let persian = word.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c));
        let q = if persian { "؟" } else { "?" };
        let note = match suggestion {
            Some(s) => format!("{s}{q}"),
            None => q.to_string(),
        };
        out.push_str(&text[rest..end]);
        out.push_str(&if markdown { format!(" *({note})*") } else { format!(" ({note})") });
        rest = end;
    }
    out.push_str(&text[rest..]);
    out
}

/// A word to check as nepi markup. With a suggestion it is one of nepi's review suggestions
/// (`data-nepi-fix="suggest"`, the same mark its AI proofreading and "reconcile with human
/// transcripts" use), so it shows in the review panel and can be accepted or rejected there; the
/// text stays the recognised word until then. Without a suggestion it is
/// `<span class="nepi-uncertain">`. Both carry how sure the recogniser was in `data-conf` (0..1).
fn nepi_check(word: &str, c: &Check, id: &str) -> String {
    let conf = c.confidence.map_or(String::new(), |x| format!(" data-conf=\"{:.2}\"", x.clamp(0.0, 1.0)));
    match &c.suggestion {
        Some(to) => {
            let why = match c.confidence {
                Some(x) => format!("دیکته مطمئن نبود (اطمینان {}٪)", persian_digits(&format!("{:.0}", x.clamp(0.0, 1.0) * 100.0))),
                None => "دیکته مطمئن نبود".to_string(),
            };
            format!(
                "<span data-nepi-fix=\"suggest\" data-fix-id=\"{id}\" data-fix-to=\"{}\" data-fix-why=\"{why}\" data-fix-kind=\"asr\"{conf}>{}</span>",
                escape_html(to),
                escape_html(word)
            )
        }
        None => format!("<span class=\"nepi-uncertain\"{conf}>{}</span>", escape_html(word)),
    }
}

impl Transcript {
    /// The name shown for a speaker; "" without speaker labels.
    pub fn speaker_name(&self, speaker: Option<u32>) -> &str {
        speaker.and_then(|s| self.speakers.get(s as usize)).map_or("", String::as_str)
    }

    /// Number of words.
    pub fn words(&self) -> usize {
        self.paragraphs.iter().map(|p| p.text.split_whitespace().count()).sum()
    }

    /// The transcript as text or Markdown.
    pub fn write(&self, layout: &Layout) -> String {
        let mut out = String::new();
        if layout.markdown && !self.title.is_empty() {
            out.push_str(&format!("# {}\n\n", self.title));
        }
        let speakers = layout.speakers && !self.speakers.is_empty();
        for p in &self.paragraphs {
            let body = if layout.marks { mark(&p.text, &p.check, layout.markdown) } else { p.text.clone() };
            let name = if speakers { self.speaker_name(p.speaker) } else { "" };
            let time = if layout.timestamps { time_label(p.start, layout.persian_digits) } else { String::new() };
            let head = match (name.is_empty(), time.is_empty(), layout.markdown) {
                (true, true, _) => String::new(),
                (true, false, true) => format!("**{time}**  "),
                (true, false, false) => format!("[{time}] "),
                (false, true, true) => format!("**{name}:** "),
                (false, true, false) => format!("{name}: "),
                (false, false, true) => format!("**{name}** ({time}): "),
                (false, false, false) => format!("{name} [{time}]: "),
            };
            out.push_str(&head);
            out.push_str(&body);
            out.push_str("\n\n");
        }
        out.trim_end().to_string() + "\n"
    }

    /// The transcript as a book for nepi: its backup format (`meta` + `data`) with one book,
    /// which nepi's "import data" adds to the library without touching anything else. The markup
    /// is the one nepi's own audio import makes:
    ///
    /// * Each paragraph is `<p class="nepi-paragraph" data-speaker="…" data-speaker-index="…">`
    ///   whenever the speakers were told apart, whether or not the names are shown.
    /// * With speaker names shown, the paragraph opens with `<strong class="nepi-speaker">name:</strong>`,
    ///   the "name:" label nepi's "reconcile with human transcripts" reads to map «گوینده ۱» to
    ///   the name in a human transcript.
    /// * Each sentence is `<span data-audio="start-end">`, for jumping to it and playing it
    ///   back; with time stamps the paragraph's first span also has `data-audio-at="۰:۱۲"`, the
    ///   time label nepi shows beside the paragraph.
    /// * With marks, the words to check are nepi review marks with their confidence
    ///   ([`nepi_check`]), never «(؟)» in the text.
    /// * `data.dicteTranscript` carries the whole transcript (speakers, sentence times, words to
    ///   check) for a nepi that wants more; nepi ignores what it does not know.
    ///
    /// `generator` names the app (e.g. "Dicte 0.5.1").
    pub fn to_nepi_json(&self, layout: &Layout, generator: &str) -> String {
        use serde_json::json;
        let created = iso_time(self.created);
        let book_id = "dicte-book";
        let speakers = layout.speakers && !self.speakers.is_empty();
        let paragraphs: Vec<serde_json::Value> = self
            .paragraphs
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let checks = if layout.marks { find_checks(&p.text, &p.check) } else { Vec::new() };
                let mut inner = String::new();
                for (k, (a, b, start, end)) in p.timed_parts().into_iter().enumerate() {
                    if k > 0 {
                        inner.push(' ');
                    }
                    let label = if k == 0 && layout.timestamps { format!(" data-audio-at=\"{}\"", nepi_clock(start)) } else { String::new() };
                    inner.push_str(&format!("<span data-audio=\"{start:.1}-{end:.1}\"{label}>"));
                    let mut at = a;
                    for &(ca, cb, ci) in checks.iter().filter(|&&(ca, cb, _)| ca >= a && cb <= b) {
                        inner.push_str(&escape_html(&p.text[at..ca]));
                        inner.push_str(&nepi_check(&p.text[ca..cb], &p.check[ci], &format!("dicte-{}-{}", i + 1, ci + 1)));
                        at = cb;
                    }
                    inner.push_str(&escape_html(&p.text[at..b]));
                    inner.push_str("</span>");
                }
                let name = self.speaker_name(p.speaker);
                if speakers && !name.is_empty() {
                    inner = format!("<strong class=\"nepi-speaker\">{}:</strong> {inner}", escape_html(name));
                }
                let speaker_attr = if name.is_empty() {
                    String::new()
                } else {
                    format!(" data-speaker=\"{}\" data-speaker-index=\"{}\"", escape_html(name), p.speaker.unwrap_or(0))
                };
                json!({
                    "id": format!("dicte-p{}", i + 1),
                    "book_id": book_id,
                    "toc_id": null,
                    "content": format!("<p class=\"nepi-paragraph\"{speaker_attr}>{inner}</p>"),
                    // text keys (not numbers) mark the file as current, so nepi stores the text as is
                    "sort_order": format!("{:08}", i + 1),
                    "is_reader_added": 0,
                    "created_at": created,
                })
            })
            .collect();
        let title = std::path::Path::new(&self.title).file_stem().map_or(self.title.clone(), |s| s.to_string_lossy().to_string());
        let mut description = format!("{generator} · {}", time_label(self.duration, false));
        if !self.speakers.is_empty() {
            description.push_str(&format!(" · {}", self.speakers.join("، ")));
        }
        let count = paragraphs.len();
        let file = json!({
            "meta": {
                "exportDate": created,
                "appVersion": generator,
                "generator": generator,
                "records": { "books": 1, "tocs": 0, "paragraphs": count, "tags": 1, "bookTags": 1 },
            },
            "data": {
                "books": [{
                    "id": book_id,
                    "title": title,
                    "author": "",
                    "description": description,
                    "is_reference": 0,
                    "kind": "book",
                    "folder_id": null,
                    "created_at": created,
                    "updated_at": created,
                }],
                "tocs": [],
                "paragraphs": paragraphs,
                "tags": [{ "id": "dicte-tag", "name": "دیکته" }],
                "bookTags": [{ "id": "dicte-book-tag", "book_id": book_id, "tag_id": "dicte-tag" }],
                "dicteTranscript": self,
            },
        });
        serde_json::to_string_pretty(&file).unwrap_or_default()
    }
}

/// `&`, `<`, `>` and `"` as HTML entities.
fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// nepi's time label: "۱۲:۳۴" (minutes without a leading zero), Persian digits.
fn nepi_clock(seconds: f32) -> String {
    let s = seconds.max(0.0) as u64;
    let (h, m, sec) = (s / 3600, s / 60 % 60, s % 60);
    persian_digits(&if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") })
}

fn persian_digits(text: &str) -> String {
    text.chars().map(|c| c.to_digit(10).map_or(c, |d| char::from_u32('۰' as u32 + d).unwrap_or(c))).collect()
}

/// Seconds since the Unix epoch as an ISO 8601 UTC time ("2026-11-28T14:19:05.000Z").
fn iso_time(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    // civil date from days since 1970-01-01 (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z", rest / 3600, rest / 60 % 60, rest % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: f32, end: f32, text: &str, speaker: Option<u32>) -> Line {
        Line { start, end, text: text.into(), speaker, check: Vec::new() }
    }

    fn layout() -> Layout {
        Layout { timestamps: false, speakers: true, marks: true, markdown: false, persian_digits: false }
    }

    #[test]
    fn time_labels() {
        assert_eq!(time_label(754.0, false), "12:34");
        assert_eq!(time_label(3723.0, false), "1:02:03");
        assert_eq!(time_label(754.0, true), "۱۲:۳۴");
    }

    #[test]
    fn paragraphs_break_at_long_pauses() {
        let lines = [line(0.0, 2.0, "One.", None), line(2.5, 4.0, "Two.", None), line(9.0, 10.0, "Three.", None)];
        let t = Transcript { title: "meeting.mp3".into(), paragraphs: paragraphs(&lines), ..Default::default() };
        assert_eq!(t.write(&layout()), "One. Two.\n\nThree.\n");
        let timed = Layout { timestamps: true, ..layout() };
        assert_eq!(t.write(&timed), "[00:00] One. Two.\n\n[00:09] Three.\n");
        let md = Layout { timestamps: true, markdown: true, ..layout() };
        assert_eq!(t.write(&md), "# meeting.mp3\n\n**00:00**  One. Two.\n\n**00:09**  Three.\n");
    }

    #[test]
    fn paragraphs_break_when_someone_else_speaks() {
        let lines = [line(0.0, 2.0, "Hello.", Some(0)), line(2.2, 3.0, "Hi!", Some(1)), line(3.2, 4.0, "How are you?", Some(1))];
        let t = Transcript { paragraphs: paragraphs(&lines), speakers: vec!["Sara".into(), "Me".into()], ..Default::default() };
        assert_eq!(t.paragraphs.len(), 2);
        assert_eq!(t.write(&layout()), "Sara: Hello.\n\nMe: Hi! How are you?\n");
        let full = Layout { timestamps: true, markdown: true, ..layout() };
        assert_eq!(t.write(&full), "**Sara** (00:00): Hello.\n\n**Me** (00:02): Hi! How are you?\n");
        let no_names = Layout { speakers: false, ..layout() };
        assert_eq!(t.write(&no_names), "Hello.\n\nHi! How are you?\n");
    }

    #[test]
    fn words_to_check_are_marked() {
        let check = vec![Check::new("خوم", Some("خون".into()), Some(0.2)), Check::new("دکتر", None, None)];
        assert_eq!(mark("فشار خوم بالاست و دکتر آمد.", &check, false), "فشار خوم (خون؟) بالاست و دکتر (؟) آمد.");
        assert_eq!(mark("فشار خوم بالاست و دکتر آمد.", &check, true), "فشار خوم *(خون؟)* بالاست و دکتر *(؟)* آمد.");
        let t = Transcript {
            paragraphs: vec![Paragraph { start: 0.0, end: 1.0, speaker: None, text: "فشار خوم بالاست".into(), check: check.clone(), sentences: vec![] }],
            ..Default::default()
        };
        assert_eq!(t.write(&Layout { marks: false, ..layout() }), "فشار خوم بالاست\n");
    }

    #[test]
    fn marks_the_whole_word_in_order() {
        // not inside "there"
        assert_eq!(mark("there is the cat and the dog", &[Check::new("the", None, None)], false), "there is the (?) cat and the dog");
    }

    #[test]
    fn writes_a_book_nepi_can_import() {
        let t = Transcript {
            title: "جلسه.m4a".into(),
            created: 1_795_860_000,
            duration: 75.0,
            paragraphs: vec![
                Paragraph { start: 0.0, end: 4.2, speaker: Some(0), text: "سلام <دوستان> & همه".into(), check: vec![], sentences: vec![] },
                Paragraph { start: 61.0, end: 63.5, speaker: Some(1), text: "خوش آمدید".into(), check: vec![], sentences: vec![] },
            ],
            speakers: vec!["من".into(), "سارا".into()],
            me: Some(0),
            ..Default::default()
        };
        let full = Layout { timestamps: true, speakers: true, marks: false, markdown: false, persian_digits: false };
        let v: serde_json::Value = serde_json::from_str(&t.to_nepi_json(&full, "Dicte test")).unwrap();
        assert_eq!(v["meta"]["records"]["paragraphs"], 2);
        assert_eq!(v["data"]["books"][0]["title"], "جلسه");
        assert_eq!(v["data"]["books"][0]["created_at"], "2026-11-28T10:00:00.000Z");
        assert_eq!(
            v["data"]["paragraphs"][0]["content"],
            "<p class=\"nepi-paragraph\" data-speaker=\"من\" data-speaker-index=\"0\"><strong class=\"nepi-speaker\">من:</strong> \
             <span data-audio=\"0.0-4.2\" data-audio-at=\"۰:۰۰\">سلام &lt;دوستان&gt; &amp; همه</span></p>"
        );
        assert_eq!(v["data"]["paragraphs"][1]["content"].as_str().unwrap().contains("data-audio-at=\"۱:۰۱\""), true);
        assert_eq!(v["data"]["paragraphs"][1]["sort_order"], "00000002");
        assert_eq!(v["data"]["dicteTranscript"]["speakers"][1], "سارا");
        // plain: no times, no visible names, the speaker still in an attribute
        let plain = Layout { timestamps: false, speakers: false, ..full };
        let v: serde_json::Value = serde_json::from_str(&t.to_nepi_json(&plain, "Dicte")).unwrap();
        assert_eq!(
            v["data"]["paragraphs"][1]["content"],
            "<p class=\"nepi-paragraph\" data-speaker=\"سارا\" data-speaker-index=\"1\"><span data-audio=\"61.0-63.5\">خوش آمدید</span></p>"
        );
    }

    #[test]
    fn nepi_gets_a_span_per_sentence_and_review_marks() {
        let lines = [
            Line { start: 10.0, end: 12.5, text: "فشار خوم بالاست.".into(), speaker: Some(1), check: vec![Check::new("خوم", Some("خون".into()), Some(0.31))] },
            Line { start: 12.9, end: 15.0, text: "دکتر آمد.".into(), speaker: Some(1), check: vec![Check::new("دکتر", None, Some(0.2))] },
        ];
        let t = Transcript { paragraphs: paragraphs(&lines), speakers: vec!["من".into(), "گوینده ۱".into()], ..Default::default() };
        assert_eq!(t.paragraphs.len(), 1);
        let full = Layout { timestamps: true, speakers: true, marks: true, markdown: false, persian_digits: false };
        let v: serde_json::Value = serde_json::from_str(&t.to_nepi_json(&full, "Dicte")).unwrap();
        assert_eq!(
            v["data"]["paragraphs"][0]["content"],
            "<p class=\"nepi-paragraph\" data-speaker=\"گوینده ۱\" data-speaker-index=\"1\"><strong class=\"nepi-speaker\">گوینده ۱:</strong> <span data-audio=\"10.0-12.5\" data-audio-at=\"۰:۱۰\">فشار <span data-nepi-fix=\"suggest\" data-fix-id=\"dicte-1-1\" data-fix-to=\"خون\" data-fix-why=\"دیکته مطمئن نبود (اطمینان ۳۱٪)\" data-fix-kind=\"asr\" data-conf=\"0.31\">خوم</span> بالاست.</span> <span data-audio=\"12.9-15.0\"><span class=\"nepi-uncertain\" data-conf=\"0.20\">دکتر</span> آمد.</span></p>"
        );
        assert!((v["data"]["dicteTranscript"]["paragraphs"][0]["sentences"][1]["start"].as_f64().unwrap() - 12.9).abs() < 1e-3);
        // without marks: clean text, still timed by sentence
        let clean = Layout { marks: false, timestamps: false, ..full };
        let v: serde_json::Value = serde_json::from_str(&t.to_nepi_json(&clean, "Dicte")).unwrap();
        assert!(v["data"]["paragraphs"][0]["content"].as_str().unwrap().ends_with(
            "<span data-audio=\"10.0-12.5\">فشار خوم بالاست.</span> <span data-audio=\"12.9-15.0\">دکتر آمد.</span></p>"
        ));
    }

    #[test]
    fn an_edited_paragraph_is_one_sentence() {
        let lines = [line(0.0, 1.0, "One.", None), line(1.2, 2.0, "Two.", None)];
        let mut p = paragraphs(&lines).remove(0);
        assert_eq!(p.timed_parts(), vec![(0, 4, 0.0, 1.0), (5, 9, 1.2, 2.0)]);
        p.text = "One, two.".into();
        assert_eq!(p.timed_parts(), vec![(0, 9, 0.0, 2.0)]);
    }

    #[test]
    fn replaces_whole_words_only() {
        assert_eq!(replace_word("the cat, the other cat", "cat", "dog"), ("the dog, the other dog".to_string(), 2));
        assert_eq!(replace_word("there the", "the", "a"), ("there a".to_string(), 1));
        assert_eq!(replace_word("می‌رود رود", "رود", "رودخانه"), ("می‌رود رودخانه".to_string(), 1));
        assert_eq!(replace_word("abc", "", "x"), ("abc".to_string(), 0));
    }

    #[test]
    fn reads_checks_saved_by_older_versions() {
        let p: Paragraph = serde_json::from_str(r#"{"start":0,"end":1,"text":"x","check":[["x",null],["y","z"]]}"#).unwrap();
        assert_eq!(p.check, vec![Check::new("x", None, None), Check::new("y", Some("z".into()), None)]);
        let back: Paragraph = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn round_trips_through_json() {
        let t = Transcript {
            title: "a.mp3".into(),
            paragraphs: vec![Paragraph { start: 1.0, end: 2.0, speaker: Some(0), text: "hi".into(), check: vec![Check::new("hi", None, Some(0.3))], sentences: vec![Sentence { start: 1.0, end: 2.0, text: "hi".into() }] }],
            speakers: vec!["Me".into()],
            me: Some(0),
            ..Default::default()
        };
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<Transcript>(&json).unwrap(), t);
    }
}
