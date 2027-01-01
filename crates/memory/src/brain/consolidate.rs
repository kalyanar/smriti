//! The `consolidate` phase, rules first (the brain notes 7.2, 8, 9): two facts or two takes that say the same thing, in the same
//! words after folding, by the same person, about the same thing, in the same section, become one row, and **no cite is lost**.
//!
//! - The keeper is the row the owner confirmed, else the oldest. The others get status `merged` (so every reader that asks for
//!   `proposed` or `confirmed` stops showing them, and a page claim that cites one still finds it: `status != 'rejected'`), and one
//!   `smr_merge` row each keeps the dropped row's source cite and quote against the keeper. The facts and takes tools list those
//!   cites beside the keeper's own. A row that was merged into another and then loses the keeper's place (a later confirmed copy)
//!   passes its merged rows on.
//! - It never merges across a section (a private fact stays out of the shared one), across a person (who said it, who holds it), or
//!   across a rejected row. A dated fact (an event, a commitment) merges only with one of the same day; a preference, a fact or an
//!   idea merges whenever the words match, and keeps the earliest date.
//! - **No model is called.** The the brain notes 7.2 row lists a small model for the fact-to-claim bridge and for paraphrases; the
//!   merge of identical statements needs none, so a hosted per-person object (model phases off) runs this phase fully and makes
//!   0 calls. A judged near-duplicate would be a unit of [`super::ask`], never built here.
//! - **Bounded and incremental.** A step reads at most [`PER_STEP`] rows past a cursor (one ledger row per table) and, for each, the
//!   rows with the same key (`smr_fact_entity`'s prefix). A store with no new fact or take reads two primary-key probes and writes
//!   nothing; nothing here wakes a household.
//!
//! Design: dedupe with attribution kept, in its rules half.
use super::enrich::Names;
use super::phases::{mark_of, set_mark};
use crate::time::DAY_MS;
use crate::{Db, Result, Sql};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Rows of each table one step reads past its cursor.
pub const PER_STEP: i64 = 100;
const FACTS_AT: &str = "consolidate:facts";
const TAKES_AT: &str = "consolidate:takes";

fn rows(db: &mut dyn Db, sql: &str, p: &[Sql]) -> Result<Vec<Vec<Sql>>> {
    match db.query(sql, p) {
        Ok(r) => Ok(r),
        Err(e) if e.0.contains("no such table") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}
fn n(r: &[Sql], i: usize) -> i64 {
    r.get(i).and_then(Sql::int).unwrap_or(0)
}
fn t(r: &[Sql], i: usize) -> String {
    r.get(i).and_then(Sql::text).unwrap_or("").to_string()
}

/// Whether a fact or take past a cursor waits: two primary-key probes.
pub fn due(db: &mut dyn Db, subject: &str) -> Result<bool> {
    for (table, unit) in [("smr_fact", FACTS_AT), ("smr_take", TAKES_AT)] {
        let at = mark_of(db, unit)?.unwrap_or(0);
        if !rows(db, &alloc::format!("SELECT 1 FROM {table} WHERE id > ? AND subject = ? LIMIT 1"), &[at.into(), subject.into()])?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One step: the next rows of each table, each merged into the earlier copies of itself. Returns `(facts merged, takes merged)`.
pub fn step(db: &mut dyn Db, names: &Names, now_ms: i64) -> Result<(i64, i64)> {
    let s = names.subject;
    let mut out = (0, 0);
    let at = mark_of(db, FACTS_AT)?.unwrap_or(0);
    let next = rows(db, "SELECT id, entity, attributed_to, section, value_hash, kind, valid_from_ms, status FROM smr_fact WHERE subject = ? AND id > ? ORDER BY id LIMIT ?", &[s.into(), at.into(), PER_STEP.into()])?;
    for r in &next {
        if !matches!(t(r, 7).as_str(), "proposed" | "confirmed") {
            continue;
        }
        // A dated kind merges within its day only; the others whenever the words match.
        let dated = i64::from(matches!(t(r, 5).as_str(), "event" | "commitment"));
        let group = rows(
            db,
            &alloc::format!("SELECT id, status, valid_from_ms, source, span, confidence FROM smr_fact WHERE subject = ?1 AND entity = ?2 AND attributed_to = ?3 AND section = ?4 AND value_hash = ?5 \
             AND status IN ('proposed', 'confirmed') AND id <= ?6 AND (?7 = 0 OR valid_from_ms / ?9 = ?8 / ?9) AND {} = {} ORDER BY id", crate::store::group_sql("smr_fact.source"), crate::store::group_sql("(SELECT k.source FROM smr_fact k WHERE k.id = ?6)")),
            &[s.into(), t(r, 1).as_str().into(), t(r, 2).as_str().into(), t(r, 3).as_str().into(), t(r, 4).as_str().into(), n(r, 0).into(), dated.into(), n(r, 6).into(), DAY_MS.into()],
        )?;
        out.0 += merge_group(db, s, "fact", "attributed_to", &group, now_ms)?;
    }
    if let Some(last) = next.last() {
        set_mark(db, s, FACTS_AT, n(last, 0), "consolidate", now_ms)?;
    }
    let at = mark_of(db, TAKES_AT)?.unwrap_or(0);
    let next = rows(db, "SELECT id, holder, entity, section, value_hash, reported_by, status FROM smr_take WHERE subject = ? AND id > ? ORDER BY id LIMIT ?", &[s.into(), at.into(), PER_STEP.into()])?;
    for r in &next {
        if !matches!(t(r, 6).as_str(), "proposed" | "confirmed") {
            continue;
        }
        let group = rows(
            db,
            &alloc::format!("SELECT id, status, since_ms, source, span, weight FROM smr_take WHERE subject = ?1 AND holder = ?2 AND entity = ?3 AND section = ?4 AND value_hash = ?5 AND reported_by = ?6 \
             AND status IN ('proposed', 'confirmed') AND active = 1 AND id <= ?7 AND {} = {} ORDER BY id", crate::store::group_sql("smr_take.source"), crate::store::group_sql("(SELECT k.source FROM smr_take k WHERE k.id = ?7)")),
            &[s.into(), t(r, 1).as_str().into(), t(r, 2).as_str().into(), t(r, 3).as_str().into(), t(r, 4).as_str().into(), t(r, 5).as_str().into(), n(r, 0).into()],
        )?;
        out.1 += merge_group(db, s, "take", "holder", &group, now_ms)?;
    }
    if let Some(last) = next.last() {
        set_mark(db, s, TAKES_AT, n(last, 0), "consolidate", now_ms)?;
    }
    Ok(out)
}

/// Merges one group of equal rows `(id, status, when, source, span, strength)`, oldest first, into its keeper. Returns the rows merged.
fn merge_group(db: &mut dyn Db, s: &str, kind: &str, who_col: &str, group: &[Vec<Sql>], now_ms: i64) -> Result<i64> {
    if group.len() < 2 {
        return Ok(0);
    }
    let table = if kind == "fact" { "smr_fact" } else { "smr_take" };
    // The owner's decision stays on the row that carries it: the oldest confirmed one keeps, else the oldest.
    let keeper = group.iter().find(|g| t(g, 1) == "confirmed").unwrap_or(&group[0]);
    let kid = n(keeper, 0);
    let (mut earliest, mut strongest) = (n(keeper, 2), n(keeper, 5));
    let mut merged = 0;
    for g in group.iter().filter(|g| n(g, 0) != kid) {
        let dup = n(g, 0);
        // What the dropped row stood for passes to the keeper: the rows already merged into it, and its own source and quote.
        db.exec("UPDATE smr_merge SET keeper = ? WHERE subject = ? AND kind = ? AND keeper = ?", &[kid.into(), s.into(), kind.into(), dup.into()])?;
        db.exec(
            &alloc::format!(
                "INSERT OR IGNORE INTO smr_merge(subject, kind, dup, keeper, who, entity, source, span, recorded_ms) \
                 SELECT subject, ?2, id, ?3, {who_col}, entity, source, span, ?4 FROM {table} WHERE id = ?1"
            ),
            &[dup.into(), kind.into(), kid.into(), now_ms.into()],
        )?;
        if kind == "take" {
            db.exec("UPDATE smr_take SET status = 'merged', active = 0 WHERE id = ?", &[dup.into()])?;
        } else {
            db.exec("UPDATE smr_fact SET status = 'merged' WHERE id = ?", &[dup.into()])?;
        }
        earliest = earliest.min(n(g, 2));
        strongest = strongest.max(n(g, 5));
        merged += 1;
    }
    // The keeper says the earliest it was said (a dated fact merged only within its day, so its day does not move) and as firmly
    // as the firmest copy (a take reported by another stays capped: its copies all carry the same cap).
    if kind == "fact" {
        db.exec("UPDATE smr_fact SET valid_from_ms = ?, confidence = ? WHERE id = ?", &[earliest.into(), strongest.into(), kid.into()])?;
    } else {
        db.exec("UPDATE smr_take SET since_ms = ?, weight = ? WHERE id = ?", &[earliest.into(), strongest.into(), kid.into()])?;
    }
    Ok(merged)
}

/// The cites merged into one keeper: `(source, span)` of every row that was folded into it, oldest first. At most `limit`.
pub fn cites_of(db: &mut dyn Db, subject: &str, kind: &str, keeper: i64, limit: i64) -> Result<Vec<(String, String)>> {
    Ok(rows(db, "SELECT source, span FROM smr_merge WHERE subject = ? AND kind = ? AND keeper = ? ORDER BY dup LIMIT ?", &[subject.into(), kind.into(), keeper.into(), limit.into()])?
        .iter()
        .map(|r| (t(r, 0), t(r, 1)))
        .collect())
}
