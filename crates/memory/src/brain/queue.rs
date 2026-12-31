//! The owner's review queue for the brain's proposals (the brain notes 8, 9.3 "Needs your confirmation", 10, 16 D4; slice B5):
//! facts, takes, edge proposals and contradictions join the alias items B3b put in `imports.review` and are decided by the same
//! `imports.decide`. The UI is the host app's; this is the data and the decision.
//!
//! D4 (open) follows the spec's default (16 D4): **any owner confirms**; the owner sees takes, another person only their own,
//! and nobody is shown a take unprompted in a chat answer ([`take_visible`], used by the `takes` tool and the profile). A take
//! is not confirmable as true: the owner accepts it as **correctly attributed** (the holder is who believes it).
//!
//! Ids: `fact:<n>`, `take:<n>`, `edge:<n>`, `contradiction:<n>`, and B3b's `alias:<norm>|<target>`; and `claim:<slug>|<idx>`, which
//! is never listed but is withdrawn when rejected (11.1).
use super::enrich::Names;
use super::profile::Waiting;
use super::contra;
use crate::{Db, MemoryError, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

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

/// The name a node or entity target goes by here.
pub fn name_of(names: &Names, target: &str) -> String {
    if let Some(node) = target.strip_prefix("person:") {
        if node == names.subject {
            return names.subject_name.to_string();
        }
        return names.contacts.iter().find(|(i, _)| *i == node).map(|(_, nm)| nm.to_string()).unwrap_or_default();
    }
    target.split_once(':').map(|(_, x)| x.replace('_', " ")).unwrap_or_default()
}

/// Whether the asker may be shown a take (D4 default): the owner-level reader (`asker` none) sees every take whose section they
/// may read; a person (`asker` their node) sees only the takes they hold themselves.
pub fn take_visible(asker: Option<&str>, holder: &str) -> bool {
    match asker {
        None => true,
        Some(node) => holder.strip_prefix("person:") == Some(node),
    }
}

/// The proposals of the brain waiting for the owner, in the order of what matters: contradictions, closures, edges, facts,
/// takes (at most `limit` in all). Each is one line the owner can say yes or no to.
pub fn waiting(db: &mut dyn Db, names: &Names, limit: i64) -> Result<Vec<Waiting>> {
    let s = names.subject;
    let mut out: Vec<Waiting> = Vec::new();
    let left = |out: &Vec<Waiting>| limit - out.len() as i64;
    for c in contra::open(db, s, limit)? {
        let what = if c.entity.is_empty() { "the same thing".to_string() } else { name_of(names, &c.entity) };
        out.push(Waiting {
            id: format!("contradiction:{}", c.id),
            kind: "contradiction",
            summary: format!("Two records disagree about {what}{}. Which one is right? Say a or b, or dismiss it.", if c.attribute.is_empty() { String::new() } else { format!(" ({})", c.attribute.replace('_', " ")) }),
            at_ms: c.at_ms,
            model: false,
        });
    }
    if left(&out) > 0 {
        out.extend(crate::domain::get().waiting(db, names, left(&out))?);
    }
    if left(&out) > 0 {
        let r = rows(db, "SELECT id, claim, attributed_to, recorded_ms FROM smr_fact WHERE subject = ? AND status = 'proposed' AND extractor != 'brain-model@1/assistant' ORDER BY id LIMIT ?", &[s.into(), left(&out).into()])?;
        for x in &r {
            let who = name_of(names, &t(x, 2));
            let by = if who.is_empty() { "Someone".to_string() } else { who };
            out.push(Waiting { id: format!("fact:{}", n(x, 0)), kind: "fact", summary: format!("{by} said: {} Is that right?", t(x, 1)), at_ms: n(x, 3), model: false });
        }
    }
    if left(&out) > 0 {
        let r = rows(db, "SELECT id, claim, holder, recorded_ms FROM smr_take WHERE subject = ? AND status = 'proposed' ORDER BY id LIMIT ?", &[s.into(), left(&out).into()])?;
        for x in &r {
            let who = name_of(names, &t(x, 2));
            out.push(Waiting { id: format!("take:{}", n(x, 0)), kind: "take", summary: format!("{} thinks: {} Is that attributed to the right person?", if who.is_empty() { "Someone".to_string() } else { who }, t(x, 1)), at_ms: n(x, 3), model: false });
        }
    }
    Ok(out)
}

/// How many of each kind wait (for the profile's counts): `(contradictions, facts, takes)`.
pub fn counts(db: &mut dyn Db, s: &str) -> Result<(i64, i64, i64)> {
    let one = |db: &mut dyn Db, sql: &str| -> Result<i64> { Ok(rows(db, sql, &[s.into()])?.first().map_or(0, |r| n(r, 0))) };
    Ok((
        one(db, "SELECT COUNT(*) FROM smr_contradiction WHERE subject = ?1 AND status = 'open'")?,
        one(db, "SELECT COUNT(*) FROM smr_fact WHERE subject = ?1 AND status = 'proposed' AND extractor != 'brain-model@1/assistant'")?,
        one(db, "SELECT COUNT(*) FROM smr_take WHERE subject = ?1 AND status = 'proposed'")?,
    ))
}

/// The owner's decision on one waiting item of any kind. `side` (`a` or `b`) is for a contradiction accepted with a side picked;
/// an accepted contradiction without one is refused (resolution is a person's pick), a rejected one is dismissed. `true` when
/// the item was waiting (or, for an accepted edge, taken back by a rejection). The caller queues the cycle so profiles follow.
pub fn decide(db: &mut dyn Db, subject: &str, id: &str, accept: bool, side: Option<&str>, by: &str, now_ms: i64) -> Result<bool> {
    let num = |p: &str| id.strip_prefix(p).and_then(|x| x.parse::<i64>().ok());
    if id.starts_with("alias:") {
        return super::profile::decide(db, subject, id, accept);
    }
    // `claim:<page slug>|<index>`: the owner takes one claim of a page back (the brain notes 11.1). Only a rejection means anything; the claim
    // leaves the page and its words' hash is kept so it never returns. Not a thing that waits, so it is not in the queue.
    if let Some((slug, idx)) = id.strip_prefix("claim:").and_then(|r| r.rsplit_once('|')) {
        let Ok(idx) = idx.parse::<i64>() else { return Ok(false) };
        return if accept { Ok(false) } else { super::withdraw::claim(db, subject, slug, idx, by, now_ms) };
    }
    if let Some(i) = num("fact:") {
        let to = if accept { "confirmed" } else { "rejected" };
        return Ok(db.exec("UPDATE smr_fact SET status = ?, decided_by = ? WHERE id = ? AND subject = ? AND status = 'proposed'", &[to.into(), by.into(), i.into(), subject.into()])? > 0);
    }
    if let Some(i) = num("take:") {
        let to = if accept { "confirmed" } else { "rejected" };
        let done = db.exec("UPDATE smr_take SET status = ?, decided_by = ?, active = ? WHERE id = ? AND subject = ? AND status = 'proposed'", &[to.into(), by.into(), i64::from(accept).into(), i.into(), subject.into()])? > 0;
        return Ok(done);
    }
    if let Some(done) = crate::domain::get().decide(db, subject, id, accept, by, now_ms)? {
        return Ok(done);
    }
    if let Some(i) = num("contradiction:") {
        if accept && !matches!(side, Some("a" | "b")) {
            return Err(MemoryError("Say which side is right (a or b) to resolve a contradiction, or reject it to dismiss it".into()));
        }
        return contra::resolve(db, subject, i, if accept { side } else { None }, by, now_ms);
    }
    Ok(false)
}
