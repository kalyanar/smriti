//! Import from a file (`smriti import`): a WhatsApp `.txt` export or JSON lines in the `smriti export` format. It writes through
//! the same code the tools use (`own::import_chat` for a chat, `store::write` and `own::ingest` for a note), calls no model, and
//! is safe to repeat: a chat message's key is the file's digest and its line, a note's key is the one the export gave it, or a
//! digest of its kind, time and text.
use crate::{MAX_NOTE, SECTION, config_for, valid_key};
use serde_json::Value;
use smriti_memory::brain::own;
use smriti_memory::store::{self, Note};
pub use smriti_memory::wa::DateOrder;
use smriti_memory::{Db, MemoryError};

/// What an import did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// `chat` or `notes`.
    pub format: &'static str,
    /// Messages or notes found in the file.
    pub found: usize,
    pub added: usize,
    /// Already in the store (a repeat), or a note the export marks as replaced.
    pub skipped: usize,
    /// People a chat added as proposals (they wait for the owner's confirmation).
    pub people: usize,
}

/// The file's format: a WhatsApp export is text lines that start with a date; the other is JSON lines.
pub fn is_jsonl(text: &str) -> bool {
    text.lines().find(|l| !l.trim().is_empty()).is_some_and(|l| l.trim_start().starts_with('{'))
}

/// Imports `text`. `me`: the chat's name for the owner (it may be empty). `order`: the chat's date order, when the file cannot tell.
/// `brain`: whether to queue the notes for the brain (the brain itself runs later, in the server).
pub fn import(db: &mut dyn Db, text: &str, me: &str, order: Option<DateOrder>, brain: bool, now_ms: i64) -> Result<Report, MemoryError> {
    if is_jsonl(text) { import_notes(db, text, brain, now_ms) } else { import_chat(db, text, me, order, now_ms) }
}

fn import_chat(db: &mut dyn Db, text: &str, me: &str, order: Option<DateOrder>, now_ms: i64) -> Result<Report, MemoryError> {
    let cfg = config_for(0, false);
    let mut r = Report { format: "chat", ..Report::default() };
    let mut from = 0;
    loop {
        let b = own::import_chat(db, &cfg, text, me, order, from, SECTION, now_ms)?;
        if let Some(q) = b.question {
            return Err(MemoryError(format!("{q} (run again with --day-first or --month-first)")));
        }
        r.found += b.messages;
        r.added += b.added;
        r.people += b.people;
        match b.next_line {
            Some(n) => from = n,
            None => break,
        }
    }
    r.skipped = r.found - r.added;
    Ok(r)
}

fn import_notes(db: &mut dyn Db, text: &str, brain: bool, now_ms: i64) -> Result<Report, MemoryError> {
    let cfg = config_for(0, false);
    let mut r = Report { format: "notes", ..Report::default() };
    for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let v: Value = serde_json::from_str(line).map_err(|e| MemoryError(format!("line {}: not JSON ({e})", n + 1)))?;
        let body = v["text"].as_str().filter(|t| !t.trim().is_empty()).ok_or_else(|| MemoryError(format!("line {}: no \"text\"", n + 1)))?;
        r.found += 1;
        if v["state"].as_str() == Some("replaced") {
            r.skipped += 1;
            continue;
        }
        let kind = v["kind"].as_str().filter(|k| !k.is_empty()).unwrap_or("note");
        let given = v["at_ms"].as_i64();
        let at = given.unwrap_or(now_ms);
        let derived;
        let key = match v["key"].as_str() {
            Some(k) => valid_key(k)?,
            None => {
                let digest = smriti_memory::wa::sha256(format!("{kind}\0{}\0{body}", given.unwrap_or(0)).as_bytes());
                derived = format!("i/{}", &smriti_memory::wa::hex(&digest)[..24]);
                &derived
            }
        };
        let body = if body.len() > MAX_NOTE { &body[..body.floor_char_boundary(MAX_NOTE)] } else { body };
        let w = store::write(db, &cfg, Note { key, subject: "", section: SECTION, kind, body, at_ms: at }, None)?;
        if w.new {
            r.added += 1;
            if brain {
                own::ingest(db, key, body, at, SECTION, own::ME, "me", now_ms)?;
            }
        } else {
            r.skipped += 1;
        }
    }
    Ok(r)
}
