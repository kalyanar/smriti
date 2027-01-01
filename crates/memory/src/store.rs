//! The schema and every read and write, over [`Db`]. Statements are plain SQLite and FTS5, the subset a
//! Durable Object's SQL runs (checked on local workerd: `scripts/test-cloud-host.py`, scenario `memory`).
//!
//! An item is one note: a key the host chooses (a request id, so a retried write is the same note), a
//! section (who may read it is the host's decision; a search names the sections it may return), a kind, a
//! body and a time. Supersession and forgetting are states, never deletes of the row:
//! - **superseded**: out of both indexes, body kept as history, `superseded_by` names the note that replaced it;
//! - **forgotten**: out of both indexes, body emptied and its vector bytes zeroed (the derived copies go
//!   too), key kept as a tombstone so a retried write of a forgotten note is refused, not revived.
use crate::query::{self, Mode, Stop};
use crate::vector;
use crate::{Db, Embedder, Kind, MemoryError, Result, SEGMENT, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

/// The Devanagari-safe tokenizer: `unicode61`'s default categories cut words at vowel signs (`ब` alone
/// would match `बेटी`); adding `M*` keeps them whole, identically on both hosts.
pub const TOKENIZE: &str = "porter unicode61 categories 'L* N* Co M*'";

pub const SCHEMA: [&str; 8] = [
    "CREATE TABLE IF NOT EXISTS smriti_mem_item(id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, subject TEXT NOT NULL DEFAULT '', section INTEGER NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL, keys TEXT NOT NULL DEFAULT '', valid_from_ms INTEGER NOT NULL, valid_to_ms INTEGER, superseded_by TEXT, state INTEGER NOT NULL DEFAULT 0, vec INTEGER NOT NULL DEFAULT 0, author TEXT, label TEXT, origin TEXT)",
    "CREATE TABLE IF NOT EXISTS smriti_mem_section(code INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE)",
    "CREATE VIRTUAL TABLE IF NOT EXISTS smriti_mem_fts USING fts5(body, keys, content='smriti_mem_item', content_rowid='id', tokenize=\"porter unicode61 categories 'L* N* Co M*'\")",
    "CREATE TABLE IF NOT EXISTS smriti_mem_vec(seg INTEGER PRIMARY KEY, dim INTEGER NOT NULL, tags BLOB NOT NULL, vecs BLOB NOT NULL)",
    "CREATE TABLE IF NOT EXISTS smriti_mem_meta(k TEXT PRIMARY KEY, v TEXT NOT NULL) WITHOUT ROWID",
    // Typed edges between notes by key (the links: from slug, to slug, link type), walked both ways.
    // Typed edges (crate::links). Ends are `person:<relations node id>` or `note:<key>`.
    "CREATE TABLE IF NOT EXISTS smriti_mem_link(id INTEGER PRIMARY KEY, src TEXT NOT NULL, type TEXT NOT NULL, dst TEXT NOT NULL, status TEXT NOT NULL, source TEXT NOT NULL, valid_from_ms INTEGER NOT NULL, valid_until_ms INTEGER, superseded_by INTEGER)",
    "CREATE INDEX IF NOT EXISTS smriti_mem_link_src ON smriti_mem_link(src, type, dst)",
    "CREATE INDEX IF NOT EXISTS smriti_mem_link_dst ON smriti_mem_link(dst, type, src)",
];
const LIVE: i64 = 0;
const SUPERSEDED: i64 = 1;
const FORGOTTEN: i64 = 2;

/// Retrieval settings. [`Config::default`] is the recommendation in docs/CLOUD-MEMORY-OPTIONS.md: vectors on,
/// 1024d Qwen3-Embedding-0.6B int8, OR with phrase pairs, stop words, RRF with c 10 and vectors weighted 2.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Vector dimension stored. 1024 by default; 512 is the fallback if storage matters.
    pub dim: usize,
    /// int8 scale (see [`vector::quantize`]); fixed per model and dimension, since notes arrive one at a time.
    pub scale: f32,
    /// Use the vector leg when a query vector is given.
    pub vectors: bool,
    pub mode: Mode,
    pub stop: Stop,
    pub max_terms: usize,
    /// Candidates taken from each leg before fusion.
    pub depth: usize,
    pub rrf_c: f64,
    pub w_keyword: f64,
    pub w_vector: f64,
    pub max_body: usize,
    /// A vector hit joins the fusion only if its cosine to the query is at least this. `None` (the default) keeps
    /// every candidate, as before. Per embedding model: unrelated texts sit near 0.1 to 0.3 for most of them.
    pub min_cosine: Option<f32>,
}
impl Default for Config {
    fn default() -> Self {
        Config {
            dim: 1024,
            // The 99.9th percentile of |x| of Qwen3-Embedding-0.6B at 1024d on LongMemEval user turns.
            scale: 1093.69,
            vectors: true,
            mode: Mode::OrBigram,
            stop: Stop::Large,
            max_terms: 64,
            depth: 50,
            rrf_c: 10.0,
            w_keyword: 1.0,
            w_vector: 2.0,
            max_body: 65_536,
            min_cosine: None,
        }
    }
}

/// The subject a note has when none is named: the person's own. A note stored with an empty subject (older stores) counts as this.
pub const OWN_SUBJECT: &str = "me";

/// A limit on which notes a read may see: a list of subjects and a list of kinds. `None` for a list means no limit on that
/// axis; `Some(empty)` matches nothing. It is applied inside the query, before ranking and before the result limit, so a note
/// outside it is never returned, never counted and never takes a slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub subjects: Option<Vec<String>>,
    pub kinds: Option<Vec<String>>,
    /// Only notes whose time (`valid_from_ms`: the event time if the note was given one, else when it was written) is at or after this.
    pub since_ms: Option<i64>,
    /// Only notes whose time is before this (exclusive).
    pub until_ms: Option<i64>,
    /// Only notes whose time of day (UTC) is in `[start, end)` milliseconds since midnight; `start > end` wraps past midnight.
    pub time_of_day: Option<(i64, i64)>,
    /// Rules on who wrote a note and how the host marked it. A note must pass at least one rule of every group (two scopes
    /// narrowed together keep both their groups). No group: no limit. An empty group: nothing.
    pub any_of: Vec<Vec<Rule>>,
}

/// One way a note may be seen: every list that is given must hold the note's value (`None` in a list stands for a note that
/// has none), and a note with no label is admitted only with `unlabelled` (or `None` in `labels`). A rule that names no list
/// admits nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rule {
    pub authors: Option<Vec<Option<String>>>,
    pub subjects: Option<Vec<String>>,
    pub labels: Option<Vec<Option<String>>>,
    pub origins: Option<Vec<Option<String>>>,
    pub keys: Option<Vec<String>>,
    pub unlabelled: bool,
}
impl Rule {
    fn empty(&self) -> bool {
        self.authors.is_none() && self.subjects.is_none() && self.labels.is_none() && self.origins.is_none() && self.keys.is_none()
    }
    /// Whether the rule admits a note with this key, subject (empty: [`OWN_SUBJECT`]) and marks.
    pub fn admits(&self, key: &str, subject: &str, marks: &Marks) -> bool {
        let subject = if subject.is_empty() { OWN_SUBJECT } else { subject };
        let holds = |list: &Option<Vec<Option<String>>>, v: &Option<String>| list.as_ref().is_none_or(|l| l.contains(v));
        let label = match &marks.label {
            Some(_) => holds(&self.labels, &marks.label),
            None => self.unlabelled || self.labels.as_ref().is_some_and(|l| l.contains(&None)),
        };
        !self.empty()
            && label
            && holds(&self.authors, &marks.author)
            && holds(&self.origins, &marks.origin)
            && self.subjects.as_ref().is_none_or(|l| l.iter().any(|x| x == subject))
            && self.keys.as_ref().is_none_or(|l| l.iter().any(|x| x == key))
    }
    /// The rule as one SQL term over `i`. Each list is one JSON parameter: a host may bind only so many.
    fn sql(&self, params: &mut Vec<Sql>) -> String {
        if self.empty() {
            return "0".into();
        }
        let mut terms: Vec<String> = Vec::new();
        let mut within = |column: &str, values: Vec<&str>, null: bool| {
            params.push(Sql::Text(json_list(&values)));
            let listed = format!("{column} IN (SELECT value FROM json_each(?))");
            // `IN` of a NULL column is unknown, which a NOT around the clause would keep unknown.
            if null { format!("({column} IS NULL OR {listed})") } else { format!("COALESCE({listed}, 0)") }
        };
        fn marked(list: &[Option<String>]) -> (Vec<&str>, bool) {
            (list.iter().flatten().map(String::as_str).collect(), list.contains(&None))
        }
        match &self.labels {
            Some(l) => {
                let (values, null) = marked(l);
                terms.push(within("i.label", values, null || self.unlabelled));
            }
            None if !self.unlabelled => terms.push("i.label IS NOT NULL".into()),
            None => {}
        }
        for (column, list) in [("i.author", &self.authors), ("i.origin", &self.origins)] {
            if let Some(l) = list {
                let (values, null) = marked(l);
                terms.push(within(column, values, null));
            }
        }
        if let Some(l) = &self.subjects {
            terms.push(within("COALESCE(NULLIF(i.subject, ''), 'me')", l.iter().map(String::as_str).collect(), false));
        }
        if let Some(l) = &self.keys {
            terms.push(within("i.key", l.iter().map(String::as_str).collect(), false));
        }
        if terms.is_empty() { "1".into() } else { format!("({})", terms.join(" AND ")) }
    }
}
fn json_list(values: &[&str]) -> String {
    let mut out = String::from("[");
    for (n, v) in values.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        out.push('"');
        for c in v.chars() {
            match c {
                '"' | '\\' => {
                    out.push('\\');
                    out.push(c);
                }
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
    }
    out.push(']');
    out
}

/// What the host says about a note: who wrote it, how it is classed and where its content came from. Smriti stores them and
/// filters by them; it gives them no meaning of its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    pub author: Option<String>,
    pub label: Option<String>,
    pub origin: Option<String>,
}
impl Marks {
    pub fn is_empty(&self) -> bool {
        self.author.is_none() && self.label.is_none() && self.origin.is_none()
    }
}
impl Scope {
    /// Whether a note with this subject (empty: [`OWN_SUBJECT`]) and kind is inside.
    pub fn allows(&self, subject: &str, kind: &str) -> bool {
        let subject = if subject.is_empty() { OWN_SUBJECT } else { subject };
        self.subjects.as_ref().is_none_or(|v| v.iter().any(|x| x == subject))
            && self.kinds.as_ref().is_none_or(|v| v.iter().any(|x| x == kind))
    }
    /// Whether a note with this key (empty: not written yet), subject, kind and marks is inside (time limits aside).
    pub fn allows_marked(&self, key: &str, subject: &str, kind: &str, marks: &Marks) -> bool {
        self.allows(subject, kind) && self.any_of.iter().all(|g| g.iter().any(|r| r.admits(key, subject, marks)))
    }
    /// Whether the stored note is inside (time limits aside).
    pub fn allows_note(&self, item: &Item) -> bool {
        self.allows_marked(&item.key, &item.subject, &item.kind, &item.marks)
    }
    /// Whether this limits nothing.
    pub fn is_open(&self) -> bool {
        *self == Scope::default()
    }
    /// Whether a note time (ms since the epoch) is inside the time limits.
    pub fn in_window(&self, t: i64) -> bool {
        let day = t.rem_euclid(86_400_000);
        self.since_ms.is_none_or(|a| t >= a)
            && self.until_ms.is_none_or(|b| t < b)
            && self.time_of_day.is_none_or(|(a, b)| if a <= b { day >= a && day < b } else { day >= a || day < b })
    }
    /// The two scopes together: a note must be inside both. A list on one side only is kept; on both sides, the common part.
    pub fn narrow(&self, other: &Scope) -> Scope {
        fn both(a: &Option<Vec<String>>, b: &Option<Vec<String>>) -> Option<Vec<String>> {
            match (a, b) {
                (None, x) | (x, None) => x.clone(),
                (Some(a), Some(b)) => Some(a.iter().filter(|x| b.contains(x)).cloned().collect()),
            }
        }
        Scope {
            subjects: both(&self.subjects, &other.subjects),
            kinds: both(&self.kinds, &other.kinds),
            since_ms: self.since_ms.into_iter().chain(other.since_ms).max(),
            until_ms: self.until_ms.into_iter().chain(other.until_ms).min(),
            time_of_day: self.time_of_day.or(other.time_of_day),
            any_of: self.any_of.iter().chain(&other.any_of).cloned().collect(),
        }
    }
    /// ` AND ...` terms over a `smriti_mem_item` aliased `i`, with their parameters; empty when nothing is limited.
    pub fn clause(&self) -> (String, Vec<Sql>) {
        let (mut sql, mut params) = (String::new(), Vec::new());
        let mut term = |column: &str, list: &Option<Vec<String>>| {
            let Some(list) = list else { return };
            if list.is_empty() {
                sql.push_str(" AND 0");
                return;
            }
            sql.push_str(&format!(" AND {column} IN ({})", vec!["?"; list.len()].join(",")));
            params.extend(list.iter().map(|x| Sql::Text(x.clone())));
        };
        term("COALESCE(NULLIF(i.subject, ''), 'me')", &self.subjects);
        term("i.kind", &self.kinds);
        if let Some(t) = self.since_ms {
            sql.push_str(" AND i.valid_from_ms >= ?");
            params.push(Sql::Int(t));
        }
        if let Some(t) = self.until_ms {
            sql.push_str(" AND i.valid_from_ms < ?");
            params.push(Sql::Int(t));
        }
        if let Some((a, b)) = self.time_of_day {
            let day = "(((i.valid_from_ms % 86400000) + 86400000) % 86400000)";
            sql.push_str(&if a <= b { format!(" AND {day} >= ? AND {day} < ?") } else { format!(" AND ({day} >= ? OR {day} < ?)") });
            params.push(Sql::Int(a));
            params.push(Sql::Int(b));
        }
        for group in &self.any_of {
            let rules: Vec<String> = group.iter().map(|r| r.sql(&mut params)).collect();
            if rules.is_empty() {
                sql.push_str(" AND 0");
            } else {
                sql.push_str(&format!(" AND ({})", rules.join(" OR ")));
            }
        }
        (sql, params)
    }
}

/// One note to write.
#[derive(Clone, Copy, Debug)]
pub struct Note<'a> {
    pub key: &'a str,
    /// The relations node id whose brain this note is in (a brain is subject and section); empty for
    /// the tenant's own.
    pub subject: &'a str,
    pub section: &'a str,
    pub kind: &'a str,
    pub body: &'a str,
    pub at_ms: i64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Written {
    pub id: i64,
    /// False when the key already held this same note: nothing was added.
    pub new: bool,
}

/// How a note is named wherever it is listed: its key, its kind and its subject (`OWN_SUBJECT` when it has none).
/// What a delete reports, and what a search or export shows for the same note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteRef {
    pub key: String,
    pub kind: String,
    pub subject: String,
}
impl NoteRef {
    pub fn of(item: &Item) -> NoteRef {
        let subject = if item.subject.is_empty() { OWN_SUBJECT } else { &item.subject };
        NoteRef { key: item.key.clone(), kind: item.kind.clone(), subject: subject.to_string() }
    }
}

/// A note as stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: i64,
    pub key: String,
    /// The relations node id whose brain holds the note; empty for the tenant's own.
    pub subject: String,
    pub section: String,
    pub kind: String,
    pub body: String,
    /// Extra index text (aliases, extracted facts): searched, never shown as the note.
    pub keys: String,
    pub valid_from_ms: i64,
    pub valid_to_ms: Option<i64>,
    pub state: State,
    pub superseded_by: Option<String>,
    pub has_vector: bool,
    pub marks: Marks,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Live,
    Superseded,
    Forgotten,
}

/// What the vector leg did on a search. A failure is said, never shown as "no memories" (SPEC BL-8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VectorLeg {
    Used,
    /// Off in [`Config`], or no query vector and no embedder.
    Off,
    /// No stored vectors yet.
    Empty,
    /// The embedder failed, or the stored vectors are another model's: keyword results only.
    Failed,
}
impl VectorLeg {
    pub fn name(self) -> &'static str {
        match self {
            VectorLeg::Used => "used",
            VectorLeg::Off => "off",
            VectorLeg::Empty => "empty",
            VectorLeg::Failed => "failed",
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub id: i64,
    pub key: String,
    pub section: String,
    pub kind: String,
    pub body: String,
    pub valid_from_ms: i64,
    pub marks: Marks,
    /// The fused score.
    pub score: f64,
    /// 1-based rank in each leg's candidates, where it was one.
    pub keyword_rank: Option<u32>,
    pub vector_rank: Option<u32>,
    /// BM25 rounded to 9 decimals (lower is better, as SQLite reports it).
    pub bm25: Option<f64>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub hits: Vec<Hit>,
    pub vector: VectorLeg,
    /// The MATCH expression the keyword leg ran (empty: the leg was skipped).
    pub expression: String,
}

fn err(text: &str) -> MemoryError {
    MemoryError(text.into())
}
fn plain(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.' | b':'))
        && !s.contains("..")
}
fn tx<T>(db: &mut dyn Db, mut work: impl FnMut(&mut dyn Db) -> Result<T>) -> Result<T> {
    let mut out = None;
    db.transaction(&mut |db| {
        out = Some(work(db)?);
        Ok(())
    })?;
    out.ok_or_else(|| err("The transaction did not run"))
}

/// Creates the tables. Safe to call on every open.
pub fn create(db: &mut dyn Db) -> Result<()> {
    // Only the tables of the features built: a store opened later by a build with more features gains its
    // tables then (every statement is CREATE ... IF NOT EXISTS).
    #[allow(unused_mut)]
    let mut all: Vec<&[&str]> = alloc::vec![&SCHEMA[..]];
    #[cfg(feature = "time")]
    all.extend([
        &crate::events::SCHEMA[..],
        &crate::loops::SCHEMA[..],
        &crate::timeline::SCHEMA[..],
    ]);
    for statement in all.into_iter().flatten() {
        db.exec(statement, &[])?;
    }
    // A store made before a note had an author, a label and an origin gains the columns, empty.
    for column in ["author", "label", "origin"] {
        if db.query(&format!("SELECT {column} FROM smriti_mem_item LIMIT 0"), &[]).is_err() {
            db.exec(&format!("ALTER TABLE smriti_mem_item ADD COLUMN {column} TEXT"), &[])?;
        }
    }
    secure_index(db);
    Ok(())
}

/// Makes the keyword index remove a note's words from its pages when the note leaves it (FTS5 `secure-delete`); without it a
/// deleted note's words stay in the index until a later merge. Set once per store, followed by one rewrite of the index so
/// that words removed before are gone too. A SQLite that does not know the option keeps the old behaviour.
fn secure_index(db: &mut dyn Db) {
    if db.query("SELECT 1 FROM smriti_mem_fts_config WHERE k = 'secure-delete'", &[]).is_ok_and(|r| !r.is_empty()) {
        return;
    }
    if db.exec("INSERT INTO smriti_mem_fts(smriti_mem_fts, rank) VALUES('secure-delete', 1)", &[]).is_ok() {
        let _ = db.exec("INSERT INTO smriti_mem_fts(smriti_mem_fts) VALUES('optimize')", &[]);
    }
}

fn meta(db: &mut dyn Db, k: &str) -> Result<Option<String>> {
    let rows = db.query("SELECT v FROM smriti_mem_meta WHERE k = ?", &[k.into()])?;
    Ok(rows
        .first()
        .and_then(|r| r.first())
        .and_then(Sql::text)
        .map(str::to_string))
}
fn vector_tag(model: &str, cfg: &Config) -> String {
    format!("{model}|{}|{}", cfg.dim, cfg.scale)
}
/// Which model's vectors are stored, as `model|dim|scale`, or none yet.
pub fn vector_model(db: &mut dyn Db) -> Result<Option<String>> {
    meta(db, "vectors")
}

fn section_code(db: &mut dyn Db, name: &str, create: bool) -> Result<Option<i64>> {
    let find = |db: &mut dyn Db| -> Result<Option<i64>> {
        let rows = db.query(
            "SELECT code FROM smriti_mem_section WHERE name = ?",
            &[name.into()],
        )?;
        Ok(rows.first().and_then(|r| r.first()).and_then(Sql::int))
    };
    if let Some(code) = find(db)? {
        return Ok(Some(code));
    }
    if !create {
        return Ok(None);
    }
    let count = db.query("SELECT COUNT(*) FROM smriti_mem_section", &[])?;
    if count
        .first()
        .and_then(|r| r.first())
        .and_then(Sql::int)
        .unwrap_or(0)
        >= 255
    {
        return Err(err("Too many memory sections"));
    }
    db.exec(
        "INSERT INTO smriti_mem_section(name) VALUES(?)",
        &[name.into()],
    )?;
    find(db)
}

fn item_of(row: &[Sql]) -> Result<Item> {
    let text = |at: usize| {
        row.get(at)
            .and_then(Sql::text)
            .map(str::to_string)
            .ok_or_else(|| err("Unreadable memory row"))
    };
    let int = |at: usize| {
        row.get(at)
            .and_then(Sql::int)
            .ok_or_else(|| err("Unreadable memory row"))
    };
    Ok(Item {
        id: int(0)?,
        key: text(1)?,
        subject: text(2)?,
        section: text(3)?,
        kind: text(4)?,
        body: text(5)?,
        keys: text(6)?,
        valid_from_ms: int(7)?,
        valid_to_ms: row.get(8).and_then(Sql::int),
        state: match int(9)? {
            LIVE => State::Live,
            SUPERSEDED => State::Superseded,
            _ => State::Forgotten,
        },
        superseded_by: row.get(10).and_then(Sql::text).map(str::to_string),
        has_vector: int(11)? == 1,
        marks: Marks {
            author: row.get(12).and_then(Sql::text).map(str::to_string),
            label: row.get(13).and_then(Sql::text).map(str::to_string),
            origin: row.get(14).and_then(Sql::text).map(str::to_string),
        },
    })
}
const ITEM: &str = "SELECT i.id, i.key, i.subject, s.name, i.kind, i.body, i.keys, i.valid_from_ms, i.valid_to_ms, i.state, i.superseded_by, i.vec, i.author, i.label, i.origin FROM smriti_mem_item i JOIN smriti_mem_section s ON s.code = i.section";

/// A note by key, in whatever state.
pub fn get(db: &mut dyn Db, key: &str) -> Result<Option<Item>> {
    let rows = db.query(&format!("{ITEM} WHERE i.key = ?"), &[key.into()])?;
    rows.first().map(|r| item_of(r)).transpose()
}

/// Sets what the host says about the note at `key`, replacing all three.
pub fn set_marks(db: &mut dyn Db, key: &str, marks: &Marks) -> Result<()> {
    let text = |v: &Option<String>| v.as_deref().map_or(Sql::Null, Into::into);
    db.exec("UPDATE smriti_mem_item SET author = ?, label = ?, origin = ? WHERE key = ?", &[text(&marks.author), text(&marks.label), text(&marks.origin), key.into()])?;
    Ok(())
}

/// An SQL expression for the key of the note a `note:<key>` or `event:<key>` reference in `column` rests on.
pub fn note_of_sql(column: &str) -> String {
    // Without events there are only `note:` references (and no events table to name).
    let event = if cfg!(feature = "time") { format!("(SELECT e.note FROM smriti_mem_event e WHERE e.key = substr({column}, 7))") } else { "NULL".into() };
    format!("(CASE WHEN {column} LIKE 'note:%' THEN substr({column}, 6) ELSE {event} END)")
}

/// An SQL expression naming the group of the note a reference rests on: empty for a note with no marks, else its subject and
/// marks. What the brain derives never draws on two groups at once, so that no scope can be shown words of a hidden note.
pub fn group_sql(column: &str) -> String {
    let note = note_of_sql(column);
    format!("COALESCE((SELECT CASE WHEN g.author IS NULL AND g.label IS NULL AND g.origin IS NULL THEN '' ELSE json_array(COALESCE(NULLIF(g.subject, ''), 'me'), g.author, g.label, g.origin) END FROM smriti_mem_item g WHERE g.key = {note}), '')")
}

/// The group (see [`group_sql`]) of a `note:` or `event:` reference.
pub fn group_of(db: &mut dyn Db, reference: &str) -> Result<String> {
    let rows = db.query(&format!("SELECT {} FROM (SELECT ? AS r)", group_sql("r")), &[reference.into()])?;
    Ok(rows.first().and_then(|r| r.first()).and_then(Sql::text).unwrap_or("").to_string())
}

/// An SQL condition, with its parameters, that the note a reference in `column` rests on is live and inside `scope`.
pub fn visible_sql(column: &str, scope: &Scope) -> (String, Vec<Sql>) {
    let (limit, params) = scope.clause();
    let note = note_of_sql(column);
    (format!("EXISTS (SELECT 1 FROM smriti_mem_item i WHERE i.key = {note} AND i.state = 0{limit})"), params)
}

fn check_note(cfg: &Config, note: &Note) -> Result<()> {
    if !plain(note.key, 200)
        || !plain(note.section, 64)
        || !plain(note.kind, 32)
        || !(note.subject.is_empty() || crate::links::valid_node(note.subject))
    {
        return Err(err("Invalid memory key, section or kind"));
    }
    if note.body.trim().is_empty() || note.body.len() > cfg.max_body {
        return Err(err("A note must be non-empty and within the size limit"));
    }
    Ok(())
}

fn insert(
    db: &mut dyn Db,
    cfg: &Config,
    note: &Note,
    vector: Option<(&str, &[f32])>,
) -> Result<Written> {
    if let Some(item) = get(db, note.key)? {
        if item.state == State::Forgotten {
            return Err(err("This note was forgotten; a new note needs a new key"));
        }
        if item.body != note.body
            || item.section != note.section
            || item.kind != note.kind
            || item.subject != note.subject
        {
            return Err(err("This key already holds a different note"));
        }
        if let (Some((model, v)), false, State::Live) = (vector, item.has_vector, item.state) {
            let code =
                section_code(db, note.section, false)?.ok_or_else(|| err("Section vanished"))?;
            set_vector(db, cfg, item.id, code, model, v)?;
        }
        return Ok(Written {
            id: item.id,
            new: false,
        });
    }
    let code = section_code(db, note.section, true)?.ok_or_else(|| err("Section unavailable"))?;
    db.exec(
        "INSERT INTO smriti_mem_item(key, subject, section, kind, body, valid_from_ms) VALUES(?, ?, ?, ?, ?, ?)",
        &[
            note.key.into(),
            note.subject.into(),
            code.into(),
            note.kind.into(),
            note.body.into(),
            note.at_ms.into(),
        ],
    )?;
    let id = get(db, note.key)?
        .ok_or_else(|| err("Written note not found"))?
        .id;
    db.exec(
        "INSERT INTO smriti_mem_fts(rowid, body, keys) VALUES(?, ?, '')",
        &[id.into(), note.body.into()],
    )?;
    if let Some((model, v)) = vector {
        set_vector(db, cfg, id, code, model, v)?;
    }
    Ok(Written { id, new: true })
}

/// Writes one note, with its vector when the host has one (`model` is the embedder's name). A key already
/// holding the same note is the same write (`new` false); a key holding another note, or a forgotten one,
/// is refused.
pub fn write(
    db: &mut dyn Db,
    cfg: &Config,
    note: Note,
    vector: Option<(&str, &[f32])>,
) -> Result<Written> {
    check_note(cfg, &note)?;
    tx(db, |db| insert(db, cfg, &note, vector))
}

/// [`write`], embedding with `embedder` first when vectors are on. An embedder failure still writes the
/// note, keyword-indexed only; [`missing_vectors`] finds it later.
pub fn write_embedded(
    db: &mut dyn Db,
    cfg: &Config,
    note: Note,
    embedder: Option<&mut dyn Embedder>,
) -> Result<Written> {
    check_note(cfg, &note)?;
    let embedded = match embedder {
        Some(e) if cfg.vectors => e
            .embed(note.body, Kind::Document)
            .ok()
            .map(|v| (String::from(e.model()), v)),
        _ => None,
    };
    write(
        db,
        cfg,
        note,
        embedded.as_ref().map(|(m, v)| (m.as_str(), v.as_slice())),
    )
}

/// Replaces the live note at `old_key` with `note`, in one transaction. The old one leaves both indexes and
/// keeps its body as history, with `superseded_by` naming the new one and `valid_to_ms` set. Same section only.
/// Its links move to the new note ([`crate::links::move_note`]).
pub fn supersede(
    db: &mut dyn Db,
    cfg: &Config,
    old_key: &str,
    note: Note,
    vector: Option<(&str, &[f32])>,
    at_ms: i64,
) -> Result<Written> {
    check_note(cfg, &note)?;
    tx(db, |db| {
        let old = get(db, old_key)?.ok_or_else(|| err("No note to supersede"))?;
        let whose = |s: &str| if s.is_empty() { OWN_SUBJECT.to_string() } else { s.to_string() };
        if whose(&old.subject) != whose(note.subject) {
            return Err(err("Only the subject's own note can supersede it"));
        }
        if old.state != State::Live || old.section != note.section || old.key == note.key {
            return Err(err(
                "Only a live note in the same section can be superseded by another key",
            ));
        }
        let written = insert(db, cfg, &note, vector)?;
        unindex(db, &old)?;
        db.exec(
            "UPDATE smriti_mem_item SET state = ?, valid_to_ms = ?, superseded_by = ? WHERE id = ?",
            &[
                SUPERSEDED.into(),
                at_ms.into(),
                note.key.into(),
                old.id.into(),
            ],
        )?;
        crate::links::move_note(db, old_key, note.key, at_ms)?;
        heal_index(db)?;
        Ok(written)
    })
}

/// SQLite before 3.53 (seen in 3.45.1 and 3.46.0; 3.53.2 is sound) can write a malformed page when an FTS5 `secure-delete`
/// empties it. After a note left the keyword index on such a SQLite, the index is checked and, if it is not sound, built again
/// from the live notes (which also leaves no word of the others behind). A newer SQLite, or a host that does not tell its
/// version, pays nothing; an old one reads the index once per delete, and every live note when it has to be built again.
pub(crate) fn heal_index(db: &mut dyn Db) -> Result<()> {
    let Ok(rows) = db.query("SELECT sqlite_version()", &[]) else { return Ok(()) };
    let mut v = rows.first().and_then(|r| r.first()).and_then(Sql::text).unwrap_or("").split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let old = matches!((v.next(), v.next()), (Some(3), Some(minor)) if minor < 53);
    if !old {
        return Ok(());
    }
    // Inside a transaction the delete is still pending: it is written out first, so that the check reads what will be stored.
    let _ = db.exec("INSERT INTO smriti_mem_fts(smriti_mem_fts) VALUES('flush')", &[]);
    if db.exec("INSERT INTO smriti_mem_fts(smriti_mem_fts) VALUES('integrity-check')", &[]).is_ok() {
        return Ok(());
    }
    db.exec("INSERT INTO smriti_mem_fts(smriti_mem_fts) VALUES('delete-all')", &[])?;
    db.exec("INSERT INTO smriti_mem_fts(rowid, body, keys) SELECT id, body, keys FROM smriti_mem_item WHERE state = 0", &[])?;
    Ok(())
}

/// Takes a live note out of the keyword index and zeroes its vector slot.
fn unindex(db: &mut dyn Db, item: &Item) -> Result<()> {
    db.exec(
        "INSERT INTO smriti_mem_fts(smriti_mem_fts, rowid, body, keys) VALUES('delete', ?, ?, ?)",
        &[
            item.id.into(),
            item.body.as_str().into(),
            item.keys.as_str().into(),
        ],
    )?;
    if item.has_vector {
        clear_vector(db, item.id)?;
    }
    stale_successor(db, item)
}

/// A store that embeds a chat message together with the one before it (`SMRITI_INDEX_UNIT=round`, see [`missing_round`])
/// holds a note's words in the next message's vector too: when the note goes, that vector is destroyed and computed again.
/// `vec = -1` also refuses a vector computed before the note went and stored after.
fn stale_successor(db: &mut dyn Db, item: &Item) -> Result<()> {
    let Some((tag, _)) = crate::context::chat_line(&item.key) else { return Ok(()) };
    if meta(db, "round_vectors")?.is_none() {
        return Ok(());
    }
    let rows = db.query(
        "SELECT id, key FROM smriti_mem_item WHERE id > ? AND id <= ? AND state = 0 ORDER BY id",
        &[item.id.into(), (item.id + crate::context::BACK).into()],
    )?;
    let next = rows.iter().find(|r| r.get(1).and_then(Sql::text).and_then(crate::context::chat_line).is_some_and(|(t, _)| t == tag));
    if let Some(id) = next.and_then(|r| r.first()).and_then(Sql::int) {
        clear_vector(db, id)?;
        db.exec("UPDATE smriti_mem_item SET vec = -1 WHERE id = ?", &[id.into()])?;
    }
    Ok(())
}

/// [`missing_vectors`] for a store indexed by exchange: a chat message's text to embed is the message before it (same chat,
/// no silence over `gap_ms`) and then its own. The note itself is unchanged and no row is added.
pub fn missing_round(db: &mut dyn Db, limit: usize, gap_ms: i64) -> Result<Vec<(i64, String)>> {
    let mut todo = missing_vectors(db, limit)?;
    let mut any = false;
    for (id, text) in &mut todo {
        // A message marked otherwise than the one before it is embedded alone: its vector must not carry the other's words.
        if let Some(prev) = crate::context::previous(db, *id, gap_ms)? {
            let short: String = prev.chars().take(2000).collect();
            *text = format!("{short}\n{text}");
            any = true;
        }
    }
    if any && meta(db, "round_vectors")?.is_none() {
        db.exec("INSERT INTO smriti_mem_meta(k, v) VALUES('round_vectors', '1')", &[])?;
    }
    Ok(todo)
}

/// Forgets a note: out of both indexes, body emptied, vector bytes zeroed, key kept as a tombstone.
/// True when something was forgotten now; false when there was nothing (no such key, or already forgotten).
pub fn forget(db: &mut dyn Db, key: &str, at_ms: i64) -> Result<bool> {
    tx(db, |db| {
        let Some(item) = get(db, key)? else {
            return Ok(false);
        };
        match item.state {
            State::Forgotten => return Ok(false),
            State::Live => unindex(db, &item)?,
            State::Superseded => {}
        }
        db.exec(
            "DELETE FROM smriti_mem_link WHERE src = ?1 OR dst = ?1",
            &[format!("note:{key}").as_str().into()],
        )?;
        // A build without `time` has no timeline table. A store written by a build with it keeps entries
        // for a note this build forgets: open such a store with `time` on (the design notes section 10).
        #[cfg(feature = "time")]
        db.exec(
            "DELETE FROM smriti_mem_timeline WHERE source = ?",
            &[format!("note:{key}").as_str().into()],
        )?;
        db.exec(
            "UPDATE smriti_mem_item SET body = '', keys = '', state = ?, valid_to_ms = ?, vec = 0 WHERE id = ?",
            &[FORGOTTEN.into(), at_ms.into(), item.id.into()],
        )?;
        heal_index(db)?;
        Ok(true)
    })
}

/// Removes a note outright, in any state: out of the keyword index if live, its vector slot zeroed whatever
/// its flag says, its links and timeline entries, and the row itself (no tombstone). Deleting one person
/// (an erase of one person's rows); `forget` keeps the key, this does not. Returns the row id removed.
pub fn purge(db: &mut dyn Db, key: &str) -> Result<Option<i64>> {
    let Some(item) = get(db, key)? else {
        return Ok(None);
    };
    if item.state == State::Live {
        db.exec(
            "INSERT INTO smriti_mem_fts(smriti_mem_fts, rowid, body, keys) VALUES('delete', ?, ?, ?)",
            &[
                item.id.into(),
                item.body.as_str().into(),
                item.keys.as_str().into(),
            ],
        )?;
    }
    clear_vector(db, item.id)?;
    let end = format!("note:{key}");
    db.exec(
        "DELETE FROM smriti_mem_link WHERE src = ?1 OR dst = ?1",
        &[end.as_str().into()],
    )?;
    if !db.query("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'smriti_mem_timeline'", &[])?.is_empty() {
        db.exec(
            "DELETE FROM smriti_mem_timeline WHERE source = ?",
            &[end.as_str().into()],
        )?;
    }
    db.exec("DELETE FROM smriti_mem_item WHERE id = ?", &[item.id.into()])?;
    Ok(Some(item.id))
}

// ---- vectors ---------------------------------------------------------------------------------------

/// A segment row: its dimension, one tag byte per slot, and the packed vectors.
type Segment = (usize, Vec<u8>, Vec<u8>);
fn segment(db: &mut dyn Db, seg: i64) -> Result<Option<Segment>> {
    // The packed vectors come through `Db::blob` (raw bytes on every host); dimension and tags beside them.
    let rows = db.query(
        "SELECT dim, tags FROM smriti_mem_vec WHERE seg = ?",
        &[seg.into()],
    )?;
    let Some(r) = rows.first() else {
        return Ok(None);
    };
    let dim = r
        .first()
        .and_then(Sql::int)
        .filter(|d| *d > 0)
        .ok_or_else(|| err("Unreadable vector segment"))?;
    let tags = r
        .get(1)
        .and_then(Sql::blob)
        .filter(|t| t.len() == SEGMENT as usize);
    let tags = tags
        .ok_or_else(|| err("Unreadable vector segment"))?
        .to_vec();
    let vecs = db
        .blob("SELECT vecs FROM smriti_mem_vec WHERE seg = ?", &[seg.into()])?
        .unwrap_or_default();
    Ok(Some((dim as usize, tags, vecs)))
}
fn put_segment(db: &mut dyn Db, seg: i64, dim: usize, tags: Vec<u8>, vecs: Vec<u8>) -> Result<()> {
    db.exec(
        "INSERT OR REPLACE INTO smriti_mem_vec(seg, dim, tags, vecs) VALUES(?, ?, ?, ?)",
        &[seg.into(), (dim as i64).into(), tags.into(), vecs.into()],
    )?;
    Ok(())
}

fn set_vector(
    db: &mut dyn Db,
    cfg: &Config,
    id: i64,
    code: i64,
    model: &str,
    v: &[f32],
) -> Result<()> {
    if v.len() < cfg.dim || cfg.dim == 0 || model.is_empty() || model.contains('|') {
        return Err(err(
            "Vector shorter than the configured dimension, or no model named",
        ));
    }
    let tag = vector_tag(model, cfg);
    match meta(db, "vectors")? {
        Some(stored) if stored != tag => {
            return Err(err("Stored vectors are another model's; re-embed first"));
        }
        Some(_) => {}
        None => {
            db.exec(
                "INSERT INTO smriti_mem_meta(k, v) VALUES('vectors', ?)",
                &[tag.as_str().into()],
            )?;
        }
    }
    let mut q = vec![0i8; cfg.dim];
    vector::quantize(v, cfg.dim, cfg.scale, &mut q);
    let (seg, slot) = (id / SEGMENT, (id % SEGMENT) as usize);
    let (dim, mut tags, mut vecs) =
        segment(db, seg)?.unwrap_or_else(|| (cfg.dim, vec![0u8; SEGMENT as usize], Vec::new()));
    if dim != cfg.dim {
        return Err(err("A vector segment has another dimension"));
    }
    if vecs.len() < (slot + 1) * dim {
        vecs.resize((slot + 1) * dim, 0);
    }
    vecs[slot * dim..(slot + 1) * dim].copy_from_slice(&vector::to_bytes(&q));
    tags[slot] = code as u8;
    put_segment(db, seg, dim, tags, vecs)?;
    db.exec(
        "UPDATE smriti_mem_item SET vec = 1 WHERE id = ?",
        &[id.into()],
    )?;
    Ok(())
}

/// Empties a slot: its tag to 0 and its bytes zeroed, so the derived copy is gone, not only unlisted.
fn clear_vector(db: &mut dyn Db, id: i64) -> Result<()> {
    let (seg, slot) = (id / SEGMENT, (id % SEGMENT) as usize);
    if let Some((dim, mut tags, mut vecs)) = segment(db, seg)? {
        tags[slot] = 0;
        if (slot + 1) * dim <= vecs.len() {
            vecs[slot * dim..(slot + 1) * dim].fill(0);
        }
        put_segment(db, seg, dim, tags, vecs)?;
    }
    db.exec(
        "UPDATE smriti_mem_item SET vec = 0 WHERE id = ?",
        &[id.into()],
    )?;
    Ok(())
}

/// Stores a vector for a live note written without one (an embedder that was down, or a host that embeds
/// after the write, as the Durable Object will).
pub fn put_vector(db: &mut dyn Db, cfg: &Config, id: i64, model: &str, v: &[f32]) -> Result<()> {
    tx(db, |db| {
        let rows = db.query(
            "SELECT section, state, vec FROM smriti_mem_item WHERE id = ?",
            &[id.into()],
        )?;
        let row = rows.first().ok_or_else(|| err("No such note"))?;
        if row.get(1).and_then(Sql::int) != Some(LIVE) {
            return Err(err("Only a live note takes a vector"));
        }
        if row.get(2).and_then(Sql::int) == Some(-1) {
            return Err(err("Only a live note takes a vector computed from its current context"));
        }
        let code = row
            .first()
            .and_then(Sql::int)
            .ok_or_else(|| err("Unreadable note"))?;
        set_vector(db, cfg, id, code, model, v)
    })
}

/// Live notes with no vector, oldest first: what a host embeds later.
pub fn missing_vectors(db: &mut dyn Db, limit: usize) -> Result<Vec<(i64, String)>> {
    let rows = db.query(
        "SELECT id, body, vec FROM smriti_mem_item WHERE state = 0 AND vec <= 0 ORDER BY id LIMIT ?",
        &[(limit as i64).into()],
    )?;
    // A stale mark is taken off as the note is handed out: the vector computed from here on may be stored.
    for r in rows.iter().filter(|r| r.get(2).and_then(Sql::int) == Some(-1)) {
        if let Some(id) = r.first().and_then(Sql::int) {
            db.exec("UPDATE smriti_mem_item SET vec = 0 WHERE id = ?", &[id.into()])?;
        }
    }
    rows.iter()
        .map(|r| {
            Ok((
                r.first()
                    .and_then(Sql::int)
                    .ok_or_else(|| err("Unreadable note"))?,
                r.get(1).and_then(Sql::text).unwrap_or_default().to_string(),
            ))
        })
        .collect()
}

// ---- search ----------------------------------------------------------------------------------------

fn keyword(
    db: &mut dyn Db,
    expression: &str,
    codes: &str,
    depth: usize,
    scope: Option<&Scope>,
) -> Result<Vec<(i64, f64)>> {
    if expression.is_empty() {
        return Ok(Vec::new());
    }
    let (limit, mut params) = scope.map_or_else(Default::default, Scope::clause);
    params.insert(0, expression.into());
    params.push((depth as i64).into());
    let rows = db.query(
        &format!(
            "SELECT smriti_mem_fts.rowid, round(bm25(smriti_mem_fts), 9) AS s FROM smriti_mem_fts JOIN smriti_mem_item i ON i.id = smriti_mem_fts.rowid WHERE smriti_mem_fts MATCH ? AND i.state = 0 AND i.section IN ({codes}){limit} ORDER BY s, smriti_mem_fts.rowid LIMIT ?"
        ),
        &params,
    )?;
    rows.iter()
        .map(|r| {
            Ok((
                r.first()
                    .and_then(Sql::int)
                    .ok_or_else(|| err("Unreadable keyword hit"))?,
                r.get(1)
                    .and_then(Sql::real)
                    .ok_or_else(|| err("Unreadable keyword score"))?,
            ))
        })
        .collect()
}

fn vectors(
    db: &mut dyn Db,
    cfg: &Config,
    model: &str,
    q: &[f32],
    allowed: &[bool; 256],
    in_scope: Option<&BTreeSet<i64>>,
) -> Result<(VectorLeg, Vec<i64>)> {
    match meta(db, "vectors")? {
        None => return Ok((VectorLeg::Empty, Vec::new())),
        Some(stored) if stored != vector_tag(model, cfg) => {
            return Ok((VectorLeg::Failed, Vec::new()));
        }
        Some(_) => {}
    }
    if q.len() < cfg.dim {
        return Ok((VectorLeg::Failed, Vec::new()));
    }
    let mut qi = vec![0i8; cfg.dim];
    vector::quantize(q, cfg.dim, cfg.scale, &mut qi);
    let segs = db.query("SELECT seg FROM smriti_mem_vec ORDER BY seg", &[])?;
    let mut best: Vec<(i64, i32)> = Vec::new();
    // The int8 dot of two unit vectors scaled by `scale` is cosine times scale squared.
    let floor = cfg.min_cosine.map(|c| (c * cfg.scale * cfg.scale) as i32);
    // One segment in memory at a time, and the running best kept small.
    for s in segs.iter().filter_map(|r| r.first().and_then(Sql::int)) {
        if let Some((dim, tags, vecs)) = segment(db, s)? {
            if dim != cfg.dim {
                return Ok((VectorLeg::Failed, Vec::new()));
            }
            let before = best.len();
            vector::scan_segment(&qi, s * SEGMENT, &tags, &vecs, dim, allowed, &mut best);
            if let Some(ids) = in_scope {
                // The vector tags know sections only: a scope's subject and kind limits are applied here, before any ranking.
                let mut at = before;
                while at < best.len() {
                    if ids.contains(&best[at].0) { at += 1; } else { best.swap_remove(at); }
                }
            }
            if let Some(f) = floor {
                let mut at = before;
                while at < best.len() {
                    if best[at].1 < f { best.swap_remove(at); } else { at += 1; }
                }
            }
            if best.len() > cfg.depth * 4 {
                best = vector::top(best, cfg.depth);
            }
        }
    }
    Ok((
        VectorLeg::Used,
        vector::top(best, cfg.depth)
            .into_iter()
            .map(|x| x.0)
            .collect(),
    ))
}

/// The best `k` live notes in `sections` for `text`, fusing the keyword leg with the vector leg when a query
/// vector is given (`model` names the embedder that made it). Nothing outside `sections` is ever returned.
pub fn search(
    db: &mut dyn Db,
    cfg: &Config,
    text: &str,
    query_vector: Option<(&str, &[f32])>,
    sections: &[&str],
    k: usize,
) -> Result<Found> {
    search_inner(db, cfg, text, query_vector, None, sections, k, None)
}

/// [`search`] limited to the notes inside `scope` (`None`: no limit). The limit is part of the query: it comes before the
/// ranking and before `k`.
#[allow(clippy::too_many_arguments)]
pub fn search_scoped(
    db: &mut dyn Db,
    cfg: &Config,
    text: &str,
    query_vector: Option<(&str, &[f32])>,
    sections: &[&str],
    k: usize,
    scope: Option<&Scope>,
) -> Result<Found> {
    search_inner(db, cfg, text, query_vector, None, sections, k, scope)
}

/// [`search`], embedding the question with `embedder` when vectors are on. An embedder failure gives the
/// keyword results with [`VectorLeg::Failed`].
pub fn search_embedded(
    db: &mut dyn Db,
    cfg: &Config,
    text: &str,
    embedder: Option<&mut dyn Embedder>,
    sections: &[&str],
    k: usize,
) -> Result<Found> {
    search_embedded_scoped(db, cfg, text, embedder, sections, k, None)
}

/// [`search_embedded`] limited to the notes inside `scope`.
#[allow(clippy::too_many_arguments)]
pub fn search_embedded_scoped(
    db: &mut dyn Db,
    cfg: &Config,
    text: &str,
    embedder: Option<&mut dyn Embedder>,
    sections: &[&str],
    k: usize,
    scope: Option<&Scope>,
) -> Result<Found> {
    let (vector, failed) = match embedder {
        Some(e) if cfg.vectors => match e.embed(text, Kind::Query) {
            Ok(v) => (Some((String::from(e.model()), v)), false),
            Err(_) => (None, true),
        },
        _ => (None, false),
    };
    let leg = failed.then_some(VectorLeg::Failed);
    search_inner(
        db,
        cfg,
        text,
        vector.as_ref().map(|(m, v)| (m.as_str(), v.as_slice())),
        leg,
        sections,
        k,
        scope,
    )
}

#[allow(clippy::too_many_arguments)]
fn search_inner(
    db: &mut dyn Db,
    cfg: &Config,
    text: &str,
    query_vector: Option<(&str, &[f32])>,
    forced: Option<VectorLeg>,
    sections: &[&str],
    k: usize,
    scope: Option<&Scope>,
) -> Result<Found> {
    let mut allowed = [false; 256];
    let mut codes = String::new();
    for name in sections {
        if let Some(code) = section_code(db, name, false)?
            && (1..=255).contains(&code)
            && !allowed[code as usize]
        {
            allowed[code as usize] = true;
            if !codes.is_empty() {
                codes.push(',');
            }
            codes.push_str(&code.to_string());
        }
    }
    let expression = query::build(text, cfg.mode, cfg.stop, cfg.max_terms);
    if codes.is_empty() || k == 0 {
        return Ok(Found {
            hits: Vec::new(),
            vector: forced.unwrap_or(VectorLeg::Off),
            expression,
        });
    }
    let mut kw = keyword(db, &expression, &codes, cfg.depth, scope)?;
    if cfg.mode == Mode::AndThenOr {
        let or = query::build(text, Mode::Or, cfg.stop, cfg.max_terms);
        for hit in keyword(db, &or, &codes, cfg.depth, scope)? {
            if !kw.iter().any(|x| x.0 == hit.0) {
                kw.push(hit);
            }
        }
        kw.truncate(cfg.depth);
    }
    let (leg, vec_ids) = match (forced, query_vector) {
        (Some(leg), _) => (leg, Vec::new()),
        (None, Some((model, q))) if cfg.vectors => {
            let ids = match scope {
                Some(sc) => {
                    let (limit, params) = sc.clause();
                    let rows = db.query(
                        &format!("SELECT i.id FROM smriti_mem_item i WHERE i.state = 0 AND i.section IN ({codes}){limit}"),
                        &params,
                    )?;
                    Some(rows.iter().filter_map(|r| r.first().and_then(Sql::int)).collect::<BTreeSet<i64>>())
                }
                None => None,
            };
            vectors(db, cfg, model, q, &allowed, ids.as_ref())?
        }
        _ => (VectorLeg::Off, Vec::new()),
    };
    let kw_ids: Vec<i64> = kw.iter().map(|x| x.0).collect();
    let fused = crate::fuse::rrf(&kw_ids, &vec_ids, cfg.w_keyword, cfg.w_vector, cfg.rrf_c);
    let top: Vec<(i64, f64)> = fused.into_iter().take(k).collect();
    if top.is_empty() {
        return Ok(Found {
            hits: Vec::new(),
            vector: leg,
            expression,
        });
    }
    let ids: Vec<String> = top.iter().map(|x| x.0.to_string()).collect();
    let rows = db.query(
        &format!("{ITEM} WHERE i.id IN ({}) AND i.state = 0", ids.join(",")),
        &[],
    )?;
    let mut items: Vec<Item> = rows.iter().map(|r| item_of(r)).collect::<Result<_>>()?;
    let mut hits = Vec::with_capacity(top.len());
    for (id, score) in top {
        let Some(at) = items.iter().position(|x| x.id == id) else {
            continue;
        };
        let item = items.swap_remove(at);
        // The section is checked again on the row itself, not only in the index filters.
        if !sections.contains(&item.section.as_str()) {
            continue;
        }
        if scope.is_some_and(|sc| !sc.allows_note(&item) || !sc.in_window(item.valid_from_ms)) {
            continue;
        }
        let keyword_rank = kw.iter().position(|x| x.0 == id);
        hits.push(Hit {
            id,
            key: item.key,
            section: item.section,
            kind: item.kind,
            body: item.body,
            valid_from_ms: item.valid_from_ms,
            marks: item.marks,
            score,
            keyword_rank: keyword_rank.map(|r| r as u32 + 1),
            vector_rank: vec_ids.iter().position(|x| *x == id).map(|r| r as u32 + 1),
            bm25: keyword_rank.map(|r| kw[r].1),
        });
    }
    Ok(Found {
        hits,
        vector: leg,
        expression,
    })
}

/// Counts for a status line: live notes, notes with vectors, segments.
pub fn counts(db: &mut dyn Db) -> Result<(i64, i64, i64)> {
    let one = |db: &mut dyn Db, q: &str| -> Result<i64> {
        Ok(db
            .query(q, &[])?
            .first()
            .and_then(|r| r.first())
            .and_then(Sql::int)
            .unwrap_or(0))
    };
    Ok((
        one(db, "SELECT COUNT(*) FROM smriti_mem_item WHERE state = 0")?,
        one(
            db,
            "SELECT COUNT(*) FROM smriti_mem_item WHERE state = 0 AND vec = 1",
        )?,
        one(db, "SELECT COUNT(*) FROM smriti_mem_vec")?,
    ))
}

// ---- index keys, links, batches ---------------------------------------------------------------------

/// Adds index text to a live note: aliases, or facts extracted from it. The note's body (the raw session or
/// turn) is never changed; the keys are searched with it and kept as `keys`, never shown as the note.
/// Add-only: new keys are appended.
pub fn add_keys(db: &mut dyn Db, cfg: &Config, key: &str, extra: &str) -> Result<()> {
    if extra.trim().is_empty() || extra.len() > cfg.max_body {
        return Err(err(
            "Index keys must be non-empty and within the size limit",
        ));
    }
    tx(db, |db| {
        let item = get(db, key)?.ok_or_else(|| err("No such note"))?;
        if item.state != State::Live {
            return Err(err("Only a live note takes index keys"));
        }
        let keys = if item.keys.is_empty() {
            String::from(extra)
        } else {
            format!("{}\n{extra}", item.keys)
        };
        if keys.len() > cfg.max_body {
            return Err(err("Index keys over the size limit"));
        }
        db.exec(
            "INSERT INTO smriti_mem_fts(smriti_mem_fts, rowid, body, keys) VALUES('delete', ?, ?, ?)",
            &[
                item.id.into(),
                item.body.as_str().into(),
                item.keys.as_str().into(),
            ],
        )?;
        db.exec(
            "UPDATE smriti_mem_item SET keys = ? WHERE id = ?",
            &[keys.as_str().into(), item.id.into()],
        )?;
        db.exec(
            "INSERT INTO smriti_mem_fts(rowid, body, keys) VALUES(?, ?, ?)",
            &[
                item.id.into(),
                item.body.as_str().into(),
                keys.as_str().into(),
            ],
        )?;
        heal_index(db)?;
        Ok(())
    })
}

/// Writes many notes in one transaction, the vectors with one read and one write per segment rather than
/// per note: for an import, or a host that embeds a batch. The same rules as [`write`] for each note.
/// Returns how many were new.
pub fn write_many(
    db: &mut dyn Db,
    cfg: &Config,
    notes: &[(Note, Option<Vec<f32>>)],
    model: &str,
) -> Result<usize> {
    for (note, _) in notes {
        check_note(cfg, note)?;
    }
    tx(db, |db| {
        let mut added = 0;
        let mut pending: Vec<(i64, i64, &[f32])> = Vec::new();
        for (note, v) in notes {
            let w = insert(db, cfg, note, None)?;
            added += w.new as usize;
            if let (true, Some(v)) = (w.new, v) {
                let code = section_code(db, note.section, false)?
                    .ok_or_else(|| err("Section vanished"))?;
                pending.push((w.id, code, v.as_slice()));
            }
        }
        if pending.is_empty() {
            return Ok(added);
        }
        if pending.iter().any(|p| p.2.len() < cfg.dim)
            || cfg.dim == 0
            || model.is_empty()
            || model.contains('|')
        {
            return Err(err(
                "Vector shorter than the configured dimension, or no model named",
            ));
        }
        let tag = vector_tag(model, cfg);
        match meta(db, "vectors")? {
            Some(stored) if stored != tag => {
                return Err(err("Stored vectors are another model's; re-embed first"));
            }
            Some(_) => {}
            None => {
                db.exec(
                    "INSERT INTO smriti_mem_meta(k, v) VALUES('vectors', ?)",
                    &[tag.as_str().into()],
                )?;
            }
        }
        pending.sort_by_key(|p| p.0);
        let mut at = 0;
        let mut q = vec![0i8; cfg.dim];
        while at < pending.len() {
            let seg = pending[at].0 / SEGMENT;
            let (dim, mut tags, mut vecs) = segment(db, seg)?
                .unwrap_or_else(|| (cfg.dim, vec![0u8; SEGMENT as usize], Vec::new()));
            if dim != cfg.dim {
                return Err(err("A vector segment has another dimension"));
            }
            while at < pending.len() && pending[at].0 / SEGMENT == seg {
                let (id, code, v) = pending[at];
                let slot = (id % SEGMENT) as usize;
                vector::quantize(v, dim, cfg.scale, &mut q);
                if vecs.len() < (slot + 1) * dim {
                    vecs.resize((slot + 1) * dim, 0);
                }
                vecs[slot * dim..(slot + 1) * dim].copy_from_slice(&vector::to_bytes(&q));
                tags[slot] = code as u8;
                db.exec(
                    "UPDATE smriti_mem_item SET vec = 1 WHERE id = ?",
                    &[id.into()],
                )?;
                at += 1;
            }
            put_segment(db, seg, dim, tags, vecs)?;
        }
        Ok(added)
    })
}
