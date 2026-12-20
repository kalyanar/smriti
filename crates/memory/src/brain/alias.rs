//! The entity and alias layer (the brain notes 12.2): surface forms of a name (as the owner gave it, as a sender is called in
//! the chat, a nickname seen in the data, a Tamil-script or a spelling variant) mapped to one target, with no model.
//! `search` and `resolve_entity` look a word up here before they look for it as text, so "Karthi", "Karthick" and
//! "கார்த்திக்" all find the person the graph calls Karthik.
//!
//! Design: (the table: surface form, normalised form, target, source),
//! and its entity-name-quality rule (a form that could be any of several targets is never used as a match). The
//! spec's standard for Latin to Tamil transliteration is AI4Bharat IndicXlit (B6 phase 1): every Latin name and short
//! skill phrase gets a second row in Tamil script, written by [`translit`] (IndicXlit distilled to a table so both hubs
//! write the same bytes), with `source = translit` and `status = proposed`. A Tamil word is compared by its own spelling
//! folded ([`translit::fold_tamil`]), not by a Latin skeleton; Latin spelling variants are folded by [`norm`]. Nothing
//! here reads a person's narrative: only names and short skill phrases are transliterated, when an alias is written.
use super::translit::{self, Xlit};
use crate::{Db, Result, Sql};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Where an alias came from (the brain notes 6): the name as the owner gave it, a sender's own name in the chat, a form seen
/// in a message that sounds like a known name.
pub const FROM_GRAPH: &str = "parent";
pub const FROM_SENDER: &str = "sender";
pub const FROM_FRAMEWORK: &str = "framework";
pub const FROM_DATA: &str = "learned";
pub const FROM_TRANSLIT: &str = "translit";

/// The most aliases a store keeps for one subject (a bound on what a step loads).
pub const MAX_ALIASES: i64 = 3000;

/// The script of a text: Tamil, Devanagari, or Latin (also digits and anything else).
pub fn script(text: &str) -> &'static str {
    let mut tamil = false;
    for c in text.chars() {
        match c as u32 {
            0x0B80..=0x0BFF => tamil = true,
            0x0900..=0x097F => return "devanagari",
            _ => {}
        }
    }
    if tamil { "tamil" } else { "latin" }
}

/// The folded form two spellings of one name share: lower case, the digraphs written both ways
/// in India folded (`th`, `dh`, `kh`, `gh`, `bh`, `ph`, `ck`, `sh`), long vowels shortened, doubled letters made one, a
/// trailing `h` dropped. `Karthik`, `Karthick` and `Kartik` are one form. A word with Tamil letters is folded in its own
/// script ([`translit::fold_tamil`]); the Latin spelling of it is a `translit` row of the same target. Words are kept
/// apart by a space.
pub fn norm(text: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for w in text.split(|c: char| !(c.is_alphanumeric() || is_tamil(c))).filter(|w| !w.is_empty()) {
        if w.chars().any(is_tamil) {
            words.push(translit::fold_tamil(w));
            continue;
        }
        let mut s: String = w.chars().flat_map(char::to_lowercase).collect();
        for (from, to) in [
            ("ck", "k"), ("kh", "k"), ("gh", "g"), ("th", "t"), ("dh", "d"), ("bh", "b"), ("ph", "f"), ("sh", "s"),
            ("ch", "s"), ("ee", "i"), ("oo", "u"), ("aa", "a"), ("ii", "i"), ("uu", "u"), ("w", "v"), ("z", "s"),
            ("c", "k"), ("q", "k"),
        ] {
            s = s.replace(from, to);
        }
        let mut folded = String::new();
        for c in s.chars() {
            if !folded.ends_with(c) {
                folded.push(c);
            }
        }
        if folded.len() > 3 && folded.ends_with('h') {
            folded.pop();
        }
        // A light stem so `requests` and `requesting` are one word (words of six letters or more only).
        if folded.len() > 5 {
            for suffix in ["ing", "es", "ed", "s"] {
                if folded.ends_with(suffix) && !folded.ends_with("ss") {
                    folded.truncate(folded.len() - suffix.len());
                    break;
                }
            }
        }
        words.push(folded);
    }
    words.join(" ")
}
fn is_tamil(c: char) -> bool {
    matches!(c as u32, 0x0B80..=0x0BFF | 0x200C | 0x200D)
}

/// The words of a text, each folded by [`norm`] (so a lookup compares like with like).
pub fn tokens(text: &str) -> Vec<String> {
    norm(text).split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// One alias to write.
#[derive(Clone, Copy)]
pub struct New<'a> {
    pub subject: &'a str,
    pub text: &'a str,
    pub target: &'a str,
    pub source: &'a str,
    pub status: &'a str,
    pub now_ms: i64,
}

/// Adds one alias (idempotent on its key). `true` when it was new. Empty or one-letter forms are not aliases.
pub fn add(db: &mut dyn Db, a: &New) -> Result<bool> {
    let n = norm(a.text);
    if n.chars().filter(|c| *c != ' ').count() < 2 {
        return Ok(false);
    }
    let changed = db.exec(
        "INSERT OR IGNORE INTO smr_alias(subject, norm, text, script, target, source, status, recorded_ms) VALUES(?, ?, ?, ?, ?, ?, ?, ?)",
        &[a.subject.into(), n.as_str().into(), a.text.into(), script(a.text).into(), a.target.into(), a.source.into(), a.status.into(), a.now_ms.into()],
    )?;
    Ok(changed > 0)
}

/// [`add`], and for a Latin text the Tamil-script form as a `translit` row  of the same target: IndicXlit's
/// job in the brain notes 12.2, for names and short phrases only. Returns `true` when the alias itself was new.
pub fn add_both(db: &mut dyn Db, x: &Xlit, a: &New) -> Result<bool> {
    let new = add(db, a)?;
    if a.source != FROM_TRANSLIT && script(a.text) == "latin" && a.text.chars().count() <= 60 {
        // A text the full model has read keeps the model's rows, not the table's ; a text that is new here (an alias
        // erased and written again) is read again.
        if new {
            let _ = db.exec("DELETE FROM smr_xlit WHERE subject = ? AND text = ?", &[a.subject.into(), a.text.into()]);
        }
        if (new || !super::xlit::done(db, a.subject, a.text))
            && let Some(t) = x.phrase(a.text)
        {
            add(db, &New { text: &t, source: FROM_TRANSLIT, status: "proposed", ..*a })?;
        }
    }
    Ok(new)
}

/// What the graph and the rows say a target is called: the node's name, and each word of it from three letters (a first
/// name alone, a surname alone), as the owner gave them. Honorifics are not words of a name.
pub fn from_name(db: &mut dyn Db, x: &Xlit, subject: &str, target: &str, name: &str, source: &str, now_ms: i64) -> Result<u32> {
    let mut n = 0;
    let mut forms: Vec<String> = alloc::vec![name.to_string()];
    for w in name.split_whitespace() {
        if w.chars().count() >= 3 && !HONORIFICS.contains(&norm(w).as_str()) {
            forms.push(w.to_string());
        }
    }
    for f in &forms {
        n += u32::from(add_both(db, x, &New { subject, text: f, target, source, status: "confirmed", now_ms })?);
    }
    Ok(n)
}

/// Words that go before a name and are not part of it.
const HONORIFICS: [&str; 12] = ["dr", "mr", "mrs", "ms", "sir", "miss", "madam", "mam", "teacher", "aunty", "uncle", "anna"];

/// The aliases of a subject as lookup maps: `norm` to the distinct targets it names.
pub struct Book {
    by_norm: BTreeMap<String, Vec<(String, String)>>,
}
impl Book {
    /// Loads the subject's aliases (at most [`MAX_ALIASES`]).
    pub fn load(db: &mut dyn Db, subject: &str) -> Result<Book> {
        let rows = db.query("SELECT norm, target, status FROM smr_alias WHERE subject = ? AND status != 'rejected' LIMIT ?", &[subject.into(), MAX_ALIASES.into()])?;
        let mut by_norm: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for r in &rows {
            let (Some(n), Some(t)) = (r.first().and_then(Sql::text), r.get(1).and_then(Sql::text)) else { continue };
            let status = r.get(2).and_then(Sql::text).unwrap_or("proposed");
            let list = by_norm.entry(n.to_string()).or_default();
            if !list.iter().any(|(x, _)| x == t) {
                list.push((t.to_string(), status.to_string()));
            }
        }
        Ok(Book { by_norm })
    }
    /// The one target a folded form names, or none when it names none or several (a form that could be anyone is never
    /// a match: the entity-name-quality rule).
    pub fn one(&self, norm: &str) -> Option<&str> {
        match self.by_norm.get(norm).map(Vec::as_slice) {
            Some([(t, _)]) => Some(t),
            _ => None,
        }
    }
    /// Every target a folded form names.
    pub fn all(&self, norm: &str) -> Vec<&str> {
        self.by_norm.get(norm).map(|l| l.iter().map(|(t, _)| t.as_str()).collect()).unwrap_or_default()
    }
    /// Adds a form to the in-memory book (a nickname just learned), so the rest of the step sees it.
    pub fn insert(&mut self, norm: &str, target: &str, status: &str) {
        let list = self.by_norm.entry(norm.to_string()).or_default();
        if !list.iter().any(|(x, _)| x == target) {
            list.push((target.to_string(), status.to_string()));
        }
    }
    /// Whether the form is known at all (to any target).
    pub fn knows(&self, norm: &str) -> bool {
        self.by_norm.contains_key(norm)
    }
    /// The targets a text names, each once, with how many forms of it were seen: its words and its two-word runs are
    /// looked up folded. Bounded by the text.
    pub fn find(&self, text: &str) -> Vec<(String, u32)> {
        let ws = tokens(text);
        let mut out: Vec<(String, u32)> = Vec::new();
        let mut bump = |t: &str| match out.iter_mut().find(|(x, _)| x == t) {
            Some(e) => e.1 += 1,
            None => out.push((t.to_string(), 1)),
        };
        let mut i = 0;
        while i < ws.len() {
            // A two-word form first ("karti rao"), so its first word alone does not count twice.
            if let Some(next) = ws.get(i + 1)
                && let Some(t) = self.one(&format!("{} {}", ws[i], next))
            {
                bump(t);
                i += 2;
                continue;
            }
            if let Some(t) = self.one(&ws[i]) {
                bump(t);
            }
            i += 1;
        }
        out
    }
    /// A name-like word of a text that is not known, but is a short form of a known one: `karti` for `kartik`. Returns
    /// (the word as written, the target). Only the one target a prefix of four or more letters fits.
    pub fn nickname_of(&self, word: &str) -> Option<String> {
        let w = norm(word);
        if w.chars().count() < 4 || w.contains(' ') || self.knows(&w) {
            return None;
        }
        let mut hit: Option<&str> = None;
        for (n, targets) in &self.by_norm {
            if n.contains(' ') || n.chars().count() <= w.chars().count() || !n.starts_with(w.as_str()) {
                continue;
            }
            for (t, _) in targets {
                match hit {
                    None => hit = Some(t),
                    Some(h) if h == t => {}
                    Some(_) => return None,
                }
            }
        }
        hit.map(str::to_string)
    }
}

/// The targets whose alias folds like `text`, best first: `(target, score)` with 1.0 for the whole text, 0.9 for one
/// word of it. A lookup for `resolve_entity` and `search`: never writes.
pub fn lookup(db: &mut dyn Db, subject: &str, text: &str) -> Result<Vec<(String, f64)>> {
    let book = Book::load(db, subject)?;
    let n = norm(text);
    let mut out: Vec<(String, f64)> = book.all(&n).into_iter().map(|t| (t.to_string(), 1.0)).collect();
    for w in tokens(text) {
        for t in book.all(&w) {
            if !out.iter().any(|(x, _)| x == t) {
                out.push((t.to_string(), 0.9));
            }
        }
    }
    Ok(out)
}

/// A search text with the other-script forms of the names it uses added (the brain notes 12.2, query expansion): "Ravi" also
/// looks for `ஆரவ்`, and a Tamil-script name also looks for the Latin one. Only aliases the store already holds; the
/// words of the text stay first and unchanged. At most 3 targets and 8 added forms, so the keyword leg stays small. The
/// embedding of the question is made from the original text, not from this one.
pub fn expand(db: &mut dyn Db, subject: &str, text: &str) -> Result<String> {
    let book = Book::load(db, subject)?;
    let mut extra: Vec<String> = Vec::new();
    let have = tokens(text);
    for (target, _) in book.find(text).into_iter().take(3) {
        let rows = db.query("SELECT text FROM smr_alias WHERE subject = ? AND target = ? AND status != 'rejected' ORDER BY norm, text LIMIT 12", &[subject.into(), target.as_str().into()])?;
        for r in &rows {
            let Some(form) = r.first().and_then(Sql::text) else { continue };
            let n = norm(form);
            if !n.contains(' ') && !have.contains(&n) && !extra.iter().any(|e| norm(e) == n) && extra.len() < 8 {
                extra.push(form.to_string());
            }
        }
    }
    if extra.is_empty() { Ok(text.to_string()) } else { Ok(format!("{text} {}", extra.join(" "))) }
}
