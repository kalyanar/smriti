//! The model phases of the cycle (the brain notes 7.2 `extract_facts`, `propose_takes`, the judged pairs of `contradictions`, 8,
//! 10.3): the crate asks for one **unit of model work**, the host calls its model, and the crate applies the reply. The
//! crate has no model, no clock and no IO of its own, and the host never holds the store across the call
//! (the brain notes 7.4: "never across a model call"): [`next_ask`] reads and returns an [`Ask`] (a system text, a user text and
//! what is needed to check the reply), the host drops the store, calls its model, opens the store again and calls [`apply`]
//! with the reply (or `None` when the call failed).
//!
//! Where a model may be asked is the host's decision: a home host asks its **local** model for sensitive data; a cloud
//! hub passes no model and these phases never run there (`enrich::step_with(.., model_on = false)`), so a hosted per-person
//! object makes 0 model calls.
//!
//! **Rules every unit follows** (the brain notes 7.3, 8):
//! - *Proposals only.* Facts, takes and judged contradictions are written `proposed` / `open`; nothing here is `confirmed`.
//! - *Idempotent.* The ledger key is `(unit, input_hash, prompt_version, model)` ([`super::SCHEMA`] `smr_cycle`); a cursor row
//!   per phase and model says how far the phase has been (`cursor:<phase>`, the eid in `input_hash`), so unchanged input
//!   never spends a second call and bumping a prompt version or changing the model runs again. A batch that fails three
//!   times is skipped and kept as `failed` in the ledger.
//! - *Dates by code.* The model names the words that say when ("1 October"); [`resolve_when`] makes the day. A `when` that
//!   is not in the message, or a digit in a claim that is not in the message, drops the unit.
//! - *Quotes verbatim.* The `quote` of a fact or take must be words of the message (after folding) or the unit is dropped.
//! - *Holder is not subject.* A take's holder is who believes it; it must be the sender or a person the message names.
//!   When the holder is not the sender the take is reported by the sender and its weight is capped under 0.75.
//!
//! Design: the prompts' rules and the 0.05 weight steps, the judged pair, the cache key and the 0.7 floor. The prompts are
//! ours, versioned below, and tuned on the synthetic corpus.
use super::own;
use super::alias::{self, Book};
use super::enrich::Names;
use super::page;
use super::personal;
use super::typed;
use crate::events;
use crate::json::{self, Value};
use crate::time::{self, DAY_MS};
use crate::{Db, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Prompt versions: bumping one runs its phase again over everything.
pub const FACTS_VERSION: &str = "facts-4";
pub const TAKES_VERSION: &str = "takes-1";
pub const JUDGE_VERSION: &str = "judge-3";
/// Messages one facts or takes call carries, pairs one judge call carries.
pub const BATCH_MSGS: i64 = 5;
pub const BATCH_PAIRS: i64 = 4;
/// Longest message text (and claim text for the judge) sent: the minimal span.
pub const MAX_TEXT: usize = 600;
pub const JUDGE_TRUNCATION: i64 = 240;
/// Failures of one batch before it is skipped.
pub const MAX_ATTEMPTS: i64 = 3;
/// Facts or takes one message may yield.
const PER_MSG: usize = 4;
/// Candidate pairs read in one look, and looks in one step, when the judge's batch is being filled.
pub const JUDGE_SCAN: i64 = 48;
pub const JUDGE_SCAN_ROUNDS: usize = 8;
/// Pairs within this many days are judged (the date pre-filter, the brain notes 10.3).
pub const PAIR_DAYS: i64 = 30;
/// A verdict below this confidence is dropped.
pub const JUDGE_FLOOR: i64 = 70;
/// The judge's work scales with distinct claims, not with how often one is repeated (the brain notes 10.3; Mem0 and Zep do the same: a new
/// statement is compared with a few of the most similar earlier ones, never with all of them). A fact is paired only with the
/// `JUDGE_WINDOW` most recent earlier facts of its entity, at most `JUDGE_PER_FACT` of those pairs are judged, and a pair whose two
/// statements are the same sentence with other numbers or dates (a log, a series of readings) is judged for the first
/// `JUDGE_FAMILY_PAIRS` such pairs of that sentence only. Hard limits: units per cycle, and units per UTC day (a budget that renews, not
/// a lifetime cap: pairs over a limit are deferred to the next cycle or day, never dropped).
pub const JUDGE_WINDOW: i64 = 12;
pub const JUDGE_PER_FACT: i64 = 3;
pub const JUDGE_FAMILY_PAIRS: i64 = 3;
pub const JUDGE_UNITS_PER_CYCLE: i64 = 25;
pub const JUDGE_UNITS_PER_DAY: i64 = 400;
/// The extractor name on rows the model proposed.
pub const EXTRACTOR: &str = "brain-model@1";

pub const FACT_KINDS: [&str; 5] = ["event", "preference", "commitment", "fact", "idea"];
/// The kind code gives a typed fact whose message dates a change ("increased to 1 mg from 4 August"): it ends the validity of an earlier
/// value of the same thing (the brain notes 10.3), where two undated statements of different values are a contradiction.
pub const CHANGE_KIND: &str = "change";
pub const TAKE_KINDS: [&str; 3] = ["take", "bet", "hunch"];
/// The attributes a typed contradiction compares (10.3): the model may name one of these, nothing else.
pub const ATTRIBUTES: [&str; 5] = ["session_day", "class_teacher", "school", "medicine_strength", "routine_time"];

const FACTS_SYSTEM: &str = "You read short messages from the people around a person (the owner of these notes) and list the facts they state. A fact is \
    something that happened, is true, is planned or is preferred. Skip greetings, thanks and logistics with no content. A result line (the activity, how it went, the day) is ONE fact with the activity named in its claim; never split it into a count and a note, and never write a claim that does not say what it is about. \
    For each fact give: msg (the message number), claim (one short plain sentence; no number or date the message does not \
    contain), kind (event, preference, commitment, fact or idea), about (who or what it is about, as the message names it; \
    subject for the owner), quote (the exact words of the message it comes from), when (the exact words of the message that say \
    on what date it began or happened, such as \"from 4 August\" or \"yesterday\", or empty when it gives none), value and unit \
    (a number the message states and its unit, exactly as written, or empty), and attribute: one of medicine_strength (a \
    medicine and its strength), session_day (the weekday of a class, lesson or session), school (the school the owner \
    attends), class_teacher (a class teacher's name) or routine_time (when a routine such as bedtime or waking happens); \
    empty for every other fact. A message that gives several facts gives each one. Never write a date you worked out \
    yourself. Not facts, so skip them: a story, fiction, a game, a joke or role-play (its characters and what they do); general advice or \
    tips that are not about someone in these messages; what an assistant or a website says in general. Write every claim about a named \
    person: where the message says I, me or my, write the name of the sender shown in its heading; where it says you, write the person \
    it is sent to if the message names them, otherwise skip the claim; never write I, you, my or the owner in a claim. \
    Reply with JSON only: \
    {\"facts\":[{\"msg\":1,\"claim\":\"\",\"kind\":\"\",\"about\":\"\",\"quote\":\"\",\"when\":\"\",\"value\":\"\",\"unit\":\"\",\"attribute\":\"\"}]}.";
const TAKES_SYSTEM: &str = "You read short messages from the people around a person (the owner of these notes) and list the judgments in them: what someone \
    thinks, believes, suspects, hopes or recommends. holder is the person who holds the belief, as the message names them \
    (the sender, when it is their own view); it is never the person the judgment is about. Skip facts, greetings and thanks. \
    For each take give: msg (the message number), holder, claim (one short plain sentence), about (who or what it is about, \
    as the message names it; subject for the owner), kind (take, bet or hunch), weight (0.05 to 0.95: how firmly the holder \
    holds it), quote (the exact words of the message it comes from). Reply with JSON only: \
    {\"takes\":[{\"msg\":1,\"holder\":\"\",\"claim\":\"\",\"about\":\"\",\"kind\":\"\",\"weight\":0.5,\"quote\":\"\"}]}.";
const JUDGE_SYSTEM: &str = "For each numbered pair of statements about the same person, say whether they contradict each other on a \
    factual claim, so that both cannot be true at once. These are NOT contradictions: a difference of wording; two different \
    things that can both be true (liking tea and liking coffee, eating rice and eating idli); the same thing said again; \
    a change over time that the statement dates (a new dose or bedtime from a given date); results of different sessions on different days (3 out of 5 trials one day, 5 out of 5 another); readings of one measure on different days (blood pressure, sugar, weight, temperature); a plan and its later report (planning to start tuition, then started it); a statement and the same thing said in other words. \
    When B is dated after A and says that the thing changed or that the plan happened (new, now, increased, started, instead, no longer), B replaces A: set update true and contradicts false; A was true when it was said. Two people giving different values on different days with no word of change are a contradiction, not an update. These ARE: opposite states of one \
    thing (no food allergies and allergic to peanuts; fully trained and still a beginner; sleeps through the night and \
    wakes several times every night). severity is low (a name), medium (a value that may be out of date) or high (identity, \
    structure or a medicine). confidence is 0 to 1. Reply with JSON only: \
    {\"verdicts\":[{\"pair\":1,\"contradicts\":false,\"update\":false,\"severity\":\"low\",\"confidence\":0.9}]}.";

/// One message of a unit, as it was sent.
#[derive(Clone, Debug)]
pub struct Msg {
    pub eid: i64,
    pub at_ms: i64,
    pub section: String,
    /// The cite (`note:<key>` or `event:<key>`).
    pub cite: String,
    /// The sender's node and display name (empty when the graph does not name them).
    pub sender: String,
    pub sender_name: String,
    /// Whether an AI assistant wrote it (only a person's own store reads those).
    pub assistant: bool,
    pub text: String,
}
/// The name of a sender the graph does not hold but who is a subject of the store (a household's store writes the subject's id
/// as the sender): the id with its first letter capital. A chat's proposed people (`p-...`) keep no name here, as before.
fn household_name(node: &str) -> String {
    let mut c = node.chars();
    match c.next() {
        Some(first) if !node.starts_with("p-") => first.to_uppercase().chain(c).collect(),
        _ => String::new(),
    }
}

/// One pair of a judge unit.
#[derive(Clone, Debug)]
pub struct Pair {
    pub a: i64,
    pub b: i64,
    pub hash_a: String,
    pub hash_b: String,
    pub claim_a: String,
    pub claim_b: String,
    pub entity: String,
    pub section: String,
    /// `attribute|thing` of a typed fact (empty when it is not one): two facts of one typed thing are the typed pass's.
    pub typed_a: String,
    pub typed_b: String,
    /// The day each fact is from (ms).
    pub day_a: i64,
    pub day_b: i64,
    /// The typed attribute of each fact (empty when untyped).
    pub attr_a: String,
    pub attr_b: String,
}

/// One unit of model work: what to send and what is needed to check the reply.
#[derive(Clone, Debug)]
pub struct Ask {
    pub phase: &'static str,
    pub unit: String,
    pub input_hash: String,
    pub prompt_version: &'static str,
    pub system: String,
    pub user: String,
    pub msgs: Vec<Msg>,
    pub pairs: Vec<Pair>,
    /// The cursor the phase moves to when the unit is applied (an eid, or a pair id).
    pub upto: i64,
    /// Whether a reply's update, delete and none are honoured (a person's own store). Off: every fact is only added.
    pub ops: bool,
}

/// What [`apply`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    /// Rows written (facts, takes, verdicts).
    pub written: i64,
    /// Units of the reply that failed a check and were dropped.
    pub dropped: i64,
    /// The reply could not be used (the call failed or was not JSON): the unit will be asked again, or skipped after three.
    pub failed: bool,
}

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

// ---- the cursor and the ledger ---------------------------------------------------------------------------------------

/// Where a phase has got to for this model and prompt version: `(eid, failures of the current batch, not before)`.
fn cursor(db: &mut dyn Db, phase: &str, version: &str, model: &str) -> Result<(i64, i64, i64)> {
    let r = rows(
        db,
        "SELECT input_hash, attempts, next_at_ms FROM smr_cycle WHERE unit = ? AND prompt_version = ? AND model = ?",
        &[format!("cursor:{phase}").as_str().into(), version.into(), model.into()],
    )?;
    Ok(r.first().map_or((0, 0, 0), |r| (t(r, 0).parse().unwrap_or(0), n(r, 1), n(r, 2))))
}
#[allow(clippy::too_many_arguments)]
fn set_cursor(db: &mut dyn Db, subject: &str, phase: &str, version: &str, model: &str, at: i64, attempts: i64, next_at: i64, now_ms: i64) -> Result<()> {
    db.exec(
        "DELETE FROM smr_cycle WHERE unit = ? AND prompt_version = ? AND model = ?",
        &[format!("cursor:{phase}").as_str().into(), version.into(), model.into()],
    )?;
    db.exec(
        "INSERT INTO smr_cycle(unit, input_hash, prompt_version, model, subject, phase, status, attempts, next_at_ms, recorded_ms) VALUES(?, ?, ?, ?, ?, ?, 'cursor', ?, ?, ?)",
        &[
            format!("cursor:{phase}").as_str().into(),
            format!("{at}").as_str().into(),
            version.into(),
            model.into(),
            subject.into(),
            phase.into(),
            attempts.into(),
            next_at.into(),
            now_ms.into(),
        ],
    )?;
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn ledger(db: &mut dyn Db, subject: &str, ask: &Ask, model: &str, status: &str, attempts: i64, error: &str, now_ms: i64) -> Result<()> {
    db.exec(
        "INSERT OR REPLACE INTO smr_cycle(unit, input_hash, prompt_version, model, subject, phase, status, attempts, error_code, recorded_ms) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            ask.unit.as_str().into(),
            ask.input_hash.as_str().into(),
            ask.prompt_version.into(),
            model.into(),
            subject.into(),
            ask.phase.into(),
            status.into(),
            attempts.into(),
            error.into(),
            now_ms.into(),
        ],
    )?;
    Ok(())
}

// ---- the phases ---------------------------------------------------------------------------------------------------

/// The message phases of a store: `(phase, prompt version, system text)`. A person's own store reads facts and takes in one call
/// ([`personal`]); any other store asks for each apart.
fn phases(subject: &str) -> &'static [(&'static str, &'static str, &'static str)] {
    if own::is_self(subject) {
        &[("facts", personal::VERSION, personal::SYSTEM)]
    } else {
        &[("facts", FACTS_VERSION, FACTS_SYSTEM), ("takes", TAKES_VERSION, TAKES_SYSTEM)]
    }
}

// ---- what is due -----------------------------------------------------------------------------------------------------

/// Whether the deterministic phases have nothing left that a model unit depends on (every event triaged and counted).
fn settled(db: &mut dyn Db) -> Result<bool> {
    let job = super::enrich::get(db)?;
    let Some(job) = job else { return Ok(false) };
    Ok(rows(db, "SELECT 1 FROM smriti_mem_event WHERE id > ? LIMIT 1", &[job.cursor.into()])?.is_empty()
        && rows(db, "SELECT 1 FROM smr_triage WHERE done = 0 LIMIT 1", &[])?.is_empty())
}

fn job_subject(db: &mut dyn Db) -> Result<String> {
    Ok(rows(db, "SELECT subject FROM smr_enrich_job WHERE id = 1", &[])?.first().map(|r| t(r, 0)).unwrap_or_default())
}

/// Whether a model unit is due for `model` now: a worth-while message past the facts or takes cursor, or a pair to judge, not
/// waiting out a failure. Cheap indexed probes; the texts are read only by [`next_ask`].
pub fn due(db: &mut dyn Db, now_ms: i64, model: &str) -> Result<bool> {
    if !settled(db)? {
        return Ok(false);
    }
    for &(phase, version, _) in phases(&job_subject(db)?) {
        let (at, _, next) = cursor(db, phase, version, model)?;
        if next <= now_ms && !rows(db, "SELECT 1 FROM smr_triage WHERE worth = 1 AND eid > ? LIMIT 1", &[at.into()])?.is_empty() {
            return Ok(true);
        }
    }
    let (at, _, next) = cursor(db, "judge", JUDGE_VERSION, model)?;
    Ok(next <= now_ms && judge_budget(db, model, now_ms)? == Budget::Open && !pairs(db, model, at, 1)?.is_empty())
}

/// When a model unit that is waiting out a failed call is next due, if any work is left behind that wait: the earliest retry time
/// over the phases that have a worth-while message (or a pair) past their cursor. The cycle stays open until then instead of
/// finishing with the unit unasked (a reply that could not be used is retried, never read as "nothing found"; the brain notes 7.3).
pub fn retry_at(db: &mut dyn Db, now_ms: i64, model: &str) -> Result<Option<i64>> {
    if !settled(db)? {
        return Ok(None);
    }
    let mut soonest: Option<i64> = None;
    let mut note = |next: i64| soonest = Some(soonest.map_or(next, |s| s.min(next)));
    for &(phase, version, _) in phases(&job_subject(db)?) {
        let (at, _, next) = cursor(db, phase, version, model)?;
        if next > now_ms && !rows(db, "SELECT 1 FROM smr_triage WHERE worth = 1 AND eid > ? LIMIT 1", &[at.into()])?.is_empty() {
            note(next);
        }
    }
    let (at, _, next) = cursor(db, "judge", JUDGE_VERSION, model)?;
    if next > now_ms && judge_budget(db, model, now_ms)? == Budget::Open && !pairs(db, model, at, 1)?.is_empty() {
        note(next);
    }
    // Pairs left over the day's budget wait for the next UTC day: the one alarm the store has (nothing else keeps it awake).
    if judge_budget(db, model, now_ms)? == Budget::DayFull && !pairs(db, model, at, 1)?.is_empty() {
        note((now_ms.div_euclid(DAY_MS) + 1) * DAY_MS);
    }
    Ok(soonest)
}

/// Where the judge's budget stands: units are counted from the ledger, per UTC day and per cycle (a cycle that goes over midnight
/// starts its count again at the day's start).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Budget {
    Open,
    /// The cycle's units are used: the pairs left wait for the next cycle (the next write).
    CycleFull,
    /// The day's units are used: the pairs left wait for the next UTC day.
    DayFull,
}
fn judge_budget(db: &mut dyn Db, model: &str, now_ms: i64) -> Result<Budget> {
    let count = |db: &mut dyn Db, since: i64| -> Result<i64> {
        Ok(rows(db, "SELECT COUNT(*) FROM smr_cycle WHERE phase = 'judge' AND status IN ('done', 'failed') AND model = ? AND prompt_version = ? AND recorded_ms >= ?", &[model.into(), JUDGE_VERSION.into(), since.into()])?.first().map_or(0, |r| n(r, 0)))
    };
    let day = now_ms.div_euclid(DAY_MS) * DAY_MS;
    if count(db, day)? >= JUDGE_UNITS_PER_DAY {
        return Ok(Budget::DayFull);
    }
    let queued = rows(db, "SELECT queued_ms FROM smr_enrich_job WHERE id = 1", &[])?.first().map_or(0, |r| n(r, 0));
    Ok(if count(db, queued.max(day))? >= JUDGE_UNITS_PER_CYCLE { Budget::CycleFull } else { Budget::Open })
}

/// A statement with its numbers and dates blanked: two statements of one family are one sentence about different readings.
pub(super) fn family(claim: &str) -> String {
    let mut out = String::new();
    let mut digits = false;
    for c in claim.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_digit() {
            if !digits {
                out.push('#');
            }
            digits = true;
        } else {
            digits = false;
            if c.is_alphanumeric() {
                out.push(c);
            } else if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
        }
    }
    out.trim().to_string()
}

/// A message that tells a story ("Bedtime story for Divya: ..."): its characters are not people on record.
fn is_story(text: &str) -> bool {
    let l: String = text.chars().take(80).flat_map(char::to_lowercase).collect();
    l.contains("bedtime story") || l.contains("once upon a time") || l.starts_with("story:") || l.starts_with("story time")
}
/// Whether the words state something a record needs whatever else is going on: a number (an amount, a reading, a time, a date), a unit or a
/// medicine word. A line like that is never skipped as part of a story.
fn states_a_record(text: &str) -> bool {
    let l = squash(text);
    text.chars().any(|c| c.is_ascii_digit()) || ["mg", "ml", "mcg", "tablet", "tablets", "pill", "pills", "dose", "doses", "medicine", "medication", "syrup", "injection", "drops", "doctor", "hospital", "fever", "reading"].iter().any(|w| contains_words(&l, w))
}
/// Whether the same sender told a story in the half hour before this message (the last few messages): the next lines of it are the story too.
fn continues_story(db: &mut dyn Db, eid: i64, at_ms: i64, sender: &str) -> Result<bool> {
    let prior = rows(db, "SELECT ref, src FROM smr_triage WHERE eid < ? AND at_ms >= ? AND at_ms <= ? ORDER BY eid DESC LIMIT 4", &[eid.into(), (at_ms - 30 * 60_000).into(), at_ms.into()])?;
    for r in &prior {
        let same = match events::get(db, &t(r, 1))? {
            Some(e) => e.node_of(&e.from).is_some_and(|x| x == sender),
            None => false,
        };
        if same
            && let Some((text, _, _)) = page::load(db, &t(r, 0), true)?
            && is_story(&text)
        {
            return Ok(true);
        }
    }
    Ok(false)
}
/// Whether the words say a value changed ("increased to", "reduced", "switched", "no longer", "instead of", "now on").
fn says_change(text: &str) -> bool {
    let l = squash(text);
    ["increased", "decreased", "reduced", "raised", "lowered", "changed", "switched", "doubled", "halved", "no longer", "instead of", "now on", "now takes", "now has", "from now on", "stopped", "replaced"]
        .iter()
        .any(|w| contains_words(&l, w))
}

fn squash(s: &str) -> String {
    let mut out = String::new();
    for w in s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(w.chars().flat_map(char::to_lowercase));
    }
    out
}
fn contains_words(hay: &str, needle: &str) -> bool {
    let (h, nd) = (squash(hay), squash(needle));
    !nd.is_empty() && format!(" {h} ").contains(&format!(" {nd} "))
}

fn cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// The next unit of model work for `model`, or `None`. At most [`BATCH_MSGS`] messages (facts, then takes) or
/// [`BATCH_PAIRS`] pairs. A batch whose ledger row says it was done for this model and prompt version only moves the cursor.
/// Reads at most a batch's notes; writes only a cursor.
pub fn next_ask(db: &mut dyn Db, names: &Names, now_ms: i64, model: &str) -> Result<Option<Ask>> {
    next_ask_at(db, names, now_ms, model, None)
}

/// The units after `first` that the same cursor would give one after another (the next batches of messages, same phase): a host
/// may send them to the model together and then apply the replies in order, each through [`apply`] as the unit [`next_ask`] gives
/// at that point. Reads only the batches' notes; writes nothing. Judge units are never looked ahead.
pub fn asks_after(db: &mut dyn Db, names: &Names, now_ms: i64, model: &str, first: &Ask, more: usize) -> Result<Vec<Ask>> {
    let mut out: Vec<Ask> = Vec::new();
    let (mut phase, mut upto) = (first.phase, first.upto);
    if phase != "facts" && phase != "takes" {
        return Ok(out);
    }
    for _ in 0..more {
        match next_ask_at(db, names, now_ms, model, Some((phase, upto)))? {
            Some(a) if a.phase == phase && a.upto > upto => {
                phase = a.phase;
                upto = a.upto;
                out.push(a);
            }
            _ => break,
        }
    }
    Ok(out)
}

/// [`next_ask`] reading `ahead = (phase, cursor)` as that phase's cursor (a look-ahead; nothing but a unit already done moves a cursor).
fn next_ask_at(db: &mut dyn Db, names: &Names, now_ms: i64, model: &str, ahead: Option<(&str, i64)>) -> Result<Option<Ask>> {
    if !settled(db)? {
        return Ok(None);
    }
    let s = names.subject;
    let personal_store = own::is_self(s);
    for &(phase, version, system) in phases(s) {
        if ahead.is_some_and(|(p, _)| p != phase) {
            continue;
        }
        for _ in 0..8 {
            let (mut at, failures, next) = cursor(db, phase, version, model)?;
            if let Some((_, a)) = ahead {
                at = a;
            }
            if next > now_ms {
                break;
            }
            let batch = rows(
                db,
                "SELECT eid, src, section, ref, at_ms FROM smr_triage WHERE worth = 1 AND eid > ? ORDER BY eid LIMIT ?",
                &[at.into(), if personal_store { personal::BATCH_MSGS } else { BATCH_MSGS }.into()],
            )?;
            if batch.is_empty() {
                break;
            }
            let marked = own::assistants(db)?;
            let mut msgs: Vec<Msg> = Vec::new();
            // The rows this unit takes: all of the batch, or fewer when their texts fill a call.
            let (mut taken, mut chars) = (0usize, 0usize);
            let group = crate::store::group_of(db, &t(&batch[0], 3))?;
            for r in &batch {
                if personal_store && chars >= personal::BATCH_CHARS {
                    break;
                }
                // One call reads messages marked alike, so that no fact is worded with what another scope may not see.
                if crate::store::group_of(db, &t(r, 3))? != group {
                    break;
                }
                taken += 1;
                let cite = t(r, 3);
                let Some((text, _, _)) = page::load(db, &cite, true)? else { continue };
                let (node, name) = match events::get(db, &t(r, 1))? {
                    Some(e) => {
                        let node = e.node_of(&e.from).map(str::to_string).unwrap_or_default();
                        let name = if node == s {
                            names.subject_name.to_string()
                        } else {
                            names.contacts.iter().find(|(i, _)| *i == node).map(|(_, nm)| nm.to_string()).unwrap_or_else(|| household_name(&node))
                        };
                        (node, name)
                    }
                    None => (String::new(), String::new()),
                };
                // What an assistant said, and a story, are no one's facts (the brain notes 8: a fact is what someone said happened or is true);
                // no model call is spent on them.
                let assistant = node != s && (own::is_assistant_role(&name) || marked.iter().any(|(id, _)| *id == node));
                // In a person's own store an assistant's advice and plans are kept (as the assistant's); any other store takes no facts from it.
                if (assistant && !personal_store) || (!states_a_record(&text) && (is_story(&text) || continues_story(db, n(r, 0), n(r, 4), &node)?)) {
                    continue;
                }
                let max = match (personal_store, assistant) {
                    (false, _) => MAX_TEXT,
                    (true, false) => personal::MAX_TEXT,
                    (true, true) => personal::MAX_REPLY_TEXT,
                };
                let text = cut(&text, max);
                chars += text.len();
                msgs.push(Msg { eid: n(r, 0), at_ms: n(r, 4), section: t(r, 2), cite, sender: node, sender_name: name, assistant, text });
            }
            let last = n(batch.get(taken.saturating_sub(1)).map_or(&[][..], |r| r), 0);
            let unit = format!("{phase}:{}-{last}", n(&batch[0], 0));
            let mut input = String::new();
            for m in &msgs {
                input.push_str(&m.cite);
                input.push('|');
                input.push_str(&m.text);
                input.push('\n');
            }
            let input_hash = page::digest(&[&input]);
            let done = rows(
                db,
                "SELECT status FROM smr_cycle WHERE unit = ? AND input_hash = ? AND prompt_version = ? AND model = ?",
                &[unit.as_str().into(), input_hash.as_str().into(), version.into(), model.into()],
            )?;
            if done.first().is_some_and(|r| matches!(t(r, 0).as_str(), "done" | "failed")) || msgs.is_empty() {
                // Asked before (or nothing readable in it): the cursor moves, no call.
                if ahead.is_some() {
                    return Ok(None);
                }
                set_cursor(db, s, phase, version, model, last, 0, 0, now_ms)?;
                continue;
            }
            if failures >= MAX_ATTEMPTS {
                if ahead.is_some() {
                    return Ok(None);
                }
                let ask = Ask { phase: if phase == "facts" { "facts" } else { "takes" }, unit, input_hash, prompt_version: version, system: String::new(), user: String::new(), msgs: Vec::new(), pairs: Vec::new(), upto: last, ops: true };
                ledger(db, s, &ask, model, "failed", failures, "model_failed", now_ms)?;
                set_cursor(db, s, phase, version, model, last, 0, 0, now_ms)?;
                continue;
            }
            let mut user = String::new();
            if personal_store {
                let all: String = msgs.iter().map(|m| m.text.as_str()).collect::<Vec<_>>().join("\n");
                user.push_str(&personal::known(db, &all, &group)?);
                user.push_str(&context_lines(db, msgs[0].eid, &group)?);
            }
            let mut lenses: Vec<String> = Vec::new();
            let mut told: Vec<String> = Vec::new();
            let mut asked: Vec<String> = Vec::new();
            for m in &msgs {
                let h = if personal_store { hint_of(db, s, m)? } else { super::hints::Hint::default() };
                let mut note = String::new();
                if !h.lenses.is_empty() {
                    note = format!("; {} takes: {}", if h.only { "look only for" } else { "also look for" }, h.lenses.join(", "));
                }
                if !h.instruction.is_empty() {
                    let line = format!("Messages marked rule {}: {}", told.len() + 1, h.instruction);
                    let at = told.iter().position(|t| t.ends_with(&h.instruction)).unwrap_or_else(|| {
                        told.push(line);
                        told.len() - 1
                    });
                    note.push_str(&format!("; rule {}", at + 1));
                }
                asked.push(note);
                for l in h.lenses {
                    if !lenses.contains(&l) {
                        lenses.push(l);
                    }
                }
            }
            for (i, m) in msgs.iter().enumerate() {
                let who = if m.sender_name.is_empty() {
                    "someone".to_string()
                } else if personal_store && m.sender == s {
                    "the owner of these notes".to_string()
                } else if m.assistant {
                    "an AI assistant".to_string()
                } else {
                    m.sender_name.clone()
                };
                let day = m.at_ms.div_euclid(DAY_MS);
                let weekday = if personal_store { format!("{} ", time::WEEKDAYS[time::weekday_of_day(day) as usize]) } else { String::new() };
                user.push_str(&format!("Message {} (from {who}, {weekday}{}):\n{}\n\n", i + 1, time::iso_date(day), m.text).replacen("):\n", &format!("{}):\n", asked[i]), 1));
            }
            return Ok(Some(Ask {
                phase: if phase == "facts" { "facts" } else { "takes" },
                unit,
                input_hash,
                prompt_version: version,
                system: if personal_store {
                    let assistant = if msgs.iter().any(|m| m.assistant) { format!("\n{}", personal::ASSISTANT_RULES) } else { String::new() };
                    personal::system(&lenses.iter().map(String::as_str).collect::<Vec<_>>()) + &assistant + &told.iter().map(|t| format!("\n{t}")).collect::<String>()
                } else {
                    own::adapt(names.subject, phase, system)
                },
                user,
                msgs,
                pairs: Vec::new(),
                upto: last,
                ops: true,
            }));
        }
    }
    if ahead.is_some() {
        return Ok(None);
    }
    // Judged pairs.
    let (at, failures, next) = cursor(db, "judge", JUDGE_VERSION, model)?;
    if next > now_ms {
        return Ok(None);
    }
    // Pairs of one entity within 30 days are many (every fact is about the subject); only a pair that shares a subject word is put to the
    // model. The rest are cached `unrelated` at once, with no call, so they are not looked at again (the brain notes 10.3: a judge call is
    // for a pair code cannot decide, and a pair about two different things has nothing to decide).
    if judge_budget(db, model, now_ms)? != Budget::Open {
        return Ok(None); // deferred, not dropped: nothing is cached for the pairs left
    }
    let mut found: Vec<Pair> = Vec::new();
    let mut kept: Vec<(String, i64)> = Vec::new();
    let mut seen_families: Vec<(i64, String)> = Vec::new();
    let mut from = at;
    let mut first_b: Option<i64> = None;
    for _ in 0..JUDGE_SCAN_ROUNDS {
        let candidates = pairs(db, model, from, JUDGE_SCAN)?;
        if candidates.is_empty() {
            break;
        }
        let got = candidates.len();
        for p in candidates {
            first_b.get_or_insert(p.b);
            if (found.len() as i64) >= BATCH_PAIRS {
                break; // the rest is looked at the next time; nothing is cached for them
            }
            if !related(&p, names) {
                cache(db, s, &p, model, "unrelated", "", 0, now_ms)?;
                continue;
            }
            // A plan and the later report that it happened ("planning to start tuition", then "started tuition today") is an update by code, not
            // a question for the model: the plan's validity ends where the report begins (the brain notes 10.3, a change over time is not a clash).
            if plan_then_done(&p, names) {
                db.exec("UPDATE smr_fact SET valid_until_ms = ?1 WHERE id = ?2 AND valid_until_ms IS NULL AND valid_from_ms <= ?1", &[p.day_b.into(), p.a.into()])?;
                cache(db, s, &p, model, "update", "", 100, now_ms)?;
                continue;
            }
            let (fam_a, fam_b) = (family(&p.claim_a), family(&p.claim_b));
            // The same sentence with other numbers, again and again (a log): only the first few such pairs of it are judged.
            if fam_a == fam_b {
                let used = rows(db, "SELECT n FROM smr_judge_family WHERE subject = ? AND fam = ?", &[s.into(), fam_b.as_str().into()])?.first().map_or(0, |r| n(r, 0));
                let pending = found.iter().filter(|q| family(&q.claim_b) == fam_b && family(&q.claim_a) == fam_b).count() as i64;
                if used + pending >= JUDGE_FAMILY_PAIRS {
                    cache(db, s, &p, model, "repeat", "", 0, now_ms)?;
                    continue;
                }
            }
            // One pair per kind of earlier statement for each new one, and a few pairs for each new statement in all.
            if seen_families.iter().any(|(b, f)| *b == p.b && *f == fam_a) {
                cache(db, s, &p, model, "capped", "", 0, now_ms)?;
                continue;
            }
            let judged = match kept.iter().find(|(h, _)| *h == p.hash_b) {
                Some((_, k)) => *k,
                None => rows(db, "SELECT COUNT(*) FROM smr_judge_cache WHERE hash_b = ? AND model = ? AND prompt_version = ? AND verdict NOT IN ('unrelated', 'repeat', 'capped')", &[p.hash_b.as_str().into(), model.into(), JUDGE_VERSION.into()])?.first().map_or(0, |r| n(r, 0)),
            };
            if judged >= JUDGE_PER_FACT {
                cache(db, s, &p, model, "capped", "", 0, now_ms)?;
                continue;
            }
            kept.retain(|(h, _)| *h != p.hash_b);
            kept.push((p.hash_b.clone(), judged + 1));
            seen_families.push((p.b, fam_a));
            found.push(p);
        }
        if found.len() as i64 >= BATCH_PAIRS || (got as i64) < JUDGE_SCAN {
            break;
        }
        from = at; // pairs cached above no longer match, so the same cursor finds the next ones
    }
    // Every fact before the first one that still had a pair to look at is finished: the next look starts there.
    if let Some(b) = first_b
        && b - 1 > at
    {
        set_cursor(db, s, "judge", JUDGE_VERSION, model, b - 1, failures, next, now_ms)?;
    }
    if found.is_empty() {
        return Ok(None);
    }
    let last = found.iter().map(|p| p.b).max().unwrap_or(0);
    let mut input = String::new();
    for p in &found {
        input.push_str(&format!("{}|{}\n", p.hash_a, p.hash_b));
    }
    let ask = Ask {
        phase: "judge",
        unit: format!("judge:{}-{last}", found[0].a),
        input_hash: page::digest(&[&input]),
        prompt_version: JUDGE_VERSION,
        system: own::adapt(names.subject, "judge", JUDGE_SYSTEM),
        user: {
            let mut u = String::new();
            for (i, p) in found.iter().enumerate() {
                u.push_str(&format!(
                    "Pair {}:\nA ({}): {}\nB ({}): {}\n\n",
                    i + 1,
                    time::iso_date(p.day_a.div_euclid(DAY_MS)),
                    cut(&p.claim_a, JUDGE_TRUNCATION as usize),
                    time::iso_date(p.day_b.div_euclid(DAY_MS)),
                    cut(&p.claim_b, JUDGE_TRUNCATION as usize)
                ));
            }
            u
        },
        msgs: Vec::new(),
        pairs: found,
        upto: last,
        ops: true,
    };
    if failures >= MAX_ATTEMPTS {
        ledger(db, s, &ask, model, "failed", failures, "model_failed", now_ms)?;
        for p in &ask.pairs {
            cache(db, s, p, model, "unknown", "", 0, now_ms)?;
        }
        set_cursor(db, s, "judge", JUDGE_VERSION, model, at, 0, 0, now_ms)?;
        return Ok(None);
    }
    Ok(Some(ask))
}

/// The messages just before a batch, so "it" and "she" are understood; no facts are taken from them.
fn context_lines(db: &mut dyn Db, first: i64, group: &str) -> Result<String> {
    let mut before = rows(db, "SELECT ref FROM smr_triage WHERE eid < ? AND subject = ? ORDER BY eid DESC LIMIT ?", &[first.into(), own::ME.into(), personal::CONTEXT_MSGS.into()])?;
    before.reverse();
    let mut out = String::new();
    for r in &before {
        if crate::store::group_of(db, &t(r, 0))? != group {
            continue;
        }
        if let Some((text, _, _)) = page::load(db, &t(r, 0), true)? {
            out.push_str(&format!("CONTEXT: {}\n", cut(&text, personal::CONTEXT_TEXT)));
        }
    }
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// Pairs of facts of one entity within [`PAIR_DAYS`] of each other that the judge has not seen for this model and prompt
/// version and that no typed pass already flagged, at most `limit`. Indexed by `smr_fact_entity`; bounded by the limit.
fn pairs(db: &mut dyn Db, model: &str, after: i64, limit: i64) -> Result<Vec<Pair>> {
    // Each fact (b) with only the JUDGE_WINDOW most recent earlier facts (a) of its entity within the date window, newest first.
    let r = rows(
        db,
        &"SELECT a.id, b.id, a.value_hash, b.value_hash, a.claim, b.claim, a.entity, a.section, b.section, a.attribute || '|' || lower(a.claim_unit), b.attribute || '|' || lower(b.claim_unit), a.attribute, b.attribute, a.valid_from_ms, b.valid_from_ms FROM smr_fact b JOIN smr_fact a \
         ON a.id IN (SELECT x.id FROM smr_fact x WHERE x.subject = b.subject AND x.entity = b.entity AND x.id < b.id AND x.status NOT IN ('rejected', 'merged') \
                       AND b.valid_from_ms BETWEEN x.valid_from_ms - ?1 AND x.valid_from_ms + ?1 ORDER BY x.id DESC LIMIT ?6) \
         WHERE b.id > ?7 AND b.status NOT IN ('rejected', 'merged') AND b.extractor != 'brain-model@1/assistant' AND a.value_hash != b.value_hash AND {same} \
           AND NOT EXISTS (SELECT 1 FROM smr_judge_cache c WHERE c.hash_a = a.value_hash AND c.hash_b = b.value_hash AND c.model = ?2 AND c.prompt_version = ?3 AND c.truncation = ?4) \
           AND NOT EXISTS (SELECT 1 FROM smr_contradiction x WHERE x.subject = a.subject AND x.a = 'fact:' || a.id AND x.b = 'fact:' || b.id) \
         ORDER BY b.id, a.id DESC LIMIT ?5"
            .replace("{same}", &format!("{} = {}", crate::store::group_sql("a.source"), crate::store::group_sql("b.source"))),
        &[(PAIR_DAYS * DAY_MS).into(), model.into(), JUDGE_VERSION.into(), JUDGE_TRUNCATION.into(), limit.into(), JUDGE_WINDOW.into(), after.into()],
    )?;
    Ok(r.iter()
        .map(|r| Pair {
            a: n(r, 0),
            b: n(r, 1),
            hash_a: t(r, 2),
            hash_b: t(r, 3),
            claim_a: t(r, 4),
            claim_b: t(r, 5),
            entity: t(r, 6),
            section: super::enrich::section_union(&t(r, 7), &t(r, 8)),
            typed_a: if t(r, 11).is_empty() { String::new() } else { t(r, 9) },
            typed_b: if t(r, 12).is_empty() { String::new() } else { t(r, 10) },
            attr_a: t(r, 11),
            attr_b: t(r, 12),
            day_a: n(r, 13),
            day_b: n(r, 14),
        })
        .collect())
}

/// Words too common to say what a statement is about.
const COMMON: [&str; 46] = [
    "that", "this", "with", "have", "from", "they", "their", "there", "were", "been", "also", "just", "very", "much", "more", "some", "when", "what", "will",
    "about", "every", "does", "doing", "goes", "gets", "still", "again", "often", "always", "never", "now", "today", "child", "said", "says", "like", "likes",
    "his", "her", "the", "morning", "night", "tonight", "evening", "latest", "reading",
];
/// The words of a statement that say what it is about: four letters or more, not common, not a name of the subject, as five-letter stems
/// (so `allergies` and `allergic`, `sleeps` and `sleeping` meet).
fn subject_words(claim: &str, subject: &str, people: &[String]) -> Vec<String> {
    let mut skip: Vec<String> = squash(subject).split(' ').map(ToString::to_string).collect();
    skip.extend(people.iter().cloned());
    let mut out: Vec<String> = Vec::new();
    for w in squash(claim).split(' ') {
        if w.chars().count() < 4 || COMMON.contains(&w) || skip.iter().any(|x| x == w) {
            continue;
        }
        let stem: String = w.chars().take(5).collect();
        if !out.contains(&stem) {
            out.push(stem);
        }
    }
    out
}
/// Whether A is a plan or an intention ("planning to", "going to", "will", "wants to") and B, from the same day or later, states the same thing without one
/// (they share at least two subject words), so B is the plan carried out.
fn plan_then_done(p: &Pair, names: &Names) -> bool {
    let plan = |c: &str| {
        let l = squash(c);
        ["planning to", "plan to", "plans to", "going to", "will", "wants to", "want to", "intend to", "next month", "next week", "tomorrow"].iter().any(|w| contains_words(&l, w))
    };
    if p.day_b < p.day_a || !plan(&p.claim_a) || plan(&p.claim_b) {
        return false;
    }
    shared_words(p, names) >= 2
}
/// How many subject words two statements share (names of the people on record and common words left out).
fn shared_words(p: &Pair, names: &Names) -> usize {
    let people: Vec<String> = names.contacts.iter().flat_map(|(_, nm)| squash(nm).split(' ').map(ToString::to_string).collect::<Vec<_>>()).collect();
    let a = subject_words(&p.claim_a, names.subject_name, &people);
    subject_words(&p.claim_b, names.subject_name, &people).iter().filter(|w| a.contains(w)).count()
}
/// Whether two statements share a word that says what they are about, and are not both of one typed thing (which the typed pass decides).
fn related(p: &Pair, names: &Names) -> bool {
    if !p.typed_a.is_empty() && p.typed_a == p.typed_b {
        return false;
    }
    // Two typed values of different things (a medicine's strength and a tablet's time, two different medicines) are not about one thing:
    // code compares a typed value only with the same attribute of the same thing, so there is nothing for the model to decide.
    if !p.typed_a.is_empty() && !p.typed_b.is_empty() {
        return false;
    }
    // A measured score (the typed attribute `result`, read by code from its numbers) is a point on a trend: two scores of one skill on two
    // days are progress, not a contradiction, and a score is never compared with a fragment about the same session.
    if p.attr_a == "result" || p.attr_b == "result" {
        return false;
    }
    // The names of the people on record are not what two statements are about (every fact of one person names them).
    let people: Vec<String> = names.contacts.iter().flat_map(|(_, nm)| squash(nm).split(' ').map(ToString::to_string).collect::<Vec<_>>()).collect();
    let a = subject_words(&p.claim_a, names.subject_name, &people);
    subject_words(&p.claim_b, names.subject_name, &people).iter().any(|w| a.contains(w))
}

#[allow(clippy::too_many_arguments)]
fn cache(db: &mut dyn Db, subject: &str, p: &Pair, model: &str, verdict: &str, severity: &str, confidence: i64, now_ms: i64) -> Result<()> {
    db.exec(
        "INSERT OR REPLACE INTO smr_judge_cache(subject, hash_a, hash_b, model, prompt_version, truncation, verdict, severity, confidence, at_ms) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[subject.into(), p.hash_a.as_str().into(), p.hash_b.as_str().into(), model.into(), JUDGE_VERSION.into(), JUDGE_TRUNCATION.into(), verdict.into(), severity.into(), confidence.into(), now_ms.into()],
    )?;
    Ok(())
}

// ---- applying a reply ------------------------------------------------------------------------------------------------

fn json_of(reply: &str) -> Option<Value> {
    let (a, z) = (reply.find('{')?, reply.rfind('}')?);
    if let Ok(v) = json::parse(reply.get(a..=z)?) {
        return Some(v);
    }
    // A reply cut off by the model's length limit: the items that are whole are kept.
    let mut end = z + 1;
    while end > a {
        if let Ok(v) = json::parse(&format!("{}]}}", &reply[a..end])) {
            return Some(v);
        }
        end = a + reply[a..end - 1].rfind('}')? + 1;
    }
    None
}
fn num_of(v: &Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        Value::Num(s) => s.parse().ok(),
        Value::Str(s) => s.trim().parse().ok(),
        _ => None,
    }
}
fn digits_of(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push(core::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// The day (ms, UTC midnight) the words `when` say, relative to the message sent at `at_ms`: an ISO date, "1 October",
/// "October 1st 2026", "yesterday", "today", "last week". Anything else is `None`: the message's own time stands. The model
/// never supplies the date; code reads the words the message contains.
pub fn resolve_when(when: &str, at_ms: i64) -> Option<i64> {
    let w = squash(when);
    let today = at_ms.div_euclid(DAY_MS);
    match w.as_str() {
        "today" | "this morning" | "tonight" => return Some(today * DAY_MS),
        "yesterday" => return Some((today - 1) * DAY_MS),
        "last week" => return Some((today - 7) * DAY_MS),
        _ => {}
    }
    // "from 4 August", "since 1 June": the lead-in word is not part of the date.
    let w = w.strip_prefix("from ").or_else(|| w.strip_prefix("since ")).or_else(|| w.strip_prefix("on ")).or_else(|| w.strip_prefix("starting ")).map_or(w.clone(), str::to_string);
    let toks: Vec<&str> = w.split(' ').collect();
    // Words that look ahead from the day the message was sent: "tomorrow", "next week" (its Monday), "next month" (its 1st),
    // "Monday" and "next Friday" (the first such day after the message's own). "since Monday" looks back and is not read here.
    if !(squash(when).starts_with("since ")) {
        let wd = |t: &str| ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"].iter().position(|d| t.len() >= 3 && d.starts_with(t));
        let ahead = |target: usize| {
            let delta = (target as i64 - i64::from(time::weekday_of_day(today)) + 7) % 7;
            today + if delta == 0 { 7 } else { delta }
        };
        let day = match toks.as_slice() {
            ["tomorrow"] => Some(today + 1),
            ["next", "week"] => Some(today + 7 - i64::from(time::weekday_of_day(today))),
            ["next", "month"] => {
                let (y, m, _) = time::civil_from_days(today);
                Some(if m == 12 { time::days_from_civil(y + 1, 1, 1) } else { time::days_from_civil(y, m + 1, 1) })
            }
            ["next", d] if wd(d).is_some() => wd(d).map(ahead),
            // A bare weekday is a date only after "from"/"starting" ("from Monday"); "the lesson is on Thursday" says what day, not since when.
            [d] if wd(d).is_some() && (squash(when).starts_with("from ") || squash(when).starts_with("starting ")) => wd(d).map(ahead),
            _ => None,
        };
        if let Some(day) = day {
            return Some(day * DAY_MS);
        }
    }
    // 2026 10 01 (an ISO date squashed).
    if toks.len() == 3 && toks[0].len() == 4 && toks[0].chars().all(|c| c.is_ascii_digit()) {
        let (y, m, d) = (toks[0].parse::<i64>().ok()?, toks[1].parse::<u32>().ok()?, toks[2].parse::<u32>().ok()?);
        if !(1..=12).contains(&m) || d == 0 || d > time::days_in_month(y, m) {
            return None;
        }
        return Some(time::days_from_civil(y, m, d) * DAY_MS);
    }
    let (mut day, mut month, mut year) = (None, None, None);
    for tok in &toks {
        let digits: String = tok.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() {
            let rest = &tok[digits.len()..];
            if !(rest.is_empty() || matches!(rest, "st" | "nd" | "rd" | "th")) {
                return None;
            }
            let v: i64 = digits.parse().ok()?;
            if digits.len() == 4 {
                year = Some(v);
            } else if day.is_none() {
                day = Some(v as u32);
            } else {
                return None;
            }
        } else if tok.len() >= 3 && let Some(i) = MONTHS.iter().position(|m| tok.starts_with(m)) {
            month = Some(i as u32 + 1);
        }
    }
    let (d, m) = (day?, month?);
    let (y0, _, _) = time::civil_from_days(today);
    let y = year.unwrap_or(y0);
    if d == 0 || d > time::days_in_month(y, m) {
        return None;
    }
    let mut at = time::days_from_civil(y, m, d);
    // No year said: the latest such day not after a week past the message.
    if year.is_none() && at > today + 7 {
        at = time::days_from_civil(y - 1, m, d.min(time::days_in_month(y - 1, m)));
    }
    Some(at * DAY_MS)
}

/// Applies the model's reply to `ask` (`None`: the call failed). In one transaction: the proposals are written, the ledger
/// row is `done`, the phase's cursor moves; or, on a reply that cannot be used, the failure is counted and the next try is
/// delayed (the cursor stays). Returns what was written and dropped.
pub fn apply(db: &mut dyn Db, names: &Names, ask: &Ask, reply: Option<&str>, model: &str, now_ms: i64) -> Result<Applied> {
    let s = names.subject;
    let parsed = reply.and_then(json_of);
    let key = match ask.phase {
        "facts" => "facts",
        "takes" => "takes",
        _ => "verdicts",
    };
    // An empty object ("{}") is how some models say "none": the same as an empty list, not a failed reply that waits and asks again.
    let list: Option<Vec<Value>> = parsed
        .as_ref()
        .and_then(|v| v.get(key))
        .map(|a| a.arr().to_vec())
        .or_else(|| parsed.as_ref().filter(|v| matches!(v, Value::Obj(o) if o.is_empty())).map(|_| Vec::new()));
    let Some(list) = list else {
        let (at, failures, _) = cursor(db, ask.phase, ask.prompt_version, model)?;
        let wait = (30_000i64 << failures.clamp(0, 5)).min(600_000);
        db.transaction(&mut |db| {
            set_cursor(db, s, ask.phase, ask.prompt_version, model, at, failures + 1, now_ms + wait, now_ms)?;
            ledger(db, s, ask, model, "retry", failures + 1, if reply.is_none() { "no_reply" } else { "not_json" }, now_ms)
        })?;
        return Ok(Applied { failed: true, ..Applied::default() });
    };
    let mut out = Applied::default();
    db.transaction(&mut |db| {
        out = Applied::default();
        let mut book = Book::load(db, s)?;
        match ask.phase {
            "facts" => {
                let own_store = own::is_self(s);
                for v in list.iter().take(ask.msgs.len() * if own_store { personal::PER_MSG } else { PER_MSG }) {
                    match write_fact(db, names, &book, ask, v, now_ms)? {
                        true => out.written += 1,
                        false => out.dropped += 1,
                    }
                    // A belief of someone else is also kept as their take.
                    if own_store && v.text("kind") == "take" {
                        out.written += i64::from(write_take(db, names, &mut book, ask, v, now_ms)?);
                    }
                }
            }
            "takes" => {
                for v in list.iter().take(ask.msgs.len() * PER_MSG) {
                    match write_take(db, names, &mut book, ask, v, now_ms)? {
                        true => out.written += 1,
                        false => out.dropped += 1,
                    }
                }
            }
            _ => {
                for v in list.iter().take(ask.pairs.len()) {
                    let Some(p) = (num_of(v, "pair").map(|x| x as usize)).and_then(|i| i.checked_sub(1)).and_then(|i| ask.pairs.get(i)) else {
                        out.dropped += 1;
                        continue;
                    };
                    let yes = matches!(v.get("contradicts"), Some(Value::Bool(true)));
                    let sev = match v.text("severity") {
                        x @ ("low" | "medium" | "high") => x,
                        _ => "medium",
                    };
                    let conf = (num_of(v, "confidence").unwrap_or(0.0) * 100.0).clamp(0.0, 100.0) as i64;
                    // Below the floor the verdict is dropped (not cached as a clash).
                    // B replaces A (a dated change, or a plan that happened): A's validity ends where B's begins; no clash (the brain notes 10.3).
                    // Only for two untyped statements that share two subject words: a typed value (an amount, a time) is ended by code from a dated change,
                    // never by a model's word, and two statements about different things replace nothing.
                    let update = !yes && matches!(v.get("update"), Some(Value::Bool(true))) && conf >= JUDGE_FLOOR && p.day_b >= p.day_a && p.attr_a.is_empty() && p.attr_b.is_empty() && shared_words(p, names) >= 2;
                    if update {
                        db.exec("UPDATE smr_fact SET valid_until_ms = ?1 WHERE id = ?2 AND valid_until_ms IS NULL AND valid_from_ms <= ?1", &[p.day_b.into(), p.a.into()])?;
                    }
                    let verdict = if yes && conf >= JUDGE_FLOOR { "contradicts" } else if update { "update" } else { "consistent" };
                    cache(db, s, p, model, verdict, sev, conf, now_ms)?;
                    if verdict == "contradicts" {
                        out.written += i64::from(super::contra::judged(db, s, p, sev, conf, now_ms)?);
                    }
                }
                // Pairs of one repeated sentence count against its few judged pairs.
                for p in &ask.pairs {
                    let f = family(&p.claim_b);
                    if family(&p.claim_a) == f {
                        db.exec("INSERT INTO smr_judge_family(subject, fam, n) VALUES(?1, ?2, 1) ON CONFLICT(subject, fam) DO UPDATE SET n = n + 1", &[s.into(), f.as_str().into()])?;
                    }
                }
                // Pairs the reply did not mention are cached unknown (not asked again for this model and prompt).
                for (i, p) in ask.pairs.iter().enumerate() {
                    if !list.iter().any(|v| num_of(v, "pair").is_some_and(|x| x as usize == i + 1)) {
                        cache(db, s, p, model, "unknown", "", 0, now_ms)?;
                    }
                }
            }
        }
        ledger(db, s, ask, model, "done", 1, "", now_ms)?;
        let at = if ask.phase == "judge" { cursor(db, "judge", JUDGE_VERSION, model)?.0 } else { ask.upto };
        set_cursor(db, s, ask.phase, ask.prompt_version, model, at, 0, 0, now_ms)?;
        // The graph phases and the profiles read what was written: the cycle goes round again.
        db.exec("UPDATE smr_enrich_job SET state = 'queued', finished_ms = 0, next_ms = 0 WHERE id = 1", &[])?;
        Ok(())
    })?;
    Ok(out)
}

fn msg_of<'a>(ask: &'a Ask, v: &Value) -> Option<&'a Msg> {
    let i = num_of(v, "msg")? as usize;
    ask.msgs.get(i.checked_sub(1)?)
}

/// The target a name in a message stands for: the first person, skill or medicine the alias book finds, else the subject.
fn entity_of(book: &Book, names: &Names, about: &str) -> String {
    let w = squash(about);
    if w.is_empty() || w == "subject" || w == crate::domain::subject_kind() || w == squash(names.subject_name) {
        return format!("person:{}", names.subject);
    }
    book.find(about).into_iter().map(|(t, _)| t).find(|t| t.starts_with("person:") || t.starts_with("skill:") || t.starts_with("medicine:")).unwrap_or_else(|| format!("person:{}", names.subject))
}

/// Who a claim of a person's own store is about: the owner, a person on record, or else the name the model gave (`named:..`), which
/// is never taken for the owner: nothing said of someone else describes the owner.
fn own_entity(db: &mut dyn Db, names: &Names, book: &Book, m: &Msg, about: &str, claim: &str, now_ms: i64) -> Result<String> {
    let me = format!("person:{}", names.subject);
    let w = squash(about);
    own::propose_possessives(db, names.subject, &m.cite, &m.text, &m.sender, now_ms)?;
    if ["me", "i", "myself", "owner", "the owner", "user", "the user", "child"].contains(&w.as_str()) || w == squash(names.subject_name) || own::owner_name(db)?.is_some_and(|o| o == w) {
        return Ok(me);
    }
    if w.is_empty() {
        return Ok(own::person_named(db, claim)?.map_or(me, |id| format!("person:{id}")));
    }
    if let Some(found) = book.find(about).into_iter().map(|(t, _)| t).find(|t| t.starts_with("person:") || t.starts_with("skill:") || t.starts_with("medicine:")) {
        return Ok(found);
    }
    own::propose(db, names.subject, about, &m.cite, &m.text, &m.sender, now_ms)?;
    Ok(own::person_named(db, about)?.map_or_else(|| format!("named:{w}"), |id| format!("person:{id}")))
}

/// The extractor a fact stated by the caller carries.
pub const CALLER: &str = "caller";

/// The hint of the note a message rests on.
fn hint_of(db: &mut dyn Db, subject: &str, m: &Msg) -> Result<super::hints::Hint> {
    let key = match m.cite.split_once(':') {
        Some(("note", k)) => k.to_string(),
        Some(("event", e)) => rows(db, "SELECT note FROM smriti_mem_event WHERE key = ?", &[e.into()])?.first().and_then(|r| r.first()).and_then(Sql::text).unwrap_or("").to_string(),
        _ => return Ok(super::hints::Hint::default()),
    };
    super::hints::of(db, subject, &key)
}

/// Whether the caller already stated this claim for this note: nearly the same words.
fn said_by_caller(db: &mut dyn Db, subject: &str, cite: &str, claim: &str) -> Result<bool> {
    let words = |t: &str| -> alloc::collections::BTreeSet<String> {
        t.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3).map(|w| w.to_lowercase().chars().take(5).collect()).collect()
    };
    let new = words(claim);
    let found = rows(db, "SELECT claim FROM smr_fact WHERE subject = ? AND source = ? AND extractor = ?", &[subject.into(), cite.into(), CALLER.into()])?;
    Ok(found.iter().filter_map(|r| r.first().and_then(Sql::text)).any(|c| {
        let old = words(c);
        let both = old.intersection(&new).count();
        both * 5 >= (old.len() + new.len() - both) * 3
    }))
}

/// A fact the caller states with a note of the owner's: kept in the fact table as `caller`'s, resting on that note. `about` is
/// who it is about (empty: read from the claim, else the owner); a relative `when` counts from the note's time.
#[allow(clippy::too_many_arguments)]
pub fn caller_fact(db: &mut dyn Db, names: &Names, note: &str, section: &str, text: &str, at_ms: i64, claim: &str, about: &str, when: &str, kind: &str, now_ms: i64) -> Result<bool> {
    let claim = claim.split_whitespace().collect::<Vec<_>>().join(" ");
    if claim.is_empty() || claim.chars().count() > 240 {
        return Err(crate::MemoryError("A fact's claim is 1 to 240 characters".into()));
    }
    let (claim, mut from) = super::dates::absolute(&claim, at_ms);
    if !when.trim().is_empty() {
        from = resolve_when(when, at_ms).or_else(|| super::dates::resolve(when, at_ms));
    }
    let kind = if FACT_KINDS.contains(&kind) { kind } else { "fact" };
    let book = Book::load(db, names.subject)?;
    let m = Msg { eid: 0, at_ms, section: section.to_string(), cite: format!("note:{note}"), sender: String::new(), sender_name: String::new(), assistant: false, text: text.to_string() };
    let entity = own_entity(db, names, &book, &m, about, &claim, now_ms)?;
    let hash = page::digest(&[&squash(&claim)]);
    if super::withdraw::is_withdrawn(db, names.subject, &claim)? {
        return Ok(false);
    }
    let done = db.exec(
        "INSERT OR IGNORE INTO smr_fact(subject, section, claim, kind, entity, attributed_to, attribute, valid_from_ms, source, span, extractor, confidence, value_hash, status, recorded_ms) \
         VALUES(?, ?, ?, ?, ?, '', '', ?, ?, '', ?, 90, ?, 'proposed', ?)",
        &[names.subject.into(), section.into(), claim.as_str().into(), kind.into(), entity.as_str().into(), from.unwrap_or(at_ms).into(), m.cite.as_str().into(), CALLER.into(), hash.as_str().into(), now_ms.into()],
    )?;
    if done > 0 {
        let id = rows(db, "SELECT id FROM smr_fact WHERE subject = ? AND source = ? AND value_hash = ?", &[names.subject.into(), m.cite.as_str().into(), hash.as_str().into()])?.first().map_or(0, |r| n(r, 0));
        let people = own::people(db)?;
        super::names::link(db, names.subject, id, &claim, core::iter::once(about).chain(people.iter().map(|p| p.1.as_str())))?;
        let _ = crate::store::add_keys(db, &crate::store::Config::default(), note, &claim);
    }
    Ok(done > 0)
}

fn write_fact(db: &mut dyn Db, names: &Names, book: &Book, ask: &Ask, v: &Value, now_ms: i64) -> Result<bool> {
    let Some(m) = msg_of(ask, v) else { return Ok(false) };
    let claim = v.text("claim").trim();
    let quote = v.text("quote");
    // An assistant's list is long: its claim is cut at the limit, not lost.
    let long = if m.assistant { false } else { claim.chars().count() > 240 };
    if claim.is_empty() || long || !contains_words(&m.text, quote) {
        return Ok(false);
    }
    // A number in the claim is a number of the message.
    let have = digits_of(&m.text);
    let own_store = own::is_self(names.subject);
    if digits_of(claim).iter().any(|d| !have.contains(d) && !(own_store && personal::says_number(&m.text, d))) {
        return Ok(false);
    }
    // Dates by code: the words must be the message's own; the day is code's.
    let when = v.text("when").trim();
    let mut from = m.at_ms;
    let mut dated = false;
    if !when.is_empty() {
        // A model that fills `when` with a date the message does not say loses the date, not the fact, in a self-store (small
        // models do this; a person's store, tuned on larger ones, still drops the unit).
        if !contains_words(&m.text, when) && !own::is_self(names.subject) {
            return Ok(false);
        }
        if !contains_words(&m.text, when) {
            // no date: the fact is as old as the message
        } else if let Some(d) = resolve_when(when, m.at_ms) {
            from = d;
            dated = true;
        }
    }
    // A person's own store: the claim keeps no relative time word. Code counts it from the message's day and writes the date in, so a
    // reader never counts it again from the day it reads. The words are the message's own (`when`), read in English (`when_en`).
    let mut claim = claim.to_string();
    if own::is_self(names.subject) {
        let said = if !when.is_empty() && contains_words(&m.text, when) { Some(v.text("when_en").trim()).filter(|w| !w.is_empty()).or(Some(when)) } else { None };
        if let Some(d) = said.and_then(|w| resolve_when(w, m.at_ms).or_else(|| super::dates::resolve(w, m.at_ms))) {
            from = d;
            dated = true;
        }
        let (absolute, first) = super::dates::absolute(&claim, m.at_ms);
        claim = absolute;
        match first {
            Some(day) if !dated => {
                from = day;
                dated = true;
            }
            Some(_) => {}
            // The model left the time out of the claim: it is put back, at the precision the words have.
            None => {
                if let Some(period) = said.and_then(|w| super::dates::named(w, m.at_ms)) {
                    claim = format!("{} ({period}).", claim.trim_end_matches('.'));
                }
            }
        }
    }
    // What an assistant said says so, whatever the model wrote, so it is never read as the owner's.
    if m.assistant {
        if !claim.starts_with("Assistant") {
            claim = format!("Assistant said: {claim}");
        }
        claim = cut(&claim, 240);
    }
    let claim = claim.as_str();
    let value = v.text("value").trim();
    let mut value = if !value.is_empty() && contains_words(&m.text, value) { value.to_string() } else { String::new() };
    let mut unit = cut(v.text("unit"), 24);
    let mut kind = match v.text("kind") {
        "take" if own::is_self(names.subject) => "idea",
        k if FACT_KINDS.contains(&k) => k,
        _ => "fact",
    };
    // A typed attribute is read by code from the quoted words (see [`super::typed`]); the model's name for it is a hint. A name code
    // cannot read stays only for a class teacher, whose value must be words of the message.
    let hint = v.text("attribute");
    let typed = typed::detect(quote, hint).or_else(|| typed::detect(claim, hint));
    // A measured score keeps the model's own value and unit; code only marks it a `result` (a trend point, never a clash) and refuses one
    // that is of no skill at all ("4 out of 5 on his own" with nothing before it).
    if let Some(t) = typed.as_ref().filter(|t| t.attribute == "result")
        && t.qualifier.is_empty() {
            return Ok(false);
        }
    let attribute = match &typed {
        Some(t) if t.attribute == "result" => "result",
        Some(t) => {
            value = t.value.clone();
            unit = cut(&t.qualifier, 24);
            // A message that says the thing changed ("increased to 10 mg", "now on", "instead of") ends the earlier value from its own day,
            // even when the model gave no date words (a small model often does not): code reads the change, not the model.
            if dated || says_change(quote) || says_change(claim) {
                kind = CHANGE_KIND;
            }
            t.attribute
        }
        None if hint == "class_teacher" && !value.is_empty() => "class_teacher",
        None => "",
    };
    // An assistant's words are about the assistant: no typed value, no end or update of anything on record.
    let (kind, attribute) = if m.assistant { ("fact", "") } else { (kind, attribute) };
    if m.assistant {
        (value, unit) = (String::new(), String::new());
    }
    let entity = if m.assistant {
        if m.sender.is_empty() { "named:assistant".to_string() } else { format!("person:{}", m.sender) }
    } else if own_store {
        own_entity(db, names, book, m, v.text("about"), claim, now_ms)?
    } else {
        entity_of(book, names, v.text("about"))
    };
    let attributed = if m.sender.is_empty() { String::new() } else { format!("person:{}", m.sender) };
    let hash = page::digest(&[&squash(claim)]);
    // A claim the owner withdrew is not written again (the brain notes 11.1).
    if super::withdraw::is_withdrawn(db, names.subject, claim)? {
        return Ok(false);
    }
    let confidence = (num_of(v, "confidence").unwrap_or(0.7) * 100.0).clamp(0.0, 90.0) as i64;
    let op = if own_store && ask.ops && !m.assistant { personal::op(v.text("op"), v.text("target")) } else { personal::Op::Add };
    // What the model says about a known fact is honoured only where code allows it; otherwise the claim is simply added.
    match op {
        personal::Op::Same(target) if personal::may_touch(db, target, &m.section, &entity, &m.cite, m.at_ms)? => {
            personal::same(db, target, &entity, &attributed, &m.cite, cut(quote, 240).as_str(), now_ms)?;
            return Ok(true);
        }
        personal::Op::Delete(target) if personal::may_touch(db, target, &m.section, &entity, &m.cite, m.at_ms)? => {
            personal::end(db, target, m.at_ms, &m.cite)?;
            return Ok(true);
        }
        _ => {}
    }
    if own_store && said_by_caller(db, names.subject, &m.cite, claim)? {
        return Ok(false);
    }
    let done = db.exec(
        "INSERT OR IGNORE INTO smr_fact(subject, section, claim, kind, entity, attributed_to, attribute, valid_from_ms, source, span, extractor, confidence, claim_value, claim_unit, value_hash, status, recorded_ms) \
         VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'proposed', ?)",
        &[
            names.subject.into(),
            m.section.as_str().into(),
            claim.into(),
            kind.into(),
            entity.as_str().into(),
            attributed.as_str().into(),
            attribute.into(),
            from.into(),
            m.cite.as_str().into(),
            cut(quote, 240).as_str().into(),
            if m.assistant { personal::ASSISTANT_EXTRACTOR } else { EXTRACTOR }.into(),
            confidence.into(),
            value.as_str().into(),
            unit.as_str().into(),
            hash.as_str().into(),
            now_ms.into(),
        ],
    )?;
    if done > 0
        && let personal::Op::Update(target) = op
        && personal::may_touch(db, target, &m.section, &entity, &m.cite, from)?
    {
        personal::end(db, target, from, &m.cite)?;
    }
    // Fact-augmented key expansion (LongMemEval, Wu et al. 2025): the fact is also searched with its note, so a question worded like the fact
    // ("acquired a necklace") finds the message that said it in other words. The note's body is not changed; a failure here costs nothing.
    if done > 0 && own_store {
        let id = rows(db, "SELECT id FROM smr_fact WHERE subject = ? AND source = ? AND value_hash = ?", &[names.subject.into(), m.cite.as_str().into(), hash.as_str().into()])?.first().map_or(0, |r| n(r, 0));
        let said = v.get("names").map(|a| a.arr().to_vec()).unwrap_or_default();
        super::names::link(db, names.subject, id, claim, said.iter().filter_map(Value::str))?;
    }
    if done > 0
        && let Some(note) = m.cite.strip_prefix("note:")
    {
        let _ = crate::store::add_keys(db, &crate::store::Config::default(), note, claim);
    }
    Ok(done > 0)
}

fn write_take(db: &mut dyn Db, names: &Names, book: &mut Book, ask: &Ask, v: &Value, now_ms: i64) -> Result<bool> {
    // An assistant holds no takes.
    let Some(m) = msg_of(ask, v).filter(|m| !m.assistant) else { return Ok(false) };
    let claim = v.text("claim").trim();
    let quote = v.text("quote");
    if claim.is_empty() || claim.chars().count() > 240 || !contains_words(&m.text, quote) {
        return Ok(false);
    }
    // Holder, not subject: the person who believes it must be the sender or be named in the message.
    let holder_text = v.text("holder");
    let mut holder = String::new();
    if matches!(squash(holder_text).as_str(), "i" | "me" | "sender") {
        holder = m.sender.clone();
    } else {
        let sent = squash(&m.sender_name);
        for (target, _) in book.find(holder_text) {
            if let Some(node) = target.strip_prefix("person:") {
                let own = !m.sender.is_empty() && node == m.sender;
                let named = book.find(&m.text).iter().any(|(x, _)| *x == target);
                if own || named || (!sent.is_empty() && squash(holder_text) == sent) {
                    holder = node.to_string();
                    break;
                }
            }
        }
    }
    // The subject is who a take is often about, never who holds it here (the first extraction rule: holder is not subject).
    let own_store = own::is_self(names.subject);
    if holder.is_empty() && own_store && m.sender.is_empty() && matches!(squash(holder_text).as_str(), "i" | "me" | "sender") {
        holder = names.subject.to_string();
    }
    // In a person's own store their own opinion is a take too.
    if holder.is_empty() || (holder == names.subject && !own_store) {
        return Ok(false);
    }
    let hint = if own_store { hint_of(db, names.subject, m)? } else { super::hints::Hint::default() };
    let lens = hint.lenses.iter().find(|l| squash(l) == squash(v.text("lens"))).cloned().unwrap_or_default();
    if hint.only && lens.is_empty() {
        return Ok(false);
    }
    let entity = entity_of(book, names, v.text("about"));
    let kind = if TAKE_KINDS.contains(&v.text("kind")) { v.text("kind") } else { "take" };
    let reported = if holder == m.sender { String::new() } else { m.sender.clone() };
    let mut weight = ((num_of(v, "weight").unwrap_or(0.5).clamp(0.05, 0.95) * 20.0 + 0.5) as i64).clamp(1, 19) * 5;
    if !reported.is_empty() {
        weight = weight.min(70);
    }
    let hash = page::digest(&[&squash(claim), &holder]);
    if super::withdraw::is_withdrawn(db, names.subject, claim)? {
        return Ok(false);
    }
    let done = db.exec(
        "INSERT OR IGNORE INTO smr_take(subject, section, claim, kind, holder, entity, reported_by, weight, since_ms, source, span, extractor, value_hash, status, recorded_ms, lens) \
         VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'proposed', ?, ?)",
        &[
            names.subject.into(),
            m.section.as_str().into(),
            claim.into(),
            kind.into(),
            format!("person:{holder}").as_str().into(),
            entity.as_str().into(),
            reported.as_str().into(),
            weight.into(),
            m.at_ms.into(),
            m.cite.as_str().into(),
            cut(quote, 240).as_str().into(),
            EXTRACTOR.into(),
            hash.as_str().into(),
            now_ms.into(),
            lens.as_str().into(),
        ],
    )?;
    let _ = alias::norm("");
    Ok(done > 0)
}
