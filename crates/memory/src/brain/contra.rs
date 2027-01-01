//! Contradictions (the brain notes 10.3; slice B5): two passes, and the owner's resolution.
//!
//! 1. **Typed, by code, no model** ([`typed`]): the same entity and attribute with overlapping validity and a different value
//!    (two session days, two class teachers, two strengths of one medicine in the prescriptions). Cheap and exact; the only pass a
//!    hosted per-person object runs (model phases stay off there).
//! 2. **Judged pairs** ([`judged`], fed by [`super::ask`]): pairs of facts of one entity within 30 days that code cannot decide, judged
//!    by the hub's local model; a verdict below 0.7 is dropped; the cache key is `(hash_a, hash_b, model, prompt_version,
//!    truncation)` , so an unchanged pair is never judged twice.
//!
//! Effects (10.3): an open contradiction is listed under "Needs your confirmation" and in the tool's answer ("two notes
//! disagree"; never which is right); a medicine contradiction is never
//! resolved by a model and never turned into advice. **Resolution is a person's act** ([`resolve`]): pick a side (the other
//! one's validity ends where the right one began, history kept) or dismiss.
//!
//! Design: the run, the judge cache and severity classes.
use super::ask::Pair;
use super::page;
use crate::{Db, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Pairs one typed pass writes at most.
pub const PER_PASS: i64 = 50;

fn rows(db: &mut dyn Db, sql: &str, p: &[Sql]) -> Result<Vec<Vec<Sql>>> {
    match db.query(sql, p) {
        Ok(r) => Ok(r),
        Err(e) if e.0.contains("no such table") || e.0.contains("no such column") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}
fn n(r: &[Sql], i: usize) -> i64 {
    r.get(i).and_then(Sql::int).unwrap_or(0)
}
fn t(r: &[Sql], i: usize) -> String {
    r.get(i).and_then(Sql::text).unwrap_or("").to_string()
}

/// The severity of a typed attribute: identity and structure and medicines are high, a value that may be stale medium.
pub fn severity_of(attribute: &str) -> &'static str {
    match attribute {
        "class_teacher" | "school" | "medicine_strength" => "high",
        _ => "medium",
    }
}

#[allow(clippy::too_many_arguments)]
pub fn insert(db: &mut dyn Db, subject: &str, section: &str, a: &str, b: &str, entity: &str, attribute: &str, severity: &str, kind: &str, confidence: i64, pair: &str, now_ms: i64) -> Result<bool> {
    Ok(db.exec(
        "INSERT OR IGNORE INTO smr_contradiction(subject, section, a, b, entity, attribute, severity, kind, confidence, pair_hash, status, recorded_ms) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'open', ?)",
        &[subject.into(), section.into(), a.into(), b.into(), entity.into(), attribute.into(), severity.into(), kind.into(), confidence.into(), pair.into(), now_ms.into()],
    )? > 0)
}

/// A judged pair the model said contradicts, at or over the floor (the caller checked): written `open`. `true` when new.
pub fn judged(db: &mut dyn Db, subject: &str, p: &Pair, severity: &str, confidence: i64, now_ms: i64) -> Result<bool> {
    let (lo, hi) = if p.hash_a <= p.hash_b { (&p.hash_a, &p.hash_b) } else { (&p.hash_b, &p.hash_a) };
    let pair = page::digest(&[lo, hi]);
    insert(db, subject, &p.section, &format!("fact:{}", p.a), &format!("fact:{}", p.b), &p.entity, "", severity, "judged", confidence, &pair, now_ms)
}

/// The typed pass over facts (at most [`PER_PASS`] new rows). Returns the contradictions found now.
pub fn typed(db: &mut dyn Db, subject: &str, now_ms: i64) -> Result<i64> {
    let mut made = 0;
    // A dated change ends the validity of an earlier value of the same thing (a new amount "from 4 August" is not a clash with the
    // amount before it). Two statements of different values with no dated change between them still overlap, and clash.
    let ended = "(SELECT MIN(c.valid_from_ms) FROM smr_fact c WHERE c.subject = smr_fact.subject \
         AND c.attribute = smr_fact.attribute AND lower(c.claim_unit) = lower(smr_fact.claim_unit) AND c.kind = 'change' \
         AND c.status NOT IN ('rejected', 'merged') AND lower(c.claim_value) != lower(smr_fact.claim_value) AND c.valid_from_ms > smr_fact.valid_from_ms AND {same})";
    let ended = ended.replace("{same}", &format!("{} = {}", crate::store::group_sql("c.source"), crate::store::group_sql("smr_fact.source")));
    db.exec(
        &format!("UPDATE smr_fact SET valid_until_ms = {ended} WHERE subject = ?1 AND attribute != '' AND claim_value != '' AND valid_until_ms IS NULL AND {ended} IS NOT NULL"),
        &[subject.into()],
    )?;
    // Facts of one attribute and thing (the medicine, the kind of session; the model's `about` varies, so the entity is not compared) with overlapping validity and a different value.
    // `a` is the earlier statement. Of several statements of one value, the pair is the latest before `b` and the earliest after `a`:
    // a value said three times clashes once with a different one, not three times.
    let found = rows(
        db,
        &"SELECT a.id, b.id, a.entity, a.attribute, a.section, b.section, a.value_hash, b.value_hash FROM smr_fact a JOIN smr_fact b \
         ON b.subject = a.subject AND b.attribute = a.attribute AND lower(b.claim_unit) = lower(a.claim_unit) AND b.id != a.id \
         WHERE a.subject = ?1 AND a.attribute NOT IN ('', 'result') AND a.status NOT IN ('rejected', 'merged') AND b.status NOT IN ('rejected', 'merged') \
           AND a.claim_value != '' AND b.claim_value != '' AND lower(a.claim_value) != lower(b.claim_value) AND {same} \
           AND (a.valid_from_ms < b.valid_from_ms OR (a.valid_from_ms = b.valid_from_ms AND a.id < b.id)) \
           AND a.valid_from_ms < COALESCE(b.valid_until_ms, 9223372036854775807) AND b.valid_from_ms < COALESCE(a.valid_until_ms, 9223372036854775807) \
           AND NOT EXISTS (SELECT 1 FROM smr_fact a2 WHERE a2.subject = a.subject AND a2.attribute = a.attribute \
                AND lower(a2.claim_unit) = lower(a.claim_unit) AND lower(a2.claim_value) = lower(a.claim_value) AND a2.status NOT IN ('rejected', 'merged') AND a2.id != a.id \
                AND (a2.valid_from_ms > a.valid_from_ms OR (a2.valid_from_ms = a.valid_from_ms AND a2.id > a.id)) AND a2.valid_from_ms <= b.valid_from_ms) \
           AND NOT EXISTS (SELECT 1 FROM smr_fact b2 WHERE b2.subject = b.subject AND b2.attribute = b.attribute \
                AND lower(b2.claim_unit) = lower(b.claim_unit) AND lower(b2.claim_value) = lower(b.claim_value) AND b2.status NOT IN ('rejected', 'merged') AND b2.id != b.id \
                AND b2.valid_from_ms >= a.valid_from_ms AND (b2.valid_from_ms < b.valid_from_ms OR (b2.valid_from_ms = b.valid_from_ms AND b2.id < b.id))) \
           AND NOT EXISTS (SELECT 1 FROM smr_contradiction x WHERE x.subject = a.subject AND ((x.a = 'fact:' || a.id AND x.b = 'fact:' || b.id) OR (x.a = 'fact:' || b.id AND x.b = 'fact:' || a.id))) \
         ORDER BY b.id, a.id LIMIT ?2"
            .replace("{same}", &format!("{} = {}", crate::store::group_sql("a.source"), crate::store::group_sql("b.source"))),
        &[subject.into(), PER_PASS.into()],
    )?;
    for r in &found {
        let (lo, hi) = if t(r, 6) <= t(r, 7) { (t(r, 6), t(r, 7)) } else { (t(r, 7), t(r, 6)) };
        let pair = page::digest(&[&lo, &hi]);
        let section = super::enrich::section_union(&t(r, 4), &t(r, 5));
        made += i64::from(insert(db, subject, &section, &format!("fact:{}", n(r, 0)), &format!("fact:{}", n(r, 1)), &t(r, 2), &t(r, 3), severity_of(&t(r, 3)), "typed", 100, &pair, now_ms)?);
    }
    Ok(made)
}

/// One contradiction as the queue and the tools read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clash {
    pub id: i64,
    pub section: String,
    pub a: String,
    pub b: String,
    pub entity: String,
    pub attribute: String,
    pub severity: String,
    pub kind: String,
    pub status: String,
    pub at_ms: i64,
}
const COLUMNS: &str = "id, section, a, b, entity, attribute, severity, kind, status, recorded_ms";
fn clash_of(r: &[Sql]) -> Clash {
    Clash { id: n(r, 0), section: t(r, 1), a: t(r, 2), b: t(r, 3), entity: t(r, 4), attribute: t(r, 5), severity: t(r, 6), kind: t(r, 7), status: t(r, 8), at_ms: n(r, 9) }
}
/// The open contradictions, highest severity first (at most `limit`).
pub fn open(db: &mut dyn Db, subject: &str, limit: i64) -> Result<Vec<Clash>> {
    Ok(rows(
        db,
        &format!("SELECT {COLUMNS} FROM smr_contradiction WHERE subject = ? AND status = 'open' ORDER BY CASE severity WHEN 'high' THEN 0 WHEN 'medium' THEN 1 ELSE 2 END, id LIMIT ?"),
        &[subject.into(), limit.into()],
    )?
    .iter()
    .map(|r| clash_of(r))
    .collect())
}
pub fn get(db: &mut dyn Db, subject: &str, id: i64) -> Result<Option<Clash>> {
    Ok(rows(db, &format!("SELECT {COLUMNS} FROM smr_contradiction WHERE subject = ? AND id = ?"), &[subject.into(), id.into()])?.first().map(|r| clash_of(r)))
}

/// The owner's resolution. `side` `a` or `b` picks the right fact (it becomes `confirmed`; the other's validity ends where the
/// right one began, history kept); `None` dismisses the pair. Only a pair of facts has a side to pick: a prescription clash is
/// the clinician's, so it can only be dismissed. `true` when the pair was open.
pub fn resolve(db: &mut dyn Db, subject: &str, id: i64, side: Option<&str>, by: &str, now_ms: i64) -> Result<bool> {
    let Some(c) = get(db, subject, id)? else { return Ok(false) };
    if c.status != "open" {
        return Ok(false);
    }
    match side {
        Some(s @ ("a" | "b")) => {
            let (win, lose) = if s == "a" { (&c.a, &c.b) } else { (&c.b, &c.a) };
            let (Some(w), Some(l)) = (win.strip_prefix("fact:").and_then(|x| x.parse::<i64>().ok()), lose.strip_prefix("fact:").and_then(|x| x.parse::<i64>().ok())) else {
                return Err(crate::MemoryError("Only two facts have a side to pick; a prescription clash is for the clinician to settle: dismiss it once it is".into()));
            };
            db.exec("UPDATE smr_fact SET status = 'confirmed', decided_by = ? WHERE id = ?", &[by.into(), w.into()])?;
            // The other ends where the right one began (never before it began).
            db.exec(
                "UPDATE smr_fact SET valid_until_ms = MAX(valid_from_ms + 1, (SELECT valid_from_ms FROM smr_fact WHERE id = ?1)) WHERE id = ?2 AND (valid_until_ms IS NULL OR valid_until_ms > (SELECT valid_from_ms FROM smr_fact WHERE id = ?1))",
                &[w.into(), l.into()],
            )?;
            db.exec("UPDATE smr_contradiction SET status = 'resolved', resolved_by = ?, resolution = ? WHERE id = ?", &[by.into(), s.into(), id.into()])?;
        }
        _ => {
            db.exec("UPDATE smr_contradiction SET status = 'dismissed', resolved_by = ?, resolution = 'dismissed' WHERE id = ?", &[by.into(), id.into()])?;
        }
    }
    let _ = now_ms;
    Ok(true)
}
