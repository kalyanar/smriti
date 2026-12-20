//! Events: typed rows of who wrote to whom, when, on which channel and thread. A caller writes them from a
//! connector's metadata (mail headers, a calendar entry, a chat message, a skill session); no model reads
//! anything here. The body is read once, at write time, for the two facts the loop rules need (does it ask
//! a question outside a link; is it only an acknowledgement) and a 200-character quote for evidence; the
//! body itself is not stored here (the caller may keep it as a note, named by `note`).
//!
//! Participants are relations node ids beside the raw addresses they were resolved from, so a loop
//! or a timeline names the same person the access graph does, and an unresolved address stays an address.
use crate::links::{Record, RecordKind, plain, valid_node};
use crate::{Db, MemoryError, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const SCHEMA: [&str; 3] = [
    "CREATE TABLE IF NOT EXISTS smriti_mem_event(id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, subject TEXT NOT NULL, section TEXT NOT NULL, channel TEXT NOT NULL, thread TEXT NOT NULL, direction TEXT NOT NULL, at_ms INTEGER NOT NULL, from_addr TEXT NOT NULL, to_addrs TEXT NOT NULL, cc_addrs TEXT NOT NULL, people TEXT NOT NULL, title TEXT NOT NULL, quote TEXT NOT NULL, flags INTEGER NOT NULL, precedence TEXT NOT NULL, reply_to TEXT NOT NULL, calendar_method TEXT, labels TEXT NOT NULL, note TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS smriti_mem_event_thread ON smriti_mem_event(thread, at_ms, id)",
    "CREATE INDEX IF NOT EXISTS smriti_mem_event_at ON smriti_mem_event(at_ms, id)",
];

const ASKS: i64 = 1;
const ACK_ONLY: i64 = 2;
const LIST_UNSUBSCRIBE: i64 = 4;
const LIST_ID: i64 = 8;
const AUTO_SUBMITTED: i64 = 16;
const QUOTE: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Mail,
    Meeting,
    Chat,
    SkillSession,
}
impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Channel::Mail => "mail",
            Channel::Meeting => "meeting",
            Channel::Chat => "chat",
            Channel::SkillSession => "skill-session",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "mail" => Channel::Mail,
            "meeting" => Channel::Meeting,
            "chat" => Channel::Chat,
            "skill-session" => Channel::SkillSession,
            _ => return None,
        })
    }
}

/// From the tenant's side: `In` was written to us, `Out` by us (a mail in Sent).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    In,
    Out,
}
impl Direction {
    pub fn name(self) -> &'static str {
        match self {
            Direction::In => "in",
            Direction::Out => "out",
        }
    }
}

/// One participant: the address as the connector saw it and the node id it resolved to (empty if none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Who<'a> {
    pub address: &'a str,
    pub node: &'a str,
}

/// Header facts the loop rules read. Defaults are a plain human message.
#[derive(Clone, Copy, Debug, Default)]
pub struct Headers<'a> {
    pub list_unsubscribe: bool,
    pub list_id: bool,
    /// `Precedence:` as sent, lower-case.
    pub precedence: &'a str,
    pub reply_to: &'a [&'a str],
    /// RFC 3834 `Auto-Submitted` other than `no`.
    pub auto_submitted: bool,
    /// The iCalendar METHOD of a `text/calendar` part: `None` when there was none, `Some("")` when an
    /// .ics-like part had no METHOD (a person attaching a file, not Calendar's own mail).
    pub calendar_method: Option<&'a str>,
    /// The provider's labels or categories (`CATEGORY_PROMOTIONS`).
    pub labels: &'a [&'a str],
}

/// An event to write.
#[derive(Clone, Copy, Debug)]
pub struct Event<'a> {
    /// The caller's id for it (a message id), so a retried write is the same event.
    pub key: &'a str,
    /// The node id whose brain holds it; empty for the tenant's own.
    pub subject: &'a str,
    pub section: &'a str,
    pub channel: Channel,
    pub thread: &'a str,
    pub direction: Direction,
    pub at_ms: i64,
    pub from: &'a str,
    pub to: &'a [&'a str],
    pub cc: &'a [&'a str],
    /// Everyone resolved, sender included.
    pub people: &'a [Who<'a>],
    /// A mail's subject line, a meeting's title.
    pub title: &'a str,
    /// Read for the facts and the quote; not stored.
    pub body: &'a str,
    pub headers: Headers<'a>,
    /// The note that holds the content, if the caller wrote one.
    pub note: &'a str,
}

/// An event as stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Stored {
    pub id: i64,
    pub key: String,
    pub subject: String,
    pub section: String,
    pub channel: Channel,
    pub thread: String,
    pub direction: Direction,
    pub at_ms: i64,
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    /// (address, node id) pairs; node empty when unresolved.
    pub people: Vec<(String, String)>,
    pub title: String,
    pub quote: String,
    /// It asks for a reply or an action ([`asks_for_reply`]), judged when written.
    pub asks: bool,
    pub ack_only: bool,
    pub list_unsubscribe: bool,
    pub list_id: bool,
    pub auto_submitted: bool,
    pub precedence: String,
    pub reply_to: Vec<String>,
    pub calendar_method: Option<String>,
    pub labels: Vec<String>,
    pub note: String,
}
impl Stored {
    /// The node an address resolved to in this event, if any.
    pub fn node_of(&self, address: &str) -> Option<&str> {
        self.people
            .iter()
            .find(|(a, n)| a == address && !n.is_empty())
            .map(|(_, n)| n.as_str())
    }
    pub fn record(&self) -> Record {
        Record {
            kind: RecordKind::Event,
            key: self.key.clone(),
            subject: self.subject.clone(),
            section: self.section.clone(),
            at_ms: self.at_ms,
        }
    }
}

fn err(text: &str) -> MemoryError {
    MemoryError(text.into())
}
fn address_ok(a: &str) -> bool {
    a.len() <= 254 && !a.chars().any(|c| c.is_whitespace() || c.is_control())
}
fn one_line(s: &str, max: usize) -> bool {
    s.len() <= max && !s.contains(['\n', '\r', '\t'])
}
fn lower(a: &str) -> String {
    a.trim().to_lowercase()
}
fn join(list: &[String]) -> String {
    list.join("\n")
}
fn split(s: &str) -> Vec<String> {
    if s.is_empty() {
        Vec::new()
    } else {
        s.split('\n').map(str::to_string).collect()
    }
}

// ---- the facts read from a body (ported from GBrain, MIT; see THIRD_PARTY_NOTICES) -------------------------------------

/// A question mark outside any link (`https://…?id=42` asks nothing).
pub fn asks_question(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let b = lower.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let rest = &b[i..];
        if boundary
            && (rest.starts_with(b"http://")
                || rest.starts_with(b"https://")
                || rest.starts_with(b"www."))
        {
            while i < b.len() && !b[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }
        if b[i] == b'?' {
            return true;
        }
        i += 1;
    }
    false
}

/// Phrases that ask the reader to reply or act without a question mark ("Let me know by Friday",
/// "Can you send the file."). English only, matched on word boundaries outside links.
const REQUEST_PHRASES: [&str; 29] = [
    "can you",
    "could you",
    "would you",
    "will you",
    "can we",
    "could we",
    "let me know",
    "let us know",
    "lmk",
    "get back to me",
    "get back to us",
    "kindly",
    "need you to",
    "i'd appreciate",
    "i would appreciate",
    "would appreciate it if",
    "your thoughts",
    "any thoughts",
    "send me",
    "send us",
    "rsvp",
    "please advise",
    "awaiting your",
    "waiting for your",
    "waiting on your",
    "look forward to hearing",
    "looking forward to hearing",
    "do you mind",
    "please",
];

/// "Please" that only points at something (an FYI), so asks nothing by itself.
const FYI_PLEASE: [&str; 8] = [
    "please find",
    "please see attached",
    "please see the attached",
    "please see below",
    "please note",
    "please ignore",
    "please disregard",
    "please be advised",
];

/// The writer says no reply is wanted; overrides a request phrase (not a question mark).
const NO_REPLY: [&str; 7] = [
    "no need to reply",
    "no need to respond",
    "no reply needed",
    "no response needed",
    "no reply necessary",
    "no action needed",
    "no action required",
];

/// The text in lower case with links dropped, so words inside a URL never count.
fn without_links(text: &str) -> String {
    let mut out = String::new();
    for w in text.split_whitespace() {
        let w = w.to_lowercase();
        if w.starts_with("http://") || w.starts_with("https://") || w.starts_with("www.") {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&w);
    }
    out
}

/// How often `p` occurs in `t` as whole words.
fn phrase_count(t: &str, p: &str) -> usize {
    let b = t.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'\'';
    t.match_indices(p)
        .filter(|(i, _)| {
            let end = i + p.len();
            (*i == 0 || !word(b[i - 1])) && (end == b.len() || !word(b[end]))
        })
        .count()
}

/// Whether a message asks the reader for a reply or an action: a question outside a link, or a request
/// phrase ("Let me know by Friday", "Could you send the deck.", "Please confirm") that is not only a pointer
/// ("Please find attached", "Please note") and not cancelled ("no need to reply").
///
/// The standard approach for this decision is a trained classifier: email speech acts (Cohen, Carvalho
/// and Mitchell 2004: request, propose, commit, deliver), request-for-action detection (Lampert, Dale and
/// Paris 2010) and reply prediction on enterprise mail (Yang et al., SIGIR 2017). This rule set is the
/// stand-in; a small multilingual encoder with a two-way head (needs reply / not), trained on public
/// request-labelled Enron sentences and calibrated, replaces it behind this same function, at write time.
pub fn asks_for_reply(text: &str) -> bool {
    if asks_question(text) {
        return true;
    }
    let t = without_links(text);
    if NO_REPLY.iter().any(|p| phrase_count(&t, p) > 0) {
        return false;
    }
    let pointers: usize = FYI_PLEASE.iter().map(|p| phrase_count(&t, p)).sum();
    REQUEST_PHRASES.iter().any(|p| match *p {
        "please" => phrase_count(&t, p) > pointers,
        _ => phrase_count(&t, p) > 0,
    })
}

const ACK_PHRASES: [&str; 15] = [
    "thanks",
    "thank you",
    "thx",
    "ty",
    "many thanks",
    "thanks so much",
    "thank you so much",
    "got it",
    "noted",
    "received",
    "ack",
    "ok",
    "okay",
    "sounds good",
    "cheers",
];

/// The text without a trailing sign-off name: `, Bob!` or ` - Bob`.
fn without_sign_off(t: &str) -> Option<&str> {
    let chars: Vec<(usize, char)> = t.char_indices().collect();
    let mut i = chars.len();
    while i > 0 && matches!(chars[i - 1].1, '!' | '.') || i > 0 && chars[i - 1].1.is_whitespace() {
        i -= 1;
    }
    let mut j = i;
    while j > 0 && (chars[j - 1].1.is_lowercase() || chars[j - 1].1 == '.') && i - j < 20 {
        j -= 1;
    }
    if i - j > 19 || j == 0 || !chars[j - 1].1.is_uppercase() {
        return None;
    }
    let k = j - 1;
    let mut m = k;
    while m > 0 && chars[m - 1].1.is_whitespace() {
        m -= 1;
    }
    if m > 0 && chars[m - 1].1 == ',' {
        return Some(&t[..chars[m - 1].0]);
    }
    if m > 0 && matches!(chars[m - 1].1, '-' | '–' | '—') {
        let dash = m - 1;
        let mut n = dash;
        while n > 0 && chars[n - 1].1.is_whitespace() {
            n -= 1;
        }
        if n < dash {
            return Some(&t[..chars[n].0]);
        }
    }
    None
}

fn ack_sequence(t: &str) -> bool {
    let s = t.to_lowercase();
    let b = s.as_bytes();
    // reach[i]: s[..i] is one or more (phrase, separators) groups.
    let mut reach = alloc::vec![false; b.len() + 1];
    let mut starts = alloc::vec![false; b.len() + 1];
    starts[0] = true;
    for i in 0..=b.len() {
        if !starts[i] {
            continue;
        }
        for p in ACK_PHRASES {
            if s[i..].starts_with(p) {
                let mut e = i + p.len();
                reach[e] = true;
                starts[e] = true;
                while e < b.len()
                    && (b[e].is_ascii_whitespace() || matches!(b[e], b'!' | b'.' | b','))
                {
                    e += 1;
                    reach[e] = true;
                    starts[e] = true;
                }
            }
        }
    }
    !b.is_empty() && reach[b.len()]
}

/// A short reply that only acknowledges ("Thanks!", "Got it, thanks.", "Thanks, Bob!"). "Will do" is not:
/// it is a commitment and counts as the reply.
pub fn acknowledgement_only(text: &str) -> bool {
    let mut t = String::new();
    for w in text.split_whitespace() {
        if !t.is_empty() {
            t.push(' ');
        }
        t.push_str(w);
    }
    if t.is_empty() || t.len() > 60 {
        return false;
    }
    ack_sequence(&t) || without_sign_off(&t).is_some_and(ack_sequence)
}

fn quote_of(body: &str) -> String {
    let mut q = String::new();
    for w in body.split_whitespace() {
        if !q.is_empty() {
            q.push(' ');
        }
        q.push_str(w);
    }
    q.chars().take(QUOTE).collect()
}

// ---- writes and reads ---------------------------------------------------------------------------

const COLUMNS: &str = "id, key, subject, section, channel, thread, direction, at_ms, from_addr, to_addrs, cc_addrs, people, title, quote, flags, precedence, reply_to, calendar_method, labels, note";

fn stored_of(row: &[Sql]) -> Result<Stored> {
    let text = |at: usize| {
        row.get(at)
            .and_then(Sql::text)
            .map(str::to_string)
            .ok_or_else(|| err("Unreadable event row"))
    };
    let int = |at: usize| {
        row.get(at)
            .and_then(Sql::int)
            .ok_or_else(|| err("Unreadable event row"))
    };
    let flags = int(14)?;
    Ok(Stored {
        id: int(0)?,
        key: text(1)?,
        subject: text(2)?,
        section: text(3)?,
        channel: Channel::parse(&text(4)?).ok_or_else(|| err("Unknown channel"))?,
        thread: text(5)?,
        direction: if text(6)? == "out" {
            Direction::Out
        } else {
            Direction::In
        },
        at_ms: int(7)?,
        from: text(8)?,
        to: split(&text(9)?),
        cc: split(&text(10)?),
        people: split(&text(11)?)
            .into_iter()
            .map(|line| match line.split_once('\t') {
                Some((a, n)) => (a.to_string(), n.to_string()),
                None => (line, String::new()),
            })
            .collect(),
        title: text(12)?,
        quote: text(13)?,
        asks: flags & ASKS != 0,
        ack_only: flags & ACK_ONLY != 0,
        list_unsubscribe: flags & LIST_UNSUBSCRIBE != 0,
        list_id: flags & LIST_ID != 0,
        auto_submitted: flags & AUTO_SUBMITTED != 0,
        precedence: text(15)?,
        reply_to: split(&text(16)?),
        calendar_method: row.get(17).and_then(Sql::text).map(str::to_string),
        labels: split(&text(18)?),
        note: text(19)?,
    })
}

/// The next `limit` events after id `after`, oldest first (a cursor over the table's own key: one indexed read, however
/// long the history; the enrichment cycle's way through the chat).
pub fn after(db: &mut dyn Db, after: i64, limit: i64) -> Result<Vec<Stored>> {
    let rows = db.query(
        &format!("SELECT {COLUMNS} FROM smriti_mem_event WHERE id > ? ORDER BY id LIMIT ?"),
        &[after.into(), limit.into()],
    )?;
    rows.iter().map(|r| stored_of(r)).collect()
}

/// The newest events, newest first (`ORDER BY at_ms DESC, id DESC` walks the time index backwards: one seek, then `limit` rows).
pub fn recent(db: &mut dyn Db, limit: i64) -> Result<Vec<Stored>> {
    let rows = db.query(&format!("SELECT {COLUMNS} FROM smriti_mem_event ORDER BY at_ms DESC, id DESC LIMIT ?"), &[limit.into()])?;
    rows.iter().map(|r| stored_of(r)).collect()
}

/// An event by key.
pub fn get(db: &mut dyn Db, key: &str) -> Result<Option<Stored>> {
    let rows = db.query(
        &format!("SELECT {COLUMNS} FROM smriti_mem_event WHERE key = ?"),
        &[key.into()],
    )?;
    rows.first().map(|r| stored_of(r)).transpose()
}

/// Writes an event. The same key again with the same thread, time, direction and sender is the same event
/// (`false`); with anything else it is refused.
pub fn write(db: &mut dyn Db, e: &Event) -> Result<(i64, bool)> {
    let addresses = || {
        core::iter::once(&e.from)
            .chain(e.to)
            .chain(e.cc)
            .chain(e.headers.reply_to)
    };
    if !plain(e.key, 200)
        || !plain(e.section, 64)
        || !(e.subject.is_empty() || valid_node(e.subject))
        || !plain(e.thread, 200)
        || !one_line(e.title, 1000)
        || !one_line(e.headers.precedence, 32)
        || !(e.note.is_empty() || plain(e.note, 200))
        || e.headers.calendar_method.is_some_and(|m| !one_line(m, 32))
        || e.headers
            .labels
            .iter()
            .any(|l| !one_line(l, 64) || l.is_empty())
        || !addresses().all(|a| address_ok(a))
        || e.to.iter().chain(e.cc).any(|a| a.trim().is_empty())
        || e.people
            .iter()
            .any(|w| !address_ok(w.address) || !(w.node.is_empty() || valid_node(w.node)))
        || e.to.len() + e.cc.len() > 500
        || e.body.len() > 1 << 20
    {
        return Err(err("Invalid event"));
    }
    let from = lower(e.from);
    if let Some(old) = get(db, e.key)? {
        if old.thread == e.thread
            && old.at_ms == e.at_ms
            && old.direction == e.direction
            && old.from == from
        {
            return Ok((old.id, false));
        }
        return Err(err("This key already holds a different event"));
    }
    let list = |v: &[&str]| join(&v.iter().map(|a| lower(a)).collect::<Vec<_>>());
    let people: Vec<String> = e
        .people
        .iter()
        .map(|w| format!("{}\t{}", lower(w.address), w.node))
        .collect();
    let mut flags = 0;
    if asks_for_reply(e.body) {
        flags |= ASKS;
    }
    if acknowledgement_only(e.body) {
        flags |= ACK_ONLY;
    }
    if e.headers.list_unsubscribe {
        flags |= LIST_UNSUBSCRIBE;
    }
    if e.headers.list_id {
        flags |= LIST_ID;
    }
    if e.headers.auto_submitted {
        flags |= AUTO_SUBMITTED;
    }
    db.exec(
        "INSERT INTO smriti_mem_event(key, subject, section, channel, thread, direction, at_ms, from_addr, to_addrs, cc_addrs, people, title, quote, flags, precedence, reply_to, calendar_method, labels, note) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            e.key.into(),
            e.subject.into(),
            e.section.into(),
            e.channel.name().into(),
            e.thread.into(),
            e.direction.name().into(),
            e.at_ms.into(),
            from.as_str().into(),
            list(e.to).as_str().into(),
            list(e.cc).as_str().into(),
            join(&people).as_str().into(),
            e.title.into(),
            quote_of(e.body).as_str().into(),
            flags.into(),
            e.headers.precedence.to_ascii_lowercase().as_str().into(),
            list(e.headers.reply_to).as_str().into(),
            e.headers.calendar_method.map_or(Sql::Null, Sql::from),
            join(&e.headers.labels.iter().map(|l| l.to_string()).collect::<Vec<_>>()).as_str().into(),
            e.note.into(),
        ],
    )?;
    let id = get(db, e.key)?
        .ok_or_else(|| err("Written event not found"))?
        .id;
    Ok((id, true))
}

/// A thread's events, oldest first (ties by id).
pub fn thread(db: &mut dyn Db, thread: &str) -> Result<Vec<Stored>> {
    let rows = db.query(
        &format!("SELECT {COLUMNS} FROM smriti_mem_event WHERE thread = ? ORDER BY at_ms, id"),
        &[thread.into()],
    )?;
    rows.iter().map(|r| stored_of(r)).collect()
}

/// Threads of `channel` with an event at or after `since_ms`, in id order of their latest event.
pub fn threads_since(db: &mut dyn Db, channel: Channel, since_ms: i64) -> Result<Vec<String>> {
    let rows = db.query(
        "SELECT thread FROM smriti_mem_event WHERE channel = ? AND at_ms >= ? GROUP BY thread ORDER BY MAX(id)",
        &[channel.name().into(), since_ms.into()],
    )?;
    Ok(rows
        .iter()
        .filter_map(|r| r.first().and_then(Sql::text).map(str::to_string))
        .collect())
}

/// Events in `[from_ms, to_ms)`, oldest first, of one channel or all.
pub fn between(
    db: &mut dyn Db,
    from_ms: i64,
    to_ms: i64,
    channel: Option<Channel>,
    limit: usize,
) -> Result<Vec<Stored>> {
    let rows = match channel {
        Some(c) => db.query(
            &format!("SELECT {COLUMNS} FROM smriti_mem_event WHERE at_ms >= ? AND at_ms < ? AND channel = ? ORDER BY at_ms, id LIMIT ?"),
            &[from_ms.into(), to_ms.into(), c.name().into(), (limit as i64).into()],
        )?,
        None => db.query(
            &format!("SELECT {COLUMNS} FROM smriti_mem_event WHERE at_ms >= ? AND at_ms < ? ORDER BY at_ms, id LIMIT ?"),
            &[from_ms.into(), to_ms.into(), (limit as i64).into()],
        )?,
    };
    rows.iter().map(|r| stored_of(r)).collect()
}

/// Removes an event and the timeline entries that point at it. Loops on its thread are recomputed by the
/// next [`crate::loops::refresh`]. True when there was one.
pub fn forget(db: &mut dyn Db, key: &str) -> Result<bool> {
    let n = get(db, key)?.is_some() as u64;
    db.exec("DELETE FROM smriti_mem_event WHERE key = ?", &[key.into()])?;
    db.exec(
        "DELETE FROM smriti_mem_timeline WHERE source = ?",
        &[format!("event:{key}").as_str().into()],
    )?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn questions_outside_links() {
        assert!(!asks_question(
            "FYI, the doc: https://docs.example.com/view?id=42"
        ));
        assert!(!asks_question("See www.example.com/a?b=c for details."));
        assert!(asks_question(
            "Can you check https://docs.example.com/view?id=42 ?"
        ));
    }
    #[test]
    fn asks_for_a_reply() {
        for t in [
            "Can you send X?",
            "Can you send the deck.",
            "Let me know by Friday",
            "Please confirm the venue.",
            "Could you review the attached",
            "Please find the notes attached, and please advise.",
            "LMK what works",
            "Can you check https://docs.example.com/view?id=42 ?",
        ] {
            assert!(asks_for_reply(t), "{t}");
        }
        for t in [
            "Thanks, noted.",
            "FYI attached",
            "Please find attached the minutes.",
            "Please note the office is closed Monday.",
            "FYI, the doc: https://docs.example.com/can-you?id=42",
            "Here is the deck. No need to reply, let me know only if it is wrong.",
            "Shipped. Nothing needed from you.",
            "",
        ] {
            assert!(!asks_for_reply(t), "{t}");
        }
    }
    #[test]
    fn acknowledgement_detection_is_narrow() {
        for t in [
            "Thanks!",
            "thank you",
            "Got it, thanks.",
            "Thanks, Bob!",
            "ok",
            "Thanks - Bob",
        ] {
            assert!(acknowledgement_only(t), "{t}");
        }
        for t in [
            "Yes",
            "No, not this week.",
            "Thanks! Attached.",
            "Thanks, sending it tomorrow.",
            "Will do.",
            "",
        ] {
            assert!(!acknowledgement_only(t), "{t}");
        }
    }
}
