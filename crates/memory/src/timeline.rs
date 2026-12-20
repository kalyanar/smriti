//! Timelines: dated entries per person and per topic, each pointing at the event or note it came from.
//! A topic is a node (`topic:<id>`) that episodes of one subject of talk hang off: a meeting on 4 Oct, a
//! mail on 7 Nov. Entries are what the caller writes from connector metadata ([`record_event`] writes one
//! per participant and per topic it names); no model decides a topic here.
//!
//! The shape follows GBrain's timeline entries (`src/core/timeline-*.ts`, `extract-timeline-from-meetings.ts`;
//! MIT, Copyright (c) 2026 Garry Tan; see THIRD_PARTY_NOTICES): an entry is (entity, date, summary, source), deduplicated on all four,
//! so two meetings on one day with one summary stay two entries.
//!
//! Every read asks the caller's access check per hop: the person or topic first, then each entry's source
//! (an event's or note's brain). What is refused is not returned, and nothing behind it is read.
use crate::events::{self, Channel};
use crate::links::{End, Reach, Record, RecordKind, valid_node};
use crate::store::{self, State};
use crate::{Db, MemoryError, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const SCHEMA: [&str; 3] = [
    "CREATE TABLE IF NOT EXISTS smriti_mem_topic(id TEXT PRIMARY KEY, name TEXT NOT NULL, created_ms INTEGER NOT NULL) WITHOUT ROWID",
    "CREATE TABLE IF NOT EXISTS smriti_mem_timeline(id INTEGER PRIMARY KEY, end_ref TEXT NOT NULL, at_ms INTEGER NOT NULL, summary TEXT NOT NULL, source TEXT NOT NULL, subject TEXT NOT NULL, section TEXT NOT NULL, UNIQUE(end_ref, at_ms, summary, source))",
    "CREATE INDEX IF NOT EXISTS smriti_mem_timeline_end ON smriti_mem_timeline(end_ref, at_ms, id)",
];

fn err(text: &str) -> MemoryError {
    MemoryError(text.into())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Topic {
    pub id: String,
    pub name: String,
    pub created_ms: i64,
}

/// A topic by id.
pub fn topic(db: &mut dyn Db, id: &str) -> Result<Option<Topic>> {
    let rows = db.query(
        "SELECT id, name, created_ms FROM smriti_mem_topic WHERE id = ?",
        &[id.into()],
    )?;
    Ok(rows.first().and_then(|r| {
        Some(Topic {
            id: r.first()?.text()?.to_string(),
            name: r.get(1)?.text()?.to_string(),
            created_ms: r.get(2)?.int()?,
        })
    }))
}

/// Every topic, by id: what a planner's gazetteer is built from.
pub fn topics(db: &mut dyn Db) -> Result<Vec<Topic>> {
    let rows = db.query(
        "SELECT id, name, created_ms FROM smriti_mem_topic ORDER BY id",
        &[],
    )?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            Some(Topic {
                id: r.first()?.text()?.to_string(),
                name: r.get(1)?.text()?.to_string(),
                created_ms: r.get(2)?.int()?,
            })
        })
        .collect())
}

/// Makes a topic, or returns `false` if the id exists (its name is kept).
pub fn put_topic(db: &mut dyn Db, id: &str, name: &str, now_ms: i64) -> Result<bool> {
    if !valid_node(id) || name.trim().is_empty() || name.len() > 200 || name.contains('\n') {
        return Err(err("A topic needs a node-style id and a one-line name"));
    }
    // A host's change count is not relied on (a Durable Object's `exec` does not report one).
    if topic(db, id)?.is_some() {
        return Ok(false);
    }
    db.exec(
        "INSERT INTO smriti_mem_topic(id, name, created_ms) VALUES(?, ?, ?)",
        &[id.into(), name.into(), now_ms.into()],
    )?;
    Ok(true)
}

/// Where an entry came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source<'a> {
    Event(&'a str),
    Note(&'a str),
}
impl Source<'_> {
    fn encode(self) -> String {
        match self {
            Source::Event(k) => format!("event:{k}"),
            Source::Note(k) => format!("note:{k}"),
        }
    }
}

/// Writes one entry on a person's or a topic's timeline. The source must exist (an event, or a live
/// note); its brain (subject, section) is copied so a read can check it without the source. The same
/// (end, time, summary, source) again is the same entry (`false`).
pub fn add(
    db: &mut dyn Db,
    end: End,
    at_ms: i64,
    summary: &str,
    source: Source,
) -> Result<(i64, bool)> {
    match end {
        End::Person(id) if valid_node(id) => {}
        End::Topic(id) if topic(db, id)?.is_some() => {}
        _ => {
            return Err(err(
                "A timeline is a person's (node id) or a topic's that exists",
            ));
        }
    }
    if summary.trim().is_empty() || summary.len() > 1000 {
        return Err(err("An entry needs a short summary"));
    }
    let (subject, section) = match source {
        Source::Event(k) => {
            let e = events::get(db, k)?.ok_or_else(|| err("No such event"))?;
            (e.subject, e.section)
        }
        Source::Note(k) => match store::get(db, k)? {
            Some(item) if item.state == State::Live => (item.subject, item.section),
            _ => return Err(err("A note source must be a live note")),
        },
    };
    let (e, s) = (end.encode(), source.encode());
    let find = |db: &mut dyn Db| -> Result<Option<i64>> {
        Ok(db
            .query(
                "SELECT id FROM smriti_mem_timeline WHERE end_ref = ? AND at_ms = ? AND summary = ? AND source = ?",
                &[e.as_str().into(), at_ms.into(), summary.into(), s.as_str().into()],
            )?
            .first()
            .and_then(|r| r.first())
            .and_then(Sql::int))
    };
    if let Some(id) = find(db)? {
        return Ok((id, false));
    }
    db.exec(
        "INSERT INTO smriti_mem_timeline(end_ref, at_ms, summary, source, subject, section) VALUES(?, ?, ?, ?, ?, ?)",
        &[
            e.as_str().into(),
            at_ms.into(),
            summary.into(),
            s.as_str().into(),
            subject.as_str().into(),
            section.as_str().into(),
        ],
    )?;
    Ok((
        find(db)?.ok_or_else(|| err("Written entry not found"))?,
        true,
    ))
}

/// One entry per resolved participant (sender included) and one per topic named, at the event's time,
/// with its title as the summary. Returns how many were new.
pub fn record_event(db: &mut dyn Db, key: &str, topics: &[&str]) -> Result<usize> {
    let e = events::get(db, key)?.ok_or_else(|| err("No such event"))?;
    let summary = if e.title.is_empty() {
        String::from("(untitled)")
    } else {
        e.title.clone()
    };
    let mut nodes: Vec<&str> = Vec::new();
    for (_, n) in &e.people {
        if !n.is_empty() && !nodes.contains(&n.as_str()) {
            nodes.push(n);
        }
    }
    let mut added = 0;
    for n in nodes {
        added += add(db, End::Person(n), e.at_ms, &summary, Source::Event(key))?.1 as usize;
    }
    for t in topics {
        added += add(db, End::Topic(t), e.at_ms, &summary, Source::Event(key))?.1 as usize;
    }
    Ok(added)
}

/// A timeline entry as read.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: i64,
    pub at_ms: i64,
    pub summary: String,
    /// `event:<key>` or `note:<key>`.
    pub source: String,
    /// The event's channel and thread, for an event source.
    pub channel: Option<Channel>,
    pub thread: Option<String>,
}

type Reached = (Reach, Option<Channel>, Option<String>);
fn reach_of(
    db: &mut dyn Db,
    source: &str,
    at_ms: i64,
    subject: &str,
    section: &str,
) -> Result<Option<Reached>> {
    if let Some(k) = source.strip_prefix("event:") {
        let Some(e) = events::get(db, k)? else {
            return Ok(None);
        };
        let record = Record {
            kind: RecordKind::Event,
            key: k.to_string(),
            subject: subject.to_string(),
            section: section.to_string(),
            at_ms,
        };
        return Ok(Some((
            Reach::Record(record),
            Some(e.channel),
            Some(e.thread),
        )));
    }
    if let Some(k) = source.strip_prefix("note:") {
        return Ok(match store::get(db, k)? {
            Some(item) if item.state == State::Live => Some((Reach::Note(item), None, None)),
            _ => None,
        });
    }
    Ok(None)
}

/// Entries on `end`'s timeline in `[from_ms, to_ms)`, oldest first, of `channel` when given. `access`
/// is asked about `end` first (refused: nothing), then about each entry's source.
pub fn entries(
    db: &mut dyn Db,
    end: End,
    from_ms: i64,
    to_ms: i64,
    channel: Option<Channel>,
    access: &mut dyn FnMut(&Reach) -> bool,
    limit: usize,
) -> Result<Vec<Entry>> {
    let first = match end {
        End::Person(id) => Reach::Person(id.to_string()),
        End::Topic(id) => match topic(db, id)? {
            Some(_) => Reach::Topic(id.to_string()),
            None => return Ok(Vec::new()),
        },
        End::Note(_) => return Err(err("A timeline is a person's or a topic's")),
    };
    if !access(&first) {
        return Ok(Vec::new());
    }
    let rows = db.query(
        "SELECT id, at_ms, summary, source, subject, section FROM smriti_mem_timeline WHERE end_ref = ? AND at_ms >= ? AND at_ms < ? ORDER BY at_ms, id",
        &[end.encode().as_str().into(), from_ms.into(), to_ms.into()],
    )?;
    let mut out = Vec::new();
    for r in rows {
        let (Some(id), Some(at), Some(summary), Some(source), Some(subject), Some(section)) = (
            r.first().and_then(Sql::int),
            r.get(1).and_then(Sql::int),
            r.get(2).and_then(Sql::text),
            r.get(3).and_then(Sql::text),
            r.get(4).and_then(Sql::text),
            r.get(5).and_then(Sql::text),
        ) else {
            return Err(err("Unreadable timeline row"));
        };
        let Some((reach, ch, thread)) = reach_of(db, source, at, subject, section)? else {
            continue;
        };
        if channel.is_some() && ch != channel {
            continue;
        }
        if !access(&reach) {
            continue;
        }
        out.push(Entry {
            id,
            at_ms: at,
            summary: summary.to_string(),
            source: source.to_string(),
            channel: ch,
            thread,
        });
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

/// A topic's episodes between two times, ordered: "what did we discuss about T between dates".
pub fn episodes(
    db: &mut dyn Db,
    topic_id: &str,
    from_ms: i64,
    to_ms: i64,
    access: &mut dyn FnMut(&Reach) -> bool,
    limit: usize,
) -> Result<Vec<Entry>> {
    entries(
        db,
        End::Topic(topic_id),
        from_ms,
        to_ms,
        None,
        access,
        limit,
    )
}

/// The latest entry on a person's timeline before `before_ms` on a conversation channel (mail, meeting,
/// chat; never a skill session): "when did we last talk to P".
pub fn last_contact(
    db: &mut dyn Db,
    person: &str,
    before_ms: i64,
    access: &mut dyn FnMut(&Reach) -> bool,
) -> Result<Option<Entry>> {
    let all = entries(
        db,
        End::Person(person),
        i64::MIN,
        before_ms,
        None,
        access,
        usize::MAX,
    )?;
    Ok(all.into_iter().rev().find(|e| {
        matches!(
            e.channel,
            Some(Channel::Mail | Channel::Meeting | Channel::Chat)
        )
    }))
}

/// Two consecutive episodes of a topic with no episode between them.
#[derive(Clone, Debug, PartialEq)]
pub struct Resumed {
    pub topic: String,
    pub before: Entry,
    pub after: Entry,
    pub gap_ms: i64,
}

/// Where a topic went quiet for at least `min_gap_ms` and was picked up again, the earlier episode in
/// `[from_ms, to_ms)`: "discussed on 4 Oct and continued only on 7 Nov".
pub fn resumed(
    db: &mut dyn Db,
    topic_id: &str,
    from_ms: i64,
    to_ms: i64,
    min_gap_ms: i64,
    access: &mut dyn FnMut(&Reach) -> bool,
) -> Result<Vec<Resumed>> {
    let all = episodes(db, topic_id, i64::MIN, i64::MAX, access, usize::MAX)?;
    let mut out = Vec::new();
    for w in all.windows(2) {
        let gap = w[1].at_ms - w[0].at_ms;
        if gap >= min_gap_ms && w[0].at_ms >= from_ms && w[0].at_ms < to_ms {
            out.push(Resumed {
                topic: topic_id.to_string(),
                before: w[0].clone(),
                after: w[1].clone(),
                gap_ms: gap,
            });
        }
    }
    Ok(out)
}

/// Topics with an entry in `[from_ms, to_ms)`, by id: the start of "which topic did we discuss on D".
pub fn topics_between(db: &mut dyn Db, from_ms: i64, to_ms: i64) -> Result<Vec<String>> {
    let rows = db.query(
        "SELECT DISTINCT substr(end_ref, 7) FROM smriti_mem_timeline WHERE end_ref LIKE 'topic:%' AND at_ms >= ? AND at_ms < ? ORDER BY 1",
        &[from_ms.into(), to_ms.into()],
    )?;
    Ok(rows
        .iter()
        .filter_map(|r| r.first().and_then(Sql::text).map(str::to_string))
        .collect())
}
