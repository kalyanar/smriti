//! Open loops: who is waiting on whom, from mail thread state alone. No model.
//!
//! Ported from GBrain's deterministic thread-state machine (`src/core/google/loop-detect.ts`, with the
//! predicates in `google-render.ts` and `gmail-categories.ts`; GBrain is MIT, Copyright (c) 2026 Garry Tan),
//! and pinned by a port of its labelled fixture corpus (`tests/loops.rs`). See THIRD_PARTY_NOTICES. The rules, as there:
//! - the last substantive message is theirs, I am in To:, their trailing run asks me for a reply or an
//!   action ([`events::asks_for_reply`]; an acknowledgement alone asks nothing), unanswered for 24 h →
//!   `unanswered_inbound` (I owe the reply); mine, asking the same way, unanswered for 72 h →
//!   `unanswered_outbound`;
//! - "unanswered" runs from the oldest message of the trailing run that carries the obligation (the first
//!   addressed to me that asks, or my first ask since the last turn flip), so a nudge never restarts the
//!   clock;
//! - only a **turn flip** closes a loop (`closed_by: reply_detected`); every other gate withholds a new
//!   open and never fabricates a close; closed loops are kept, never deleted;
//! - noise senders, Calendar system mail (an RFC 5546 METHOD, or Calendar's own subject prefix as a
//!   fallback) and RFC 3834 auto-submitted mail neither open nor close; list mail, bulk categories (unless I
//!   wrote in the thread), CC-only delivery, FYI without a question or request (either direction),
//!   self-threads and muted senders or threads open nothing; positively automated mail (Precedence
//!   bulk/list/junk, List-Id, a no-reply Reply-To) is recorded as withheld; my acknowledgement-only reply
//!   to their question is not an answer, and their acknowledgement-only message asks me nothing.
//!
//! Commitments ("I'll send it Friday") need a reader of the text: [`Commitments`] is the port, not built.
use crate::events::{self, Channel, Direction, Stored};
use crate::links::Reach;
use crate::{Db, MemoryError, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const INBOUND_GRACE_HOURS: i64 = 24;
pub const OUTBOUND_GRACE_HOURS: i64 = 72;
const HOUR_MS: i64 = 3_600_000;

pub const SCHEMA: [&str; 4] = [
    "CREATE TABLE IF NOT EXISTS smriti_mem_loop(id INTEGER PRIMARY KEY, dedup TEXT NOT NULL UNIQUE, thread TEXT NOT NULL, type TEXT NOT NULL, counterparty TEXT NOT NULL, counterparty_node TEXT NOT NULL, summary TEXT NOT NULL, evidence TEXT NOT NULL, quote TEXT NOT NULL, opened_ms INTEGER NOT NULL, last_activity_ms INTEGER NOT NULL, status TEXT NOT NULL, closed_by TEXT, closed_ms INTEGER, subject TEXT NOT NULL, section TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS smriti_mem_loop_open ON smriti_mem_loop(status, opened_ms)",
    "CREATE TABLE IF NOT EXISTS smriti_mem_loop_hold(thread TEXT PRIMARY KEY, until_ms INTEGER NOT NULL) WITHOUT ROWID",
    "CREATE TABLE IF NOT EXISTS smriti_mem_mute(kind TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(kind, value)) WITHOUT ROWID",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopType {
    /// They are waiting on me.
    UnansweredInbound,
    /// I am waiting on them.
    UnansweredOutbound,
    /// Something scheduled fell due and no record of it exists yet (an extension opens these, e.g. a reminder).
    Due,
}
impl LoopType {
    pub fn name(self) -> &'static str {
        match self {
            LoopType::UnansweredInbound => "unanswered_inbound",
            LoopType::UnansweredOutbound => "unanswered_outbound",
            LoopType::Due => "due",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s {
            "unanswered_inbound" => Some(LoopType::UnansweredInbound),
            "unanswered_outbound" => Some(LoopType::UnansweredOutbound),
            "due" => Some(LoopType::Due),
            _ => None,
        }
    }
}

/// A loop that should be open.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub loop_type: LoopType,
    pub counterparty: String,
    /// The relations node the counterparty's address resolved to, or empty.
    pub counterparty_node: String,
    pub summary: String,
    /// The event key of the last message, and its quote.
    pub evidence: String,
    pub quote: String,
    pub last_activity_ms: i64,
    /// When the obligation began: the oldest message of the trailing run that carries it.
    pub opened_ms: i64,
    pub subject: String,
    pub section: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Withheld {
    AutomatedMail,
    UpdatesWithoutReciprocity,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Verdict {
    pub open: Vec<Spec>,
    /// The turn flipped: these types no longer hold. Everything else is a hold.
    pub close: Vec<LoopType>,
    /// A grace window withheld this loop: it opens at the time unless the thread changes first.
    pub held: Option<(i64, Spec)>,
    pub withheld: Option<(Withheld, String)>,
}

/// Muted senders and threads: they open nothing new; closes still apply.
#[derive(Clone, Debug, Default)]
pub struct Suppressions {
    pub senders: Vec<String>,
    pub threads: Vec<String>,
}

/// Opt-in rules. `owner_wrote_to`: with the reciprocity rule on, Updates-category mail opens a loop only
/// for a sender the owner has written to.
#[derive(Clone, Debug, Default)]
pub struct Policy {
    pub owner_wrote_to: Option<Vec<String>>,
}

// ---- predicates ----------------------------------------------------------------------------------

const NOISE_SENDER_SUBSTRINGS: [&str; 9] = [
    "noreply",
    "no-reply",
    "notifications@",
    "notification@",
    "calendar-notification",
    "mailer-daemon",
    "postmaster",
    "donotreply",
    "do-not-reply",
];
/// Fixed system addresses with no human behind them, by equality only (a lookalike is a person).
const SYSTEM_SENDERS: [&str; 1] = ["gemini-notes@google.com"];

pub fn noise_sender(address: &str) -> bool {
    let a = address.to_lowercase();
    SYSTEM_SENDERS.contains(&a.as_str()) || NOISE_SENDER_SUBSTRINGS.iter().any(|p| a.contains(p))
}

/// Precedence bulk/list/junk, a List-Id, or a no-reply From or Reply-To: the sender said it is a machine.
pub fn positively_automated(m: &Stored) -> bool {
    matches!(m.precedence.as_str(), "bulk" | "list" | "junk")
        || m.list_id
        || noise_sender(&m.from)
        || m.reply_to.iter().any(|a| noise_sender(a))
}

const CALENDAR_METHODS: [&str; 8] = [
    "REQUEST",
    "REPLY",
    "CANCEL",
    "PUBLISH",
    "COUNTER",
    "DECLINECOUNTER",
    "REFRESH",
    "ADD",
];
const CALENDAR_SUBJECT_PREFIXES: [&str; 31] = [
    "invitation:",
    "updated invitation:",
    "invitation with note:",
    "updated invitation with note:",
    "accepted:",
    "declined:",
    "tentative:",
    "canceled event:",
    "cancelled event:",
    "приглашение:",
    "обновлённое приглашение:",
    "обновленное приглашение:",
    "принято:",
    "отклонено:",
    "под вопросом:",
    "отменено:",
    "отмена мероприятия:",
    "invitación:",
    "invitación actualizada:",
    "aceptada:",
    "rechazada:",
    "invitation mise à jour:",
    "acceptée:",
    "refusée:",
    "einladung:",
    "aktualisierte einladung:",
    "zugesagt:",
    "abgesagt:",
    // Not in the ported list; Calendar's own French headers.
    "invitation modifiée:",
    "accepté:",
    "refusé:",
];

/// Strips leading `re:` / `fwd:` style prefixes from `words`; `space` allows spaces before the colon.
fn strip_prefixes<'a>(s: &'a str, words: &[&str], space: bool) -> (&'a str, bool) {
    let mut rest = if space { s.trim_start() } else { s };
    let mut any = false;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(w) = words.iter().find(|w| lower.starts_with(**w)) else {
            break;
        };
        let mut after = &rest[w.len()..];
        if space {
            after = after.trim_start();
        }
        let Some(tail) = after.strip_prefix(':') else {
            break;
        };
        rest = if space {
            tail.trim_start()
        } else {
            tail.trim_start_matches(char::is_whitespace)
        };
        any = true;
    }
    (rest, any)
}

/// Calendar's own invitation, response and cancellation mail, sent on behalf of a person (so it comes
/// from that person's real address). An allow-listed METHOD is the stamp; `""` and unknown values are not.
pub fn calendar_system_mail(method: Option<&str>, subject: &str) -> bool {
    if let Some(m) = method
        && CALENDAR_METHODS.contains(&m.trim().to_ascii_uppercase().as_str())
    {
        return true;
    }
    let subject = subject.trim();
    // "aw" before "re"? Order does not matter: each word is tried at every step.
    if strip_prefixes(subject, &["fwd", "fw", "re", "aw", "sv", "vs"], true).1 {
        return false;
    }
    let lowered = subject.to_lowercase();
    CALENDAR_SUBJECT_PREFIXES
        .iter()
        .any(|p| lowered.starts_with(p))
}

const BULK_CATEGORY_LABELS: [&str; 3] =
    ["CATEGORY_PROMOTIONS", "CATEGORY_SOCIAL", "CATEGORY_FORUMS"];

fn is_mine(m: &Stored, mine: &[&str]) -> bool {
    m.direction == Direction::Out || mine.contains(&m.from.as_str())
}
fn in_to(m: &Stored, mine: &[&str]) -> bool {
    m.to.iter().any(|a| mine.contains(&a.as_str()))
}

/// The pure verdict for one mail thread. `mine`: the tenant's addresses, lower-case.
pub fn detect(
    thread: &[Stored],
    mine: &[&str],
    now_ms: i64,
    sup: &Suppressions,
    policy: &Policy,
) -> Verdict {
    let messages: Vec<&Stored> = thread
        .iter()
        .filter(|m| m.at_ms > 0 && m.channel == Channel::Mail)
        .collect();
    if messages.is_empty() {
        return Verdict::default();
    }
    let mut substantive: Vec<&Stored> = Vec::new();
    let mut their_question_pending = false;
    for m in &messages {
        if noise_sender(&m.from)
            || calendar_system_mail(m.calendar_method.as_deref(), &m.title)
            || m.auto_submitted
        {
            continue;
        }
        if !is_mine(m, mine) {
            their_question_pending = m.asks;
        } else if their_question_pending && m.ack_only {
            continue;
        } else {
            their_question_pending = false;
        }
        substantive.push(m);
    }
    let Some(last) = substantive.last().copied() else {
        return Verdict::default();
    };
    let title = {
        let raw = if last.title.is_empty() {
            &substantive[0].title
        } else {
            &last.title
        };
        let (t, _) = strip_prefixes(raw, &["fwd", "fw", "re", "aw"], false);
        if t.is_empty() {
            String::from("(no subject)")
        } else {
            t.to_string()
        }
    };
    let last_is_mine = is_mine(last, mine);
    let close = alloc::vec![if last_is_mine {
        LoopType::UnansweredInbound
    } else {
        LoopType::UnansweredOutbound
    }];
    let external = substantive.iter().any(|m| {
        core::iter::once(&m.from)
            .chain(&m.to)
            .chain(&m.cc)
            .any(|p| !p.is_empty() && !mine.contains(&p.as_str()))
    });
    if !external {
        return Verdict::default();
    }
    let thread_muted = sup.threads.contains(&last.thread);
    let mut run_start = substantive.len() - 1;
    while run_start > 0 && is_mine(substantive[run_start - 1], mine) == last_is_mine {
        run_start -= 1;
    }
    let run = &substantive[run_start..];
    let hold_or_open = |spec: Spec, since: i64, grace_h: i64, close: Vec<LoopType>| {
        if now_ms - since < grace_h * HOUR_MS {
            Verdict {
                close,
                held: Some((since + grace_h * HOUR_MS, spec)),
                ..Verdict::default()
            }
        } else {
            Verdict {
                open: alloc::vec![spec],
                close,
                ..Verdict::default()
            }
        }
    };
    let only_close = |close: Vec<LoopType>| Verdict {
        close,
        ..Verdict::default()
    };
    if !last_is_mine {
        if last.list_unsubscribe {
            return only_close(close);
        }
        let bulk = messages.iter().any(|m| {
            m.labels
                .iter()
                .any(|l| BULK_CATEGORY_LABELS.contains(&l.as_str()))
        });
        if bulk && !substantive.iter().any(|m| is_mine(m, mine)) {
            return only_close(close);
        }
        if !in_to(last, mine) {
            return only_close(close);
        }
        if thread_muted || sup.senders.contains(&last.from) {
            return only_close(close);
        }
        if positively_automated(last) {
            return Verdict {
                close,
                withheld: Some((Withheld::AutomatedMail, last.from.clone())),
                ..Verdict::default()
            };
        }
        if let Some(wrote) = &policy.owner_wrote_to
            && last.labels.iter().any(|l| l == "CATEGORY_UPDATES")
            && !substantive.iter().any(|m| is_mine(m, mine))
            && !wrote.contains(&last.from)
        {
            return Verdict {
                close,
                withheld: Some((Withheld::UpdatesWithoutReciprocity, last.from.clone())),
                ..Verdict::default()
            };
        }
        // FYI without a question opens nothing, and so does an acknowledgement ("Thanks, noted."): the
        // trailing run of theirs must ask me for something.
        let Some(owed_since) = run
            .iter()
            .find(|m| in_to(m, mine) && m.asks && !m.ack_only)
            .copied()
        else {
            return only_close(close);
        };
        let spec = Spec {
            loop_type: LoopType::UnansweredInbound,
            counterparty: last.from.clone(),
            counterparty_node: last.node_of(&last.from).unwrap_or_default().to_string(),
            summary: format!("Reply owed to {}: \"{title}\"", last.from),
            evidence: last.key.clone(),
            quote: last.quote.clone(),
            last_activity_ms: last.at_ms,
            opened_ms: owed_since.at_ms,
            subject: last.subject.clone(),
            section: last.section.clone(),
        };
        return hold_or_open(spec, owed_since.at_ms, INBOUND_GRACE_HOURS, close);
    }
    if !last.asks {
        return only_close(close);
    }
    let Some(counterparty) = last.to.iter().find(|a| !mine.contains(&a.as_str())) else {
        return only_close(close);
    };
    if thread_muted || sup.senders.iter().any(|s| s == counterparty) {
        return only_close(close);
    }
    let asked_since = run.iter().find(|m| m.asks).copied().unwrap_or(last);
    let spec = Spec {
        loop_type: LoopType::UnansweredOutbound,
        counterparty: counterparty.clone(),
        counterparty_node: last.node_of(counterparty).unwrap_or_default().to_string(),
        summary: format!("Waiting on {counterparty}: \"{title}\""),
        evidence: last.key.clone(),
        quote: last.quote.clone(),
        last_activity_ms: last.at_ms,
        opened_ms: asked_since.at_ms,
        subject: last.subject.clone(),
        section: last.section.clone(),
    };
    hold_or_open(spec, asked_since.at_ms, OUTBOUND_GRACE_HOURS, close)
}

// ---- the store ------------------------------------------------------------------------------------

fn err(text: &str) -> MemoryError {
    MemoryError(text.into())
}

/// A loop as stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Loop {
    pub id: i64,
    pub thread: String,
    pub loop_type: LoopType,
    pub counterparty: String,
    pub counterparty_node: String,
    pub summary: String,
    pub evidence: String,
    pub quote: String,
    pub opened_ms: i64,
    pub last_activity_ms: i64,
    pub open: bool,
    /// `reply_detected`, `muted`, `unmuted`.
    pub closed_by: Option<String>,
    pub closed_ms: Option<i64>,
    pub subject: String,
    pub section: String,
}

const LOOP_COLUMNS: &str = "id, thread, type, counterparty, counterparty_node, summary, evidence, quote, opened_ms, last_activity_ms, status, closed_by, closed_ms, subject, section";
fn loop_of(r: &[Sql]) -> Result<Loop> {
    let text = |at: usize| {
        r.get(at)
            .and_then(Sql::text)
            .map(str::to_string)
            .ok_or_else(|| err("Unreadable loop row"))
    };
    let int = |at: usize| {
        r.get(at)
            .and_then(Sql::int)
            .ok_or_else(|| err("Unreadable loop row"))
    };
    Ok(Loop {
        id: int(0)?,
        thread: text(1)?,
        loop_type: LoopType::parse(&text(2)?).ok_or_else(|| err("Unknown loop type"))?,
        counterparty: text(3)?,
        counterparty_node: text(4)?,
        summary: text(5)?,
        evidence: text(6)?,
        quote: text(7)?,
        opened_ms: int(8)?,
        last_activity_ms: int(9)?,
        open: text(10)? == "open",
        closed_by: r.get(11).and_then(Sql::text).map(str::to_string),
        closed_ms: r.get(12).and_then(Sql::int),
        subject: text(13)?,
        section: text(14)?,
    })
}

/// The muted senders and threads.
pub fn suppressions(db: &mut dyn Db) -> Result<Suppressions> {
    let mut s = Suppressions::default();
    for r in db.query(
        "SELECT kind, value FROM smriti_mem_mute ORDER BY kind, value",
        &[],
    )? {
        let (Some(k), Some(v)) = (r.first().and_then(Sql::text), r.get(1).and_then(Sql::text))
        else {
            continue;
        };
        if k == "sender" {
            s.senders.push(v.to_string());
        } else {
            s.threads.push(v.to_string());
        }
    }
    Ok(s)
}

fn dedup(thread: &str, t: LoopType) -> String {
    format!("thread:{thread}:{}", t.name())
}

fn upsert(db: &mut dyn Db, thread: &str, s: &Spec) -> Result<()> {
    upsert_with(db, &dedup(thread, s.loop_type), thread, s)
}

fn upsert_with(db: &mut dyn Db, key: &str, thread: &str, s: &Spec) -> Result<()> {
    let params: [Sql; 12] = [
        s.counterparty.as_str().into(),
        s.counterparty_node.as_str().into(),
        s.summary.as_str().into(),
        s.evidence.as_str().into(),
        s.quote.as_str().into(),
        s.opened_ms.into(),
        s.last_activity_ms.into(),
        s.subject.as_str().into(),
        s.section.as_str().into(),
        key.into(),
        thread.into(),
        s.loop_type.name().into(),
    ];
    // Not the host's change count: a Durable Object's `exec` does not report one.
    let exists = !db
        .query(
            "SELECT 1 FROM smriti_mem_loop WHERE dedup = ?",
            &[key.into()],
        )?
        .is_empty();
    if exists {
        db.exec(
            "UPDATE smriti_mem_loop SET counterparty = ?1, counterparty_node = ?2, summary = ?3, evidence = ?4, quote = ?5, opened_ms = ?6, last_activity_ms = ?7, subject = ?8, section = ?9, status = 'open', closed_by = NULL, closed_ms = NULL WHERE dedup = ?10",
            &params[..10],
        )?;
    } else {
        db.exec(
            "INSERT INTO smriti_mem_loop(counterparty, counterparty_node, summary, evidence, quote, opened_ms, last_activity_ms, subject, section, dedup, thread, type, status) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'open')",
            &params,
        )?;
    }
    Ok(())
}

fn close(db: &mut dyn Db, thread: &str, t: LoopType, by: &str, now_ms: i64) -> Result<()> {
    db.exec(
        "UPDATE smriti_mem_loop SET status = 'closed', closed_by = ?, closed_ms = ? WHERE dedup = ? AND status = 'open'",
        &[by.into(), now_ms.into(), dedup(thread, t).as_str().into()],
    )?;
    Ok(())
}

fn tx<T>(db: &mut dyn Db, mut work: impl FnMut(&mut dyn Db) -> Result<T>) -> Result<T> {
    let mut out = None;
    db.transaction(&mut |db| {
        out = Some(work(db)?);
        Ok(())
    })?;
    out.ok_or_else(|| err("The transaction did not run"))
}

/// Detects one thread from its stored events and applies the verdict: closes what a turn flip answered
/// (`reply_detected`), opens or reopens what holds (dedup on thread and type), records a grace hold.
pub fn refresh(
    db: &mut dyn Db,
    thread: &str,
    mine: &[&str],
    now_ms: i64,
    policy: &Policy,
) -> Result<Verdict> {
    tx(db, |db| {
        let events = events::thread(db, thread)?;
        let sup = suppressions(db)?;
        let verdict = detect(&events, mine, now_ms, &sup, policy);
        for t in &verdict.close {
            if !verdict.open.iter().any(|s| s.loop_type == *t) {
                close(db, thread, *t, "reply_detected", now_ms)?;
            }
        }
        for s in &verdict.open {
            upsert(db, thread, s)?;
        }
        match &verdict.held {
            Some((until, _)) => db.exec(
                "INSERT OR REPLACE INTO smriti_mem_loop_hold(thread, until_ms) VALUES(?, ?)",
                &[thread.into(), (*until).into()],
            )?,
            None => db.exec(
                "DELETE FROM smriti_mem_loop_hold WHERE thread = ?",
                &[thread.into()],
            )?,
        };
        Ok(verdict.clone())
    })
}

/// [`refresh`] for every mail thread with an event since `since_ms`, and every grace hold now due. Returns
/// how many threads were looked at.
pub fn sweep(
    db: &mut dyn Db,
    mine: &[&str],
    since_ms: i64,
    now_ms: i64,
    policy: &Policy,
) -> Result<usize> {
    let mut threads = events::threads_since(db, Channel::Mail, since_ms)?;
    for r in db.query(
        "SELECT thread FROM smriti_mem_loop_hold WHERE until_ms <= ? ORDER BY thread",
        &[now_ms.into()],
    )? {
        if let Some(t) = r.first().and_then(Sql::text)
            && !threads.iter().any(|x| x == t)
        {
            threads.push(t.to_string());
        }
    }
    for t in &threads {
        refresh(db, t, mine, now_ms, policy)?;
    }
    let chats = events::threads_since(db, Channel::Chat, since_ms)?;
    for t in &chats {
        refresh_chat(db, t, now_ms)?;
    }
    Ok(threads.len() + chats.len())
}

// ---- chat threads ---------------------------------------------------------------------------------

/// A reply to a chat question counts only when it comes this soon after it. A group chat has no reply-to
/// header, so "answered" is the other side's next message within a day; a later one is a new message, not
/// an answer. (The standard approach is a trained reply-to classifier; this is the rule stand-in.)
pub const CHAT_REPLY_WINDOW_HOURS: i64 = 24;

fn name_words(address: &str) -> Vec<String> {
    address
        .trim_start_matches("wa:")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

/// The first word of a message when it is a name followed by a comma ("Divya, will Monday's session happen?").
fn vocative(quote: &str) -> Option<String> {
    let head = quote.split(',').next()?;
    if head.len() == quote.len() || head.len() > 24 {
        return None;
    }
    let w: Vec<&str> = head.split_whitespace().collect();
    if w.is_empty() || w.len() > 2 {
        return None;
    }
    Some(w[0].to_lowercase())
}

/// The name to show for an address: the host's own (`names`: address, name), else the address's words
/// capitalised (an address is kept in lower case).
fn display_name(address: &str, names: &[(String, String)]) -> String {
    if let Some((_, n)) = names.iter().find(|(a, _)| a == address) {
        return n.clone();
    }
    name_words(address)
        .iter()
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Recomputes the open loops of one chat thread from its events: a question that asks for a reply and got
/// none from the person it was put to within [`CHAT_REPLY_WINDOW_HOURS`].
/// - mine (`out`), put to the one other person of the chat, or to the person it names ("Divya, ..."):
///   `unanswered_outbound` once 72 h old;
/// - theirs, put to me the same way: `unanswered_inbound` once 24 h old;
/// - a message in a group chat that names nobody opens nothing (anyone may answer it).
///
/// One loop per unanswered question (dedup on the message), so "what am I waiting on" lists each; a
/// question answered meanwhile closes its loop (`reply_detected`). Returns how many loops are open for it.
pub fn refresh_chat(db: &mut dyn Db, thread: &str, now_ms: i64) -> Result<usize> {
    refresh_chat_named(db, thread, now_ms, &[])
}

/// [`refresh_chat`], showing each address as the name the host knows (`names`: address, name).
pub fn refresh_chat_named(
    db: &mut dyn Db,
    thread: &str,
    now_ms: i64,
    names: &[(String, String)],
) -> Result<usize> {
    let events: Vec<Stored> = events::thread(db, thread)?
        .into_iter()
        .filter(|m| m.channel == Channel::Chat && m.at_ms > 0 && !m.from.is_empty())
        .collect();
    let mut mine: Vec<&str> = Vec::new();
    let mut others: Vec<&str> = Vec::new();
    for m in &events {
        let list = if m.direction == Direction::Out { &mut mine } else { &mut others };
        if !list.contains(&m.from.as_str()) {
            list.push(&m.from);
        }
    }
    let mut want: Vec<(String, Spec)> = Vec::new();
    for (i, m) in events.iter().enumerate() {
        if !m.asks || m.ack_only {
            continue;
        }
        let said = vocative(&m.quote);
        let named = |addr: &str| said.as_ref().is_some_and(|w| name_words(addr).contains(w));
        let theirs = m.direction == Direction::In;
        let target: Option<&str> = if theirs {
            // Put to me: names me, or names nobody in a chat with one other person.
            let to_me = mine.iter().any(|a| named(a)) || (said.is_none() && others.len() == 1);
            to_me.then_some(m.from.as_str())
        } else {
            others
                .iter()
                .copied()
                .find(|a| named(a))
                .or_else(|| (said.is_none() && others.len() == 1).then(|| others[0]))
        };
        let Some(target) = target else { continue };
        let answered = events[i + 1..].iter().any(|r| {
            r.at_ms - m.at_ms <= CHAT_REPLY_WINDOW_HOURS * HOUR_MS
                && if theirs {
                    r.direction == Direction::Out
                } else {
                    r.from == target
                }
        });
        if answered {
            continue;
        }
        let (loop_type, grace) = if theirs {
            (LoopType::UnansweredInbound, INBOUND_GRACE_HOURS)
        } else {
            (LoopType::UnansweredOutbound, OUTBOUND_GRACE_HOURS)
        };
        if now_ms - m.at_ms < grace * HOUR_MS {
            continue;
        }
        let name = display_name(target, names);
        let summary = if theirs {
            format!("Reply owed to {name}: \"{}\"", m.quote)
        } else {
            format!("Waiting on {name}: \"{}\"", m.quote)
        };
        want.push((
            format!("chat:{thread}:{}:{}", m.key, loop_type.name()),
            Spec {
                loop_type,
                counterparty: target.to_string(),
                counterparty_node: events
                    .iter()
                    .find_map(|e| e.node_of(target))
                    .unwrap_or_default()
                    .to_string(),
                summary,
                evidence: m.key.clone(),
                quote: m.quote.clone(),
                last_activity_ms: m.at_ms,
                opened_ms: m.at_ms,
                subject: m.subject.clone(),
                section: m.section.clone(),
            },
        ));
    }
    tx(db, |db| {
        let prefix = format!("chat:{thread}:");
        let open = db.query(
            "SELECT dedup FROM smriti_mem_loop WHERE thread = ? AND status = 'open' AND substr(dedup, 1, ?) = ?",
            &[thread.into(), (prefix.len() as i64).into(), prefix.as_str().into()],
        )?;
        for r in &open {
            let Some(d) = r.first().and_then(Sql::text) else { continue };
            if !want.iter().any(|(k, _)| k == d) {
                db.exec(
                    "UPDATE smriti_mem_loop SET status = 'closed', closed_by = 'reply_detected', closed_ms = ? WHERE dedup = ? AND status = 'open'",
                    &[now_ms.into(), d.into()],
                )?;
            }
        }
        for (k, s) in &want {
            upsert_with(db, k, thread, s)?;
        }
        Ok(want.len())
    })
}

#[derive(Clone, Copy, Debug)]
pub enum Mute<'a> {
    Sender(&'a str),
    Thread(&'a str),
}

/// Mutes a sender or thread: nothing new opens, and its open loops close (`muted`).
pub fn mute(db: &mut dyn Db, m: Mute, now_ms: i64) -> Result<usize> {
    tx(db, |db| {
        let (kind, value, column) = match m {
            Mute::Sender(a) => ("sender", a.trim().to_lowercase(), "counterparty"),
            Mute::Thread(t) => ("thread", t.to_string(), "thread"),
        };
        db.exec(
            "INSERT OR IGNORE INTO smriti_mem_mute(kind, value) VALUES(?, ?)",
            &[kind.into(), value.as_str().into()],
        )?;
        let n = db
            .query(
                &format!(
                    "SELECT COUNT(*) FROM smriti_mem_loop WHERE {column} = ? AND status = 'open'"
                ),
                &[value.as_str().into()],
            )?
            .first()
            .and_then(|r| r.first())
            .and_then(Sql::int)
            .unwrap_or(0);
        db.exec(
            &format!("UPDATE smriti_mem_loop SET status = 'closed', closed_by = 'muted', closed_ms = ? WHERE {column} = ? AND status = 'open'"),
            &[now_ms.into(), value.as_str().into()],
        )?;
        Ok(n as usize)
    })
}

/// Unmutes, and looks again at the threads the mute closed: one that holds again reopens; one that does
/// not stays closed, now `unmuted` (it cannot be verified that it was answered).
pub fn unmute(db: &mut dyn Db, m: Mute, mine: &[&str], now_ms: i64, policy: &Policy) -> Result<()> {
    let (kind, value, column) = match m {
        Mute::Sender(a) => ("sender", a.trim().to_lowercase(), "counterparty"),
        Mute::Thread(t) => ("thread", t.to_string(), "thread"),
    };
    db.exec(
        "DELETE FROM smriti_mem_mute WHERE kind = ? AND value = ?",
        &[kind.into(), value.as_str().into()],
    )?;
    let rows = db.query(
        &format!(
            "SELECT DISTINCT thread FROM smriti_mem_loop WHERE {column} = ? AND closed_by = 'muted'"
        ),
        &[value.as_str().into()],
    )?;
    for r in rows {
        if let Some(t) = r.first().and_then(Sql::text) {
            let t = t.to_string();
            refresh(db, &t, mine, now_ms, policy)?;
            db.exec(
                "UPDATE smriti_mem_loop SET closed_by = 'unmuted' WHERE thread = ? AND closed_by = 'muted'",
                &[t.as_str().into()],
            )?;
        }
    }
    Ok(())
}

/// Which loops to list.
#[derive(Clone, Copy, Debug, Default)]
pub struct Filter<'a> {
    /// `Some(true)` open only, `Some(false)` closed only.
    pub open: Option<bool>,
    pub loop_type: Option<LoopType>,
    /// `opened_ms` in `[from, to)`.
    pub opened_from_ms: Option<i64>,
    pub opened_to_ms: Option<i64>,
    pub counterparty_node: Option<&'a str>,
}

/// Loops by filter, oldest opened first. **`access` is asked for each loop's evidence** (the event's
/// brain); what it refuses is not returned. At most `limit`.
pub fn list(
    db: &mut dyn Db,
    f: &Filter,
    access: &mut dyn FnMut(&Reach) -> bool,
    limit: usize,
) -> Result<Vec<Loop>> {
    let mut sql = format!("SELECT {LOOP_COLUMNS} FROM smriti_mem_loop WHERE 1 = 1");
    let mut params: Vec<Sql> = Vec::new();
    if let Some(open) = f.open {
        sql.push_str(" AND status = ?");
        params.push(if open { "open" } else { "closed" }.into());
    }
    if let Some(t) = f.loop_type {
        sql.push_str(" AND type = ?");
        params.push(t.name().into());
    }
    if let Some(x) = f.opened_from_ms {
        sql.push_str(" AND opened_ms >= ?");
        params.push(x.into());
    }
    if let Some(x) = f.opened_to_ms {
        sql.push_str(" AND opened_ms < ?");
        params.push(x.into());
    }
    if let Some(n) = f.counterparty_node {
        sql.push_str(" AND counterparty_node = ?");
        params.push(n.into());
    }
    sql.push_str(" ORDER BY opened_ms, id");
    let mut out = Vec::new();
    for r in db.query(&sql, &params)? {
        let l = loop_of(&r)?;
        let record = crate::links::Record {
            kind: if l.loop_type == LoopType::Due {
                crate::links::RecordKind::Extension(crate::links::DUE_RECORD)
            } else {
                crate::links::RecordKind::Event
            },
            key: l.evidence.clone(),
            subject: l.subject.clone(),
            section: l.section.clone(),
            at_ms: l.last_activity_ms,
        };
        if !access(&Reach::Record(record)) {
            continue;
        }
        out.push(l);
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

/// A commitment read from a message's text ("I'll send the deck by Friday"). Not built: it needs a model
/// (one call per thread). A host that has one implements this and
/// stores what it returns as loops of its own type.
#[derive(Clone, Debug, PartialEq)]
pub struct Commitment {
    /// True: I owe it; false: they do.
    pub owed_by_me: bool,
    pub counterparty: String,
    pub due_ms: Option<i64>,
    /// Verbatim from the message.
    pub quote: String,
}
/// The commitment extractor port.
pub trait Commitments {
    fn extract(&mut self, event: &Stored, body: &str) -> Result<Vec<Commitment>>;
}

/// The event keys a loop's thread has, for a reply: what its evidence is.
pub fn evidence_events(db: &mut dyn Db, l: &Loop) -> Result<Vec<String>> {
    Ok(events::thread(db, &l.thread)?
        .into_iter()
        .map(|e| e.key)
        .collect())
}
