//! Withdrawal of a claim : the owner takes back
//! one claim of a page. The claim is marked `withdrawn` and leaves the page's text at once, and `smr_withdrawn` keeps the
//! SHA-256 of its normalised words (**never the text**), so no later compile, import or extraction run can bring the same
//! claim back. A changed wording is a new claim and goes through review again. [`super::page::put`] and the model phases'
//! writers ask [`hashes`] before they write; the verify phase and the erase census see the table like any other.
//!
//! Rules only, no model, one indexed read of a household's own withdrawals (a handful of rows the owner made by hand).
use super::page;
use crate::{Db, Result, Sql};
use alloc::string::String;
use alloc::vec::Vec;

/// The words of a text, lower case, alphanumeric runs joined by one space: two spellings of the same sentence share it.
pub fn squash(s: &str) -> String {
    let mut out = String::new();
    for w in s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(w.chars().flat_map(char::to_lowercase));
    }
    out
}

/// The hash a withdrawn claim is kept under.
pub fn hash(text: &str) -> String {
    page::digest(&[&squash(text)])
}

/// The hashes of everything this subject has withdrawn. A store that never made the table has none.
pub fn hashes(db: &mut dyn Db, subject: &str) -> Result<Vec<String>> {
    match db.query("SELECT hash FROM smr_withdrawn WHERE subject = ?", &[subject.into()]) {
        Ok(rows) => Ok(rows.iter().filter_map(|r| r.first().and_then(Sql::text).map(String::from)).collect()),
        Err(e) if e.0.contains("no such table") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// How many claims this subject has withdrawn.
pub fn count(db: &mut dyn Db, subject: &str) -> Result<i64> {
    match db.query("SELECT COUNT(*) FROM smr_withdrawn WHERE subject = ?", &[subject.into()]) {
        Ok(rows) => Ok(rows.first().and_then(|r| r.first()).and_then(Sql::int).unwrap_or(0)),
        Err(e) if e.0.contains("no such table") => Ok(0),
        Err(e) => Err(e),
    }
}

/// Whether `text` was withdrawn by this subject's owner.
pub fn is_withdrawn(db: &mut dyn Db, subject: &str, text: &str) -> Result<bool> {
    Ok(hashes(db, subject)?.contains(&hash(text)))
}

/// Withdraws claim `idx` of page `slug` (the page must be this subject's): its hash is kept, the claim leaves the page's text
/// and is marked `withdrawn`. `true` when it was standing; a claim already withdrawn, or none, changes nothing.
pub fn claim(db: &mut dyn Db, subject: &str, slug: &str, idx: i64, by: &str, now_ms: i64) -> Result<bool> {
    let Some(pg) = page::get(db, slug)? else { return Ok(false) };
    if pg.subject != subject {
        return Ok(false);
    }
    let Some(c) = page::claims(db, slug)?.into_iter().find(|c| c.idx == idx) else { return Ok(false) };
    if c.status == page::WITHDRAWN {
        return Ok(false);
    }
    super::create(db)?;
    db.transaction(&mut |db| {
        db.exec(
            "INSERT OR IGNORE INTO smr_withdrawn(subject, hash, kind, by, withdrawn_ms) VALUES(?, ?, 'claim', ?, ?)",
            &[subject.into(), hash(&c.text).as_str().into(), by.into(), now_ms.into()],
        )?;
        db.exec("UPDATE smr_claim SET status = ? WHERE page = ? AND idx = ?", &[page::WITHDRAWN.into(), slug.into(), idx.into()])?;
        page::recompile(db, slug, now_ms)
    })?;
    Ok(true)
}
