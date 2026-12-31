//! The people, places and titles each fact's claim names, as the extraction call gave them: one row per fact and folded
//! name, so a question that names one of them can raise every fact linked to it. A name is kept only when the claim writes
//! it, so these rows hold no word a fact does not; they go when their fact goes. People are joined at read through the
//! alias book, so a merge or a new spelling needs no rewrite here.
use crate::{Db, Result, Sql};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::alias;

/// Names one claim may link.
pub const PER_FACT: usize = 8;

/// Links `names` to fact `id`, those the claim itself writes. Returns how many were linked.
pub fn link<'a>(db: &mut dyn Db, subject: &str, id: i64, claim: &str, names: impl Iterator<Item = &'a str>) -> Result<usize> {
    let said = alloc::format!(" {} ", alias::tokens(claim).join(" "));
    let mut done = 0;
    for name in names {
        if done >= PER_FACT {
            break;
        }
        let words = alias::tokens(name);
        let folded = words.join(" ");
        // A possessive in the claim ("Maya's") still names Maya.
        let written = said.contains(&alloc::format!(" {folded} ")) || said.contains(&alloc::format!(" {folded}s "));
        if folded.chars().count() < 2 || folded.chars().count() > 60 || words.len() > 8 || !written {
            continue;
        }
        done += db.exec("INSERT OR IGNORE INTO smr_fact_name(subject, norm, fact) VALUES(?, ?, ?)", &[subject.into(), folded.as_str().into(), id.into()])? as usize;
    }
    Ok(done)
}

/// Removes the links of a fact that is being deleted.
pub fn unlink(db: &mut dyn Db, subject: &str, id: i64) -> Result<()> {
    match db.exec("DELETE FROM smr_fact_name WHERE subject = ? AND fact = ?", &[subject.into(), id.into()]) {
        Ok(_) => Ok(()),
        Err(e) if e.0.contains("no such table") => Ok(()),
        Err(e) => Err(e),
    }
}

/// The facts linked to a folded name, newest first, at most `limit`.
pub fn linked(db: &mut dyn Db, subject: &str, norm: &str, limit: i64) -> Result<Vec<i64>> {
    match db.query("SELECT fact FROM smr_fact_name WHERE subject = ? AND norm = ? ORDER BY fact DESC LIMIT ?", &[subject.into(), norm.into(), limit.into()]) {
        Ok(r) => Ok(r.iter().filter_map(|r| r.first().and_then(Sql::int)).collect()),
        Err(e) if e.0.contains("no such table") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The names linked to fact `id`, folded.
pub fn of(db: &mut dyn Db, subject: &str, id: i64) -> Result<Vec<String>> {
    match db.query("SELECT norm FROM smr_fact_name WHERE subject = ? AND fact = ? ORDER BY norm", &[subject.into(), id.into()]) {
        Ok(r) => Ok(r.iter().filter_map(|r| r.first().and_then(Sql::text).map(ToString::to_string)).collect()),
        Err(e) if e.0.contains("no such table") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}
