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
    pub check: Vec<(String, Option<String>)>,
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
    pub check: Vec<(String, Option<String>)>,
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
        if join {
            let p = out.last_mut().unwrap();
            p.text.push(' ');
            p.text.push_str(&line.text);
            p.end = line.end;
            p.check.extend(line.check.iter().cloned());
        } else {
            out.push(Paragraph { start: line.start, end: line.end, speaker: line.speaker, text: line.text.clone(), check: line.check.clone() });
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

/// Marks the words to check in a paragraph: «خوم» → «خوم (خون؟)», or «خوم (؟)» without a
/// suggestion.
pub fn mark(text: &str, check: &[(String, Option<String>)], markdown: bool) -> String {
    let mut text = text.to_string();
    let mut from = 0usize;
    for (word, suggestion) in check {
        // the next whole-word occurrence (the words come in sentence order)
        let is_letter = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '\u{200c}');
        let found = text[from..].match_indices(word.as_str()).map(|(p, _)| p + from).find(|&p| {
            !is_letter(text[..p].chars().next_back()) && !is_letter(text[p + word.len()..].chars().next())
        });
        let Some(pos) = found else { continue };
        let end = pos + word.len();
        let persian = word.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c));
        let q = if persian { "؟" } else { "?" };
        let note = match suggestion {
            Some(s) => format!("{s}{q}"),
            None => q.to_string(),
        };
        let note = if markdown { format!(" *({note})*") } else { format!(" ({note})") };
        text.insert_str(end, &note);
        from = end + note.len();
    }
    text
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
        let check = vec![("خوم".into(), Some("خون".into())), ("دکتر".into(), None)];
        assert_eq!(mark("فشار خوم بالاست و دکتر آمد.", &check, false), "فشار خوم (خون؟) بالاست و دکتر (؟) آمد.");
        assert_eq!(mark("فشار خوم بالاست و دکتر آمد.", &check, true), "فشار خوم *(خون؟)* بالاست و دکتر *(؟)* آمد.");
        let t = Transcript {
            paragraphs: vec![Paragraph { start: 0.0, end: 1.0, speaker: None, text: "فشار خوم بالاست".into(), check: check.clone() }],
            ..Default::default()
        };
        assert_eq!(t.write(&Layout { marks: false, ..layout() }), "فشار خوم بالاست\n");
    }

    #[test]
    fn marks_the_whole_word_in_order() {
        // not inside "there"
        assert_eq!(mark("there is the cat and the dog", &[("the".into(), None)], false), "there is the (?) cat and the dog");
    }

    #[test]
    fn round_trips_through_json() {
        let t = Transcript {
            title: "a.mp3".into(),
            paragraphs: vec![Paragraph { start: 1.0, end: 2.0, speaker: Some(0), text: "hi".into(), check: vec![("hi".into(), None)] }],
            speakers: vec!["Me".into()],
            me: Some(0),
            ..Default::default()
        };
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<Transcript>(&json).unwrap(), t);
    }
}
