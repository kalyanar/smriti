//! What a caller asks the brain to look for: take lenses (categories of opinion or judgement) and a short instruction, set for
//! one note or for a kind of note. Lenses add to the general takes; they replace them only where the store says `only`.
use crate::{Db, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const MAX_LENSES: usize = 6;
pub const MAX_LENS: usize = 40;
pub const MAX_INSTRUCTION: usize = 400;

/// The hint that applies to a note: its own and its kind's together.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hint {
    pub lenses: Vec<String>,
    pub instruction: String,
    pub only: bool,
}

/// The lenses of a list, trimmed, on one line each, no two the same.
pub fn clean(lenses: &[&str]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for l in lenses {
        let l = l.split_whitespace().collect::<Vec<_>>().join(" ");
        if l.is_empty() || l.chars().count() > MAX_LENS {
            return Err(crate::MemoryError(format!("A take lens is 1 to {MAX_LENS} characters")));
        }
        if !out.contains(&l) {
            out.push(l);
        }
    }
    if out.len() > MAX_LENSES {
        return Err(crate::MemoryError(format!("At most {MAX_LENSES} take lenses")));
    }
    Ok(out)
}

/// Sets the hint of `scope` (`note:<key>` or `kind:<kind>`) in `subject`'s store; with nothing to look for it is removed.
pub fn set(db: &mut dyn Db, subject: &str, scope: &str, lenses: &[String], instruction: &str, only: bool) -> Result<()> {
    let instruction = instruction.split_whitespace().collect::<Vec<_>>().join(" ");
    if instruction.chars().count() > MAX_INSTRUCTION {
        return Err(crate::MemoryError(format!("An instruction is at most {MAX_INSTRUCTION} characters")));
    }
    if lenses.is_empty() && instruction.is_empty() {
        db.exec("DELETE FROM smr_lens WHERE subject = ? AND scope = ?", &[subject.into(), scope.into()])?;
        return Ok(());
    }
    db.exec(
        "INSERT OR REPLACE INTO smr_lens(subject, scope, lenses, instruction, only_these) VALUES(?, ?, ?, ?, ?)",
        &[subject.into(), scope.into(), lenses.join("\n").as_str().into(), instruction.as_str().into(), i64::from(only && !lenses.is_empty()).into()],
    )?;
    Ok(())
}

/// The hint for the note `key`: its own and its kind's lenses together, its kind's instruction.
pub fn of(db: &mut dyn Db, subject: &str, key: &str) -> Result<Hint> {
    let found = db.query(
        "SELECT lenses, instruction, only_these FROM smr_lens WHERE subject = ?1 AND scope IN (?2, 'kind:' || COALESCE((SELECT kind FROM smriti_mem_item WHERE key = ?3), '')) ORDER BY scope",
        &[subject.into(), format!("note:{key}").as_str().into(), key.into()],
    )?;
    let mut out = Hint::default();
    for r in &found {
        for l in r.first().and_then(Sql::text).unwrap_or("").lines() {
            if !out.lenses.iter().any(|x| x == l) {
                out.lenses.push(l.to_string());
            }
        }
        if let Some(i) = r.get(1).and_then(Sql::text).filter(|i| !i.is_empty()) {
            out.instruction = i.to_string();
        }
        out.only |= r.get(2).and_then(Sql::int) == Some(1);
    }
    Ok(out)
}
