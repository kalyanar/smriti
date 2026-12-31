//! The brain for one person's own store (Smriti standalone, docs/SPEC-DEPLOY.md 4a). The cycle in [`super::enrich`] was
//! written for a person's chat; this is the generic entry over the same code, changing none of it:
//!
//! * **Input.** A note, a chat-export message or (later) a document becomes a brain event through [`ingest`]: an event from
//!   [`ME`] with the note's own time, the note itself as its content. One entry point, so every source takes the same path.
//! * **People.** The store's owner is [`ME`] (`person:me`). People are rows of `smr_person`: added by the owner
//!   ([`add_person`]), mapped from an export's senders by name ([`map_sender`]), joined with [`merge`], or proposed from
//!   the names the model reads in the notes ([`propose`], called by the facts phase for a name the people on record do not
//!   know). The cycle then reads them through its own alias book, Tamil-script and transliteration paths included: there is
//!   no second name finder here. Roles, held messages and the review queue are an
//!   extension layer's and are never created here.
//! * **Cycle and models.** This module runs no phase of its own: [`step`] passes the model id the host chose, or `None`: with `None` only the deterministic phases run
//!   (triage, entities, pages), exactly as on a hosted per-person object. Whether a model may read the data is the caller's policy:
//!   the standalone hosts pass "allowed with the configured chat model", a hosting product passes its own.
use super::enrich::{self, Names};
use crate::events::{self, Channel, Direction, Event, Headers, Who};
use crate::{Db, MemoryError, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

/// The store's owner: the brain's subject and its node id.
pub const ME: &str = "me";
const MAX_PEOPLE: i64 = 64;

/// The table of people found by name (id, display name). Owned by this module; cleared with the rest on an erase.
/// `source` says how a person came to be: `name` (the owner added them), `export` (a chat's sender), `model` (a name the model read,
/// seen enough times), `assistant` (a chat sender the caller said is an AI assistant), `proposed` (a name the model read that is still to confirm: no page, not a person to the cycle), `removed`
/// (the owner said it is not a person; kept so it is not proposed again). `smr_person_seen` holds the notes that name a proposal.
pub const SCHEMA: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS smr_person(id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, source TEXT NOT NULL DEFAULT 'name')",
    "CREATE TABLE IF NOT EXISTS smr_person_seen(person TEXT NOT NULL, cite TEXT NOT NULL, sender TEXT NOT NULL, PRIMARY KEY(person, cite))",
];

/// Creates every table the standalone brain reads or writes (idempotent): the store's, the events', the cycle's.
pub fn create(db: &mut dyn Db) -> Result<()> {
    for s in events::SCHEMA {
        db.exec(s, &[])?;
    }
    super::create(db)?;
    for s in SCHEMA {
        db.exec(s, &[])?;
    }
    migrate(db)
}

/// The store's schema version, bumped when stored data needs a one-time rewrite. 2: person ids are lower-case ASCII (an older
/// build made `p-<name>` with the name's own letters, Tamil for one). 3: a brain event carries its note's subject (an older
/// build wrote every note's event as the owner's). 4: what an older build kept of a forgotten note
/// (its event's quoted words, facts, pages) is destroyed.
const SCHEMA_VERSION: i64 = 4;

/// The node id of a person's name: `p-<slug>` for a plain ASCII name, else `p-u<hash of the name>` (a node id is lower-case ASCII).
fn node_id(name: &str) -> String {
    let s = slug(name);
    if name.is_ascii() && !s.is_empty() && s.len() <= 60 {
        format!("p-{s}")
    } else {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in name.to_lowercase().bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
        }
        format!("p-u{h:016x}")
    }
}

/// One-time, versioned upgrade of a store an older build made, on both hosts (they share this call): every person whose id is not a
/// valid node id gets the new form, and every place that names the old id is rewritten (the person row, the notes that name them,
/// aliases, facts, takes, entities, contradictions, merges, edge proposals). Events, notes, links and pages are not touched: an old id
/// never reached them (an event with it was refused), and a page is found by its slug, which is unchanged. Safe to run again: each
/// step is an exact-match rewrite and the version is written last, so a run cut short finishes on the next start. A store already at
/// the current version costs one read.
pub fn migrate(db: &mut dyn Db) -> Result<()> {
    db.exec("CREATE TABLE IF NOT EXISTS smr_meta(k TEXT PRIMARY KEY, v TEXT NOT NULL)", &[])?;
    let at = db.query("SELECT v FROM smr_meta WHERE k = 'schema'", &[])?.first().and_then(|r| r.first()).and_then(Sql::text).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    if at >= SCHEMA_VERSION {
        return Ok(());
    }
    // Version 3: an event takes its note's subject, and is not asked about again by the owner's cycle. Writes only for notes of
    // another subject.
    if db.query("SELECT 1 FROM sqlite_master WHERE name = 'smriti_mem_item'", &[])?.len() == 1 {
        let others = db.query("SELECT e.key, i.subject FROM smriti_mem_event e JOIN smriti_mem_item i ON i.key = e.note WHERE e.subject = ?1 AND i.subject NOT IN ('', ?1)", &[ME.into()])?;
        for r in &others {
            let (Some(key), Some(subject)) = (r.first().and_then(Sql::text), r.get(1).and_then(Sql::text)) else { continue };
            db.exec("UPDATE smriti_mem_event SET subject = ?1 WHERE key = ?2", &[subject.into(), key.into()])?;
            db.exec("UPDATE smr_triage SET done = 1 WHERE src = ?", &[key.into()])?;
        }
    }
    if db.query("SELECT 1 FROM sqlite_master WHERE name = 'smriti_mem_item'", &[])?.len() == 1 {
        let keys: Vec<String> = db.query("SELECT key FROM smriti_mem_item WHERE state = 2", &[])?.iter().filter_map(|r| r.first().and_then(Sql::text).map(str::to_string)).collect();
        if !keys.is_empty() {
            // Version 4.
            db.transaction(&mut |db| super::forget::scrub(db, &keys, 0).map(|_| ()))?;
        }
    }
    // (table, column) pairs that hold a person id, bare or as `person:<id>`.
    const PLACES: [(&str, &str); 12] = [
        ("smr_person_seen", "person"), ("smr_alias", "target"), ("smr_fact", "entity"), ("smr_fact", "attributed_to"), ("smr_take", "holder"),
        ("smr_take", "entity"), ("smr_take", "reported_by"), ("smr_entity", "target"), ("smr_contradiction", "entity"),
        ("smr_merge", "entity"), ("smr_merge", "who"), ("smr_person_seen", "sender"),
    ];
    let old: Vec<(String, String)> = db.query("SELECT id, name FROM smr_person", &[])?.iter().filter_map(|r| Some((r.first()?.text()?.to_string(), r.get(1)?.text()?.to_string()))).collect();
    for (id, name) in old.into_iter().filter(|(id, _)| !crate::links::valid_node(id)) {
        let new = node_id(&name);
        for (table, col) in PLACES {
            db.exec(&format!("UPDATE {table} SET {col} = ?1 WHERE {col} = ?2"), &[new.as_str().into(), id.as_str().into()])?;
            db.exec(&format!("UPDATE {table} SET {col} = ?1 WHERE {col} = ?2"), &[format!("person:{new}").as_str().into(), format!("person:{id}").as_str().into()])?;
        }
        // An extension's own rows may name the node too.
        crate::domain::get().renamed(db, &format!("person:{id}"), &format!("person:{new}"))?;
        // The person row last: the new id may already be a row (the person was added again after an upgrade), then the old row is dropped.
        let have = db.query("SELECT COUNT(*) FROM smr_person WHERE id = ?", &[new.as_str().into()])?.first().and_then(|r| r.first()).and_then(Sql::int).unwrap_or(0);
        if have > 0 {
            db.exec("DELETE FROM smr_person WHERE id = ?", &[id.as_str().into()])?;
        } else {
            db.exec("UPDATE smr_person SET id = ?1 WHERE id = ?2", &[new.as_str().into(), id.as_str().into()])?;
        }
    }
    db.exec("INSERT INTO smr_meta(k, v) VALUES('schema', ?1) ON CONFLICT(k) DO UPDATE SET v = excluded.v", &[SCHEMA_VERSION.to_string().as_str().into()])?;
    Ok(())
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// A person by name: a new row, or the one that has the name already (any case). The node id is `p-<slug>`.
pub fn add_person(db: &mut dyn Db, name: &str, source: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
        return Err(MemoryError("A person's name is one line of up to 80 characters".into()));
    }
    let rows = db.query("SELECT id FROM smr_person WHERE lower(name) = lower(?)", &[name.into()])?;
    if let Some(id) = rows.first().and_then(|r| r.first()).and_then(Sql::text) {
        return Ok(id.to_string());
    }
    // The same name in another script or spelling (Ashok, அசோக், Ashok) is the person on record: the new form becomes an alias of them.
    if let Some(id) = same_person(db, name)? {
        let x = super::translit::Xlit::new();
        super::alias::add_both(db, &x, &super::alias::New { subject: ME, text: name, target: &format!("person:{id}"), source: super::alias::FROM_SENDER, status: "confirmed", now_ms: 0 })?;
        return Ok(id);
    }
    if db.query("SELECT COUNT(*) FROM smr_person", &[])?.first().and_then(|r| r.first()).and_then(Sql::int).unwrap_or(0) >= MAX_PEOPLE {
        return Err(MemoryError("The people list is full".into()));
    }
    // A node id is lower-case ASCII (the links' rule): a name with any other character gets a short stable hash of itself.
    let id = node_id(name);
    db.exec("INSERT OR IGNORE INTO smr_person(id, name, source) VALUES(?, ?, ?)", &[id.as_str().into(), name.into(), source.into()])?;
    Ok(id)
}

/// The owner's own name as their chat exports write it, lower case, when an import has said it.
pub fn owner_name(db: &mut dyn Db) -> Result<Option<String>> {
    match db.query("SELECT v FROM smr_meta WHERE k = 'owner_name'", &[]) {
        Ok(r) => Ok(r.first().and_then(|r| r.first()).and_then(Sql::text).map(str::to_string)),
        Err(e) if e.0.contains("no such table") => Ok(None),
        Err(e) => Err(e),
    }
}

/// The people on record: (id, name). A name still to confirm and a name the owner removed are not people to the cycle.
pub fn people(db: &mut dyn Db) -> Result<Vec<(String, String)>> {
    let rows = db.query("SELECT id, name FROM smr_person WHERE source NOT IN ('proposed', 'removed') ORDER BY id LIMIT ?", &[MAX_PEOPLE.into()])?;
    Ok(rows.iter().filter_map(|r| Some((r.first()?.text()?.to_string(), r.get(1)?.text()?.to_string()))).collect())
}

/// Every row, with how it came to be (`proposed` waits for confirmation): (id, name, source). Removed ones are left out.
pub fn people_all(db: &mut dyn Db) -> Result<Vec<(String, String, String)>> {
    let rows = db.query("SELECT id, name, source FROM smr_person WHERE source != 'removed' ORDER BY id LIMIT ?", &[MAX_PEOPLE.into()])?;
    Ok(rows.iter().filter_map(|r| Some((r.first()?.text()?.to_string(), r.get(1)?.text()?.to_string(), r.get(2)?.text()?.to_string()))).collect())
}

/// The forms a name is looked for by: its folded Latin or Tamil spelling, and for a Latin name the Tamil the library's
/// transliteration gives (so `Ashok` and `அசோக்` meet).
fn name_keys(x: &super::translit::Xlit, name: &str) -> Vec<String> {
    let mut k = alloc::vec![super::alias::norm(name)];
    if super::alias::script(name) == "latin" && let Some(t) = x.phrase(name) {
        k.push(super::alias::norm(&t));
    }
    k.retain(|f| !f.is_empty());
    k
}

/// The person on record (not removed) whose name is the same as `name` in another spelling or script, if there is one.
fn same_person(db: &mut dyn Db, name: &str) -> Result<Option<String>> {
    let x = super::translit::Xlit::new();
    let mine = name_keys(&x, name);
    let rows = db.query("SELECT id, name FROM smr_person WHERE source != 'removed' ORDER BY id LIMIT ?", &[MAX_PEOPLE.into()])?;
    for r in &rows {
        let (Some(id), Some(n)) = (r.first().and_then(Sql::text), r.get(1).and_then(Sql::text)) else { continue };
        if name_keys(&x, n).iter().any(|k| mine.contains(k)) {
            return Ok(Some(id.to_string()));
        }
    }
    Ok(None)
}

/// Whether the message names the person the way a name is written: with a capital inside a sentence, or as a possessive
/// ("Meera's"). A word that only ever starts a sentence ("Lunch at the market") may just be a word.
fn names_in(text: &str, name: &str) -> bool {
    let mut from = 0;
    while let Some(i) = text[from..].find(name) {
        let at = from + i;
        let end = at + name.len();
        let before = text[..at].trim_end_matches([' ', '"', '\'', '(', '\u{201c}', '\u{2018}']);
        let starts = before.is_empty() || before.ends_with(['.', '!', '?', '\n', ':']);
        let rest = &text[end..];
        let possessive = rest.starts_with("'s") || rest.starts_with("\u{2019}s");
        let whole = !text[..at].chars().next_back().is_some_and(char::is_alphanumeric) && !rest.chars().next().is_some_and(char::is_alphanumeric);
        if whole && (!starts || possessive) {
            return true;
        }
        from = end;
    }
    false
}

/// A person is confirmed (by the owner or by being seen enough): the facts that name them and were put on the owner are theirs
/// (the model's `about` is often left empty or the owner), and the cycle reads them and builds their page.
pub fn confirm(db: &mut dyn Db, id: &str, now_ms: i64) -> Result<bool> {
    let n = db.exec("UPDATE smr_person SET source = 'name' WHERE id = ? AND source = 'proposed'", &[id.into()])?;
    if n > 0 {
        if let Some(name) = name_of(db, id)? {
            let like = format!("%{}%", name.replace('%', ""));
            db.exec("UPDATE smr_fact SET entity = ?1 WHERE subject = ?2 AND entity = ?3 AND claim LIKE ?4", &[format!("person:{id}").as_str().into(), ME.into(), format!("person:{ME}").as_str().into(), like.as_str().into()])?;
            db.exec("UPDATE smr_fact SET entity = ?1 WHERE subject = ?2 AND entity = ?3", &[format!("person:{id}").as_str().into(), ME.into(), format!("named:{}", super::withdraw::squash(&name)).as_str().into()])?;
        }
        enrich::queue(db, ME, now_ms)?;
    }
    Ok(n > 0)
}

/// The person on record (confirmed) whose name the text writes as a whole word, if there is one.
pub fn person_named(db: &mut dyn Db, text: &str) -> Result<Option<String>> {
    for (id, name) in people(db)? {
        if names_in(&format!("x {text}"), &name) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// The names a message writes as possessives ("Meera's violin lesson"): proposals from the words themselves, for the facts whose
/// `about` the model left empty. Each goes through [`propose`], so it is a person only once seen enough.
pub fn propose_possessives(db: &mut dyn Db, subject: &str, cite: &str, text: &str, sender: &str, now_ms: i64) -> Result<()> {
    if !is_self(subject) {
        return Ok(());
    }
    let mut found: Vec<String> = Vec::new();
    for (i, _) in text.match_indices("'s").chain(text.match_indices("\u{2019}s")) {
        let word: String = text[..i].chars().rev().take_while(|c| c.is_alphabetic()).collect::<Vec<_>>().into_iter().rev().collect();
        if word.chars().count() >= 3 && word.chars().next().is_some_and(char::is_uppercase) && !found.contains(&word) {
            found.push(word);
        }
    }
    for w in found.iter().take(3) {
        propose(db, subject, w, cite, text, sender, now_ms)?;
    }
    Ok(())
}

/// The owner says a name is not a person: it is dropped with its pages and not proposed again.
pub fn remove(db: &mut dyn Db, id: &str, now_ms: i64) -> Result<bool> {
    let n = db.exec("UPDATE smr_person SET source = 'removed' WHERE id = ? AND source != 'removed'", &[id.into()])?;
    if n > 0 {
        drop_pages(db, id)?;
        enrich::queue(db, ME, now_ms)?;
    }
    Ok(n > 0)
}

/// A person's entity row and the pages built from it (the entity page and its profile).
fn drop_pages(db: &mut dyn Db, id: &str) -> Result<()> {
    let target = format!("person:{id}");
    let slugs: Vec<String> = db.query("SELECT slug FROM smr_entity WHERE target = ?", &[target.as_str().into()])?.iter().filter_map(|r| r.first().and_then(Sql::text).map(str::to_string)).collect();
    for sl in &slugs {
        for page in [sl.clone(), super::profile::slug_of(sl)] {
            db.exec("DELETE FROM smr_claim WHERE page = ?", &[page.as_str().into()])?;
            db.exec("DELETE FROM smr_page WHERE slug = ?", &[page.as_str().into()])?;
        }
    }
    db.exec("DELETE FROM smr_entity WHERE target = ?", &[target.as_str().into()])?;
    Ok(())
}

/// The self-store marker: the brain's subject is the owner. The owner's own wording and prompts apply only to it.
pub fn is_self(subject: &str) -> bool {
    subject == ME
}

/// The prompt for one model unit (`facts`, `takes` or `judge`): the core's own wording, which is about a person and their
/// owner, unless an extension words it for another kind of store. The owner's own store always gets the core's.
pub fn adapt(subject: &str, unit: &str, system: &str) -> String {
    if is_self(subject) {
        return system.to_string();
    }
    crate::domain::get().prompt(unit, subject).map_or_else(|| system.to_string(), str::to_string)
}

/// A name the model gave for someone in a self-store that the people on record do not know: a person to confirm, never a fact.
/// It stays `proposed` (no page, not a person to the cycle) until it is named the way a name is written in two or more notes, or
/// by two or more senders, or the owner confirms it ([`confirm`]); a name that is the same as a person on record in another
/// script or spelling (`Ashok`, `அசோக்`) becomes an alias of them instead. The same alias path then reads it, including its
/// Tamil-script and transliterated forms. `cite`, `text` and `sender` are the message the model read it in. Other stores do
/// nothing here.
pub fn propose(db: &mut dyn Db, subject: &str, about: &str, cite: &str, text: &str, sender: &str, now_ms: i64) -> Result<()> {
    let name = about.trim();
    if !is_self(subject) || name.is_empty() || name.chars().count() > 40 || name.split_whitespace().count() > 3 {
        return Ok(());
    }
    // A name: letters, spaces, dots and hyphens only (no possessive "'s", no digits), every word starting with a capital or a
    // letter of a script without case (Tamil): "Meera" and "அசோக்" are names, "Meera's violin lesson" is not.
    let named = name.chars().all(|c| c.is_alphabetic() || c == ' ' || c == '.' || c == '-')
        && name.split_whitespace().all(|w| w.chars().next().is_some_and(|f| f.is_uppercase() || (f.is_alphabetic() && !f.is_lowercase())));
    let lower = name.to_lowercase();
    // The last row is what stands before the "'s" of a contraction ("Here's", "That's").
    const NOT: [&str; 40] = ["child", "me", "i", "he", "she", "they", "we", "it", "everyone", "family", "friends", "owner", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december",
        "here", "there", "that", "this", "what", "how", "where", "who", "let"];
    if !named || NOT.contains(&lower.as_str()) || db.query("SELECT 1 FROM sqlite_master WHERE name = 'smr_person'", &[])?.is_empty() {
        return Ok(());
    }
    let before = db.query("SELECT COUNT(*) FROM smr_alias WHERE subject = ?", &[ME.into()])?.first().and_then(|r| r.first()).and_then(Sql::int).unwrap_or(0);
    let known = !db.query("SELECT 1 FROM smr_person WHERE lower(name) = lower(?)", &[name.into()])?.is_empty();
    let id = add_person(db, name, "proposed")?;
    let after = db.query("SELECT COUNT(*) FROM smr_alias WHERE subject = ?", &[ME.into()])?.first().and_then(|r| r.first()).and_then(Sql::int).unwrap_or(0);
    let pending = !db.query("SELECT 1 FROM smr_person WHERE id = ? AND source = 'proposed'", &[id.as_str().into()])?.is_empty();
    if pending && names_in(text, name) {
        db.exec("INSERT OR IGNORE INTO smr_person_seen(person, cite, sender) VALUES(?, ?, ?)", &[id.as_str().into(), cite.into(), sender.into()])?;
        let seen = db.query("SELECT COUNT(*), COUNT(DISTINCT sender) FROM smr_person_seen WHERE person = ?", &[id.as_str().into()])?;
        let (notes, senders) = seen.first().map_or((0, 0), |r| (r.first().and_then(Sql::int).unwrap_or(0), r.get(1).and_then(Sql::int).unwrap_or(0)));
        if notes >= 2 || senders >= 2 {
            confirm(db, &id, now_ms)?;
        }
    } else if !known && !pending || after > before {
        // A name the cycle did not have, or a new form of one it had: the older notes are read again for it.
        enrich::queue(db, ME, now_ms)?;
    }
    Ok(())
}

/// An export's sender, mapped by name to a person on record (added when new). Returns the node id.
pub fn map_sender(db: &mut dyn Db, raw: &str) -> Result<String> {
    add_person(db, raw, "export")
}

/// The role label a chat export gives an AI assistant's turns. Any other sender is a person, whatever their name (people are
/// called Claude, Gemini or Alexa too), unless the caller says it is an assistant ([`mark_assistant`]).
pub fn is_assistant_role(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("assistant")
}

/// The caller says the sender `name` of an import is an AI assistant. Kept on the person's row. False: no such sender.
pub fn mark_assistant(db: &mut dyn Db, name: &str) -> Result<bool> {
    Ok(db.exec("UPDATE smr_person SET source = 'assistant' WHERE lower(name) = lower(?) AND source != 'removed'", &[name.trim().into()])? > 0)
}

/// The senders the caller has said are AI assistants: (id, name). None in a store with no people table.
pub fn assistants(db: &mut dyn Db) -> Result<Vec<(String, String)>> {
    match db.query("SELECT id, name FROM smr_person WHERE source = 'assistant' ORDER BY id LIMIT ?", &[MAX_PEOPLE.into()]) {
        Ok(rows) => Ok(rows.iter().filter_map(|r| Some((r.first()?.text()?.to_string(), r.get(1)?.text()?.to_string()))).collect()),
        Err(e) if e.0.contains("no such table") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Joins two people that are one: `from` goes into `into`, and `from`'s name stays an alias of `into`.
pub fn merge(db: &mut dyn Db, from: &str, into: &str, now_ms: i64) -> Result<bool> {
    if from == into || from == ME || into == ME {
        return Err(MemoryError("Two different people, neither of them you".into()));
    }
    let (Some(a), Some(_)) = (name_of(db, from)?, name_of(db, into)?) else { return Ok(false) };
    // The merged name stays as a confirmed alias of the person it joined, so the cycle still finds it in the text.
    super::alias::add(db, &super::alias::New { subject: ME, text: &a, target: &format!("person:{into}"), source: super::alias::FROM_SENDER, status: "confirmed", now_ms })?;
    db.exec("DELETE FROM smr_person WHERE id = ?", &[from.into()])?;
    drop_pages(db, from)?;
    enrich::queue(db, ME, now_ms)?;
    Ok(true)
}
fn name_of(db: &mut dyn Db, id: &str) -> Result<Option<String>> {
    Ok(db.query("SELECT name FROM smr_person WHERE id = ?", &[id.into()])?.first().and_then(|r| r.first()).and_then(Sql::text).map(str::to_string))
}

/// One note, one chat message or one document part becomes a brain event, and the cycle is queued. `sender` is a person id
/// ([`ME`] for the owner, another from [`map_sender`] for someone else's message). Idempotent by `note_key`.
#[allow(clippy::too_many_arguments)]
pub fn ingest(db: &mut dyn Db, note_key: &str, text: &str, at_ms: i64, section: &str, sender: &str, thread: &str, now_ms: i64) -> Result<bool> {
    ingest_as(db, &format!("ev:{note_key}"), note_key, text, at_ms, section, sender, thread, now_ms)
}

/// [`ingest`] with the event's own key: several events (one per speaker turn) can rest on one note (a window of a chat).
#[allow(clippy::too_many_arguments)]
pub fn ingest_as(db: &mut dyn Db, event_key: &str, note_key: &str, text: &str, at_ms: i64, section: &str, sender: &str, thread: &str, now_ms: i64) -> Result<bool> {
    write_event(db, ME, event_key, note_key, text, at_ms, section, sender, thread, now_ms)
}

/// [`ingest`] for a note that is `subject`'s ([`ME`]: the owner's own). The event carries that subject; the owner's cycle reads
/// only the owner's events, so nothing is derived from another subject's note.
#[allow(clippy::too_many_arguments)]
pub fn ingest_about(db: &mut dyn Db, subject: &str, note_key: &str, text: &str, at_ms: i64, section: &str, now_ms: i64) -> Result<bool> {
    let subject = if subject.is_empty() { ME } else { subject };
    write_event(db, subject, &format!("ev:{note_key}"), note_key, text, at_ms, section, ME, ME, now_ms)
}

#[allow(clippy::too_many_arguments)]
fn write_event(db: &mut dyn Db, subject: &str, event_key: &str, note_key: &str, text: &str, at_ms: i64, section: &str, sender: &str, thread: &str, now_ms: i64) -> Result<bool> {
    let from = if sender.is_empty() { ME } else { sender };
    let who = [Who { address: from, node: from }];
    let (_, fresh) = events::write(
        db,
        &Event {
            key: event_key,
            subject,
            section,
            channel: Channel::Chat,
            thread,
            direction: if from == ME { Direction::Out } else { Direction::In },
            at_ms,
            from,
            to: &[],
            cc: &[],
            people: &who,
            title: "",
            body: text,
            headers: Headers::default(),
            note: note_key,
        },
    )?;
    if fresh {
        enrich::queue(db, ME, now_ms)?;
    }
    Ok(fresh)
}

/// One bounded step of the cycle for the owner called `owner_name`, over the people on record. `model`: the chat model's
/// id when the host may use one (the model phases then wait for the host's [`super::ask`] calls), or `None`.
pub fn step(db: &mut dyn Db, owner_name: &str, now_ms: i64, model: Option<&str>) -> Result<crate::json::Value> {
    let ppl = people(db)?;
    let contacts: Vec<(&str, &str)> = ppl.iter().map(|(i, n)| (i.as_str(), n.as_str())).collect();
    let names = Names { subject: ME, subject_name: owner_name, contacts: &contacts };
    enrich::step_with(db, &names, now_ms, model)
}

/// Up to `most` consecutive units of model work (the next batches of one phase), for a host that sends them together: the replies
/// are then given to [`apply_next`] one at a time, in order, each applied to the unit that is next at that point.
pub fn next_asks(db: &mut dyn Db, owner_name: &str, now_ms: i64, model: &str, most: usize) -> Result<Vec<super::ask::Ask>> {
    let ppl = people(db)?;
    let contacts: Vec<(&str, &str)> = ppl.iter().map(|(i, n)| (i.as_str(), n.as_str())).collect();
    let names = Names { subject: ME, subject_name: owner_name, contacts: &contacts };
    let Some(first) = super::ask::next_ask(db, &names, now_ms, model)? else { return Ok(Vec::new()) };
    let mut out = super::ask::asks_after(db, &names, now_ms, model, &first, most.saturating_sub(1))?;
    out.insert(0, first);
    Ok(out)
}

/// The next unit of model work over the people on record (see [`super::ask::next_ask`]); nothing is held between this and
/// [`apply_next`].
pub fn next_ask(db: &mut dyn Db, owner_name: &str, now_ms: i64, model: &str) -> Result<Option<super::ask::Ask>> {
    let ppl = people(db)?;
    let contacts: Vec<(&str, &str)> = ppl.iter().map(|(i, n)| (i.as_str(), n.as_str())).collect();
    super::ask::next_ask(db, &Names { subject: ME, subject_name: owner_name, contacts: &contacts }, now_ms, model)
}

/// Applies a reply (`None`: the call failed) to the unit [`next_ask`] gives at this cursor. Returns the rows written.
pub fn apply_next(db: &mut dyn Db, owner_name: &str, now_ms: i64, model: &str, reply: Option<&str>) -> Result<i64> {
    apply_next_with(db, owner_name, now_ms, model, reply, true)
}

/// [`apply_next`]; with `ops` off a reply's update, delete and none are read as add.
pub fn apply_next_with(db: &mut dyn Db, owner_name: &str, now_ms: i64, model: &str, reply: Option<&str>, ops: bool) -> Result<i64> {
    let ppl = people(db)?;
    let contacts: Vec<(&str, &str)> = ppl.iter().map(|(i, n)| (i.as_str(), n.as_str())).collect();
    let names = Names { subject: ME, subject_name: owner_name, contacts: &contacts };
    let Some(mut ask) = super::ask::next_ask(db, &names, now_ms, model)? else { return Ok(0) };
    ask.ops = ops;
    Ok(super::ask::apply(db, &names, &ask, reply, model, now_ms)?.written)
}

// ---- chat import --------------------------------------------------------------------------------------------------

/// Messages one [`import_chat`] call takes (a Durable Object request has a CPU budget); the report says where to go on.
pub const IMPORT_BATCH: usize = 500;

/// What an import did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub messages: usize,
    /// Notes written new (one per stored unit: a message, a window of messages or a session part).
    pub added: usize,
    /// Units this call stored or found already stored.
    pub units: usize,
    pub people: usize,
    /// Messages longer than the store's note limit, kept up to it (ending with " [cut]").
    pub truncated: usize,
    /// The line to start the next call from, when the file has more messages (`None`: done).
    pub next_line: Option<u32>,
    /// The file could not tell its date order: the question to put to the owner (then call again with `order`).
    pub question: Option<String>,
}

/// What one stored note holds when a chat is imported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Unit {
    /// One note per message (today's behaviour, now with the speaker's name and the date in the text).
    #[default]
    Message,
    /// `window` consecutive messages of one session per note, `overlap` of them shared with the next note.
    Window,
    /// A whole session per note (split only where the note limit makes it).
    Session,
}
impl Unit {
    pub fn parse(s: &str) -> Option<Unit> {
        match s.trim().to_ascii_lowercase().as_str() {
            "message" => Some(Unit::Message),
            "window" => Some(Unit::Window),
            "session" => Some(Unit::Session),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self { Unit::Message => "message", Unit::Window => "window", Unit::Session => "session" }
    }
}

/// How an import groups messages into notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportOpts {
    pub unit: Unit,
    /// Messages per note for [`Unit::Window`] (1 to 50).
    pub window: usize,
    /// Messages a window shares with the one before it (0 to `window - 1`).
    pub overlap: usize,
    /// A silence this long between two messages starts a new session (minutes).
    pub gap_min: i64,
}
impl Default for ImportOpts {
    fn default() -> Self {
        ImportOpts { unit: Unit::Message, window: 5, overlap: 0, gap_min: 120 }
    }
}

/// One message ready to store: sender's name as written, the cut text, its line and local time.
struct Turn<'a> {
    line: u32,
    ms: i64,
    name: &'a str,
    text: String,
    sender: &'a str,
    cut: bool,
}

fn date_of(local_ms: i64) -> String {
    crate::time::iso_date(local_ms.div_euclid(86_400_000))
}

/// [`import_chat_with`] with the default grouping (one note per message).
#[allow(clippy::too_many_arguments)]
pub fn import_chat(
    db: &mut dyn Db,
    cfg: &crate::store::Config,
    text: &str,
    me: &str,
    order: Option<crate::wa::parse::DateOrder>,
    from_line: u32,
    section: &str,
    now_ms: i64,
) -> Result<Imported> {
    import_chat_with(db, cfg, text, me, order, from_line, section, now_ms, &ImportOpts::default())
}

/// Imports a WhatsApp export (the library's own parser: `wa::parse`) into a self-store, by name ([`map_sender`]); `me` is the
/// exporter's own name in the file (their messages are the owner's). Every stored note reads `[YYYY-MM-DD] Name: message` (a window or
/// session: the date once, then one `Name: message` line per message), so a question about a person finds what that person said;
/// the note's time is that of its first message, and each message is also a brain event from its sender (the speakers of a note).
/// Windows and sessions never cross a gap of `opts.gap_min` minutes. The export's system lines, deleted and media-only messages
/// are skipped. Idempotent: a note's key is the file's digest, the grouping (unit, window, overlap, gap) and the line of its
/// first message, so sending the file again with the same grouping adds nothing, and another grouping is another import.
/// At most [`IMPORT_BATCH`] messages from `from_line`, ending at a note boundary; `Imported::next_line` says where to go
/// on. `order`: the answer to a date-order question, if one was asked.
#[allow(clippy::too_many_arguments)]
pub fn import_chat_with(
    db: &mut dyn Db,
    cfg: &crate::store::Config,
    text: &str,
    me: &str,
    order: Option<crate::wa::parse::DateOrder>,
    from_line: u32,
    section: &str,
    now_ms: i64,
    opts: &ImportOpts,
) -> Result<Imported> {
    use crate::wa::parse::{self, MsgKind, Parsed};
    let export = match parse::parse(text, parse::Options { order, locale_hint: None }) {
        Ok(Parsed::Ready(e)) => e,
        Ok(Parsed::Ask(q)) => return Ok(Imported { question: Some(q.text), ..Imported::default() }),
        Err(_) => return Err(MemoryError("That does not look like a WhatsApp chat export (no messages found)".into())),
    };
    let digest = crate::wa::hex(&export.digest);
    let tag = &digest[..12];
    let mut out = Imported::default();
    let before = people(db)?.len();
    let me = me.trim().to_lowercase();
    if !me.is_empty() {
        db.exec("INSERT INTO smr_meta(k, v) VALUES('owner_name', ?1) ON CONFLICT(k) DO UPDATE SET v = excluded.v WHERE v != excluded.v", &[super::withdraw::squash(&me).as_str().into()])?;
    }
    let max = if cfg.max_body > 0 { cfg.max_body } else { usize::MAX };
    // Every message of the file, so that units (and their keys) do not depend on where a call starts.
    let mut turns: Vec<Turn> = Vec::new();
    for m in &export.messages {
        let full = m.text.trim();
        let Some(sender) = m.sender.as_deref().filter(|_| matches!(m.kind, MsgKind::Text | MsgKind::Media) && !full.is_empty()) else { continue };
        let name = sender.trim();
        // The prefix is "[YYYY-MM-DD] Name: ": a message keeps the room that is left under the note limit.
        let room = max.saturating_sub(name.len() + 16).max(16);
        let text = if full.len() > room {
            let mut end = room.saturating_sub(6);
            while !full.is_char_boundary(end) {
                end -= 1;
            }
            format!("{} [cut]", &full[..end])
        } else {
            full.to_string()
        };
        let cut = full.len() > room;
        turns.push(Turn { line: m.line, ms: m.local_ms, name, text, sender, cut });
    }
    // Units: runs of turn indexes, each with the first turn of the group it was cut from (itself when it was not cut).
    let gap = opts.gap_min.max(1) * 60_000;
    let mut runs: Vec<Vec<usize>> = Vec::new();
    let mut i = 0;
    while i < turns.len() {
        let mut end = i + 1; // the session [i, end)
        while end < turns.len() && turns[end].ms - turns[end - 1].ms <= gap {
            end += 1;
        }
        match opts.unit {
            Unit::Message => runs.extend((i..end).map(|k| vec![k])),
            Unit::Window => {
                let w = opts.window.clamp(1, 50);
                let stride = w - opts.overlap.min(w - 1);
                let mut s = i;
                while s < end {
                    let e = (s + w).min(end);
                    runs.push((s..e).collect());
                    if e == end {
                        break;
                    }
                    s += stride;
                }
            }
            Unit::Session => {
                // One note per session, cut between messages where the note limit makes it.
                let mut cur: Vec<usize> = Vec::new();
                let mut size = 0usize;
                #[allow(clippy::needless_range_loop)]
                for k in i..end {
                    let add = turns[k].name.len() + turns[k].text.len() + 3;
                    if !cur.is_empty() && size + add + 16 > max {
                        runs.push(core::mem::take(&mut cur));
                        size = 0;
                    }
                    size += add;
                    cur.push(k);
                }
                runs.push(cur);
            }
        }
        i = end;
    }
    // A run whose joined text is over the note limit is cut between messages (one message alone always fits: it was cut above).
    let mut units: Vec<(usize, Vec<usize>)> = Vec::new();
    for run in runs {
        let head = run[0];
        let mut cur: Vec<usize> = Vec::new();
        // "[YYYY-MM-DD] ", then "Name: message" lines joined by newlines (the last line has none).
        let mut size = date_of(turns[head].ms).len() + 2;
        for k in run {
            let line = turns[k].name.len() + 2 + turns[k].text.len() + 1;
            if !cur.is_empty() && size + line > max {
                units.push((head, core::mem::take(&mut cur)));
                size = date_of(turns[head].ms).len() + 2;
            }
            size += line;
            cur.push(k);
        }
        units.push((head, cur));
    }
    let legacy = opts.unit == Unit::Message;
    let mut counted = 0usize;
    for (head, u) in units.iter().filter(|(head, _)| turns[*head].line >= from_line) {
        // A batch ends between groups, never between the parts of one cut window (the next window can start before a later part).
        let whole = opts.unit != Unit::Window || u[0] == *head;
        if out.messages >= IMPORT_BATCH && whole {
            out.next_line = Some(turns[*head].line);
            break;
        }
        // A message is counted once, even where windows overlap.
        let seen = counted;
        for &k in u.iter().filter(|&&k| k >= seen) {
            out.messages += 1;
            out.truncated += turns[k].cut as usize;
            counted = k + 1;
        }
        let first = &turns[u[0]];
        let mut body = format!("[{}] ", date_of(turns[*head].ms));
        let header = body.len();
        for (n, &k) in u.iter().enumerate() {
            if n > 0 {
                body.push('\n');
            }
            body.push_str(turns[k].name);
            body.push_str(": ");
            body.push_str(&turns[k].text);
        }
        // The key says how the messages were grouped, so the same file imported with another grouping is another import and
        // never meets this one's keys. The first part keeps the group's key; a later part of a cut window adds its own first
        // line, so it cannot meet the key of an overlapping window. A session's parts never overlap: each is keyed by its first line.
        let group_line = turns[*head].line;
        let (key, earlier) = match opts.unit {
            Unit::Message => (format!("wa/{tag}/{}", first.line), None),
            Unit::Window => {
                let w = opts.window.clamp(1, 50);
                let how = format!("w{w}.{}.{}", opts.overlap.min(w - 1), opts.gap_min.max(1));
                if u[0] != *head {
                    (format!("wa/{tag}/{how}/{group_line}.{}", first.line), Some(format!("wa/{tag}/w{group_line}.{}", first.line)))
                } else {
                    (format!("wa/{tag}/{how}/{}", first.line), Some(format!("wa/{tag}/w{}", first.line)))
                }
            }
            Unit::Session => (format!("wa/{tag}/s{}/{}", opts.gap_min.max(1), first.line), Some(format!("wa/{tag}/s{}", first.line))),
        };
        out.units += 1;
        // A store that took this file before names were kept holds the bare message under this key: that is the same import.
        // Likewise a session part stored with its own date in the header: the same lines are the same note. Older keys did not
        // say the grouping: a note under one is this note only when its lines are the same.
        let same = |it: &crate::store::Item| if legacy { it.body == first.text || it.body.get(header..) == body.get(header..) } else { it.body.get(header..) == body.get(header..) };
        let mut key = key;
        let mut old = crate::store::get(db, &key)?;
        if old.is_none()
            && let Some(k) = earlier
            && let Some(it) = crate::store::get(db, &k)?.filter(|it| same(it))
        {
            (key, old) = (k, Some(it));
        }
        // A note the owner forgot is not brought back by sending the file again, and nothing is read from its lines.
        if old.as_ref().is_some_and(|it| it.state == crate::store::State::Forgotten) {
            continue;
        }
        let new = if old.as_ref().is_some_and(same) {
            false
        } else {
            crate::store::write(db, cfg, crate::store::Note { key: &key, subject: "", section, kind: "chat_message", body: &body, at_ms: first.ms }, None)?.new
        };
        if new {
            out.added += 1;
        }
        for &k in u {
            let t = &turns[k];
            let who = if !me.is_empty() && t.sender.trim().to_lowercase() == me { ME.to_string() } else { map_sender(db, t.sender).unwrap_or_else(|_| "p-someone".to_string()) };
            let ev = format!("ev:wa/{tag}/{}", t.line);
            ingest_as(db, &ev, &key, &t.text, t.ms, section, &who, &format!("wa:{tag}"), now_ms)?;
        }
    }
    out.people = people(db)?.len().saturating_sub(before);
    Ok(out)
}
