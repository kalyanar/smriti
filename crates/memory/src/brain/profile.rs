//! Profiles (the brain notes 9.3, 9.4; slice B3b): the page of kind `profile` for the store's subject and for each person in it, compiled
//! in the cycle's `profiles` phase after `pages`, from what the store holds now: the people, the open loops, the recent chat, the
//! facts and takes and the B3a pages. **Every sentence is a claim with cites** (the cite kinds [`super::page::resolves`] knows:
//! `note:`, `event:`, `loop:`, `fact:`, `take:`, `contradiction:`, `alias:`, and whatever an extension adds), the numbers are
//! computed here by code, and a part whose source is a later slice is a claim of kind `pending` that says plainly "not built
//! yet" rather than being left out.
//!
//! **Per reader.** A claim carries the section of the rows it came from, and the answering tool shows a reader only the
//! claims of sections they may read; whatever a reader may not see is reported as withheld, never what it was
//! (the brain notes 9.3 rules).
//!
//! **Recompiled only when its inputs changed.** Each profile has a fingerprint over the rows it reads (counts and
//! newest-row markers, a few indexed aggregates, never the history); the ledger row `(profile:<slug>, fingerprint)`
//! says it is built, so a pass over an unchanged store reads those aggregates and writes nothing. One step builds at most
//! [`PER_STEP`] profiles, and a profile reads at most the bounded lists below. Nothing here has a clock: dates come from
//! the rows, so the same rows give the same bytes on both hubs. No model is called (ledger `model = none`).
//!
//! An extension adds profile kinds, parts and fingerprints through [`crate::domain::Domain`].
use super::enrich::{EXTRACTOR, MODEL, Names};
use super::page::{self, Cite, ClaimIn, PageIn};
use crate::json::Value;
use crate::{Db, Result, Sql, time};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Changing the rules bumps this, and every profile is built again.
pub const VERSION: &str = "profiles-2";
/// Profiles one step builds at most.
pub const PER_STEP: usize = 4;
/// Profiles of one household looked at in a step (the subject, the people, extension kinds).
const MAX_PROFILES: i64 = 41;
pub const MAX_QUEUE: i64 = 5;
/// The slug of a profile page for the entity page `slug`.
pub fn slug_of(entity: &str) -> String {
    format!("profile-{entity}")
}

// ---- small helpers -----------------------------------------------------------------------------------------------

/// A query that finds no table has no rows (a store that never made an extension's tables).
pub fn rows(db: &mut dyn Db, sql: &str, p: &[Sql]) -> Result<Vec<Vec<Sql>>> {
    match db.query(sql, p) {
        Ok(r) => Ok(r),
        Err(e) if e.0.contains("no such table") || e.0.contains("no such column") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}
pub fn n(r: &[Sql], i: usize) -> i64 {
    r.get(i).and_then(Sql::int).unwrap_or(0)
}
pub fn t(r: &[Sql], i: usize) -> String {
    r.get(i).and_then(Sql::text).unwrap_or("").to_string()
}
pub fn first(db: &mut dyn Db, sql: &str, p: &[Sql]) -> Result<Vec<Sql>> {
    Ok(rows(db, sql, p)?.into_iter().next().unwrap_or_default())
}
pub fn day(ms: i64) -> String {
    time::iso_date(ms.div_euclid(time::DAY_MS))
}
pub fn plural(c: i64, one: &str, many: &str) -> String {
    format!("{c} {}", if c == 1 { one } else { many })
}
pub fn spaced(s: &str) -> String {
    s.replace('_', " ")
}
pub fn claim(part: &str, text: String, kind: &'static str, section: &str, cites: Vec<String>, count: Option<i64>) -> ClaimIn {
    let mut compute = alloc::vec![("part".to_string(), Value::s(part))];
    if let Some(c) = count {
        compute.push(("n".to_string(), Value::int(c)));
    }
    // A computed sentence is made by code from the numbers of its rows: they are its cells (the claim check of 13.6 reads a
    // number of a page claim from `compute` or the cited rows, and a count over many rows has no single row to read it from).
    if kind == "computed" {
        let cells: Vec<Value> = crate::brain::verify::digit_runs(&crate::brain::verify::strip_iso_dates(&text), false).into_iter().map(|d| Value::int(d as i64)).collect();
        compute.push(("cells".to_string(), Value::Arr(cells)));
    }
    ClaimIn {
        text,
        kind,
        section: section.to_string(),
        cites: cites.iter().map(|c| Cite::new(c)).collect(),
        compute: Value::Obj(compute).write(),
        status: page::CONFIRMED,
        confirmed_by: if kind == "computed" { "code" } else { "mapping" },
    }
}
/// A skill's reading carried into the claim's `compute` (the brain notes 13.6, B4): the word the code chose and the skill's own name, so
/// the claim check can tell a trend word the reading carries from one it does not (the name is not read as prose).
pub fn with_reading(mut c: ClaimIn, word: &str, label: &str) -> ClaimIn {
    let mut v = crate::json::parse(&c.compute).unwrap_or(Value::Obj(Vec::new()));
    v.set("reading", Value::s(word));
    v.set("label", Value::s(label));
    c.compute = v.write();
    c
}
pub fn name_of(names: &Names, target: &str) -> String {
    match target.strip_prefix("person:") {
        Some(id) if id == names.subject => names.subject_name.to_string(),
        Some(id) => names.contacts.iter().find(|(i, _)| *i == id).map(|(_, n)| (*n).to_string()).unwrap_or_default(),
        None => spaced(target.split_once(':').map_or(target, |(_, x)| x)),
    }
}

// ---- the confirmation queue (the brain notes 9.3 "Needs your confirmation", 16 D4 default) -------------------------------

/// One thing waiting for the owner: a proposed alias today (a short form of a name the data used); facts and takes join
/// it in B5. `id` is what `decide` takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub id: String,
    pub kind: &'static str,
    pub summary: String,
    pub at_ms: i64,
    /// A model supplied it (a closure a model flagged, B5.4): it is marked for review and "all yes" never takes it.
    pub model: bool,
}

/// The aliases the data suggested and no owner has decided, by form (at most `limit`).
pub fn waiting(db: &mut dyn Db, names: &Names, limit: i64) -> Result<Vec<Waiting>> {
    // B5: contradictions, closures and edges, facts and takes wait beside the names (the brain notes 9.3, 10, 16 D4).
    let mut out = super::queue::waiting(db, names, limit)?;
    let room = limit - out.len() as i64;
    if room <= 0 {
        return Ok(out);
    }
    let limit = room;
    let found = rows(
        db,
        "SELECT norm, text, target, recorded_ms FROM smr_alias WHERE subject = ? AND status = 'proposed' AND source != 'translit' ORDER BY norm, target LIMIT ?",
        &[names.subject.into(), limit.into()],
    )?;
    out.extend(found.iter().filter_map(|r| {
        let who = name_of(names, &t(r, 2));
        (!who.is_empty()).then(|| Waiting {
            id: format!("alias:{}|{}", t(r, 0), t(r, 2)),
            kind: "alias",
            summary: format!("Is \"{}\" another name for {who}?", t(r, 1)),
            at_ms: n(r, 3),
            model: false,
        })
    }));
    Ok(out)
}

/// The owner's decision on one waiting item (`alias:<norm>|<target>`): accepted becomes `confirmed` (the alias now
/// resolves), rejected becomes `rejected` (kept, so the data does not suggest it again, and never resolved). `true` when
/// the item was waiting. The caller queues the cycle so the profile follows.
pub fn decide(db: &mut dyn Db, subject: &str, id: &str, accept: bool) -> Result<bool> {
    let Some((norm, target)) = id.strip_prefix("alias:").and_then(|r| r.split_once('|')) else { return Ok(false) };
    let to = if accept { "confirmed" } else { "rejected" };
    Ok(db.exec(
        "UPDATE smr_alias SET status = ? WHERE subject = ? AND norm = ? AND target = ? AND status = 'proposed'",
        &[to.into(), subject.into(), norm.into(), target.into()],
    )? > 0)
}

// ---- fingerprints --------------------------------------------------------------------------------------------------

/// The inputs a profile reads, as a string: counts and newest-row markers of each source table (indexed aggregates over a
/// subject's rows, never the history of the chat: the chat enters through the entity counts the cycle keeps).
pub fn fingerprint(db: &mut dyn Db, s: &str, kind: &str, target: &str) -> Result<String> {
    let sp: [Sql; 1] = [s.into()];
    let mut out = String::new();
    let mut add = |db: &mut dyn Db, sql: &str, p: &[Sql]| -> Result<()> {
        let r = first(db, sql, p)?;
        for i in 0..r.len() {
            out.push_str(&format!("{},", n(&r, i)));
        }
        out.push('|');
        Ok(())
    };
    let who = target.strip_prefix("person:").unwrap_or("");
    let wp: [Sql; 2] = [s.into(), who.into()];
    // The B3a pages and counts every profile builds on.
    add(db, "SELECT COUNT(*), COALESCE(SUM(sent), 0), COALESCE(SUM(named), 0), COALESCE(MAX(last_ms), 0) FROM smr_entity WHERE subject = ? AND kind != 'profile'", &sp)?;
    add(db, "SELECT COUNT(*), COALESCE(SUM(status = 'proposed'), 0), COALESCE(SUM(status = 'rejected'), 0) FROM smr_alias WHERE subject = ?", &sp)?;
    // B5: the facts, takes, edges and contradictions every profile may show (counts by state, newest id).
    add(db, "SELECT COUNT(*), COALESCE(SUM(status = 'proposed'), 0), COALESCE(SUM(status = 'confirmed'), 0), COALESCE(MAX(id), 0), COALESCE(SUM(valid_until_ms IS NOT NULL), 0) FROM smr_fact WHERE subject = ?", &sp)?;
    add(db, "SELECT COUNT(*), COALESCE(SUM(status = 'proposed'), 0), COALESCE(SUM(status = 'confirmed'), 0), COALESCE(MAX(id), 0) FROM smr_take WHERE subject = ?", &sp)?;
    add(db, "SELECT COUNT(*), COALESCE(SUM(status = 'open'), 0), COALESCE(MAX(id), 0) FROM smr_contradiction WHERE subject = ?", &sp)?;
    // Per kind: the generic reads, then whatever the extension's profile reads.
    if kind == crate::domain::subject_kind() {
        add(db, "SELECT COUNT(*), COALESCE(SUM(status = 'open'), 0), COALESCE(MAX(id), 0) FROM smriti_mem_loop WHERE subject = ?", &sp)?;
    }
    let _ = (&wp, who);
    out.push_str(&crate::domain::get().profile_fingerprint(db, s, kind, target)?);
    Ok(out)
}

// ---- the profiles --------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Ent {
    pub slug: String,
    pub kind: String,
    pub target: String,
    pub title: String,
    pub sent: i64,
    pub named: i64,
    pub first_ms: i64,
    pub last_ms: i64,
    pub first_ref: String,
    pub last_ref: String,
    pub section: String,
}
pub fn ent_of(r: &[Sql]) -> Ent {
    Ent {
        slug: t(r, 0),
        kind: t(r, 1),
        target: t(r, 2),
        title: t(r, 3),
        sent: n(r, 4),
        named: n(r, 5),
        first_ms: n(r, 6),
        last_ms: n(r, 7),
        first_ref: t(r, 8),
        last_ref: t(r, 9),
        section: t(r, 10),
    }
}
pub const ENT: &str = "slug, kind, target, title, sent, named, first_ms, last_ms, first_ref, last_ref, section";
pub fn ent_cites(e: &Ent) -> Vec<String> {
    let mut v = alloc::vec![e.first_ref.clone()];
    if e.last_ref != e.first_ref {
        v.push(e.last_ref.clone());
    }
    v.retain(|c| !c.is_empty());
    v
}

/// "Also called" and the proposals that wait, for one target: the aliases the data or the owner added (not the name the
/// graph gave).
pub fn alias_claims(db: &mut dyn Db, names: &Names, part: &str, target: &str, section: &str, out: &mut Vec<ClaimIn>) -> Result<()> {
    let found = rows(
        db,
        "SELECT norm, text, status FROM smr_alias WHERE subject = ? AND target = ? AND source = 'learned' AND status != 'rejected' ORDER BY norm LIMIT 6",
        &[names.subject.into(), target.into()],
    )?;
    let (mut sure, mut maybe): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for r in &found {
        let cite = format!("alias:{}|{target}", t(r, 0));
        if t(r, 2) == "confirmed" {
            sure.push(cite);
        } else {
            maybe.push(cite);
        }
    }
    let said = |from: &[Sql]| t(from, 1);
    let mut forms: Vec<String> = found.iter().filter(|r| t(r, 2) == "confirmed").map(|r| said(r)).collect();
    forms.dedup();
    if !sure.is_empty() {
        out.push(claim(part, format!("Also written as {} (names {} confirmed).", forms.join(", "), crate::domain::get().confirmer(names.subject)), "fact", section, sure, None));
    }
    let who = name_of(names, target);
    for (r, cite) in found.iter().filter(|r| t(r, 2) != "confirmed").zip(maybe) {
        let mut c = claim("confirm", format!("\"{}\" may be another name for {who}; {} not confirmed it.", said(r), { let c = crate::domain::get().confirmer(names.subject); if c == "you" { "you have".to_string() } else { format!("{c} has") } }), "fact", "personal", alloc::vec![cite], None);
        c.status = page::PROPOSED;
        c.confirmed_by = "";
        out.push(c);
    }
    Ok(())
}

fn possessive(w: &str) -> String {
    if w == "you" { "your".to_string() } else { format!("{w}'s") }
}
fn subject_claims(db: &mut dyn Db, names: &Names, e: &Ent) -> Result<Vec<ClaimIn>> {
    let s = names.subject;
    let who = names.subject_name;
    let mut out: Vec<ClaimIn> = Vec::new();
    // Who.
    out.push(claim(
        "who",
        format!("{who}'s record holds {}, {} to {}.", plural(e.sent, "message", "messages"), day(e.first_ms), day(e.last_ms)),
        "computed",
        &e.section,
        ent_cites(e),
        Some(e.sent),
    ));
    alias_claims(db, names, "who", &format!("person:{s}"), "personal", &mut out)?;
    takes_claims(db, names, "what_helps", None, true, &mut out)?;
    routine_claims(db, names, &mut out)?;
    let lp = first(
        db,
        "SELECT COUNT(*), (SELECT id FROM smriti_mem_loop WHERE subject = ?1 AND status = 'open' ORDER BY opened_ms DESC, id DESC LIMIT 1) FROM smriti_mem_loop WHERE subject = ?1 AND status = 'open'",
        &[s.into()],
    )?;
    if n(&lp, 0) > 0 {
        out.push(claim("open_items", format!("{} waiting.", plural(n(&lp, 0), "reply is", "replies are")), "computed", "personal", alloc::vec![format!("loop:{}", n(&lp, 1))], Some(n(&lp, 0))));
    }
    // Recent changes: the 30 days to the last message in the record.
    if e.last_ms > 0 {
        let from = e.last_ms - 30 * time::DAY_MS;
        let c = first(db, "SELECT COUNT(*) FROM smriti_mem_event WHERE subject = ? AND at_ms >= ? AND at_ms <= ?", &[s.into(), from.into(), e.last_ms.into()])?;
        out.push(claim(
            "recent",
            format!("{} in the 30 days to {}.", plural(n(&c, 0), "message", "messages"), day(e.last_ms)),
            "computed",
            &e.section,
            alloc::vec![e.last_ref.clone()],
            Some(n(&c, 0)),
        ));
    }
    // The proposals of the brain and the proposed names (the owner's queue).
    for w in waiting(db, names, MAX_QUEUE)? {
        let mut c = claim("confirm", format!("{} Waiting for {}.", w.summary, crate::domain::get().confirmer(names.subject)), "fact", "personal", alloc::vec![w.id], None);
        c.status = page::PROPOSED;
        c.confirmed_by = "";
        out.push(c);
    }
    let (clashes, facts, takes) = super::queue::counts(db, s)?;
    for (count, kind, id_kind, table, more) in [(clashes, "contradiction", "contradiction", "smr_contradiction", "disagree"), (facts, "fact", "fact", "smr_fact", "wait"), (takes, "take", "take", "smr_take", "wait")] {
        if count > MAX_QUEUE {
            let first = first(db, &format!("SELECT MIN(id) FROM {table} WHERE subject = ? AND status IN ('open', 'pending', 'proposed')"), &[s.into()])?;
            out.push(claim(
                "confirm",
                format!("{} {} for {} yes or no.", plural(count, &format!("{kind} is"), &format!("{kind}s are")), if more == "disagree" { "open" } else { "waiting" }, possessive(crate::domain::get().confirmer(names.subject))),
                "computed",
                "personal",
                alloc::vec![format!("{id_kind}:{}", n(&first, 0))],
                Some(count),
            ));
        }
    }
    out.extend(crate::domain::get().subject_claims(db, names, e)?);
    Ok(out)
}

pub fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}
pub fn sentence(s: &str) -> String {
    let s = s.trim();
    if s.ends_with(['.', '!', '?']) { s.to_string() } else { format!("{s}.") }
}

/// Attributed takes as claims of kind `take` ("Karthik Rao thinks ..."), each citing its take row: the part's claims (the brain notes
/// 9.3 "What helps", another person's takes). `holder` narrows to one person; `about_things` keeps only takes about the subject, a
/// skill or a medicine: a take about a person is never listed unprompted (D4 default), it is read through the `takes` tool when
/// that person is named. At most 5, the confirmed first.
pub fn takes_claims(db: &mut dyn Db, names: &Names, part: &str, holder: Option<&str>, about_things: bool, out: &mut Vec<ClaimIn>) -> Result<()> {
    let s = names.subject;
    let found = rows(
        db,
        "SELECT id, claim, holder, entity, section, weight, status FROM smr_take WHERE subject = ?1 AND status IN ('proposed', 'confirmed') AND active = 1 AND (?2 = '' OR holder = ?2) \
         AND (?3 = 0 OR entity NOT LIKE 'person:%' OR entity = 'person:' || ?1) ORDER BY status = 'confirmed' DESC, id DESC LIMIT ?4",
        &[s.into(), holder.unwrap_or("").into(), i64::from(about_things).into(), 5i64.into()],
    )?;
    for r in &found {
        let who = name_of(names, &t(r, 2));
        if who.is_empty() {
            continue;
        }
        let verb = if n(r, 5) <= 40 { "suspects" } else { "thinks" };
        let mut c = claim(part, format!("{who} {verb} {}", lower_first(&sentence(&t(r, 1)))), "take", &t(r, 4), alloc::vec![format!("take:{}", n(r, 0))], None);
        c.compute = Value::Obj(alloc::vec![("part".to_string(), Value::s(part)), ("holder".to_string(), Value::s(&t(r, 2)))]).write();
        let confirmed = t(r, 6) == "confirmed";
        c.status = if confirmed { page::CONFIRMED } else { page::PROPOSED };
        c.confirmed_by = if confirmed { "owner" } else { "" };
        out.push(c);
    }
    Ok(())
}

/// Routine and preferences: the subject's facts of kind preference or commitment, or about a routine, newest first, each citing its
/// fact row and saying who reported it and since when; a fact not yet confirmed says so. Facts from a sensitive section are not
/// listed until the owner confirms them. At most 5.
pub fn routine_claims(db: &mut dyn Db, names: &Names, out: &mut Vec<ClaimIn>) -> Result<()> {
    let s = names.subject;
    let guarded: String = crate::domain::get().sensitive_sections().iter().map(|x| format!(" AND section NOT LIKE '%{x}%'")).collect();
    let found = rows(
        db,
        &format!("SELECT id, claim, attributed_to, valid_from_ms, section, status FROM smr_fact WHERE subject = ?1 AND entity = 'person:' || ?1 AND status IN ('proposed', 'confirmed') \
         AND (kind IN ('preference', 'commitment') OR attribute IN ('session_day', 'routine_time')) AND (status = 'confirmed' OR (1 = 1{guarded})) \
         AND valid_until_ms IS NULL ORDER BY valid_from_ms DESC, id DESC LIMIT 5"),
        &[s.into()],
    )?;
    for r in &found {
        let who = name_of(names, &t(r, 2));
        let confirmed = t(r, 5) == "confirmed";
        let by = if who.is_empty() { String::new() } else { format!(" Reported by {who}.") };
        let text = format!("{}{by} From {}.{}", sentence(&t(r, 1)), day(n(r, 3)), if confirmed { "" } else { " Not yet confirmed." });
        let mut c = claim("routine", text, "fact", &t(r, 4), alloc::vec![format!("fact:{}", n(r, 0))], None);
        c.status = if confirmed { page::CONFIRMED } else { page::PROPOSED };
        c.confirmed_by = if confirmed { "owner" } else { "" };
        out.push(c);
    }
    Ok(())
}

/// A verbatim excerpt of a cited message: its first sentence, 8 to 120 characters, with no quotation mark in it, and the day it
/// was written. `None` when the cite is not a message or has nothing fit to quote.
pub fn excerpt_of(db: &mut dyn Db, cite: &str) -> Result<Option<(String, i64)>> {
    let Some((text, _, Some(at), _)) = super::page::load(db, cite, true)?.map(|(a, b, c)| (a, b, c, ())) else { return Ok(None) };
    let first: String = text.split_inclusive(['.', '!', '?', '\n']).next().unwrap_or("").trim().chars().take(120).collect();
    let first = first.trim_end_matches(['.', '!', '?']).trim().to_string();
    Ok((first.chars().count() >= 8 && !first.contains('"') && !first.contains('\u{201c}')).then_some((first, at)))
}

/// What a person said most recently: their own latest message in the record (the entity's last cite), a verbatim excerpt with
/// its date, chosen by rule, never by a model.
pub fn said_claims(db: &mut dyn Db, _names: &Names, _node: &str, e: &Ent, out: &mut Vec<ClaimIn>) -> Result<()> {
    let title = &e.title;
    let before = out.len();
    if out.len() == before
        && !e.last_ref.is_empty()
        && let Some((excerpt, at)) = excerpt_of(db, &e.last_ref)?
    {
        out.push(claim("said", format!("{title}, {}, latest message: \"{excerpt}\"", day(at)), "quote", &e.section, alloc::vec![e.last_ref.clone()], None));
    }
    Ok(())
}

/// A person of the owner's own store (the same compile an extension's person page uses, subject-generic): what the notes say about
/// them now (current facts, each citing its fact row), what no longer holds (a fact whose validity was closed), where the notes disagree (open contradictions, citing the pair) and the latest message that names them. Every
/// sentence is a claim with a cite, built by rule; no model is called. Only a self-store builds these (other hosts' contacts keep
/// their entity pages and the owner-gated claims above).
fn person_claims(db: &mut dyn Db, names: &Names, e: &Ent) -> Result<Vec<ClaimIn>> {
    let s = names.subject;
    let node = e.target.strip_prefix("person:").unwrap_or("");
    let mut out: Vec<ClaimIn> = Vec::new();
    alias_claims(db, names, "who", &e.target, &e.section, &mut out)?;
    let mention = e.named + e.sent;
    if mention > 0 {
        out.push(claim("messages", format!("{} is named in {}, {} to {}.", e.title, plural(mention, "message", "messages"), day(e.first_ms), day(e.last_ms)), "computed", &e.section, ent_cites(e), Some(mention)));
    }
    let now = rows(
        db,
        "SELECT id, claim, valid_from_ms, section, status FROM smr_fact WHERE subject = ?1 AND entity = ?2 AND status IN ('proposed', 'confirmed') \
         AND valid_until_ms IS NULL ORDER BY valid_from_ms DESC, id DESC LIMIT 8",
        &[s.into(), e.target.as_str().into()],
    )?;
    for r in &now {
        let mut c = claim("now", format!("{} From {}.", sentence(&t(r, 1)), day(n(r, 2))), "fact", &t(r, 3), alloc::vec![format!("fact:{}", n(r, 0))], None);
        let confirmed = t(r, 4) == "confirmed";
        c.status = if confirmed { page::CONFIRMED } else { page::PROPOSED };
        c.confirmed_by = if confirmed { "owner" } else { "" };
        out.push(c);
    }
    let past = rows(
        db,
        "SELECT id, claim, valid_until_ms, section FROM smr_fact WHERE subject = ?1 AND entity = ?2 AND status IN ('proposed', 'confirmed') \
         AND valid_until_ms IS NOT NULL ORDER BY valid_until_ms DESC, id DESC LIMIT 4",
        &[s.into(), e.target.as_str().into()],
    )?;
    for r in &past {
        out.push(claim("earlier", format!("No longer current: {}", sentence(&t(r, 1))), "fact", &t(r, 3), alloc::vec![format!("fact:{}", n(r, 0))], None));
    }
    for c in super::contra::open(db, s, 20)?.into_iter().filter(|c| c.entity == e.target).take(3) {
        let say = |db: &mut dyn Db, r: &str| -> Result<String> {
            let id = r.strip_prefix("fact:").and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
            Ok(first(db, "SELECT claim FROM smr_fact WHERE id = ?", &[id.into()])?.first().and_then(Sql::text).map(sentence).unwrap_or_default())
        };
        let (a, b) = (say(db, &c.a)?, say(db, &c.b)?);
        out.push(claim("disagree", format!("The notes disagree about {}: {a} {b}", e.title), "fact", &e.section, alloc::vec![format!("contradiction:{}", c.id)], None));
    }
    said_claims(db, names, node, e, &mut out)?;
    Ok(out)
}

// ---- the phase -----------------------------------------------------------------------------------------------------

pub fn built(db: &mut dyn Db, unit: &str, input: &str) -> Result<bool> {
    Ok(!rows(
        db,
        "SELECT 1 FROM smr_cycle WHERE unit = ? AND input_hash = ? AND prompt_version = ? AND model = ?",
        &[unit.into(), input.into(), VERSION.into(), MODEL.into()],
    )?
    .is_empty())
}
pub fn mark(db: &mut dyn Db, subject: &str, unit: &str, input: &str, now_ms: i64) -> Result<()> {
    db.exec("DELETE FROM smr_cycle WHERE unit = ? AND input_hash != ?", &[unit.into(), input.into()])?;
    db.exec(
        "INSERT OR REPLACE INTO smr_cycle(unit, input_hash, prompt_version, model, subject, phase, status, recorded_ms) VALUES(?, ?, ?, ?, ?, 'profiles', 'done', ?)",
        &[unit.into(), input.into(), VERSION.into(), MODEL.into(), subject.into(), now_ms.into()],
    )?;
    Ok(())
}
const GATE: &str = "profiles:gate";

/// Whether any profile is out of date: one fingerprint over the subject's sources, against the ledger.
pub fn due(db: &mut dyn Db, names: &Names) -> Result<bool> {
    let fp = fingerprint(db, names.subject, crate::domain::subject_kind(), "")?;
    Ok(!built(db, GATE, &fp)?)
}

/// One bounded step of the `profiles` phase: builds up to [`PER_STEP`] profiles whose inputs changed, and closes the gate
/// when none is left. Returns the profiles built. A pass over an unchanged store reads the fingerprints and writes nothing.
pub fn step(db: &mut dyn Db, names: &Names, now_ms: i64) -> Result<i64> {
    let s = names.subject;
    let gate = fingerprint(db, s, crate::domain::subject_kind(), "")?;
    if built(db, GATE, &gate)? {
        return Ok(0);
    }
    let dom = crate::domain::get();
    let sk = dom.subject_kind();
    let mut kinds = alloc::vec![format!("'{sk}'")];
    kinds.extend(dom.profile_kinds().iter().map(|k| format!("'{k}'")));
    if super::own::is_self(s) {
        kinds.push("'person'".to_string());
    }
    let ents = rows(
        db,
        &format!(
            "SELECT {ENT} FROM smr_entity WHERE subject = ? AND kind IN ({}) ORDER BY CASE kind WHEN '{sk}' THEN 0 WHEN 'person' THEN 1 ELSE 2 END, slug LIMIT ?",
            kinds.join(", ")
        ),
        &[s.into(), MAX_PROFILES.into()],
    )?;
    let (mut done, mut more) = (0, false);
    for r in &ents {
        let e = ent_of(r);
        let unit = format!("profile:{}", e.slug);
        let fp = fingerprint(db, s, &e.kind, &e.target)?;
        if built(db, &unit, &fp)? {
            continue;
        }
        if done as usize >= PER_STEP {
            more = true;
            break;
        }
        let claims = match e.kind.as_str() {
            k if k == sk => subject_claims(db, names, &e)?,
            "person" => person_claims(db, names, &e)?,
            k => dom.profile_claims(db, names, &e)?.ok_or_else(|| crate::MemoryError(format!("No profile for the kind {k}")))?,
        };
        let slug = slug_of(&e.slug);
        let title = format!("{}: profile", e.title);
        let section = if e.kind == sk { "personal" } else if e.kind == "person" { e.section.as_str() } else { dom.profile_section(&e.kind).unwrap_or("personal") };
        page::put(db, &PageIn { slug: &slug, subject: s, section, kind: "profile", title: &title, extractor: EXTRACTOR, claims, now_ms })?;
        page::verify(db, &slug, now_ms)?;
        mark(db, s, &unit, &fp, now_ms)?;
        done += 1;
    }
    if !more {
        mark(db, s, GATE, &gate, now_ms)?;
    }
    Ok(done)
}

/// A profile older than this, with inputs that changed since, says so on its face (the brain notes 9.3).
pub const STALE_AFTER_MS: i64 = 24 * 60 * 60 * 1000;

/// The staleness line of a profile (the brain notes 9.3 "a profile older than 24 hours with stale parts says so on its face"): when
/// the profile was built more than 24 hours before `now_ms` **and** the fingerprint of the rows it reads is no longer the one
/// it was built from, one sentence written by a template with the day it was built (`built_day`, in the reader's day); otherwise `None`. The fingerprint is read
/// only for a profile past the 24 hours, so a fresh one costs nothing here.
pub fn stale_line(db: &mut dyn Db, names: &Names, slug: &str, built_ms: i64, built_day: &str, now_ms: i64) -> Result<Option<String>> {
    if built_ms <= 0 || now_ms - built_ms <= STALE_AFTER_MS {
        return Ok(None);
    }
    let entity = slug.strip_prefix("profile-").unwrap_or(slug);
    let r = first(db, "SELECT kind, target FROM smr_entity WHERE subject = ? AND slug = ?", &[names.subject.into(), entity.into()])?;
    if r.is_empty() {
        return Ok(None);
    }
    let fp = fingerprint(db, names.subject, &t(&r, 0), &t(&r, 1))?;
    if built(db, &format!("profile:{entity}"), &fp)? {
        return Ok(None);
    }
    Ok(Some(format!("This profile was built on {built_day}, more than a day ago, and the records it reads have changed since: a count may be out of date until it is rebuilt.")))
}

/// The profile slug for a name the asker gave: empty or the subject's own name is the subject's profile; otherwise a
/// person or thing whose title (or a confirmed alias) fits, or whose profile slug it is. `Err(candidates)` (each
/// `title = slug`) when several fit.
pub fn find(db: &mut dyn Db, names: &Names, text: &str) -> Result<core::result::Result<Option<String>, Vec<String>>> {
    let s = names.subject;
    let want = crate::brain::alias::norm(text);
    let all = rows(db, &format!("SELECT {ENT} FROM smr_entity WHERE subject = ? AND kind != 'person' ORDER BY slug LIMIT ?"), &[s.into(), MAX_PROFILES.into()])?;
    let ents: Vec<Ent> = all.iter().map(|r| ent_of(r)).collect();
    // A slug from `list_pages` names exactly one profile (two people can share a name).
    if let Some(e) = ents.iter().find(|e| slug_of(&e.slug) == text.trim() || e.slug == text.trim()) {
        return Ok(Ok(Some(slug_of(&e.slug))));
    }
    if want.is_empty() || crate::brain::alias::norm(names.subject_name) == want {
        return Ok(Ok(ents.iter().find(|e| e.kind == crate::domain::subject_kind()).map(|e| slug_of(&e.slug))));
    }
    let by_title = |e: &&Ent| {
        let title = crate::brain::alias::norm(&e.title);
        e.kind != crate::domain::subject_kind() && (title == want || title.split(' ').any(|w| w == want))
    };
    let mut found: Vec<&Ent> = ents.iter().filter(by_title).collect();
    if found.is_empty() {
        // Only now the alias book (a nickname, a spelling variant): its rows are read when the title did not settle it.
        let hits = crate::brain::alias::lookup(db, s, text)?;
        if hits.iter().any(|(t, _)| *t == format!("person:{s}")) {
            return Ok(Ok(ents.iter().find(|e| e.kind == crate::domain::subject_kind()).map(|e| slug_of(&e.slug))));
        }
        found = ents.iter().filter(|e| e.kind != crate::domain::subject_kind() && hits.iter().any(|(t, sc)| *t == e.target && *sc >= 0.9)).collect();
    }
    found.dedup_by(|a, b| a.slug == b.slug);
    Ok(match found.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(slug_of(&one.slug))),
        many => Err(many.iter().map(|e| format!("{} = {}", e.title, slug_of(&e.slug))).collect()),
    })
}
