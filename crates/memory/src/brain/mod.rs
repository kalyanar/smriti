//! Smriti as the brain, slice B3a (docs/BRAIN.md 6, 7, 9, 12.2): the derived tables of the enrichment cycle, their
//! census, and the four modules over them: [`page`] (pages and cited claims, 9.1 and 9.2), [`alias`] (the entity and
//! alias layer, 12.2) and [`enrich`] (the cycle's bounded step: triage, entities, pages, 7.2).
//!
//! Everything here is a **view over rows**: a page is regenerated from claims, a claim is regenerated from the rows it
//! cites, and every derived table is listed in the [`census`], so the subject's erase clears it and a test fails if one is
//! added without saying how (the brain notes 6). No model is called in this slice: the
//! three phases are rules and templates (the brain notes 15, B3: "rules and templates, no model needed"), so the same rows
//! make the same bytes on both hubs.
//!
//! Design: pages with compiled truth above and a timeline below, a phase table of bounded budgeted steps, an idempotency
//! ledger, a stub-then-quarantine entity step, an alias table and a mechanical claim check.
use crate::{Db, Result};

pub mod alias;
pub mod ask;
pub mod census;
pub mod consolidate;
pub mod contra;
pub mod dates;
pub mod derive;
pub mod own;
pub mod queue;
pub mod translit;
pub mod typed;
pub mod xlit;
pub mod enrich;
pub mod factread;
pub mod hints;
pub mod names;
pub mod forget;
pub mod page;
pub mod personal;
pub mod phases;
pub mod profile;
pub mod verify;
pub mod withdraw;

/// The derived tables, created idempotently. Every name here is in [`census::TABLES`] (a test pins it).
pub const SCHEMA: [&str; 32] = [
    // type, title, compiled_truth, timeline, content_hash. `section` is the page's own
    // (a claim carries its record's); `status` is `proposed` until the owner confirms what it says.
    "CREATE TABLE IF NOT EXISTS smr_page(slug TEXT PRIMARY KEY, subject TEXT NOT NULL, section TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL, compiled TEXT NOT NULL DEFAULT '', timeline TEXT NOT NULL DEFAULT '', rev INTEGER NOT NULL DEFAULT 0, source_hash TEXT NOT NULL DEFAULT '', stale INTEGER NOT NULL DEFAULT 1, status TEXT NOT NULL DEFAULT 'proposed', built_ms INTEGER NOT NULL DEFAULT 0, extractor TEXT NOT NULL DEFAULT '', recorded_ms INTEGER NOT NULL) WITHOUT ROWID",
    "CREATE INDEX IF NOT EXISTS smr_page_kind ON smr_page(subject, kind, slug)",
    // claim units with their sources. `cites` is a JSON list of `{ref, span}`; a claim
    // with none is never written.
    "CREATE TABLE IF NOT EXISTS smr_claim(page TEXT NOT NULL, idx INTEGER NOT NULL, subject TEXT NOT NULL, section TEXT NOT NULL, text TEXT NOT NULL, kind TEXT NOT NULL, cites TEXT NOT NULL, compute TEXT NOT NULL DEFAULT '', status TEXT NOT NULL, holder TEXT NOT NULL DEFAULT '', confirmed_by TEXT NOT NULL DEFAULT '', recorded_ms INTEGER NOT NULL, PRIMARY KEY(page, idx)) WITHOUT ROWID",
    // surface form to target. `norm` is the folded form searches compare.
    "CREATE TABLE IF NOT EXISTS smr_alias(subject TEXT NOT NULL, norm TEXT NOT NULL, text TEXT NOT NULL, script TEXT NOT NULL, target TEXT NOT NULL, source TEXT NOT NULL, status TEXT NOT NULL, recorded_ms INTEGER NOT NULL, PRIMARY KEY(subject, norm, target, text)) WITHOUT ROWID",
    "CREATE INDEX IF NOT EXISTS smr_alias_norm ON smr_alias(subject, norm)",
    // the cheap first pass. `entities` is a JSON list of entity slugs found; `eid` the
    // event the row is about (the cycle's cursor is the event table's own id).
    "CREATE TABLE IF NOT EXISTS smr_triage(src TEXT PRIMARY KEY, subject TEXT NOT NULL, section TEXT NOT NULL, eid INTEGER NOT NULL, worth INTEGER NOT NULL, score INTEGER NOT NULL, segments INTEGER NOT NULL, entities TEXT NOT NULL, model TEXT NOT NULL, version TEXT NOT NULL, at_ms INTEGER NOT NULL DEFAULT 0, ref TEXT NOT NULL DEFAULT '', done INTEGER NOT NULL DEFAULT 0, recorded_ms INTEGER NOT NULL) WITHOUT ROWID",
    "CREATE INDEX IF NOT EXISTS smr_triage_open ON smr_triage(done, eid)",
    // The running counts a page is compiled from, kept as the entities phase goes (so a page is never built by reading
    // the history again). `target` is the node, skill or medicine the entity is; `dirty` says a page is due.
    "CREATE TABLE IF NOT EXISTS smr_entity(slug TEXT PRIMARY KEY, subject TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL, title TEXT NOT NULL, sent INTEGER NOT NULL DEFAULT 0, named INTEGER NOT NULL DEFAULT 0, first_ms INTEGER NOT NULL DEFAULT 0, last_ms INTEGER NOT NULL DEFAULT 0, first_ref TEXT NOT NULL DEFAULT '', last_ref TEXT NOT NULL DEFAULT '', section TEXT NOT NULL DEFAULT 'shared', dirty INTEGER NOT NULL DEFAULT 1, recorded_ms INTEGER NOT NULL) WITHOUT ROWID",
    "CREATE UNIQUE INDEX IF NOT EXISTS smr_entity_target ON smr_entity(subject, kind, target)",
    "CREATE INDEX IF NOT EXISTS smr_entity_dirty ON smr_entity(dirty, slug)",
    // one row per unit of work, keyed `(unit, input_hash, prompt_version, model)`, so
    // unchanged input never spends a call twice.
    "CREATE TABLE IF NOT EXISTS smr_cycle(unit TEXT NOT NULL, input_hash TEXT NOT NULL, prompt_version TEXT NOT NULL, model TEXT NOT NULL, subject TEXT NOT NULL, phase TEXT NOT NULL, status TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, next_at_ms INTEGER NOT NULL DEFAULT 0, cost_micro INTEGER NOT NULL DEFAULT 0, error_code TEXT NOT NULL DEFAULT '', recorded_ms INTEGER NOT NULL, PRIMARY KEY(unit, input_hash, prompt_version, model)) WITHOUT ROWID",
    // The cycle's one job row per store (the ledger the workflow reads; the index job's twin): the event cursor, counts,
    // the last error and when the next step is due.
    "CREATE TABLE IF NOT EXISTS smr_enrich_job(id INTEGER PRIMARY KEY CHECK (id = 1), subject TEXT NOT NULL, state TEXT NOT NULL, phase TEXT NOT NULL DEFAULT '', cursor INTEGER NOT NULL DEFAULT 0, triaged INTEGER NOT NULL DEFAULT 0, entities INTEGER NOT NULL DEFAULT 0, pages INTEGER NOT NULL DEFAULT 0, profiles INTEGER NOT NULL DEFAULT 0, steps INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0, last_error TEXT NOT NULL DEFAULT '', queued_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL, finished_ms INTEGER NOT NULL DEFAULT 0, next_ms INTEGER NOT NULL DEFAULT 0)",
    // ---- B5 (the brain notes 6, 8, 10): facts, takes, edge proposals, contradictions and the judge's cache ----------------------
    // a hot statement with who said it. `entity` is a node (`person:`, `skill:`, `medicine:`).
    // `attributed_to` is always the sender of the source row. `attribute` is the closed-list name a typed contradiction
    // compares (`session_day`, `class_teacher`, ...); `claim_value` and `claim_unit` are a number the source states, shown as
    // reported and never computed on.
    "CREATE TABLE IF NOT EXISTS smr_fact(id INTEGER PRIMARY KEY, subject TEXT NOT NULL, section TEXT NOT NULL, claim TEXT NOT NULL, kind TEXT NOT NULL, entity TEXT NOT NULL, attributed_to TEXT NOT NULL, attribute TEXT NOT NULL DEFAULT '', valid_from_ms INTEGER NOT NULL, valid_until_ms INTEGER, source TEXT NOT NULL, span TEXT NOT NULL, extractor TEXT NOT NULL, confidence INTEGER NOT NULL DEFAULT 0, claim_value TEXT NOT NULL DEFAULT '', claim_unit TEXT NOT NULL DEFAULT '', value_hash TEXT NOT NULL, status TEXT NOT NULL, decided_by TEXT NOT NULL DEFAULT '', recorded_ms INTEGER NOT NULL, ended_by TEXT NOT NULL DEFAULT '', vec INTEGER NOT NULL DEFAULT 0)",
    // One vector per fact, packed like the notes': `SEGMENT` facts a row, a tag byte per slot (0: empty).
    "CREATE TABLE IF NOT EXISTS smr_lens(subject TEXT NOT NULL, scope TEXT NOT NULL, lenses TEXT NOT NULL, instruction TEXT NOT NULL DEFAULT '', only_these INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(subject, scope)) WITHOUT ROWID",
    "CREATE TABLE IF NOT EXISTS smr_fact_vec(subject TEXT NOT NULL, seg INTEGER NOT NULL, dim INTEGER NOT NULL, tags BLOB NOT NULL, vecs BLOB NOT NULL, PRIMARY KEY(subject, seg)) WITHOUT ROWID",
    // The people, places and titles a fact's claim names (`names`): one row per folded name and fact.
    "CREATE TABLE IF NOT EXISTS smr_fact_name(subject TEXT NOT NULL, norm TEXT NOT NULL, fact INTEGER NOT NULL, PRIMARY KEY(subject, norm, fact)) WITHOUT ROWID",
    "CREATE INDEX IF NOT EXISTS smr_fact_name_fact ON smr_fact_name(subject, fact)",
    "CREATE UNIQUE INDEX IF NOT EXISTS smr_fact_once ON smr_fact(subject, source, value_hash)",
    "CREATE INDEX IF NOT EXISTS smr_fact_entity ON smr_fact(subject, entity, valid_from_ms)",
    // a cold attributed judgment. `holder` is who believes it (a person node), `entity` what it
    // is about; `reported_by` the sender when the holder is another person (self-reported is not verified, weight capped).
    // `weight` is in steps of 5 (0.05) and is never shown as a number.
    "CREATE TABLE IF NOT EXISTS smr_take(id INTEGER PRIMARY KEY, subject TEXT NOT NULL, section TEXT NOT NULL, claim TEXT NOT NULL, kind TEXT NOT NULL, holder TEXT NOT NULL, entity TEXT NOT NULL, reported_by TEXT NOT NULL DEFAULT '', weight INTEGER NOT NULL, since_ms INTEGER NOT NULL, until_ms INTEGER, superseded_by INTEGER, active INTEGER NOT NULL DEFAULT 1, source TEXT NOT NULL, span TEXT NOT NULL, extractor TEXT NOT NULL, value_hash TEXT NOT NULL, status TEXT NOT NULL, decided_by TEXT NOT NULL DEFAULT '', recorded_ms INTEGER NOT NULL, lens TEXT NOT NULL DEFAULT '')",
    "CREATE UNIQUE INDEX IF NOT EXISTS smr_take_once ON smr_take(subject, source, value_hash)",
    "CREATE INDEX IF NOT EXISTS smr_take_holder ON smr_take(subject, holder, entity)",
    // an open or resolved pair. `a` and `b` are refs (`fact:<id>`, `<kind>:<key>`); `pair_hash` makes a
    // pair one row. Resolution is always a person's act.
    "CREATE TABLE IF NOT EXISTS smr_contradiction(id INTEGER PRIMARY KEY, subject TEXT NOT NULL, section TEXT NOT NULL, a TEXT NOT NULL, b TEXT NOT NULL, entity TEXT NOT NULL, attribute TEXT NOT NULL DEFAULT '', severity TEXT NOT NULL, kind TEXT NOT NULL, confidence INTEGER NOT NULL DEFAULT 100, pair_hash TEXT NOT NULL, status TEXT NOT NULL, resolved_by TEXT NOT NULL DEFAULT '', resolution TEXT NOT NULL DEFAULT '', recorded_ms INTEGER NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS smr_contradiction_once ON smr_contradiction(subject, pair_hash)",
    "CREATE INDEX IF NOT EXISTS smr_contradiction_open ON smr_contradiction(subject, status, id)",
    // B6: the full transliteration model's pass over one alias text : the marker that says it was read, the model's id
    // and its readings (Tamil script, one per line). The work list (an alias with no marker) and the rows a hub syncs.
    "CREATE TABLE IF NOT EXISTS smr_xlit(subject TEXT NOT NULL, text TEXT NOT NULL, model TEXT NOT NULL, outs TEXT NOT NULL, recorded_ms INTEGER NOT NULL, PRIMARY KEY(subject, text)) WITHOUT ROWID",
    // the SHA-256 of a withdrawn claim's normalised text, never the text, so a later
    // compile or extraction cannot revive the same claim. A changed wording is a new claim and goes through review again.
    "CREATE TABLE IF NOT EXISTS smr_withdrawn(subject TEXT NOT NULL, hash TEXT NOT NULL, kind TEXT NOT NULL, by TEXT NOT NULL DEFAULT '', withdrawn_ms INTEGER NOT NULL, PRIMARY KEY(subject, hash)) WITHOUT ROWID",
    // The consolidate phase (the brain notes 7.2, `consolidate.rs`): a fact or take merged into another keeps its source cite and quote here, against
    // the keeper. `who` and `entity` are the dropped row's person and subject matter, so an erase of that person elsewhere clears it too.
    "CREATE TABLE IF NOT EXISTS smr_merge(subject TEXT NOT NULL, kind TEXT NOT NULL, dup INTEGER NOT NULL, keeper INTEGER NOT NULL, who TEXT NOT NULL, entity TEXT NOT NULL, source TEXT NOT NULL, span TEXT NOT NULL, recorded_ms INTEGER NOT NULL, PRIMARY KEY(subject, kind, dup)) WITHOUT ROWID",
    "CREATE INDEX IF NOT EXISTS smr_merge_keeper ON smr_merge(subject, kind, keeper)",
    // The verify phase (the brain notes 7.2) asks which source notes were forgotten or superseded since its last pass: an equality on the
    // state and a range on the time, one seek each, however long the history is.
    // the judge's verdict on a pair, keyed by the five parts. Trimmed when old.
    "CREATE TABLE IF NOT EXISTS smr_judge_family(subject TEXT NOT NULL, fam TEXT NOT NULL, n INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(subject, fam)) WITHOUT ROWID",
    "CREATE TABLE IF NOT EXISTS smr_judge_cache(subject TEXT NOT NULL, hash_a TEXT NOT NULL, hash_b TEXT NOT NULL, model TEXT NOT NULL, prompt_version TEXT NOT NULL, truncation INTEGER NOT NULL, verdict TEXT NOT NULL, severity TEXT NOT NULL DEFAULT '', confidence INTEGER NOT NULL DEFAULT 0, at_ms INTEGER NOT NULL, PRIMARY KEY(hash_a, hash_b, model, prompt_version, truncation)) WITHOUT ROWID",
    // `smr_judge_family`: how many pairs of one repeated sentence (the same words with other numbers) the judge has been given, per store.
    "CREATE INDEX IF NOT EXISTS smr_judge_hash_b ON smr_judge_cache(hash_b)",
];

/// Columns added to the brain's tables after stores of older builds had them. Idempotent and cheap; the core has nothing to add today;
/// the extension migrates its own tables. A host that reads the brain's tables without calling [`create`] runs this once per
/// store open, before any read.
pub fn migrate(db: &mut dyn Db) -> Result<()> {
    if !db.query("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'smr_fact'", &[])?.is_empty() {
        // `lens`: the category a take was asked for under.
        if db.query("SELECT lens FROM smr_take LIMIT 0", &[]).is_err() {
            db.exec("ALTER TABLE smr_take ADD COLUMN lens TEXT NOT NULL DEFAULT ''", &[])?;
        }
        // `ended_by`: the message that ended a fact's validity, so forgetting that message brings the fact back.
        if db.query("SELECT ended_by FROM smr_fact LIMIT 0", &[]).is_err() {
            db.exec("ALTER TABLE smr_fact ADD COLUMN ended_by TEXT NOT NULL DEFAULT ''", &[])?;
        }
        if db.query("SELECT vec FROM smr_fact LIMIT 0", &[]).is_err() {
            db.exec("ALTER TABLE smr_fact ADD COLUMN vec INTEGER NOT NULL DEFAULT 0", &[])?;
        }
        db.exec("CREATE INDEX IF NOT EXISTS smr_fact_unvec ON smr_fact(id) WHERE vec = 0", &[])?;
        db.exec("CREATE INDEX IF NOT EXISTS smr_fact_ended ON smr_fact(ended_by) WHERE ended_by != ''", &[])?;
    }
    crate::domain::get().migrate(db)
}

/// Creates the tables (idempotent). The cycle's own reads need the importer's people and events, which a host that
/// builds `brain` has .
pub fn create(db: &mut dyn Db) -> Result<()> {
    for s in SCHEMA {
        db.exec(s, &[])?;
    }
    for s in crate::domain::get().schema() {
        db.exec(s, &[])?;
    }
    migrate(db)?;
    // B3a.3: the verify phase finds the notes that left their live state by this index. The notes' table is the store's (it may be
    // made after this one, as on the object): the index is made when it is there, and the phase reads without it until then.
    if !db.query("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'smriti_mem_item'", &[])?.is_empty() {
        db.exec("CREATE INDEX IF NOT EXISTS smr_note_gone ON smriti_mem_item(state, valid_to_ms)", &[])?;
    }
    Ok(())
}
