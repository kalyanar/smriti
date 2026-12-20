//! The full IndicXlit model's pass over alias rows (the brain notes 12.2, B6): the host adapter's half of the transliteration.
//!
//! **What runs where.** Both hubs write a Tamil-script `translit` row for every Latin alias from the distilled table
//! (`translit.rs`, no model). The home hub may also run the full model (an adapter process, never linked in: Host
//! `ask_xlit`). For each Latin alias it has not yet read, the model's best reading **replaces the table's row**, and up to
//! a few variant readings are added, all as `translit` rows with status `proposed` (never in the owner's queue). The
//! pass writes one marker row per alias text, `smr_xlit`, which carries the model id and the readings; the marker is the
//! work list (an alias with no marker is due) and the **sync payload**: [`export`] lists markers and [`apply`] writes the
//! same rows on any store, so the cloud object receives them and never runs the model.
//!
//! **Bounded work.** What is due is "Latin aliases of this subject with no marker": new or changed alias text only, read
//! with one indexed anti-join over this subject's aliases (at most [`super::alias::MAX_ALIASES`]), never over notes or
//! history. A backfill over an old store is the same query in batches of [`BATCH`].
//!
//! **Erase.** The marker holds a name, so it is keyed by subject and removed with the subject's rows, and a marker
//! whose alias text no longer exists (an erased person) is removed by [`prune`] (`household::erase`).
use super::alias::{self, New, script};
use super::translit::Xlit;
use crate::json::Value;
use crate::{Db, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Alias texts one step asks the model for.
pub const BATCH: i64 = 32;
/// Readings kept per alias text: the best, then up to this many variants.
pub const VARIANTS: usize = 2;
/// Longest text sent to the model (a name or short skill phrase; the alias layer's own bound).
pub const MAX_TEXT: usize = 60;

/// One alias text and what the model read it as: the best reading first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    pub text: String,
    pub outs: Vec<String>,
}

fn no_table(e: &crate::MemoryError) -> bool {
    e.0.contains("no such table")
}

/// Whether the model has read this alias text already (a marker exists).
pub fn done(db: &mut dyn Db, subject: &str, text: &str) -> bool {
    db.query("SELECT 1 FROM smr_xlit WHERE subject = ? AND text = ?", &[subject.into(), text.into()]).is_ok_and(|r| !r.is_empty())
}

const DUE: &str = "FROM smr_alias a WHERE a.subject = ?1 AND a.script = 'latin' AND a.source != 'translit' AND a.status != 'rejected' \
                   AND length(a.text) <= ?2 AND NOT EXISTS (SELECT 1 FROM smr_xlit x WHERE x.subject = a.subject AND x.text = a.text)";

/// Whether any alias text is waiting for the model (one probe; makes no table).
pub fn due(db: &mut dyn Db, subject: &str) -> Result<bool> {
    match db.query(&format!("SELECT 1 {DUE} LIMIT 1"), &[subject.into(), (MAX_TEXT as i64).into()]) {
        Ok(r) => Ok(!r.is_empty()),
        Err(e) if no_table(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Up to `limit` alias texts the model has not read, oldest first (a name, never a note).
pub fn pending(db: &mut dyn Db, subject: &str, limit: i64) -> Result<Vec<String>> {
    let rows = match db.query(
        &format!("SELECT a.text, MIN(a.recorded_ms) AS t {DUE} GROUP BY a.text ORDER BY t, a.text LIMIT ?3"),
        &[subject.into(), (MAX_TEXT as i64).into(), limit.into()],
    ) {
        Ok(r) => r,
        Err(e) if no_table(&e) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(rows.iter().filter_map(|r| r.first().and_then(Sql::text).map(str::to_string)).collect())
}

fn join(outs: &[String]) -> String {
    outs.join("\n")
}

/// Writes the readings: for each alias text, the model's rows replace the table's row of every target the text names, and
/// a marker is kept. Idempotent (the same readings again write nothing). A reading with no output (the model could not
/// read the text) keeps the table's row and still gets a marker, so it is not asked again. Returns the rows written.
pub fn apply(db: &mut dyn Db, subject: &str, model: &str, readings: &[Reading], now_ms: i64) -> Result<u32> {
    let x = Xlit::new();
    let mut written = 0;
    for r in readings.iter().filter(|r| !r.text.is_empty() && r.text.chars().count() <= MAX_TEXT) {
        let outs: Vec<String> = r.outs.iter().filter(|o| script(o) == "tamil").take(1 + VARIANTS).cloned().collect();
        let targets = db.query(
            "SELECT DISTINCT target FROM smr_alias WHERE subject = ? AND text = ? AND script = 'latin' AND source != 'translit' AND status != 'rejected'",
            &[subject.into(), r.text.as_str().into()],
        )?;
        let table_row = x.phrase(&r.text);
        for t in targets.iter().filter_map(|t| t.first().and_then(Sql::text)) {
            for o in &outs {
                if alias::add(db, &New { subject, text: o, target: t, source: alias::FROM_TRANSLIT, status: "proposed", now_ms })? {
                    written += 1;
                }
            }
            // The table's row goes when the model read it differently and nobody has judged it (still proposed).
            if let (Some(old), false) = (&table_row, outs.is_empty())
                && !outs.contains(old)
            {
                db.exec(
                    "DELETE FROM smr_alias WHERE subject = ? AND norm = ? AND target = ? AND text = ? AND source = 'translit' AND status = 'proposed'",
                    &[subject.into(), alias::norm(old).as_str().into(), t.into(), old.as_str().into()],
                )?;
            }
        }
        db.exec(
            "INSERT OR REPLACE INTO smr_xlit(subject, text, model, outs, recorded_ms) VALUES(?, ?, ?, ?, ?)",
            &[subject.into(), r.text.as_str().into(), model.into(), join(&outs).as_str().into(), now_ms.into()],
        )?;
    }
    Ok(written)
}

/// The markers recorded after `since_ms` (oldest first, at most `limit`) as readings with the model that made them: what
/// the home hub sends so another store gets the same rows ([`apply`]). Names only; the readings are Tamil script.
pub fn export(db: &mut dyn Db, subject: &str, since_ms: i64, limit: i64) -> Result<Vec<(String, Reading)>> {
    let rows = match db.query(
        "SELECT model, text, outs FROM smr_xlit WHERE subject = ? AND recorded_ms > ? ORDER BY recorded_ms, text LIMIT ?",
        &[subject.into(), since_ms.into(), limit.into()],
    ) {
        Ok(r) => r,
        Err(e) if no_table(&e) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(rows
        .iter()
        .filter_map(|r| {
            let (m, t, o) = (r.first()?.text()?, r.get(1)?.text()?, r.get(2)?.text()?);
            Some((m.to_string(), Reading { text: t.to_string(), outs: o.split('\n').filter(|s| !s.is_empty()).map(str::to_string).collect() }))
        })
        .collect())
}

/// Removes markers whose alias text no longer exists in the store (a person erased from the household). Bounded by the
/// marker table, which is bounded by the aliases.
pub fn prune(db: &mut dyn Db) -> Result<u64> {
    match db.exec(
        "DELETE FROM smr_xlit WHERE NOT EXISTS (SELECT 1 FROM smr_alias a WHERE a.subject = smr_xlit.subject AND a.text = smr_xlit.text AND a.source != 'translit')",
        &[],
    ) {
        Ok(n) => Ok(n),
        Err(e) if no_table(&e) => Ok(0),
        Err(e) => Err(e),
    }
}

// ---- the sync payload over the hub-object channel (B6.4) -----------------------------------------------------------------

/// Readings one sync payload carries at most (a frame is far under the channel's bound at this size).
pub const SYNC_MAX: usize = 200;
/// Longest model id and longest reading (a Tamil-script name) a payload may hold.
const MAX_MODEL: usize = 80;
const MAX_OUT: usize = 120;

/// [`export`] with a cursor that cannot skip: the markers after `(since_ms, since_text)` in the order `(recorded_ms, text)`, each with
/// the time it was recorded. Two markers written in the same millisecond are never split across pages.
pub fn export_from(db: &mut dyn Db, subject: &str, since_ms: i64, since_text: &str, limit: i64) -> Result<Vec<(String, Reading, i64)>> {
    let rows = match db.query(
        "SELECT model, text, outs, recorded_ms FROM smr_xlit WHERE subject = ?1 AND (recorded_ms > ?2 OR (recorded_ms = ?2 AND text > ?3)) ORDER BY recorded_ms, text LIMIT ?4",
        &[subject.into(), since_ms.into(), since_text.into(), limit.into()],
    ) {
        Ok(r) => r,
        Err(e) if no_table(&e) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(rows
        .iter()
        .filter_map(|r| {
            let (m, t, o, at) = (r.first()?.text()?, r.get(1)?.text()?, r.get(2)?.text()?, r.get(3)?.int()?);
            Some((m.to_string(), Reading { text: t.to_string(), outs: o.split('\n').filter(|s| !s.is_empty()).map(str::to_string).collect() }, at))
        })
        .collect())
}

/// The payload the home hub sends: `{model, readings: [{text, outs}]}` for the model of the first marker and every following one
/// of the same model (at most [`SYNC_MAX`]); `None` when there is nothing. The rest wait for the next page.
pub fn to_json(items: &[(String, Reading)]) -> Option<Value> {
    let model = &items.first()?.0;
    let readings: Vec<Value> = items
        .iter()
        .take_while(|(m, _)| m == model)
        .take(SYNC_MAX)
        .map(|(_, r)| {
            let mut one = Value::obj();
            one.set("text", Value::s(&r.text));
            one.set("outs", Value::Arr(r.outs.iter().map(|o| Value::s(o)).collect()));
            one
        })
        .collect();
    let mut out = Value::obj();
    out.set("model", Value::s(model));
    out.set("readings", Value::Arr(readings));
    Some(out)
}

/// How many readings of a payload [`to_json`] carried (so the sender's cursor moves past exactly those).
pub fn sent_count(items: &[(String, Reading)]) -> usize {
    items.first().map_or(0, |f| items.iter().take_while(|(m, _)| *m == f.0).take(SYNC_MAX).count())
}

/// Reads a payload, checking every bound: a model id, at most [`SYNC_MAX`] readings, each text a name of at most [`MAX_TEXT`]
/// characters, each reading in Tamil script of at most [`MAX_OUT`] characters, at most `1 + VARIANTS` of them. Anything else
/// is refused whole, so a bad frame writes nothing.
pub fn from_json(v: &Value) -> core::result::Result<(String, Vec<Reading>), String> {
    let model = v.text("model");
    if model.is_empty() || model.chars().count() > MAX_MODEL {
        return Err("The transliteration payload names no model".to_string());
    }
    let list = v.get("readings").map(Value::arr).unwrap_or_default();
    if list.is_empty() || list.len() > SYNC_MAX {
        return Err(format!("A transliteration payload carries 1 to {SYNC_MAX} readings"));
    }
    let mut out = Vec::new();
    for r in list {
        let text = r.text("text");
        let outs: Vec<String> = r.get("outs").map(Value::arr).unwrap_or_default().iter().filter_map(|o| o.str().map(str::to_string)).collect();
        if text.is_empty() || text.chars().count() > MAX_TEXT || outs.len() > 1 + VARIANTS || outs.iter().any(|o| o.chars().count() > MAX_OUT || script(o) != "tamil") {
            return Err("A transliteration reading is out of bounds".to_string());
        }
        out.push(Reading { text: text.to_string(), outs });
    }
    Ok((model.to_string(), out))
}

/// What [`sync`] did: rows written, readings applied, readings left out because this store has no such name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Synced {
    pub written: u32,
    pub applied: usize,
    pub skipped: usize,
}

/// Applies a hub's payload to this store ([`apply`]), for the names this store has (an alias text of the subject, not a
/// transliteration): a name it does not have gets no marker, so the container route or a later page can still read it when it
/// arrives. Idempotent: the same payload again writes nothing.
pub fn sync(db: &mut dyn Db, subject: &str, model: &str, readings: &[Reading], now_ms: i64) -> Result<Synced> {
    let mut known: Vec<Reading> = Vec::new();
    for r in readings {
        let has = db
            .query("SELECT 1 FROM smr_alias WHERE subject = ? AND text = ? AND script = 'latin' AND source != 'translit' AND status != 'rejected' LIMIT 1", &[subject.into(), r.text.as_str().into()])?;
        if !has.is_empty() {
            known.push(r.clone());
        }
    }
    // The same page again is the same rows: a name whose marker already holds this model's readings is not written twice.
    let mut fresh: Vec<Reading> = Vec::new();
    for r in &known {
        let outs: Vec<String> = r.outs.iter().filter(|o| script(o) == "tamil").take(1 + VARIANTS).cloned().collect();
        let same = db
            .query("SELECT 1 FROM smr_xlit WHERE subject = ? AND text = ? AND model = ? AND outs = ?", &[subject.into(), r.text.as_str().into(), model.into(), join(&outs).as_str().into()])?;
        if same.is_empty() {
            fresh.push(r.clone());
        }
    }
    let written = apply(db, subject, model, &fresh, now_ms)?;
    Ok(Synced { written, applied: known.len(), skipped: readings.len() - known.len() })
}
