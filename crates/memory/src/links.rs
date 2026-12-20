//! Typed edges between people and notes: relationship memory. The same meaning as a relations
//! `Knowledge` edge: context only, never access. Nothing here decides who may read what; a walk asks the
//! caller at every hop ([`walk`]'s `access`), which a host answers from relations.
//!
//! - A person end is the relations node id (`person:<id>`), never a free-text name, so memory links,
//!   knowledge edges and the access graph share one identity. A note end is its key (`note:<key>`).
//! - A link carries a type, a status (`proposed` until someone confirms it), the turn or episode it came from,
//!   `valid_from_ms` / `valid_until_ms`, and `superseded_by`. Add-only: superseding writes a new row and ends
//!   the old one. Only forgetting a note removes rows (its links go with it).
//! - **Links move on supersede.** When note A is superseded by B, every link of `note:A` still open then
//!   gets a new row with `note:B` in its place, and the old row ends at that time and names the new one.
//!   A walk from B now finds A's relations; a walk as of an earlier time still sees A.
//! - A topic end is a topic id (`topic:<id>`, crate::timeline): what links episodes of one subject of talk.
//! - No model extracts links: the caller inserts them.
use crate::store::{self, Item, State};
use crate::{Db, MemoryError, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

fn err(text: &str) -> MemoryError {
    MemoryError(text.into())
}

/// A relations node id: lower-case ASCII letters, digits, `_`, `-`, `.`; 1 to 64 bytes
/// (`relations::valid_id`).
pub fn valid_node(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
}
fn valid_type(s: &str) -> bool {
    valid_node(s) && s.len() <= 32
}

/// A key, section or source in a typed row (events, observations): short, and plain ASCII.
pub fn plain(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'/' | b'_' | b'-' | b'.' | b':' | b'@' | b'+' | b'=')
        })
}

/// Whether a topic exists. Topics are the `time` feature's; without it there are none.
#[cfg(feature = "time")]
fn topic_exists(db: &mut dyn Db, id: &str) -> Result<bool> {
    Ok(crate::timeline::topic(db, id)?.is_some())
}
#[cfg(not(feature = "time"))]
fn topic_exists(_: &mut dyn Db, _: &str) -> Result<bool> {
    Ok(false)
}

/// One end of a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End<'a> {
    /// A relations node id.
    Person(&'a str),
    /// A note's key.
    Note(&'a str),
    /// A topic id (crate::timeline::topic).
    Topic(&'a str),
}
impl End<'_> {
    pub fn encode(self) -> String {
        match self {
            End::Person(id) => format!("person:{id}"),
            End::Note(key) => format!("note:{key}"),
            End::Topic(id) => format!("topic:{id}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Proposed,
    Confirmed,
}
impl Status {
    fn name(self) -> &'static str {
        match self {
            Status::Proposed => "proposed",
            Status::Confirmed => "confirmed",
        }
    }
}

/// A link to write.
#[derive(Clone, Copy, Debug)]
pub struct Link<'a> {
    pub src: End<'a>,
    pub kind: &'a str,
    pub dst: End<'a>,
    pub status: Status,
    /// The turn or episode it was learned in.
    pub source: &'a str,
    pub valid_from_ms: i64,
    pub valid_until_ms: Option<i64>,
}

fn check_end(db: &mut dyn Db, end: End) -> Result<()> {
    match end {
        End::Person(id) if valid_node(id) => Ok(()),
        End::Person(_) => Err(err("A person end must be a relations node id")),
        End::Topic(id) if topic_exists(db, id)? => Ok(()),
        End::Topic(_) => Err(err("A topic end must be a topic that exists")),
        End::Note(key) => match store::get(db, key)? {
            Some(item) if item.state != State::Forgotten => Ok(()),
            _ => Err(err("A note end must be a note that is not forgotten")),
        },
    }
}
fn insert(db: &mut dyn Db, l: &Link) -> Result<i64> {
    db.exec(
        "INSERT INTO smriti_mem_link(src, type, dst, status, source, valid_from_ms, valid_until_ms) VALUES(?, ?, ?, ?, ?, ?, ?)",
        &[
            l.src.encode().as_str().into(),
            l.kind.into(),
            l.dst.encode().as_str().into(),
            l.status.name().into(),
            l.source.into(),
            l.valid_from_ms.into(),
            l.valid_until_ms.map_or(Sql::Null, Sql::Int),
        ],
    )?;
    let rows = db.query(
        "SELECT MAX(id) FROM smriti_mem_link WHERE src = ? AND type = ? AND dst = ?",
        &[
            l.src.encode().as_str().into(),
            l.kind.into(),
            l.dst.encode().as_str().into(),
        ],
    )?;
    rows.first()
        .and_then(|r| r.first())
        .and_then(Sql::int)
        .ok_or_else(|| err("Written link not found"))
}
fn validate(db: &mut dyn Db, l: &Link) -> Result<()> {
    if !valid_type(l.kind) || l.src == l.dst || l.source.is_empty() || l.source.len() > 200 {
        return Err(err("Invalid link"));
    }
    if l.valid_until_ms.is_some_and(|u| u <= l.valid_from_ms) {
        return Err(err("A link must end after it starts"));
    }
    check_end(db, l.src)?;
    check_end(db, l.dst)
}

/// Writes a link. One that is still open (not superseded) with the same ends and type is the same link:
/// its id comes back and nothing is added (`false`).
pub fn link(db: &mut dyn Db, l: Link) -> Result<(i64, bool)> {
    db_tx(db, |db| {
        validate(db, &l)?;
        let open = db.query(
            "SELECT id FROM smriti_mem_link WHERE src = ? AND type = ? AND dst = ? AND superseded_by IS NULL",
            &[l.src.encode().as_str().into(), l.kind.into(), l.dst.encode().as_str().into()],
        )?;
        if let Some(id) = open.first().and_then(|r| r.first()).and_then(Sql::int) {
            return Ok((id, false));
        }
        Ok((insert(db, &l)?, true))
    })
}

/// A proposed link confirmed (by the owner, the person, or the owner: the caller's decision).
pub fn confirm(db: &mut dyn Db, id: i64) -> Result<()> {
    db_tx(db, |db| {
        let rows = db.query(
            "SELECT status FROM smriti_mem_link WHERE id = ? AND superseded_by IS NULL",
            &[id.into()],
        )?;
        match rows.first().and_then(|r| r.first()).and_then(Sql::text) {
            Some("proposed") => {
                db.exec(
                    "UPDATE smriti_mem_link SET status = 'confirmed' WHERE id = ?",
                    &[id.into()],
                )?;
                Ok(())
            }
            _ => Err(err("Only an open proposed link can be confirmed")),
        }
    })
}

/// Replaces link `old` with `new`: `new` is written, `old` ends at `new.valid_from_ms` and names it.
pub fn supersede(db: &mut dyn Db, old: i64, new: Link) -> Result<i64> {
    db_tx(db, |db| {
        let open = db.query(
            "SELECT 1 FROM smriti_mem_link WHERE id = ? AND superseded_by IS NULL",
            &[old.into()],
        )?;
        if open.is_empty() {
            return Err(err("No open link to supersede"));
        }
        validate(db, &new)?;
        let id = insert(db, &new)?;
        db.exec(
            "UPDATE smriti_mem_link SET valid_until_ms = COALESCE(MIN(valid_until_ms, ?1), ?1), superseded_by = ?2 WHERE id = ?3",
            &[new.valid_from_ms.into(), id.into(), old.into()],
        )?;
        Ok(id)
    })
}

/// Moves the links of note `old_key` to `new_key` at `at_ms`, inside the caller's transaction (crate::store's
/// supersede). Each row with a `note:<old>` end, not superseded and not ended by `at_ms`, is copied with
/// `note:<new>` in that end (type, status, source and the other end kept; valid from the later of its own
/// start and `at_ms`, until its own end), and ends at `at_ms` naming the copy. A link between the two notes
/// themselves ends with no copy (a note is not linked to itself). Where the new note already has the same
/// open link, the old row names that one and nothing is added. Returns how many rows were ended.
pub(crate) fn move_note(db: &mut dyn Db, old_key: &str, new_key: &str, at_ms: i64) -> Result<u32> {
    let (old, new) = (End::Note(old_key).encode(), End::Note(new_key).encode());
    let rows = db.query(
        "SELECT id, src, type, dst, status, source, valid_from_ms, valid_until_ms FROM smriti_mem_link \
         WHERE (src = ?1 OR dst = ?1) AND superseded_by IS NULL AND (valid_until_ms IS NULL OR valid_until_ms > ?2) ORDER BY id",
        &[old.as_str().into(), at_ms.into()],
    )?;
    let mut moved = 0;
    for r in rows {
        let text = |at: usize| {
            r.get(at)
                .and_then(Sql::text)
                .map(str::to_string)
                .ok_or_else(|| err("Unreadable link row"))
        };
        let id = r
            .first()
            .and_then(Sql::int)
            .ok_or_else(|| err("Unreadable link row"))?;
        let (src, kind, dst) = (text(1)?, text(2)?, text(3)?);
        let (status, source) = (text(4)?, text(5)?);
        let from = r
            .get(6)
            .and_then(Sql::int)
            .ok_or_else(|| err("Unreadable link row"))?;
        let until = r.get(7).and_then(Sql::int);
        let swap = |end: &str| {
            if end == old {
                new.clone()
            } else {
                end.to_string()
            }
        };
        let (src2, dst2) = (swap(&src), swap(&dst));
        let start = from.max(at_ms);
        let successor = if src2 == dst2 {
            None
        } else {
            let open = db.query(
                "SELECT id FROM smriti_mem_link WHERE src = ? AND type = ? AND dst = ? AND superseded_by IS NULL",
                &[src2.as_str().into(), kind.as_str().into(), dst2.as_str().into()],
            )?;
            match open.first().and_then(|r| r.first()).and_then(Sql::int) {
                Some(existing) => Some(existing),
                None => {
                    db.exec(
                        "INSERT INTO smriti_mem_link(src, type, dst, status, source, valid_from_ms, valid_until_ms) VALUES(?, ?, ?, ?, ?, ?, ?)",
                        &[
                            src2.as_str().into(),
                            kind.as_str().into(),
                            dst2.as_str().into(),
                            status.as_str().into(),
                            source.as_str().into(),
                            start.into(),
                            until.map_or(Sql::Null, Sql::Int),
                        ],
                    )?;
                    db.query(
                        "SELECT MAX(id) FROM smriti_mem_link WHERE src = ? AND type = ? AND dst = ?",
                        &[
                            src2.as_str().into(),
                            kind.as_str().into(),
                            dst2.as_str().into(),
                        ],
                    )?
                    .first()
                    .and_then(|r| r.first())
                    .and_then(Sql::int)
                }
            }
        };
        // Ends at `at_ms`; a link that had not started by then ends where it starts (never valid with the
        // old note).
        db.exec(
            "UPDATE smriti_mem_link SET valid_until_ms = ?, superseded_by = ? WHERE id = ?",
            &[
                start.into(),
                successor.map_or(Sql::Null, Sql::Int),
                id.into(),
            ],
        )?;
        moved += 1;
    }
    Ok(moved)
}

fn db_tx<T>(db: &mut dyn Db, mut work: impl FnMut(&mut dyn Db) -> Result<T>) -> Result<T> {
    let mut out = None;
    db.transaction(&mut |db| {
        out = Some(work(db)?);
        Ok(())
    })?;
    out.ok_or_else(|| err("The transaction did not run"))
}

/// What a walk or a time query reaches, as the access check sees it.
#[derive(Clone, Debug, PartialEq)]
pub enum Reach {
    Person(String),
    Note(Item),
    /// A topic node: its name only, never its episodes.
    Topic(String),
    /// An event or an observation: whose brain holds it, and which section.
    Record(Record),
}
/// The extension record kind a due-loop carries, so one access rule covers the loop and the rows behind it.
pub const DUE_RECORD: &str = "due";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordKind {
    Event,
    Observation,
    /// A row of an extension's own table (its name), as the extension's access checks see it.
    Extension(&'static str),
}
/// A typed row behind a brain, as the access check sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub kind: RecordKind,
    pub key: String,
    /// The relations node id whose brain holds it; empty for the tenant's own.
    pub subject: String,
    pub section: String,
    pub at_ms: i64,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Reached {
    pub reach: Reach,
    pub depth: u32,
    /// The type of the link it was reached by.
    pub via: String,
}

/// Everything within `depth` (1 or 2) links of `start`, either direction, nearest first and then in id
/// order, **as of `now_ms`**. A link counts when it is valid at `now_ms` (a superseded link ended when its
/// successor began, so it counts only before then) and confirmed (or proposed too, with `proposed`). A
/// note counts when it was live at `now_ms`: live now, or superseded after `now_ms`. **`access` is asked
/// at every hop**: what it refuses is neither returned nor walked through, so a walk from one person cannot
/// reach content behind a brain the asker cannot read. Forgotten notes are skipped the same way. At most
/// `limit`.
pub fn walk(
    db: &mut dyn Db,
    start: End,
    depth: u32,
    now_ms: i64,
    proposed: bool,
    access: &mut dyn FnMut(&Reach) -> bool,
    limit: usize,
) -> Result<Vec<Reached>> {
    if !(1..=2).contains(&depth) {
        return Err(err("A walk is one or two links"));
    }
    let mut seen: Vec<String> = alloc::vec![start.encode()];
    let mut frontier: Vec<String> = seen.clone();
    let mut out = Vec::new();
    let status = if proposed {
        "('confirmed','proposed')"
    } else {
        "('confirmed')"
    };
    for hop in 1..=depth {
        let mut next = Vec::new();
        for from in &frontier {
            let rows = db.query(
                &format!(
                    "SELECT id, dst, type FROM smriti_mem_link WHERE src = ?1 AND status IN {status} AND valid_from_ms <= ?2 AND (valid_until_ms IS NULL OR valid_until_ms > ?2) \
                     UNION ALL SELECT id, src, type FROM smriti_mem_link WHERE dst = ?1 AND status IN {status} AND valid_from_ms <= ?2 AND (valid_until_ms IS NULL OR valid_until_ms > ?2) \
                     ORDER BY 1"
                ),
                &[from.as_str().into(), now_ms.into()],
            )?;
            for row in rows {
                let (Some(end), Some(via)) = (
                    row.get(1).and_then(Sql::text),
                    row.get(2).and_then(Sql::text),
                ) else {
                    return Err(err("Unreadable link row"));
                };
                if seen.iter().any(|s| s == end) {
                    continue;
                }
                seen.push(end.to_string());
                let reach = if let Some(id) = end.strip_prefix("person:") {
                    Reach::Person(id.to_string())
                } else if let Some(key) = end.strip_prefix("note:") {
                    match store::get(db, key)? {
                        Some(item)
                            if item.state == State::Live
                                || (item.state == State::Superseded
                                    && item.valid_to_ms.is_some_and(|t| t > now_ms)) =>
                        {
                            Reach::Note(item)
                        }
                        _ => continue,
                    }
                } else if let Some(id) = end.strip_prefix("topic:") {
                    if !topic_exists(db, id)? {
                        continue;
                    }
                    Reach::Topic(id.to_string())
                } else {
                    continue;
                };
                if !access(&reach) {
                    continue;
                }
                next.push(end.to_string());
                if out.len() < limit {
                    out.push(Reached {
                        reach,
                        depth: hop,
                        via: via.to_string(),
                    });
                }
            }
        }
        frontier = next;
    }
    Ok(out)
}
