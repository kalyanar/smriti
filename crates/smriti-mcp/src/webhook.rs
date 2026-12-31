//! The delete notification (docs/DELETE-WEBHOOK.md): what is sent, how it is batched, and the small outbox that keeps an event
//! whose delivery failed. No I/O and no clock of its own: the host sends the request (it knows its transport and secret) and
//! calls these with the [`Db`] and [`Env`] it already has.
//!
//! The body, byte for byte:
//! `{"id":"<unique event id>","at":<unix seconds>,"event":"note.deleted","notes":[{"kind":"..","subject":"..","key":".."}]}`
//! (`note.updated` has the same shape: sent when a note's text changed, naming the note, never its text.)
//! with at most [`BATCH`] notes. The host signs the raw body: header `X-Smriti-Signature: sha256=<hex HMAC-SHA256>`.
//!
//! The outbox is the table `smr_webhook_outbox`, made on the first failed delivery (a store whose endpoint always answers never
//! has it). It is `WITHOUT ROWID`, keyed by (time, id), so one event is one stored row and no index row. It holds at most
//! [`OUTBOX_MAX`] events; when full, the oldest are dropped and counted in `dropped`.
use crate::{Env, NoteRef};
use smriti_memory::{Db, MemoryError, Sql};
use serde_json::json;

/// Notes in one event.
pub const BATCH: usize = 100;
/// Events kept for a later retry.
pub const OUTBOX_MAX: usize = 1000;
/// The most notes one erase reports: [`OUTBOX_MAX`] full events. A larger store is erased all the same; the receiver
/// should read the event name as "at least these".
pub const MAX_ERASE_NOTES: usize = OUTBOX_MAX * BATCH;
const TABLE: &str = "smr_webhook_outbox";
const FIRST_RETRY_MS: i64 = 30_000;
const LAST_RETRY_MS: i64 = 3_600_000;

/// One event ready to send: its id and the exact body to sign and post.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub id: String,
    pub body: String,
}

/// The events for `notes`, [`BATCH`] to an event, each with its own random id and the current time in seconds.
pub fn events(notes: &[NoteRef], env: &dyn Env) -> Vec<Event> {
    named("note.deleted", notes, env)
}

/// The events for what a call did: its deleted notes (`note.deleted`), then its changed notes (`note.updated`).
pub fn events_of(after: &crate::After, env: &dyn Env) -> Vec<Event> {
    let mut all = named("note.deleted", &after.deleted, env);
    all.extend(named("note.updated", &after.updated, env));
    all
}

/// The events of one kind (`event` is the name in the body) for `notes`, [`BATCH`] to an event.
pub fn named(event: &str, notes: &[NoteRef], env: &dyn Env) -> Vec<Event> {
    let at = env.now_ms().div_euclid(1000);
    notes.chunks(BATCH).map(|chunk| {
        let mut raw = [0u8; 16];
        env.random(&mut raw);
        let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        // Written by hand so the keys come in the documented order; the strings are escaped by serde_json.
        let q = |t: &str| json!(t).to_string();
        let list: Vec<String> = chunk.iter().map(|n| format!("{{\"kind\":{},\"subject\":{},\"key\":{}}}", q(&n.kind), q(&n.subject), q(&n.key))).collect();
        let body = format!("{{\"id\":{},\"at\":{at},\"event\":{},\"notes\":[{}]}}", q(&id), q(event), list.join(","));
        Event { id, body }
    }).collect()
}

/// An event waiting for another try.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    /// When it was queued (ms): with `id`, its key.
    pub queued_ms: i64,
    pub id: String,
    pub body: String,
    /// Failed tries since it was queued.
    pub tries: u32,
}

/// What the outbox holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Events waiting.
    pub waiting: usize,
    /// Events dropped, oldest first, because the outbox was full, since the store was made.
    pub dropped: u64,
}

fn make(db: &mut dyn Db) -> Result<(), MemoryError> {
    db.exec(&format!("CREATE TABLE IF NOT EXISTS {TABLE}(queued_ms INTEGER NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, tries INTEGER NOT NULL DEFAULT 0, next_ms INTEGER NOT NULL, PRIMARY KEY(queued_ms, id)) WITHOUT ROWID"), &[])?;
    Ok(())
}
fn exists(db: &mut dyn Db) -> bool {
    db.query(&format!("SELECT 1 FROM {TABLE} LIMIT 1"), &[]).is_ok()
}

/// Keeps an event whose delivery failed: one row written. Past [`OUTBOX_MAX`] the oldest are deleted and counted.
/// Row `queued_ms = -1` is the counter of dropped events (in `tries`); it is made on the first drop.
pub fn put(db: &mut dyn Db, event: &Event, now_ms: i64) -> Result<(), MemoryError> {
    make(db)?;
    db.exec(&format!("INSERT OR IGNORE INTO {TABLE}(queued_ms, id, body, tries, next_ms) VALUES(?, ?, ?, 0, ?)"),
        &[Sql::Int(now_ms), event.id.as_str().into(), event.body.as_str().into(), Sql::Int(now_ms + FIRST_RETRY_MS)])?;
    let over = db.query(&format!("SELECT queued_ms, id FROM {TABLE} WHERE queued_ms >= 0 ORDER BY queued_ms DESC, id DESC LIMIT -1 OFFSET {OUTBOX_MAX}"), &[])?;
    if over.is_empty() { return Ok(()) }
    for r in &over {
        db.exec(&format!("DELETE FROM {TABLE} WHERE queued_ms = ? AND id = ?"), &[r[0].int().unwrap_or(0).into(), r[1].text().unwrap_or("").into()])?;
    }
    db.exec(&format!("INSERT INTO {TABLE}(queued_ms, id, body, tries, next_ms) VALUES(-1, 'dropped', '', ?, 0) ON CONFLICT(queued_ms, id) DO UPDATE SET tries = tries + excluded.tries"), &[Sql::Int(over.len() as i64)])?;
    Ok(())
}

/// Up to `limit` events whose next try is due, oldest first. A store that never had a failed delivery has no table: nothing.
pub fn due(db: &mut dyn Db, now_ms: i64, limit: usize) -> Result<Vec<Pending>, MemoryError> {
    if !exists(db) { return Ok(Vec::new()) }
    let rows = db.query(&format!("SELECT queued_ms, id, body, tries FROM {TABLE} WHERE queued_ms >= 0 AND next_ms <= ? ORDER BY queued_ms, id LIMIT ?"), &[Sql::Int(now_ms), Sql::Int(limit as i64)])?;
    Ok(rows.iter().map(|r| Pending { queued_ms: r[0].int().unwrap_or(0), id: r[1].text().unwrap_or("").into(), body: r[2].text().unwrap_or("").into(), tries: r[3].int().unwrap_or(0) as u32 }).collect())
}

/// The event was delivered: its row goes.
pub fn sent(db: &mut dyn Db, p: &Pending) -> Result<(), MemoryError> {
    db.exec(&format!("DELETE FROM {TABLE} WHERE queued_ms = ? AND id = ?"), &[p.queued_ms.into(), p.id.as_str().into()])?;
    Ok(())
}

/// The try failed again: the next one is later (30 s, doubling, at most an hour).
pub fn failed(db: &mut dyn Db, p: &Pending, now_ms: i64) -> Result<(), MemoryError> {
    let wait = FIRST_RETRY_MS.saturating_mul(1i64 << (p.tries + 1).min(7)).min(LAST_RETRY_MS);
    db.exec(&format!("UPDATE {TABLE} SET tries = tries + 1, next_ms = ? WHERE queued_ms = ? AND id = ?"), &[Sql::Int(now_ms + wait), p.queued_ms.into(), p.id.as_str().into()])?;
    Ok(())
}

/// Whether anything waits (one row read), the question a host asks before deciding to retry on a request.
pub fn waiting(db: &mut dyn Db) -> Result<bool, MemoryError> {
    if !exists(db) { return Ok(false) }
    Ok(!db.query(&format!("SELECT 1 FROM {TABLE} WHERE queued_ms >= 0 LIMIT 1"), &[])?.is_empty())
}

/// The outbox's counts (for a log line or a health page).
pub fn status(db: &mut dyn Db) -> Result<Status, MemoryError> {
    if !exists(db) { return Ok(Status::default()) }
    let n = db.query(&format!("SELECT COUNT(*) FROM {TABLE} WHERE queued_ms >= 0"), &[])?;
    let d = db.query(&format!("SELECT tries FROM {TABLE} WHERE queued_ms = -1"), &[])?;
    Ok(Status { waiting: n.first().and_then(|r| r[0].int()).unwrap_or(0) as usize, dropped: d.first().and_then(|r| r[0].int()).unwrap_or(0) as u64 })
}

/// When the earliest waiting event is next due (ms), for a host that sleeps until then (the local server). `None`: nothing waits.
pub fn next_due(db: &mut dyn Db) -> Result<Option<i64>, MemoryError> {
    if !exists(db) { return Ok(None) }
    Ok(db.query(&format!("SELECT MIN(next_ms) FROM {TABLE} WHERE queued_ms >= 0"), &[])?.first().and_then(|r| r[0].int()))
}
