//! The cycle's last two phases (the brain notes 7.2): `verify` and `gc`. Rules only; no model is called, so both write
//! ledger rows with `model = none` and cost nothing.
//!
//! **`verify`** checks claims whose sources changed after the page was compiled. A claim is checked when its page is compiled
//! (`page::verify`, as before); what that cannot see is a source note forgotten or superseded *afterwards*. This phase asks
//! the store which notes left their live state since its last pass (`smr_note_gone`: an equality on the state and a range on
//! the time, one seek each, never a scan of the history), finds the pages whose claims cite them and runs the same
//! verifier over those pages only (at most [`PAGES_PER_STEP`] a step, the rest on the next step). A claim that fails becomes
//! `unverified` and leaves the page's text, as in 7.2. The pass's cursor is one ledger row; a cycle over a household where
//! nothing was forgotten reads two index seeks and writes nothing.
//!
//! **`gc`** is bookkeeping, at most once a day: the judge's verdicts older than 30 days (asked again if needed), and the
//! ledger rows the cycle wrote for its own triage and entities steps more than 30 days ago (nothing reads them; they were
//! the record of one batch). One range delete on the ledger's key, one on the cache. A second pass in the same day reads one
//! ledger row and writes nothing.
//!
//! Design: re-check what changed, and trim what nothing reads.
use super::enrich::{MODEL, Names, PROMPT_VERSION};
use super::page;
use crate::time::DAY_MS;
use crate::{Db, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Pages one verify step re-checks.
pub const PAGES_PER_STEP: usize = 8;
/// Changed source notes one verify step reads.
const KEYS_PER_STEP: i64 = 200;
/// A verdict or a ledger row of the cycle's own older than this is trimmed.
pub const KEEP_DAYS: i64 = 30;
const VERIFY_AT: &str = "verify:at";
const GC_DAY: &str = "gc:day";

fn rows(db: &mut dyn Db, sql: &str, p: &[Sql]) -> Result<Vec<Vec<Sql>>> {
    match db.query(sql, p) {
        Ok(r) => Ok(r),
        Err(e) if e.0.contains("no such table") || e.0.contains("no such column") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The ledger row's value (kept in `input_hash`) of a bookkeeping unit.
pub(super) fn mark_of(db: &mut dyn Db, unit: &str) -> Result<Option<i64>> {
    Ok(rows(db, "SELECT input_hash FROM smr_cycle WHERE unit = ? AND prompt_version = ? AND model = ?", &[unit.into(), PROMPT_VERSION.into(), MODEL.into()])?
        .first()
        .and_then(|r| r.first())
        .and_then(Sql::text)
        .and_then(|t| t.parse::<i64>().ok()))
}
pub(super) fn set_mark(db: &mut dyn Db, subject: &str, unit: &str, value: i64, phase: &str, now_ms: i64) -> Result<()> {
    db.exec("DELETE FROM smr_cycle WHERE unit = ?", &[unit.into()])?;
    db.exec(
        "INSERT INTO smr_cycle(unit, input_hash, prompt_version, model, subject, phase, status, recorded_ms) VALUES(?, ?, ?, ?, ?, ?, 'done', ?)",
        &[unit.into(), value.to_string().as_str().into(), PROMPT_VERSION.into(), MODEL.into(), subject.into(), phase.into(), now_ms.into()],
    )?;
    Ok(())
}

// ---- verify -------------------------------------------------------------------------------------------------------

/// Notes (state 1 superseded, 2 forgotten) that left their live state after the last pass, oldest first: `(key, when)`.
fn changed(db: &mut dyn Db, since: i64, limit: i64) -> Result<Vec<(String, i64)>> {
    let mut out: Vec<(String, i64)> = Vec::new();
    for state in [1i64, 2] {
        for r in rows(db, "SELECT key, valid_to_ms FROM smriti_mem_item WHERE state = ? AND valid_to_ms > ? ORDER BY valid_to_ms LIMIT ?", &[state.into(), since.into(), limit.into()])? {
            if let (Some(k), Some(at)) = (r.first().and_then(Sql::text), r.get(1).and_then(Sql::int)) {
                out.push((k.to_string(), at));
            }
        }
    }
    out.sort_by_key(|x| x.1);
    out.truncate(limit as usize);
    Ok(out)
}

/// Whether a source changed since the last verify pass: two index seeks, no write.
pub fn verify_due(db: &mut dyn Db) -> Result<bool> {
    let since = mark_of(db, VERIFY_AT)?.unwrap_or(0);
    Ok(!changed(db, since, 1)?.is_empty())
}

/// One verify step (7.2 `verify`): the pages that cite a note that changed since the last pass are checked again, at most
/// [`PAGES_PER_STEP`]. Returns `(pages checked, claims that failed)`. Moves the pass's cursor past the notes it handled.
pub fn verify_step(db: &mut dyn Db, names: &Names, now_ms: i64) -> Result<(usize, usize)> {
    let since = mark_of(db, VERIFY_AT)?.unwrap_or(0);
    let keys = changed(db, since, KEYS_PER_STEP)?;
    let mut slugs: Vec<String> = Vec::new();
    let mut reached = since;
    let mut full = false;
    'keys: for (key, at) in &keys {
        // The claims table is one household's sentences (a few hundred): an exact match on the cite, quotes and all.
        let needle = format!("\"note:{key}\"");
        for r in rows(db, "SELECT DISTINCT page FROM smr_claim WHERE subject = ? AND instr(cites, ?) > 0", &[names.subject.into(), needle.as_str().into()])? {
            if let Some(p) = r.first().and_then(Sql::text).filter(|p| !slugs.iter().any(|s| s == p)) {
                if slugs.len() >= PAGES_PER_STEP {
                    // This note's pages do not fit: the cursor stops just before it, so the next step reads it again.
                    full = true;
                    reached = (*at - 1).max(reached);
                    break 'keys;
                }
                slugs.push(p.to_string());
            }
        }
        reached = *at;
    }
    let mut failed = 0;
    for slug in &slugs {
        failed += page::verify(db, slug, now_ms)?.1;
    }
    // The cursor moves only past notes whose pages were all taken; a full step stops short and the next one goes on.
    if !full {
        reached = keys.last().map_or(reached, |k| k.1);
    }
    if reached > since {
        set_mark(db, names.subject, VERIFY_AT, reached, "verify", now_ms)?;
    }
    Ok((slugs.len(), failed))
}

// ---- gc -----------------------------------------------------------------------------------------------------------

/// Whether the day's bookkeeping is still to do: one ledger row.
pub fn gc_due(db: &mut dyn Db, now_ms: i64) -> Result<bool> {
    Ok(mark_of(db, GC_DAY)? != Some(now_ms.div_euclid(DAY_MS)))
}

/// One gc step (7.2 `gc`): old judge verdicts and the cycle's own old ledger rows go, then the day is marked. Returns the rows removed.
pub fn gc_step(db: &mut dyn Db, names: &Names, now_ms: i64) -> Result<u64> {
    let cutoff = now_ms - KEEP_DAYS * DAY_MS;
    let mut gone: u64 = 0;
    gone += match db.exec("DELETE FROM smr_judge_cache WHERE subject = ? AND at_ms < ?", &[names.subject.into(), cutoff.into()]) {
        Ok(n) => n,
        Err(e) if e.0.contains("no such table") => 0,
        Err(e) => return Err(e),
    };
    // The triage and entities batches' own rows: keys `events:<id>` and `triage-to:<id>`, a range on the ledger's key.
    for (from, to) in [("events:", "events;"), ("triage-to:", "triage-to;")] {
        gone += db.exec("DELETE FROM smr_cycle WHERE unit >= ? AND unit < ? AND recorded_ms < ?", &[from.into(), to.into(), cutoff.into()])?;
    }
    set_mark(db, names.subject, GC_DAY, now_ms.div_euclid(DAY_MS), "gc", now_ms)?;
    Ok(gone)
}
