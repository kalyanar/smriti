//! Forgetting reaches the brain. [`crate::store::forget`] empties a note; this destroys what was copied or derived from it:
//! the note's events (their quoted text), triage rows, facts and takes (a row another note also supports is moved to that
//! note's cite), merge rows, contradictions, edge proposals, judge rows, pages and claims, entity counts, and people and
//! aliases that no remaining note names. Rows are found by the cites of the forgotten notes; nothing reads the chat history.
//! A page that is dropped is built again by the cycle from what is left. Calling it again for the same note is safe.
use crate::{Db, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::own::ME;

fn rows(db: &mut dyn Db, sql: &str, p: &[Sql]) -> Result<Vec<Vec<Sql>>> {
    match db.query(sql, p) {
        Ok(r) => Ok(r),
        Err(e) if e.0.contains("no such table") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}
fn run(db: &mut dyn Db, sql: &str, p: &[Sql]) -> Result<()> {
    match db.exec(sql, p) {
        Ok(_) => Ok(()),
        Err(e) if e.0.contains("no such table") => Ok(()),
        Err(e) => Err(e),
    }
}
fn t(r: &[Sql], i: usize) -> String {
    r.get(i).and_then(Sql::text).unwrap_or("").to_string()
}
fn n(r: &[Sql], i: usize) -> i64 {
    r.get(i).and_then(Sql::int).unwrap_or(0)
}
fn add(list: &mut Vec<String>, v: String) {
    if !v.is_empty() && !list.contains(&v) {
        list.push(v);
    }
}


/// Destroys every derived copy of the notes named by `keys` (each already forgotten). Returns whether anything was derived
/// from them; when it was, the cycle is queued to build the dropped pages again.
pub fn scrub(db: &mut dyn Db, keys: &[String], now_ms: i64) -> Result<bool> {
    let mut events: Vec<String> = Vec::new();
    for k in keys {
        let found = rows(db, "SELECT key FROM smriti_mem_event WHERE key = ?", &[format!("ev:{k}").as_str().into()])?;
        events.extend(found.iter().map(|r| t(r, 0)));
        // A chat note carries one event per message, keyed by the file and the line: read that file's events only.
        if let Some(tag) = k.strip_prefix("wa/").and_then(|r| r.split('/').next()) {
            let found = rows(
                db,
                "SELECT key FROM smriti_mem_event WHERE key >= ?1 AND key < ?2 AND note = ?3",
                &[format!("ev:wa/{tag}/").as_str().into(), format!("ev:wa/{tag}0").as_str().into(), k.as_str().into()],
            )?;
            events.extend(found.iter().map(|r| t(r, 0)).filter(|e| *e != format!("ev:{k}")));
        }
    }
    let mut cites: Vec<String> = keys.iter().map(|k| format!("note:{k}")).collect();
    cites.extend(events.iter().map(|e| format!("event:{e}")));

    // Facts and takes, then what points at them.
    let mut gone_refs: Vec<String> = Vec::new();
    let mut facts = 0usize;
    for (table, kind, who) in [("smr_fact", "fact", "attributed_to"), ("smr_take", "take", "holder")] {
        facts += scrub_statements(db, table, kind, who, &cites, &mut gone_refs)?;
    }
    for k in keys {
        run(db, "DELETE FROM smr_lens WHERE subject = ? AND scope = ?", &[ME.into(), format!("note:{k}").as_str().into()])?;
    }
    // A fact a forgotten message had ended is current again, and what it said again of another fact goes.
    for c in &cites {
        if !rows(db, "SELECT 1 FROM smr_fact WHERE ended_by = ?1 AND ended_by != ''", &[c.as_str().into()])?.is_empty() {
            run(db, "UPDATE smr_fact SET valid_until_ms = NULL, ended_by = '' WHERE ended_by = ?1 AND ended_by != ''", &[c.as_str().into()])?;
            facts += 1;
        }
        if !rows(db, "SELECT 1 FROM smr_merge WHERE subject = ? AND kind = 'same' AND source = ?", &[ME.into(), c.as_str().into()])?.is_empty() {
            run(db, "DELETE FROM smr_merge WHERE subject = ? AND kind = 'same' AND source = ?", &[ME.into(), c.as_str().into()])?;
            facts += 1;
        }
    }
    // Entity counts, from the triage rows before they go.
    let mut touched: Vec<String> = Vec::new();
    for e in &events {
        for r in rows(db, "SELECT entities, worth, done FROM smr_triage WHERE src = ?", &[e.as_str().into()])? {
            if n(&r, 1) == 1 && n(&r, 2) == 1 {
                uncount(db, &t(&r, 0), &mut touched)?;
            }
        }
        run(db, "DELETE FROM smr_triage WHERE src = ?", &[e.as_str().into()])?;
        run(db, "DELETE FROM smriti_mem_event WHERE key = ?", &[e.as_str().into()])?;
    }
    for c in &cites {
        run(db, "DELETE FROM smr_person_seen WHERE cite = ?", &[c.as_str().into()])?;
    }
    if events.is_empty() && facts == 0 {
        return Ok(false);
    }

    let dropped_people = sweep_people(db)?;
    let mut slugs: Vec<String> = Vec::new();
    let mut needles: Vec<String> = cites.iter().chain(gone_refs.iter()).map(|c| format!("\"{c}\"")).collect();
    needles.extend(cites.iter().map(|c| format!("[{c}]")));
    for needle in &needles {
        for r in rows(db, "SELECT DISTINCT page FROM smr_claim WHERE instr(cites, ?1) > 0 OR instr(compute, ?1) > 0", &[needle.as_str().into()])? {
            add(&mut slugs, t(&r, 0));
        }
        for r in rows(db, "SELECT slug FROM smr_page WHERE instr(timeline, ?) > 0", &[needle.as_str().into()])? {
            add(&mut slugs, t(&r, 0));
        }
    }
    for name in &dropped_people {
        for r in rows(db, "SELECT DISTINCT page FROM smr_claim WHERE instr(text, ?) > 0", &[name.as_str().into()])? {
            add(&mut slugs, t(&r, 0));
        }
    }
    for target in &touched {
        for r in rows(db, "SELECT slug FROM smr_entity WHERE target = ?", &[target.as_str().into()])? {
            add(&mut slugs, t(&r, 0));
            add(&mut slugs, super::profile::slug_of(&t(&r, 0)));
        }
        fix_entity(db, target)?;
    }
    for slug in &slugs {
        drop_page(db, slug)?;
    }
    clamp_cursors(db)?;
    // The job is opened again (its own row only) so the dropped pages are built from the notes that are left.
    run(db, "UPDATE smr_enrich_job SET state = 'queued', phase = '', attempts = 0, last_error = '', next_ms = 0, updated_ms = ?1, finished_ms = 0 WHERE id = 1", &[now_ms.into()])?;
    Ok(true)
}

/// A page, its claims and the ledger rows that would stop it being built again; its entity is marked due.
fn drop_page(db: &mut dyn Db, slug: &str) -> Result<()> {
    run(db, "DELETE FROM smr_claim WHERE page = ?", &[slug.into()])?;
    run(db, "DELETE FROM smr_page WHERE slug = ?", &[slug.into()])?;
    for unit in [format!("page:{slug}"), format!("profile:{slug}")] {
        run(db, "DELETE FROM smr_cycle WHERE unit = ?", &[unit.as_str().into()])?;
    }
    // A profile page's ledger row is named by its entity, not by the page.
    for r in rows(db, "SELECT slug FROM smr_entity", &[])? {
        let entity = t(&r, 0);
        if super::profile::slug_of(&entity) == slug {
            run(db, "DELETE FROM smr_cycle WHERE unit = ?", &[format!("profile:{entity}").as_str().into()])?;
            run(db, "UPDATE smr_entity SET dirty = 1 WHERE slug = ? AND dirty = 0", &[entity.as_str().into()])?;
        }
    }
    run(db, "UPDATE smr_entity SET dirty = 1 WHERE slug = ? AND dirty = 0", &[slug.into()])?;
    Ok(())
}

/// Takes one counted message out of the entity counts (the mirror of the entities phase).
fn uncount(db: &mut dyn Db, list: &str, touched: &mut Vec<String>) -> Result<()> {
    let found: Vec<String> = crate::json::parse(list).map(|v| v.arr().iter().filter_map(|x| x.str().map(str::to_string)).collect()).unwrap_or_default();
    let me = format!("person:{ME}");
    let mut touch = |db: &mut dyn Db, target: &str, column: &str| -> Result<()> {
        run(db, &format!("UPDATE smr_entity SET {column} = MAX({column} - 1, 0), dirty = 1 WHERE subject = ? AND target = ?"), &[ME.into(), target.into()])?;
        add(touched, target.to_string());
        Ok(())
    };
    touch(db, &me, "sent")?;
    for f in &found {
        if let Some(target) = f.strip_prefix("s|") {
            if target != me {
                touch(db, target, "sent")?;
            }
        } else if let Some(target) = f.strip_prefix("n|") {
            touch(db, target, "named")?;
        }
    }
    Ok(())
}

/// An entity whose first or last cite is gone takes another message's; with no message left it goes.
fn fix_entity(db: &mut dyn Db, target: &str) -> Result<()> {
    let Some(r) = rows(db, "SELECT slug, sent + named, first_ref, last_ref FROM smr_entity WHERE subject = ? AND target = ?", &[ME.into(), target.into()])?.into_iter().next() else {
        return Ok(());
    };
    let slug = t(&r, 0);
    if n(&r, 1) == 0 {
        run(db, "DELETE FROM smr_entity WHERE slug = ?", &[slug.as_str().into()])?;
        return Ok(());
    }
    for (column, ms, old, order) in [("first_ref", "first_ms", t(&r, 2), "ASC"), ("last_ref", "last_ms", t(&r, 3), "DESC")] {
        if cite_stands(db, &old)? {
            continue;
        }
        let any = i64::from(target == format!("person:{ME}"));
        let next = rows(
            db,
            &format!("SELECT ref, at_ms FROM smr_triage WHERE worth = 1 AND done = 1 AND (?1 = 1 OR instr(entities, ?2) > 0) ORDER BY eid {order} LIMIT 1"),
            &[any.into(), format!("|{target}\"").as_str().into()],
        )?;
        let (cite, at) = next.first().map_or((String::new(), 0), |r| (t(r, 0), n(r, 1)));
        run(db, &format!("UPDATE smr_entity SET {column} = ?, {ms} = ? WHERE slug = ?"), &[cite.as_str().into(), at.into(), slug.as_str().into()])?;
    }
    Ok(())
}

fn cite_stands(db: &mut dyn Db, cite: &str) -> Result<bool> {
    let (sql, key) = match cite.split_once(':') {
        Some(("note", k)) => ("SELECT 1 FROM smriti_mem_item WHERE key = ? AND state != 2", k),
        Some(("event", k)) => ("SELECT 1 FROM smriti_mem_event WHERE key = ?", k),
        _ => return Ok(false),
    };
    Ok(!rows(db, sql, &[key.into()])?.is_empty())
}

/// Facts (or takes) read from a forgotten note. One that another note also states keeps its row and moves to that note's
/// cite (the words are the same: rows are merged only on equal words); any other is deleted. Returns how many were handled.
fn scrub_statements(db: &mut dyn Db, table: &str, kind: &str, who: &str, cites: &[String], gone: &mut Vec<String>) -> Result<usize> {
    let mut count = 0;
    for c in cites {
        let found = rows(db, &format!("SELECT id, claim, value_hash, status FROM {table} WHERE subject = ? AND source = ?"), &[ME.into(), c.as_str().into()])?;
        for r in &found {
            let (id, claim, hash, status) = (n(r, 0), t(r, 1), t(r, 2), t(r, 3));
            count += 1;
            run(db, "DELETE FROM smr_judge_cache WHERE hash_a = ?", &[hash.as_str().into()])?;
            run(db, "DELETE FROM smr_judge_cache WHERE hash_b = ?", &[hash.as_str().into()])?;
            run(db, "DELETE FROM smr_judge_family WHERE subject = ? AND fam = ?", &[ME.into(), super::ask::family(&claim).as_str().into()])?;
            if status == "merged" {
                run(db, &format!("DELETE FROM {table} WHERE id = ?"), &[id.into()])?;
                if kind == "fact" {
                    super::factread::drop_vector(db, ME, id)?;
                    super::names::unlink(db, ME, id)?;
                }
                run(db, "DELETE FROM smr_merge WHERE subject = ? AND kind = ? AND dup = ?", &[ME.into(), kind.into(), id.into()])?;
                continue;
            }
            let other = rows(db, "SELECT dup, who, source, span FROM smr_merge WHERE subject = ? AND kind = ? AND keeper = ? ORDER BY dup", &[ME.into(), kind.into(), id.into()])?
                .into_iter()
                .find(|m| !cites.contains(&t(m, 2)));
            match other {
                Some(m) => {
                    run(db, &format!("DELETE FROM {table} WHERE id = ?"), &[n(&m, 0).into()])?;
                    if kind == "fact" {
                        super::factread::drop_vector(db, ME, n(&m, 0))?;
                        super::names::unlink(db, ME, n(&m, 0))?;
                    }
                    run(db, "DELETE FROM smr_merge WHERE subject = ? AND kind = ? AND dup = ?", &[ME.into(), kind.into(), n(&m, 0).into()])?;
                    run(db, &format!("UPDATE {table} SET source = ?, span = ?, {who} = ? WHERE id = ?"), &[t(&m, 2).as_str().into(), t(&m, 3).as_str().into(), t(&m, 1).as_str().into(), id.into()])?;
                    // Claims that cite it were worded from it: their pages are built again.
                    add(gone, format!("{kind}:{id}"));
                }
                None => {
                    run(db, &format!("DELETE FROM {table} WHERE id = ?"), &[id.into()])?;
                    if kind == "fact" {
                        super::factread::drop_vector(db, ME, id)?;
                        super::names::unlink(db, ME, id)?;
                        run(db, "DELETE FROM smr_merge WHERE subject = ? AND kind = 'same' AND keeper = ?", &[ME.into(), id.into()])?;
                    }
                    let r = format!("{kind}:{id}");
                    for c in rows(db, "SELECT id FROM smr_contradiction WHERE subject = ?1 AND (a = ?2 OR b = ?2)", &[ME.into(), r.as_str().into()])? {
                        add(gone, format!("contradiction:{}", n(&c, 0)));
                    }
                    run(db, "DELETE FROM smr_contradiction WHERE subject = ?1 AND (a = ?2 OR b = ?2)", &[ME.into(), r.as_str().into()])?;
                    add(gone, r);
                }
            }
        }
        // Cites merged into a row that stays.
        run(db, "DELETE FROM smr_merge WHERE subject = ? AND kind = ? AND source = ?", &[ME.into(), kind.into(), c.as_str().into()])?;
    }
    Ok(count)
}

/// Whether a note that is not forgotten still holds these words (the search index covers the live ones).
fn still_said(db: &mut dyn Db, words: &str) -> Result<bool> {
    if !words.chars().any(char::is_alphanumeric) {
        // A name of symbols only has no words to look up.
        return Ok(!rows(db, "SELECT 1 FROM smriti_mem_item WHERE state = 0 AND instr(body, ?) > 0 LIMIT 1", &[words.into()])?.is_empty());
    }
    let phrase = format!("\"{}\"", words.replace('"', "\"\""));
    Ok(!rows(db, "SELECT 1 FROM smriti_mem_fts WHERE smriti_mem_fts MATCH ? LIMIT 1", &[phrase.as_str().into()])?.is_empty())
}

/// People and learned aliases that no remaining note names go, with their pages' entity rows. Returns the names dropped.
/// Bounded by the people list and the alias book, never by the notes.
pub fn sweep_people(db: &mut dyn Db) -> Result<Vec<String>> {
    let mut dropped = Vec::new();
    for r in rows(db, "SELECT id, name FROM smr_person ORDER BY id", &[])? {
        let (id, name) = (t(&r, 0), t(&r, 1));
        let target = format!("person:{id}");
        // Said under the name or any other spelling on record.
        let mut said = still_said(db, &name)?;
        for a in rows(db, "SELECT text FROM smr_alias WHERE subject = ? AND target = ?", &[ME.into(), target.as_str().into()])? {
            said = said || still_said(db, &t(&a, 0))?;
        }
        if id == ME || said {
            continue;
        }
        for a in rows(db, "SELECT text FROM smr_alias WHERE subject = ? AND target = ?", &[ME.into(), target.as_str().into()])? {
            run(db, "DELETE FROM smr_xlit WHERE subject = ? AND text = ?", &[ME.into(), t(&a, 0).as_str().into()])?;
        }
        run(db, "DELETE FROM smr_alias WHERE subject = ? AND target = ?", &[ME.into(), target.as_str().into()])?;
        for e in rows(db, "SELECT slug FROM smr_entity WHERE target = ?", &[target.as_str().into()])? {
            drop_page(db, &t(&e, 0))?;
            drop_page(db, &super::profile::slug_of(&t(&e, 0)))?;
        }
        run(db, "DELETE FROM smr_entity WHERE target = ?", &[target.as_str().into()])?;
        run(db, "UPDATE smr_fact SET entity = ?1 WHERE subject = ?2 AND entity = ?3", &[format!("person:{ME}").as_str().into(), ME.into(), target.as_str().into()])?;
        run(db, "DELETE FROM smriti_mem_link WHERE src = ?1 OR dst = ?1", &[target.as_str().into()])?;
        run(db, "DELETE FROM smr_person_seen WHERE person = ?", &[id.as_str().into()])?;
        run(db, "DELETE FROM smr_person WHERE id = ?", &[id.as_str().into()])?;
        dropped.push(name);
    }
    // Words learned from the messages (nicknames, a merged name), and the Tamil forms made from them.
    let x = super::translit::Xlit::new();
    for r in rows(db, "SELECT text, target FROM smr_alias WHERE subject = ?1 AND source IN (?2, ?3)", &[ME.into(), super::alias::FROM_DATA.into(), super::alias::FROM_SENDER.into()])? {
        let (text, target) = (t(&r, 0), t(&r, 1));
        if still_said(db, &text)? {
            continue;
        }
        if let Some(form) = x.phrase(&text) {
            run(db, "DELETE FROM smr_alias WHERE subject = ? AND target = ? AND text = ? AND source = ?", &[ME.into(), target.as_str().into(), form.as_str().into(), super::alias::FROM_TRANSLIT.into()])?;
        }
        run(db, "DELETE FROM smr_alias WHERE subject = ? AND target = ? AND text = ?", &[ME.into(), target.as_str().into(), text.as_str().into()])?;
        run(db, "DELETE FROM smr_xlit WHERE subject = ? AND text = ?", &[ME.into(), text.as_str().into()])?;
    }
    Ok(dropped)
}

/// Row ids of deleted rows are given out again: no cursor may stay past the newest row that is left.
fn clamp_cursors(db: &mut dyn Db) -> Result<()> {
    let max = |db: &mut dyn Db, table: &str| -> Result<i64> { Ok(rows(db, &format!("SELECT COALESCE(MAX(id), 0) FROM {table}"), &[])?.first().map_or(0, |r| n(r, 0))) };
    let events = max(db, "smriti_mem_event")?;
    run(db, "UPDATE smr_enrich_job SET cursor = ?1 WHERE id = 1 AND cursor > ?1", &[events.into()])?;
    let facts = max(db, "smr_fact")?;
    let takes = max(db, "smr_take")?;
    for (unit, at) in [("cursor:facts", events), ("cursor:takes", events), ("cursor:judge", facts), ("consolidate:facts", facts), ("consolidate:takes", takes)] {
        run(db, "UPDATE smr_cycle SET input_hash = CAST(?2 AS TEXT) WHERE unit = ?1 AND CAST(input_hash AS INTEGER) > ?2", &[unit.into(), at.into()])?;
    }
    Ok(())
}
