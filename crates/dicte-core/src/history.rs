//! Local history of everything that was dictated, in one SQLite file next to the settings.

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{params, Connection};

use crate::transcript::Transcript;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: i64,
    /// Seconds since the Unix epoch (UTC).
    pub timestamp: i64,
    pub text: String,
    /// Executable name of the application the text was typed into (e.g. `chrome.exe`).
    pub app: String,
    pub window_title: String,
    pub language: String,
    pub duration_ms: i64,
    pub model: String,
    /// Words the recogniser was unsure of, as they appear in `text`.
    pub uncertain: Vec<String>,
}

/// A dictation about to be stored.
#[derive(Clone, Debug, Default)]
pub struct NewEntry {
    pub timestamp: i64,
    pub text: String,
    pub app: String,
    pub window_title: String,
    pub language: String,
    pub duration_ms: i64,
    pub model: String,
    pub uncertain: Vec<String>,
}

pub struct History {
    db: Connection,
}

impl History {
    pub fn open(path: &Path) -> Result<History> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let db = Connection::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        Self::init(db)
    }

    pub fn in_memory() -> Result<History> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(db: Connection) -> Result<History> {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS entries (
                 id           INTEGER PRIMARY KEY AUTOINCREMENT,
                 timestamp    INTEGER NOT NULL,
                 text         TEXT    NOT NULL,
                 app          TEXT    NOT NULL DEFAULT '',
                 window_title TEXT    NOT NULL DEFAULT '',
                 language     TEXT    NOT NULL DEFAULT '',
                 duration_ms  INTEGER NOT NULL DEFAULT 0,
                 model        TEXT    NOT NULL DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS entries_timestamp ON entries (timestamp DESC);",
        )?;
        // Added in 0.3: the words the recogniser was unsure of, tab-separated.
        let has_uncertain = db.prepare("SELECT 1 FROM pragma_table_info('entries') WHERE name = 'uncertain'")?.exists([])?;
        if !has_uncertain {
            db.execute_batch("ALTER TABLE entries ADD COLUMN uncertain TEXT NOT NULL DEFAULT ''")?;
        }
        // Added in 0.4: transcribed recordings, the transcript itself as JSON.
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS transcripts (
                 id       INTEGER PRIMARY KEY AUTOINCREMENT,
                 created  INTEGER NOT NULL,
                 title    TEXT    NOT NULL,
                 duration REAL    NOT NULL DEFAULT 0,
                 data     TEXT    NOT NULL
             );",
        )?;
        Ok(History { db })
    }

    // ---- transcripts

    pub fn add_transcript(&self, t: &Transcript) -> Result<i64> {
        self.db.execute(
            "INSERT INTO transcripts (created, title, duration, data) VALUES (?1, ?2, ?3, ?4)",
            params![t.created, t.title, t.duration as f64, serde_json::to_string(t)?],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn update_transcript(&self, id: i64, t: &Transcript) -> Result<()> {
        self.db.execute(
            "UPDATE transcripts SET title = ?1, duration = ?2, data = ?3 WHERE id = ?4",
            params![t.title, t.duration as f64, serde_json::to_string(t)?, id],
        )?;
        Ok(())
    }

    pub fn transcript(&self, id: i64) -> Result<Transcript> {
        let data: String = self.db.query_row("SELECT data FROM transcripts WHERE id = ?1", params![id], |r| r.get(0))?;
        Ok(serde_json::from_str(&data).context("damaged transcript")?)
    }

    /// Every transcript, newest first.
    pub fn transcripts(&self) -> Result<Vec<(i64, Transcript)>> {
        let mut stmt = self.db.prepare("SELECT id, data FROM transcripts ORDER BY created DESC, id DESC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (id, data) = row?;
            match serde_json::from_str(&data) {
                Ok(t) => out.push((id, t)),
                Err(e) => log::warn!("transcript {id} is damaged: {e}"),
            }
        }
        Ok(out)
    }

    /// Deletes the oldest transcripts until the rest take at most `max_bytes`; the newest is
    /// always kept. Returns how many were deleted.
    pub fn trim_transcripts(&self, max_bytes: u64) -> Result<usize> {
        let mut stmt = self.db.prepare("SELECT id, length(CAST(data AS BLOB)) FROM transcripts ORDER BY created DESC, id DESC")?;
        let rows: Vec<(i64, i64)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let mut total = 0u64;
        let mut deleted = 0;
        for (k, (id, size)) in rows.into_iter().enumerate() {
            total += size.max(0) as u64;
            if k > 0 && total > max_bytes {
                self.delete_transcript(id)?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    pub fn delete_transcript(&self, id: i64) -> Result<()> {
        self.db.execute("DELETE FROM transcripts WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn add(&self, e: &NewEntry) -> Result<i64> {
        self.db.execute(
            "INSERT INTO entries (timestamp, text, app, window_title, language, duration_ms, model, uncertain)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![e.timestamp, e.text, e.app, e.window_title, e.language, e.duration_ms, e.model, e.uncertain.join("\t")],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Newest first. `query` filters on the text, application and window title; empty lists all.
    pub fn list(&self, query: &str, limit: usize) -> Result<Vec<Entry>> {
        let pattern = format!("%{}%", query.trim().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let mut stmt = self.db.prepare(
            "SELECT id, timestamp, text, app, window_title, language, duration_ms, model, uncertain
             FROM entries
             WHERE text LIKE ?1 ESCAPE '\\' OR app LIKE ?1 ESCAPE '\\' OR window_title LIKE ?1 ESCAPE '\\'
             ORDER BY timestamp DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pattern, limit as i64], |r| {
            Ok(Entry {
                id: r.get(0)?,
                timestamp: r.get(1)?,
                text: r.get(2)?,
                app: r.get(3)?,
                window_title: r.get(4)?,
                language: r.get(5)?,
                duration_ms: r.get(6)?,
                model: r.get(7)?,
                uncertain: r.get::<_, String>(8)?.split('\t').filter(|w| !w.is_empty()).map(String::from).collect(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Replaces the text of a dictation (after the user corrected it). The words that were
    /// marked uncertain and no longer appear are dropped from the mark.
    pub fn update_text(&self, id: i64, text: &str) -> Result<()> {
        let uncertain: String = self.db.query_row("SELECT uncertain FROM entries WHERE id = ?1", params![id], |r| r.get(0))?;
        let kept: Vec<&str> = uncertain.split('\t').filter(|w| !w.is_empty() && text.contains(w)).collect();
        self.db.execute("UPDATE entries SET text = ?1, uncertain = ?2 WHERE id = ?3", params![text, kept.join("\t"), id])?;
        Ok(())
    }

    /// The text of every dictation (for learning the user's vocabulary).
    pub fn all_texts(&self) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT text FROM entries")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
    }

    /// The text of one dictation.
    pub fn text(&self, id: i64) -> Result<String> {
        Ok(self.db.query_row("SELECT text FROM entries WHERE id = ?1", params![id], |r| r.get(0))?)
    }

    /// How often each uncertain word was marked across all dictations (case-insensitive), most
    /// often first.
    pub fn uncertain_counts(&self) -> Result<Vec<(String, usize)>> {
        let mut stmt = self.db.prepare("SELECT uncertain FROM entries WHERE uncertain != ''")?;
        let mut counts: Vec<(String, usize)> = Vec::new();
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let words: String = r.get(0)?;
            for w in words.split('\t').filter(|w| !w.is_empty()) {
                match counts.iter_mut().find(|(k, _)| k.to_lowercase() == w.to_lowercase()) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((w.to_string(), 1)),
                }
            }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1));
        Ok(counts)
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.db.execute("DELETE FROM entries WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        self.db.execute_batch("DELETE FROM entries; VACUUM;")?;
        Ok(())
    }

    /// When every dictation happened (seconds since the Unix epoch), newest first.
    pub fn timestamps(&self) -> Result<Vec<i64>> {
        let mut stmt = self.db.prepare("SELECT timestamp FROM entries ORDER BY timestamp DESC")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// (number of dictations, total words, total milliseconds spoken)
    pub fn totals(&self) -> Result<(i64, i64, i64)> {
        let mut stmt = self.db.prepare("SELECT text, duration_ms FROM entries")?;
        let mut count = 0;
        let mut words = 0;
        let mut ms = 0;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let text: String = r.get(0)?;
            count += 1;
            words += text.split_whitespace().count() as i64;
            ms += r.get::<_, i64>(1)?;
        }
        Ok((count, words, ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(ts: i64, text: &str, app: &str) -> NewEntry {
        NewEntry { timestamp: ts, text: text.into(), app: app.into(), duration_ms: 1000, ..Default::default() }
    }

    #[test]
    fn lists_newest_first_and_searches() {
        let h = History::in_memory().unwrap();
        h.add(&entry(1, "hello world", "chrome.exe")).unwrap();
        h.add(&entry(2, "سلام دنیا", "notepad.exe")).unwrap();
        let all = h.list("", 10).unwrap();
        assert_eq!(all.iter().map(|e| e.timestamp).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(h.list("دنیا", 10).unwrap().len(), 1);
        assert_eq!(h.list("chrome", 10).unwrap()[0].text, "hello world");
        assert_eq!(h.list("100%", 10).unwrap().len(), 0);
    }

    #[test]
    fn keeps_uncertain_words() {
        let h = History::in_memory().unwrap();
        let mut e = entry(1, "deploy dicte now", "");
        e.uncertain = vec!["dicte".into(), "now".into()];
        h.add(&e).unwrap();
        assert_eq!(h.list("", 10).unwrap()[0].uncertain, vec!["dicte", "now"]);
    }

    #[test]
    fn edits_text_and_counts_uncertain_words() {
        let h = History::in_memory().unwrap();
        let mut e = entry(1, "send to Nicamura and Okonkwo", "");
        e.uncertain = vec!["Nicamura".into(), "Okonkwo".into()];
        let id = h.add(&e).unwrap();
        e.timestamp = 2;
        e.uncertain = vec!["nicamura".into()];
        h.add(&e).unwrap();
        assert_eq!(h.uncertain_counts().unwrap()[0], ("Nicamura".to_string(), 2));
        h.update_text(id, "send to Nakamura and Okonkwo").unwrap();
        assert_eq!(h.text(id).unwrap(), "send to Nakamura and Okonkwo");
        let edited = h.list("", 10).unwrap().into_iter().find(|x| x.id == id).unwrap();
        assert_eq!(edited.uncertain, vec!["Okonkwo"]);
    }

    #[test]
    fn keeps_transcripts_apart_from_dictations() {
        use crate::transcript::Paragraph;
        let h = History::in_memory().unwrap();
        let mut t = Transcript { title: "a.mp3".into(), created: 5, duration: 61.0, ..Default::default() };
        t.paragraphs.push(Paragraph { start: 0.0, end: 2.0, speaker: None, text: "hello".into(), check: Vec::new(), sentences: Vec::new() });
        let id = h.add_transcript(&t).unwrap();
        h.add_transcript(&Transcript { title: "b.mp3".into(), created: 9, ..Default::default() }).unwrap();
        let all = h.transcripts().unwrap();
        assert_eq!(all.iter().map(|(_, t)| t.title.as_str()).collect::<Vec<_>>(), vec!["b.mp3", "a.mp3"]);
        t.paragraphs[0].text = "hello there".into();
        h.update_transcript(id, &t).unwrap();
        assert_eq!(h.transcript(id).unwrap(), t);
        h.clear().unwrap(); // clearing the dictation history leaves transcripts alone
        assert_eq!(h.transcripts().unwrap().len(), 2);
        h.delete_transcript(id).unwrap();
        assert_eq!(h.transcripts().unwrap().len(), 1);
    }

    #[test]
    fn trims_the_oldest_transcripts() {
        let h = History::in_memory().unwrap();
        let big = |created: i64| Transcript { title: format!("{created}"), created, source: "x".repeat(1000), ..Default::default() };
        for created in 1..=5 {
            h.add_transcript(&big(created)).unwrap();
        }
        assert_eq!(h.trim_transcripts(2500).unwrap(), 3);
        let left: Vec<i64> = h.transcripts().unwrap().into_iter().map(|(_, t)| t.created).collect();
        assert_eq!(left, vec![5, 4]);
        // the newest stays, however big
        assert_eq!(h.trim_transcripts(10).unwrap(), 1);
        assert_eq!(h.transcripts().unwrap().len(), 1);
    }

    #[test]
    fn deletes_clears_and_totals() {
        let h = History::in_memory().unwrap();
        let a = h.add(&entry(1, "one two three", "")).unwrap();
        h.add(&entry(2, "four", "")).unwrap();
        assert_eq!(h.totals().unwrap(), (2, 4, 2000));
        h.delete(a).unwrap();
        assert_eq!(h.list("", 10).unwrap().len(), 1);
        h.clear().unwrap();
        assert_eq!(h.totals().unwrap(), (0, 0, 0));
    }
}
