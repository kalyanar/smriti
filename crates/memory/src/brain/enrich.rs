//! The enrichment cycle's bounded step (the brain notes 7): triage, entities, pages. One call of [`step`] does one bounded
//! unit of one phase and returns, so a host's enrichment job (the brain notes 7.4)
//! is the runner and nothing here has a clock, a timer or a loop. What a step may touch is
//! bounded by constants, not by the history: [`BATCH`] events past the cycle's own cursor (the event table's key, one
//! indexed read), at most [`PAGES_PER_STEP`] pages, a bounded alias book. A step that fails is retried from the same
//! cursor: every write is keyed (a triage row by its event, an entity count only from rows not yet counted, a page by
//! its sources' hash), so a retry changes nothing twice.
//!
//! **No model is called in this slice.** Triage, entity finding and page compilation are rules and templates
//! (the brain notes 15 B3), so there is no redaction, consent or provider question yet; the ledger rows carry
//! `model = none` and `cost_micro = 0`, and the model phases (facts, takes, wording) will use the same rows with their own
//! `prompt_version`. A hook for them is the ledger key `(unit, input_hash, prompt_version, model)`.
//!
//! Design: phases in a fixed order, each bounded, resumable, with a ledger; an entity seen in the data gets a stub the
//! evidence builds up, and an unknown name is a proposal, never an authority; a triage row and a ledger row per unit; a
//! page rebuilt from claims.
use super::alias::{self, Book};
use super::own;
use super::phases;
use super::translit::Xlit;
use super::page::{self, Cite, ClaimIn, PageIn};
use crate::events::{self, Channel};
use crate::json::Value;
use crate::{Db, Result, Sql};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Events one triage or entities step reads.
pub const BATCH: i64 = 200;
/// Pages one pages step compiles.
pub const PAGES_PER_STEP: i64 = 8;
/// The version of the rules; bumping it runs every phase again.
pub const PROMPT_VERSION: &str = "rules-1";
/// The extractor name on pages and triage rows.
pub const EXTRACTOR: &str = "brain-rules@1";
/// No model is called in this slice.
pub const MODEL: &str = "none";

pub const QUEUED: &str = "queued";
pub const DONE: &str = "done";

/// Who is who in this store: the subject and the people the graph names (node, name).
pub struct Names<'a> {
    pub subject: &'a str,
    pub subject_name: &'a str,
    pub contacts: &'a [(&'a str, &'a str)],
}

// ---- the job row ------------------------------------------------------------------------------------------------

/// The job as kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub state: String,
    pub phase: String,
    pub cursor: i64,
    pub triaged: i64,
    pub entities: i64,
    pub pages: i64,
    pub profiles: i64,
    pub steps: i64,
    pub attempts: i64,
    pub last_error: String,
    pub queued_ms: i64,
    pub updated_ms: i64,
    pub finished_ms: i64,
    pub next_ms: i64,
}
impl Job {
    pub fn open(&self) -> bool {
        self.state == QUEUED
    }
    /// What the owner and an agent see: counts and state, never a text.
    pub fn view(&self) -> Value {
        let n = |k: &str, v: i64| (k.to_string(), Value::int(v));
        Value::Obj(alloc::vec![
            ("state".to_string(), Value::s(&self.state)),
            ("phase".to_string(), Value::s(&self.phase)),
            n("triaged", self.triaged),
            n("entities", self.entities),
            n("pages", self.pages),
            n("profiles", self.profiles),
            n("steps", self.steps),
            n("attempts", self.attempts),
            ("last_error".to_string(), Value::s(&self.last_error)),
            n("queued_ms", self.queued_ms),
            n("updated_ms", self.updated_ms),
            n("finished_ms", self.finished_ms),
            n("next_ms", self.next_ms),
        ])
    }
}
const JOB_COLUMNS: &str = "state, phase, cursor, triaged, entities, pages, steps, attempts, last_error, queued_ms, updated_ms, finished_ms, next_ms, profiles";

/// The subject's job, if one was ever queued. A read never makes a table.
pub fn get(db: &mut dyn Db) -> Result<Option<Job>> {
    let rows = match db.query(&format!("SELECT {JOB_COLUMNS} FROM smr_enrich_job WHERE id = 1"), &[]) {
        Ok(rows) => rows,
        Err(e) if e.0.contains("no such table") => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(rows.first().map(|r| {
        let t = |i: usize| r.get(i).and_then(Sql::text).unwrap_or("").to_string();
        let n = |i: usize| r.get(i).and_then(Sql::int).unwrap_or(0);
        Job {
            state: t(0),
            phase: t(1),
            cursor: n(2),
            triaged: n(3),
            entities: n(4),
            pages: n(5),
            steps: n(6),
            attempts: n(7),
            last_error: t(8),
            queued_ms: n(9),
            updated_ms: n(10),
            finished_ms: n(11),
            next_ms: n(12),
            profiles: n(13),
        }
    }))
}

/// Queues the cycle: a release or a mapping changed what the store holds. The cursor and the counts are kept (new events
/// have higher ids); the aliases are read again on the next step and every page is due for a look (a rebuilt page
/// whose sources are unchanged writes nothing). Makes the tables.
pub fn queue(db: &mut dyn Db, subject: &str, now_ms: i64) -> Result<()> {
    super::create(db)?;
    db.exec(
        "INSERT INTO smr_enrich_job(id, subject, state, phase, queued_ms, updated_ms) VALUES(1, ?1, 'queued', '', ?2, ?2) \
         ON CONFLICT(id) DO UPDATE SET state = 'queued', phase = '', attempts = 0, last_error = '', next_ms = 0, updated_ms = ?2, \
         queued_ms = CASE WHEN state = 'queued' THEN queued_ms ELSE ?2 END, finished_ms = 0",
        &[subject.into(), now_ms.into()],
    )?;
    db.exec("UPDATE smr_entity SET dirty = 1 WHERE dirty = 0", &[])?;
    Ok(())
}

/// Opens a finished job again without touching its cursor or its pages: the host has names the full transliteration model
/// has not read (a backfill after the adapter was switched on). `true` when it was opened; no job, no change.
pub fn wake(db: &mut dyn Db, now_ms: i64) -> Result<bool> {
    if !matches!(get(db)?, Some(j) if !j.open()) {
        return Ok(false);
    }
    db.exec("UPDATE smr_enrich_job SET state = 'queued', attempts = 0, last_error = '', next_ms = 0, updated_ms = ?1, finished_ms = 0 WHERE id = 1", &[now_ms.into()])?;
    Ok(true)
}

/// A step of the host's own (the transliteration ask) failed: kept in the job like any failed step, with the growing wait.
pub fn failed(db: &mut dyn Db, now_ms: i64, error: &str) -> Result<()> {
    step_failed(db, now_ms, error)
}

/// When the next step is due, if the job is open.
pub fn due(db: &mut dyn Db) -> Result<Option<i64>> {
    Ok(get(db)?.filter(Job::open).map(|j| j.next_ms))
}

fn step_failed(db: &mut dyn Db, now_ms: i64, error: &str) -> Result<()> {
    let attempts = get(db)?.map_or(0, |j| j.attempts) + 1;
    let wait = (30_000i64 << (attempts - 1).clamp(0, 5)).min(600_000);
    let words: String = error.chars().take(240).collect();
    db.exec(
        "UPDATE smr_enrich_job SET state = 'queued', attempts = ?1, last_error = ?2, updated_ms = ?3, next_ms = ?4 WHERE id = 1",
        &[attempts.into(), words.as_str().into(), now_ms.into(), (now_ms + wait).into()],
    )?;
    Ok(())
}

// ---- the step -----------------------------------------------------------------------------------------------------

/// One bounded step of the cycle, when one is due: the job as a view afterwards (`Null`: no job). A failure is kept in
/// the job's row (`last_error`, a growing wait) and never raised: the workflow's schedule comes back for it.
pub fn step(db: &mut dyn Db, names: &Names, now_ms: i64) -> Result<Value> {
    step_with(db, names, now_ms, None)
}

/// [`step`] for a host that has a model for this store's data (`model`: its id). The deterministic phases are the same; the
/// profiles and the graph phases wait while a model unit is due ([`super::ask::due`]), which the host takes with
/// [`super::ask::next_ask`] and [`super::ask::apply`] (never holding the store across its call). With `None` (a hosted per-person
/// object) the model phases never run and nothing here waits on them.
pub fn step_with(db: &mut dyn Db, names: &Names, now_ms: i64, model: Option<&str>) -> Result<Value> {
    step_opts(db, names, now_ms, model, false)
}

/// Tries of the transliteration adapter a job makes before it lets the cycle finish with names unread (they are read on a
/// later cycle or at the next start).
pub const XLIT_TRIES: i64 = 5;

/// [`step_with`] for a host that runs the full transliteration model (`xlit`: it takes [`super::xlit::pending`] before each
/// step). The job stays open while names are waiting for it, up to [`XLIT_TRIES`] failed asks.
pub fn step_opts(db: &mut dyn Db, names: &Names, now_ms: i64, model: Option<&str>, xlit: bool) -> Result<Value> {
    let Some(job) = get(db)? else { return Ok(Value::Null) };
    if !job.open() || job.next_ms > now_ms {
        return Ok(job.view());
    }
    match run(db, names, &job, now_ms, model, xlit) {
        Ok(()) => {}
        Err(e) => step_failed(db, now_ms, &e.0)?,
    }
    Ok(get(db)?.map_or(Value::Null, |j| j.view()))
}

fn run(db: &mut dyn Db, names: &Names, job: &Job, now_ms: i64, model: Option<&str>, xlit: bool) -> Result<()> {
    let mut phase = "";
    let (mut triaged, mut entities, mut pages, mut profiles) = (0, 0, 0, 0);
    db.transaction(&mut |db| {
        let mut cursor = job.cursor;
        if job.phase.is_empty() {
            refresh_aliases(db, names, now_ms)?;
            // A name the graph, a sender mapping or the owner's answer added or took away since the messages were read: they
            // are read again from the first, in the same bounded steps (B3a: a new alias bumps the triage fingerprint).
            if retriage_due(db, names.subject, job.cursor, now_ms)? {
                cursor = retriage(db, names.subject, now_ms)?;
            }
        }
        let batch = events::after(db, cursor, BATCH)?;
        if !batch.is_empty() {
            phase = "triage";
            triaged = triage(db, names, &batch, now_ms)?;
            cursor = batch.last().map_or(cursor, |e| e.id);
        } else if let Some(n) = entities_step(db, names, now_ms)? {
            phase = "entities";
            entities = n;
        } else if !db.query("SELECT 1 FROM smr_entity WHERE dirty = 1 LIMIT 1", &[])?.is_empty() {
            pages = pages_step(db, names, now_ms)?;
            phase = "pages";
        } else if model.is_some_and(|m| super::ask::due(db, now_ms, m).unwrap_or(false)) {
            // A model unit (facts, takes, judged pairs) is due: the host takes it before the graph and the profiles are built.
            phase = "model";
        } else if super::consolidate::due(db, names.subject)? {
            // `consolidate` (7.2), rules only: the facts and takes past its cursor are merged into their earlier copies, cites kept.
            super::consolidate::step(db, names, now_ms)?;
            phase = "consolidate";
        } else if graph_due(db, names.subject)? {
            // The graph phases (the brain notes 7.2 `edge_contradictions` and `contradictions`, typed, by code), only when their inputs moved.
            graph_step(db, names, now_ms)?;
            phase = "graph";
        } else {
            // Every page is compiled: the profiles phase (the brain notes 7.2, 9.3), only those whose inputs changed.
            profiles = super::profile::step(db, names, now_ms)?;
            phase = "profiles";
        }
        // When nothing else is left, the cycle's last two phases (7.2): `verify` re-checks the pages that cite a source note forgotten
        // or superseded since it last looked (bounded; it asks for another step when more are left), and `gc` does the day's
        // bookkeeping. Each is a ledger lookup or two index seeks when there is nothing to do, and writes nothing.
        let mut more = more_work(db, names, cursor, model, now_ms)?;
        if !more && phases::verify_due(db)? {
            phases::verify_step(db, names, now_ms)?;
            if profiles == 0 {
                phase = "verify";
            }
            more = phases::verify_due(db)?;
        }
        if !more && phases::gc_due(db, now_ms)? {
            phases::gc_step(db, names, now_ms)?;
            if profiles == 0 && phase != "verify" {
                phase = "gc";
            }
        }
        let more = more || (xlit && job.attempts < XLIT_TRIES && super::xlit::due(db, names.subject)?);
        // A model unit waiting out a failed call keeps the cycle open until its retry is due (not finished with the unit unasked).
        let retry = if more { None } else { model.map(|m| super::ask::retry_at(db, now_ms, m)).transpose()?.flatten() };
        let more = more || retry.is_some();
        db.exec(
            "UPDATE smr_enrich_job SET state = ?1, phase = ?2, cursor = ?3, triaged = triaged + ?4, entities = entities + ?5, pages = pages + ?6, profiles = profiles + ?9, \
             steps = steps + 1, attempts = 0, last_error = '', updated_ms = ?7, finished_ms = ?8, next_ms = ?10 WHERE id = 1",
            &[
                (if more { QUEUED } else { DONE }).into(),
                phase.into(),
                cursor.into(),
                triaged.into(),
                entities.into(),
                pages.into(),
                now_ms.into(),
                (if more { 0 } else { now_ms }).into(),
                profiles.into(),
                retry.unwrap_or(0).into(),
            ],
        )?;
        Ok(())
    })
}

/// Whether anything is left for a step: an event past the cursor, a triage row not counted, a page due. Three indexed
/// probes, never a scan.
fn more_work(db: &mut dyn Db, names: &Names, cursor: i64, model: Option<&str>, now_ms: i64) -> Result<bool> {
    Ok(!db.query("SELECT 1 FROM smriti_mem_event WHERE id > ? LIMIT 1", &[cursor.into()])?.is_empty()
        || model.is_some_and(|m| super::ask::due(db, now_ms, m).unwrap_or(false))
        || super::consolidate::due(db, names.subject)?
        || graph_due(db, names.subject)?
        || !db.query("SELECT 1 FROM smr_triage WHERE done = 0 LIMIT 1", &[])?.is_empty()
        || !db.query("SELECT 1 FROM smr_entity WHERE dirty = 1 LIMIT 1", &[])?.is_empty()
        || super::profile::due(db, names)?)
}

// ---- the graph phases (the brain notes 7.2, 10.2, 10.3) -----------------------------------------------------------------

const GRAPH_VERSION: &str = "graph-1";
const GRAPH_GATE: &str = "graph:gate";

/// What the graph phases read, as a string: counts and newest-row markers of the relations, the people's last messages, the
/// facts (their statuses), the prescriptions and the decided proposals. Indexed aggregates over a subject's rows.
fn graph_fp(db: &mut dyn Db, s: &str) -> Result<String> {
    let mut out = String::new();
    for sql in [
        format!("SELECT COUNT(*), COALESCE(SUM(last_ms), 0) FROM smr_entity WHERE subject = ? AND kind != '{}'", crate::domain::subject_kind()),
        "SELECT COUNT(*), COALESCE(MAX(id), 0), COALESCE(SUM(status = 'rejected'), 0), COALESCE(SUM(valid_until_ms IS NOT NULL), 0) FROM smr_fact WHERE subject = ?".to_string(),
    ] {
        let sql = sql.as_str();
        let r = match db.query(sql, &[s.into()]) {
            Ok(r) => r,
            Err(e) if e.0.contains("no such table") => Vec::new(),
            Err(e) => return Err(e),
        };
        if let Some(row) = r.first() {
            for v in row {
                out.push_str(&format!("{},", v.int().unwrap_or(0)));
            }
        }
        out.push('|');
    }
    out.push_str(&crate::domain::get().graph_fingerprint(db, s)?);
    Ok(out)
}
fn graph_due(db: &mut dyn Db, s: &str) -> Result<bool> {
    let fp = graph_fp(db, s)?;
    let r = db.query("SELECT 1 FROM smr_cycle WHERE unit = ? AND input_hash = ? AND prompt_version = ? AND model = ?", &[GRAPH_GATE.into(), super::page::digest(&[&fp]).as_str().into(), GRAPH_VERSION.into(), MODEL.into()])?;
    Ok(r.is_empty())
}
/// Edge closure and the typed contradiction pass, both by code (no model): bounded rows, written only when their inputs moved.
fn graph_step(db: &mut dyn Db, names: &Names, now_ms: i64) -> Result<()> {
    let s = names.subject;
    let fp = graph_fp(db, s)?;
    let hash = super::page::digest(&[&fp]);
    crate::domain::get().graph_step(db, names, now_ms)?;
    super::contra::typed(db, s, now_ms)?;
    db.exec("DELETE FROM smr_cycle WHERE unit = ?", &[GRAPH_GATE.into()])?;
    db.exec(
        "INSERT OR REPLACE INTO smr_cycle(unit, input_hash, prompt_version, model, subject, phase, status, recorded_ms) VALUES(?, ?, ?, ?, ?, 'graph', 'done', ?)",
        &[GRAPH_GATE.into(), hash.as_str().into(), GRAPH_VERSION.into(), MODEL.into(), s.into(), now_ms.into()],
    )?;
    Ok(())
}

// ---- re-triage when an alias appears (the brain notes 7.2 `triage`, B3a) -------------------------------------------------------

const ALIAS_GATE: &str = "triage:aliases";

/// What the messages were read against: the names the graph, a sender's mapping, the skill vocabulary and the owner gave
/// (not the Tamil-script forms made from them, not the nicknames the triage itself learns: those are written while the
/// messages are read), and how many the owner rejected. A new name, or a rejected one, changes it (the brain notes 7.2 `triage`:
/// "when a name is learned or rejected"). It is over the distinct spellings, not the rows: a name the book already held, given
/// again for another target (a person made twice by importing the same chat again), is not a name learned, and the messages
/// were read against that spelling already. The book is a few hundred names at most, never the history.
fn alias_fp(db: &mut dyn Db, s: &str) -> Result<String> {
    let mut out = String::new();
    for r in db.query("SELECT DISTINCT norm FROM smr_alias WHERE subject = ? AND source NOT IN ('translit', 'learned') ORDER BY norm", &[s.into()])? {
        out.push_str(r.first().and_then(Sql::text).unwrap_or(""));
        out.push(',');
    }
    out.push('|');
    for sql in [
        "SELECT COALESCE(SUM(status = 'rejected'), 0) FROM smr_alias WHERE subject = ? AND source NOT IN ('translit', 'learned')",
        "SELECT COALESCE(SUM(status = 'rejected'), 0) FROM smr_alias WHERE subject = ? AND source = 'learned'",
    ] {
        if let Some(row) = db.query(sql, &[s.into()])?.first() {
            for v in row {
                out.push_str(&format!("{},", v.int().unwrap_or(0)));
            }
        }
        out.push('|');
    }
    Ok(out)
}
fn alias_mark(db: &mut dyn Db) -> Result<Option<String>> {
    let r = db.query("SELECT input_hash FROM smr_cycle WHERE unit = ? AND prompt_version = ? AND model = ?", &[ALIAS_GATE.into(), PROMPT_VERSION.into(), MODEL.into()])?;
    Ok(r.first().and_then(|r| r.first()).and_then(Sql::text).map(str::to_string))
}
fn set_alias_mark(db: &mut dyn Db, s: &str, fp: &str, now_ms: i64) -> Result<()> {
    db.exec("DELETE FROM smr_cycle WHERE unit = ?", &[ALIAS_GATE.into()])?;
    db.exec(
        "INSERT INTO smr_cycle(unit, input_hash, prompt_version, model, subject, phase, status, recorded_ms) VALUES(?, ?, ?, ?, ?, 'triage', 'done', ?)",
        &[ALIAS_GATE.into(), super::page::digest(&[fp]).as_str().into(), PROMPT_VERSION.into(), MODEL.into(), s.into(), now_ms.into()],
    )?;
    Ok(())
}

/// Whether the messages already read were read against other names than the book holds now. A store that has read none yet
/// has nothing to read again (its names are marked, once); one that has read messages and has no mark (made before this rule)
/// is read again once. An unchanged book writes nothing.
fn retriage_due(db: &mut dyn Db, s: &str, cursor: i64, now_ms: i64) -> Result<bool> {
    let fp = alias_fp(db, s)?;
    match alias_mark(db)? {
        Some(mark) => Ok(mark != super::page::digest(&[&fp])),
        None if cursor > 0 => Ok(true),
        None => {
            set_alias_mark(db, s, &fp, now_ms)?;
            Ok(false)
        }
    }
}

/// Reads every message again: the triage rows go, the counts the entities kept from them go to zero (the entity rows, their
/// slugs and sections stay, so pages keep their names), the evidence counts of the edge proposals start again (their status and
/// every owner decision stay), and the cursor returns to the first message. The steps then run as on a new store. Marks the
/// names it was done against, so an unchanged book is never read again. Returns the cursor, 0.
fn retriage(db: &mut dyn Db, s: &str, now_ms: i64) -> Result<i64> {
    let fp = alias_fp(db, s)?;
    db.exec("DELETE FROM smr_triage", &[])?;
    db.exec("UPDATE smr_entity SET sent = 0, named = 0, first_ms = 0, last_ms = 0, first_ref = '', last_ref = '', dirty = 1", &[])?;
    crate::domain::get().retriage(db, s)?;
    db.exec("DELETE FROM smr_cycle WHERE unit LIKE 'events:%' OR unit LIKE 'triage-to:%'", &[])?;
    // The job's counts of events triaged and entities counted are of the reading now being made, not of the one thrown away.
    db.exec("UPDATE smr_enrich_job SET triaged = 0, entities = 0 WHERE id = 1", &[])?;
    set_alias_mark(db, s, &fp, now_ms)?;
    Ok(0)
}

// ---- aliases ------------------------------------------------------------------------------------------------------

fn refresh_aliases(db: &mut dyn Db, names: &Names, now_ms: i64) -> Result<()> {
    let s = names.subject;
    let x = Xlit::new();
    alias::from_name(db, &x, s, &format!("person:{s}"), names.subject_name, alias::FROM_GRAPH, now_ms)?;
    for (id, name) in names.contacts.iter().take(64) {
        alias::from_name(db, &x, s, &format!("person:{id}"), name, alias::FROM_GRAPH, now_ms)?;
    }
    // Names an extension knows (a sender mapped to a person, a vocabulary, things on record).
    for a in crate::domain::get().alias_seeds(db, s, now_ms)? {
        let new = alias::New { subject: s, text: &a.text, target: &a.target, source: a.source, status: "confirmed", now_ms };
        if a.both { alias::add_both(db, &x, &new)?; } else { alias::add(db, &new)?; }
    }
    Ok(())
}

// ---- triage -------------------------------------------------------------------------------------------------------

/// The sorted union of two section lists (a row built from both is readable only to a reader of every section).
pub(crate) fn section_union(a: &str, b: &str) -> String {
    section_set(a, b)
}
fn section_set(a: &str, b: &str) -> String {
    let mut parts: Vec<&str> = a.split(',').chain(b.split(',')).filter(|p| !p.is_empty()).collect();
    parts.sort_unstable();
    parts.dedup();
    parts.join(",")
}
fn sender_of(e: &events::Stored) -> Option<String> {
    e.node_of(&e.from).map(str::to_string).or_else(|| e.people.iter().find(|(_, n)| !n.is_empty()).map(|(_, n)| n.clone()))
}
fn cite_ref(e: &events::Stored) -> String {
    if e.note.is_empty() { format!("event:{}", e.key) } else { format!("note:{}", e.note) }
}

/// Triage (the brain notes 7.2 `triage`): each chat event of the batch gets one row saying whether
/// it is worth processing (some substance, or it names someone), a score, how many sentences it has, and the entities
/// found in it, `s|<target>` for the sender and `n|<target>` for a name or skill the text uses, found through the alias
/// book (a short form of a known name, seen in the text, is learned as a `proposed` alias). Rows written once, by event.
fn triage(db: &mut dyn Db, names: &Names, batch: &[events::Stored], now_ms: i64) -> Result<i64> {
    let s = names.subject;
    let mut book = Book::load(db, s)?;
    let mut n = 0;
    // A self-store's cycle reads the owner's events only: a note of another subject derives nothing under the owner.
    for e in batch.iter().filter(|e| e.channel == Channel::Chat && (!super::own::is_self(s) || e.subject == s)) {
        let text = e.quote.as_str();
        let sender = sender_of(e).map(|p| format!("person:{p}"));
        let mut found: Vec<String> = Vec::new();
        if let Some(t) = &sender {
            found.push(format!("s|{t}"));
        }
        // A short form seen in the text ("Karthi" for Karthik): learned, never certain.
        for w in text.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().next().is_some_and(char::is_uppercase)) {
            if let Some(target) = book.nickname_of(w).filter(|t| t.starts_with("person:"))
                && alias::add(db, &alias::New { subject: s, text: w, target: &target, source: alias::FROM_DATA, status: "proposed", now_ms })? {
                    book.insert(&alias::norm(w), &target, "proposed");
                }
        }
        for (target, _) in book.find(text) {
            if sender.as_deref() != Some(target.as_str()) {
                found.push(format!("n|{target}"));
            }
        }
        let substance = text.chars().filter(|c| c.is_alphanumeric()).count();
        let worth = substance >= 12 || found.iter().any(|f| f.starts_with("n|"));
        let score = (substance / 4).min(100) + 20 * found.len();
        let segments = text.split(['.', '!', '?', '\n']).filter(|p| p.chars().any(char::is_alphanumeric)).count();
        let list = Value::Arr(found.iter().map(|f| Value::s(f)).collect()).write();
        n += db.exec(
            "INSERT OR IGNORE INTO smr_triage(src, subject, section, eid, worth, score, segments, entities, model, version, at_ms, ref, done, recorded_ms) \
             VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                e.key.as_str().into(),
                s.into(),
                e.section.as_str().into(),
                e.id.into(),
                i64::from(worth).into(),
                (score as i64).into(),
                (segments as i64).into(),
                list.as_str().into(),
                MODEL.into(),
                PROMPT_VERSION.into(),
                e.at_ms.into(),
                cite_ref(e).as_str().into(),
                i64::from(!worth).into(),
                now_ms.into(),
            ],
        )? as i64;
    }
    db.exec(
        "INSERT OR REPLACE INTO smr_cycle(unit, input_hash, prompt_version, model, subject, phase, status, recorded_ms) VALUES(?, ?, ?, ?, ?, 'triage', 'done', ?)",
        &[
            format!("events:{}", batch.first().map_or(0, |e| e.id)).as_str().into(),
            format!("{}", batch.last().map_or(0, |e| e.id)).as_str().into(),
            PROMPT_VERSION.into(),
            MODEL.into(),
            s.into(),
            now_ms.into(),
        ],
    )?;
    Ok(n)
}

// ---- entities -----------------------------------------------------------------------------------------------------

pub fn slugify(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        // A name with no Latin letters (Tamil): a short stable hash of it, never one shared "x".
        let mut h: u32 = 0x811c9dc5;
        for b in text.to_lowercase().bytes() {
            h = (h ^ u32::from(b)).wrapping_mul(0x01000193);
        }
        format!("u{h:08x}")
    } else {
        out.chars().take(48).collect()
    }
}
#[derive(Default)]
struct Agg {
    kind: String,
    target: String,
    title: String,
    sent: i64,
    named: i64,
    first: (i64, String),
    last: (i64, String),
    section: String,
}

/// Entities (the brain notes 7.2 `entities`): the triage rows not yet counted, lowest event
/// first, become running counts on one `smr_entity` row per subject, person or skill (first and last cite, the sections
/// they came from). A name the graph does not give is not made an entity: an unknown person is the owner's mapping
/// step, never made here. `None` when there is nothing to count.
fn entities_step(db: &mut dyn Db, names: &Names, now_ms: i64) -> Result<Option<i64>> {
    let rows = db.query(
        "SELECT eid, section, entities, at_ms, ref FROM smr_triage WHERE done = 0 ORDER BY eid LIMIT ?",
        &[BATCH.into()],
    )?;
    if rows.is_empty() {
        return Ok(None);
    }
    let s = names.subject;
    let dom = crate::domain::get();
    // The kind of each person node an extension classifies (asked once per node, then kept).
    let mut kinds: BTreeMap<String, &'static str> = BTreeMap::new();
    for r in &rows {
        if let Some(list) = r.get(2).and_then(Sql::text) {
            for f in crate::json::parse(list).map(|v| v.arr().iter().filter_map(|x| x.str().map(str::to_string)).collect::<Vec<_>>()).unwrap_or_default() {
                if let Some(node) = f.split_once('|').and_then(|(_, t)| t.strip_prefix("person:"))
                    && node != s
                    && !kinds.contains_key(node)
                {
                    kinds.insert(node.to_string(), dom.person_kind(db, s, node).unwrap_or("person"));
                }
            }
        }
    }
    let mut agg: BTreeMap<String, Agg> = BTreeMap::new();
    let mut last_eid = 0;
    // What people name in their messages, for an extension that proposes from it.
    let mut found_all: Vec<crate::domain::Mention> = Vec::new();
    #[allow(clippy::type_complexity)]
    let mut touch = |slug_of: &mut dyn FnMut(&str) -> Option<(String, String, String)>, target: &str, sent: bool, at: i64, r: &str, section: &str| {
        let Some((slug, kind, title)) = slug_of(target) else { return };
        let a = agg.entry(slug).or_default();
        if a.target.is_empty() {
            a.kind = kind;
            a.target = target.to_string();
            a.title = title;
        }
        if sent { a.sent += 1 } else { a.named += 1 }
        if a.first.1.is_empty() || at < a.first.0 {
            a.first = (at, r.to_string());
        }
        if a.last.1.is_empty() || at >= a.last.0 {
            a.last = (at, r.to_string());
        }
        a.section = section_set(&a.section, section);
    };
    // slug, kind and title of a target, or None when the graph does not name it.
    let mut slug_of = |target: &str| -> Option<(String, String, String)> {
        if let Some(node) = target.strip_prefix("person:") {
            if node == s {
                let k = crate::domain::subject_kind();
                return Some((k.to_string(), k.to_string(), names.subject_name.to_string()));
            }
            let name = names.contacts.iter().find(|(i, _)| *i == node).map(|(_, n)| *n)?;
            let kind = kinds.get(node).copied().unwrap_or("person");
            return Some((format!("{kind}-{}", slugify(name)), kind.to_string(), name.to_string()));
        }
        dom.entity_for(target)
    };
    for r in &rows {
        let (Some(eid), Some(section), Some(list), Some(at), Some(cite)) = (
            r.first().and_then(Sql::int),
            r.get(1).and_then(Sql::text),
            r.get(2).and_then(Sql::text),
            r.get(3).and_then(Sql::int),
            r.get(4).and_then(Sql::text),
        ) else {
            continue;
        };
        last_eid = last_eid.max(eid);
        // Every worth-while message is part of the subject's record.
        touch(&mut slug_of, &format!("person:{s}"), true, at, cite, section);
        let found = crate::json::parse(list).map(|v| v.arr().iter().filter_map(|x| x.str().map(str::to_string)).collect::<Vec<_>>()).unwrap_or_default();
        if let Some(sender) = found.iter().find_map(|f| f.strip_prefix("s|")).filter(|t| *t != format!("person:{s}")) {
            for f in found.iter().filter_map(|f| f.strip_prefix("n|")) {
                found_all.push(crate::domain::Mention { sender: sender.to_string(), target: f.to_string(), cite: cite.to_string(), at_ms: at, section: section.to_string() });
            }
        }
        for f in &found {
            if let Some(t) = f.strip_prefix("s|") {
                if t != format!("person:{s}") {
                    touch(&mut slug_of, t, true, at, cite, section);
                }
            } else if let Some(t) = f.strip_prefix("n|") {
                touch(&mut slug_of, t, false, at, cite, section);
            }
        }
    }
    let mut counted = 0;
    for (slug, a) in &agg {
        // A slug taken by another target (two people of one name) gets a numbered one.
        let mut use_slug = slug.clone();
        let mut i = 2;
        loop {
            let taken = db.query("SELECT target FROM smr_entity WHERE slug = ?", &[use_slug.as_str().into()])?;
            match taken.first().and_then(|r| r.first()).and_then(Sql::text) {
                Some(t) if t != a.target => {
                    use_slug = format!("{slug}-{i}");
                    i += 1;
                }
                _ => break,
            }
        }
        db.exec(
            "INSERT INTO smr_entity(slug, subject, kind, target, title, sent, named, first_ms, last_ms, first_ref, last_ref, section, dirty, recorded_ms) \
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 1, ?13) \
             ON CONFLICT(slug) DO UPDATE SET title = ?5, sent = sent + ?6, named = named + ?7, \
               first_ref = CASE WHEN first_ref = '' OR ?8 < first_ms THEN ?10 ELSE first_ref END, \
               first_ms = CASE WHEN first_ref = '' OR ?8 < first_ms THEN ?8 ELSE first_ms END, \
               last_ref = CASE WHEN last_ref = '' OR ?9 >= last_ms THEN ?11 ELSE last_ref END, \
               last_ms = CASE WHEN last_ref = '' OR ?9 >= last_ms THEN ?9 ELSE last_ms END, \
               dirty = 1",
            &[
                use_slug.as_str().into(),
                s.into(),
                a.kind.as_str().into(),
                a.target.as_str().into(),
                a.title.as_str().into(),
                a.sent.into(),
                a.named.into(),
                a.first.0.into(),
                a.last.0.into(),
                a.first.1.as_str().into(),
                a.last.1.as_str().into(),
                a.section.as_str().into(),
                now_ms.into(),
            ],
        )?;
        merge_sections(db, &use_slug, &a.section)?;
        counted += 1;
    }
    if !found_all.is_empty() {
        dom.mentions(db, s, &found_all, now_ms)?;
    }
    db.exec("UPDATE smr_triage SET done = 1 WHERE done = 0 AND eid <= ?", &[last_eid.into()])?;
    db.exec(
        "INSERT OR REPLACE INTO smr_cycle(unit, input_hash, prompt_version, model, subject, phase, status, recorded_ms) VALUES(?, ?, ?, ?, ?, 'entities', 'done', ?)",
        &[format!("triage-to:{last_eid}").as_str().into(), format!("{}", rows.len()).as_str().into(), PROMPT_VERSION.into(), MODEL.into(), s.into(), now_ms.into()],
    )?;
    Ok(Some(counted))
}

/// The entity's `section` is the sorted union of every section that fed it (a reader sees a claim only if they may read
/// all of them).
fn merge_sections(db: &mut dyn Db, slug: &str, add: &str) -> Result<()> {
    let have = db.query("SELECT section FROM smr_entity WHERE slug = ?", &[slug.into()])?;
    let had = have.first().and_then(|r| r.first()).and_then(Sql::text).unwrap_or("").to_string();
    let merged = section_set(&had, add);
    if merged != had {
        db.exec("UPDATE smr_entity SET section = ? WHERE slug = ?", &[merged.as_str().into(), slug.into()])?;
    }
    Ok(())
}

// ---- pages --------------------------------------------------------------------------------------------------------

struct Ent {
    slug: String,
    kind: String,
    target: String,
    title: String,
    sent: i64,
    named: i64,
    first: String,
    last: String,
    section: String,
    first_ms: i64,
    last_ms: i64,
}
const ENT_COLUMNS: &str = "slug, kind, target, title, sent, named, first_ref, last_ref, section, first_ms, last_ms";
fn ent_of(r: &[Sql]) -> Option<Ent> {
    let t = |i: usize| r.get(i).and_then(Sql::text).map(str::to_string);
    let n = |i: usize| r.get(i).and_then(Sql::int);
    Some(Ent { slug: t(0)?, kind: t(1)?, target: t(2)?, title: t(3)?, sent: n(4)?, named: n(5)?, first: t(6)?, last: t(7)?, section: t(8)?, first_ms: n(9)?, last_ms: n(10)? })
}
fn computed(text: String, section: &str, e: &Ent, recipe: &str, n: i64) -> ClaimIn {
    let mut cites = alloc::vec![Cite::new(&e.first)];
    if e.last != e.first && !e.last.is_empty() {
        cites.push(Cite::new(&e.last));
    }
    ClaimIn {
        text,
        kind: "computed",
        section: section.to_string(),
        cites,
        compute: Value::Obj(alloc::vec![
            ("recipe".to_string(), Value::s(recipe)),
            ("n".to_string(), Value::int(n)),
            ("first".to_string(), Value::s(&e.first)),
            ("last".to_string(), Value::s(&e.last)),
            ("first_ms".to_string(), Value::int(e.first_ms)),
            ("last_ms".to_string(), Value::int(e.last_ms)),
        ])
        .write(),
        status: page::CONFIRMED,
        confirmed_by: "code",
    }
}
fn plural(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Pages (the brain notes 7.2 `compile_pages` and `verify`, 9): up to
/// [`PAGES_PER_STEP`] due entities are compiled into pages from their running counts and cites, by template; each page is
/// then checked (every cite must resolve). Returns how many were looked at. A claim of the owner's own mapping (a
/// person's role) is `confirmed`; a count from the rows is `computed` and says how many; a person's role that the
/// graph does not give is not claimed.
fn pages_step(db: &mut dyn Db, names: &Names, now_ms: i64) -> Result<i64> {
    let dirty = db.query(&format!("SELECT {ENT_COLUMNS} FROM smr_entity WHERE dirty = 1 ORDER BY slug LIMIT ?"), &[PAGES_PER_STEP.into()])?;
    let dom = crate::domain::get();
    // The newest events and the alias book, once for the step: each page's timeline is chosen from them (the brain notes 9.1).
    let recent = if dirty.is_empty() { Vec::new() } else { events::recent(db, TIMELINE_WINDOW)? };
    let book = if dirty.is_empty() { None } else { Some(Book::load(db, names.subject)?) };
    let mut done = 0;
    for r in &dirty {
        let Some(e) = ent_of(r) else { continue };
        let mut claims: Vec<ClaimIn> = Vec::new();
        let subject = names.subject_name;
        match e.kind.as_str() {
            k if k == dom.subject_kind() => {
                if e.sent > 0 {
                    claims.push(computed(format!("{} in {subject}'s record.", plural(e.sent, "message is", "messages are")), &e.section, &e, "message_count", e.sent));
                }
                let top = db.query(
                    &format!("SELECT {ENT_COLUMNS} FROM smr_entity WHERE subject = ? AND kind IN ({}) ORDER BY sent + named DESC, slug LIMIT 6", crate::domain::person_kinds_sql()),
                    &[names.subject.into()],
                )?;
                for p in top.iter().filter_map(|r| ent_of(r)) {
                    let node = p.target.strip_prefix("person:").unwrap_or("");
                    let role = dom.person_role(db, names.subject, node).map(|d| d.replace('_', " ")).unwrap_or_default();
                    let text = if role.is_empty() {
                        format!("{} wrote or is named in {}.", p.title, plural(p.sent + p.named, "message", "messages"))
                    } else {
                        format!("{} ({role}) wrote or is named in {}.", p.title, plural(p.sent + p.named, "message", "messages"))
                    };
                    claims.push(computed(text, &p.section, &p, "person_messages", p.sent + p.named));
                }
                let skills = db.query(
                    &format!("SELECT {ENT_COLUMNS} FROM smr_entity WHERE subject = ? AND kind NOT IN ('{}', {}) ORDER BY named DESC, slug LIMIT 5", dom.subject_kind(), crate::domain::person_kinds_sql()),
                    &[names.subject.into()],
                )?;
                for k in skills.iter().filter_map(|r| ent_of(r)) {
                    claims.push(computed(format!("{} is named in {}.", k.title, plural(k.named, "message", "messages")), &k.section, &k, "entity_mentions", k.named));
                }
            }
            k if k == "person" || dom.person_kinds().contains(&k) => {
                let node = e.target.strip_prefix("person:").unwrap_or("");
                if let Some(role) = dom.person_role(db, names.subject, node).map(|d| d.replace('_', " ")) {
                    let mut c = computed(format!("{} is {subject}'s {role}.", e.title), &e.section, &e, "relation", 1);
                    c.kind = "fact";
                    c.compute = String::new();
                    c.confirmed_by = "mapping";
                    c.cites = alloc::vec![Cite::new(&e.first)];
                    if !e.first.is_empty() {
                        claims.push(c);
                    }
                }
                if e.sent > 0 {
                    claims.push(computed(format!("{} wrote {}.", e.title, plural(e.sent, "message", "messages")), &e.section, &e, "sent_count", e.sent));
                }
                if e.named > 0 {
                    claims.push(computed(format!("{} is named in {}{}.", e.title, plural(e.named, "message", "messages"), if own::is_self(names.subject) { " of yours" } else { " of others" }), &e.section, &e, "named_count", e.named));
                }
            }
            _ => {
                claims.push(computed(format!("{} is named in {}.", e.title, plural(e.named + e.sent, "message", "messages")), &e.section, &e, "entity_mentions", e.named + e.sent));
            }
        }
        claims.retain(|c| !c.cites.iter().any(|x| x.r.is_empty()));
        if !claims.is_empty() {
            let put = page::put(
                db,
                &PageIn { slug: &e.slug, subject: names.subject, section: &e.section, kind: &e.kind, title: &e.title, extractor: EXTRACTOR, claims, now_ms },
            )?;
            page::verify(db, &e.slug, now_ms)?;
            if let Some(book) = &book {
                let lines = timeline(db, names, &e, &recent, book)?;
                page::set_timeline(db, &e.slug, &lines)?;
            }
            // The ledger row says which revision was made, when: written when one was, so a page whose sources are as they were adds nothing.
            if put.changed {
                db.exec(
                    "INSERT OR REPLACE INTO smr_cycle(unit, input_hash, prompt_version, model, subject, phase, status, recorded_ms) VALUES(?, ?, ?, ?, ?, 'pages', 'done', ?)",
                    &[format!("page:{}", e.slug).as_str().into(), format!("rev{}", put.rev).as_str().into(), PROMPT_VERSION.into(), MODEL.into(), names.subject.into(), now_ms.into()],
                )?;
            }
        }
        db.exec("UPDATE smr_entity SET dirty = 0 WHERE slug = ?", &[e.slug.as_str().into()])?;
        done += 1;
    }
    Ok(done)
}

// ---- the timeline (the brain notes 9.1) -----------------------------------------------------------------------------------------

/// Newest events one pages step looks through for the timelines (one time-index walk; never the history).
const TIMELINE_WINDOW: i64 = 300;
/// Entries a page's timeline holds.
pub const TIMELINE_LINES: usize = 6;

/// A page's timeline: dated entries from event rows, newest first, each `<day> <who>: <first sentence> [<cite>]`, written by a
/// template and never by a model. The rows are the newest chat events that belong to the page (the subject's own page: every one;
/// a person's: the ones they sent; a skill's: the ones that name it), with the page's own first and last message added when they
/// are older than the window. An event is used only when every section it came from is one the page is in, so a reader who may
/// read the page may read its timeline.
fn timeline(db: &mut dyn Db, names: &Names, e: &Ent, recent: &[events::Stored], book: &Book) -> Result<Vec<String>> {
    let allowed: Vec<&str> = e.section.split(',').filter(|p| !p.is_empty()).collect();
    let node = e.target.strip_prefix("person:").unwrap_or("");
    let belongs = |ev: &events::Stored| -> bool {
        if ev.channel != Channel::Chat || (super::own::is_self(names.subject) && ev.subject != names.subject) || ev.section.split(',').any(|p| !allowed.contains(&p)) {
            return false;
        }
        match e.kind.as_str() {
            k if k == crate::domain::subject_kind() => true,
            k if k == "person" || crate::domain::get().person_kinds().contains(&k) => sender_of(ev).as_deref() == Some(node),
            _ => book.find(&ev.quote).iter().any(|(t, _)| *t == e.target),
        }
    };
    let mut picked: Vec<events::Stored> = recent.iter().filter(|ev| belongs(ev)).take(TIMELINE_LINES).cloned().collect();
    for cite in [&e.first, &e.last] {
        let key = cite.strip_prefix("note:wa-note:").or_else(|| cite.strip_prefix("event:")).unwrap_or("");
        if !key.is_empty()
            && !picked.iter().any(|p| p.key == key)
            && let Some(ev) = events::get(db, key)?
            && belongs(&ev)
        {
            picked.push(ev);
        }
    }
    picked.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then(b.id.cmp(&a.id)));
    picked.truncate(TIMELINE_LINES);
    Ok(picked
        .iter()
        .map(|ev| {
            let who = sender_of(ev)
                .map(|n| if n == names.subject { names.subject_name.to_string() } else { names.contacts.iter().find(|(i, _)| *i == n).map(|(_, nm)| nm.to_string()).unwrap_or_default() })
                .unwrap_or_default();
            let first: String = ev.quote.split_inclusive(['.', '!', '?', '\n']).next().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
            let first: String = first.chars().take(100).collect();
            let day = crate::time::iso_date(ev.at_ms.div_euclid(crate::time::DAY_MS));
            let by = if who.is_empty() { String::new() } else { format!("{who}: ") };
            format!("{day} {by}{first} [{}]", cite_ref(ev))
        })
        .collect())
}
