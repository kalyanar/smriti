//! `read: "facts" | "auto"`: a read answered from the brain's facts first, each with the note it came from, within a
//! budget of characters. Raw text of the best notes fills in where facts are too few, where a note has not been read
//! into facts yet, and (`auto`) in the share of the budget facts leave.
use crate::cheap::{self, Source};
use crate::{Models, config};
use smriti_memory::brain::{factread::{self, Space}, own};
use smriti_memory::store::{Scope, State};
use smriti_memory::{Db, Kind, MemoryError, Sql, store};

/// Fewer facts than this and the best notes are read as well.
const FEW: usize = 3;
/// Notes not yet read into facts that are read raw, at most.
const FRESH: usize = 3;
/// Characters of a note read raw.
const RAW_CHARS: usize = 300;
/// Asked what an assistant said: the share of the budget its facts get, and the characters of each of its messages read raw
/// (the words as said answer such a question more often than a claim does; LongMemEval keeps them as the value read).
const SAID_SHARE: usize = 40;
const SAID_CHARS: usize = 700;

/// One line given to a reader, with the note it rests on.
pub(crate) struct Line {
    pub key: String,
    pub kind: String,
    pub subject: String,
    pub at_ms: i64,
    pub text: String,
    pub score: f64,
    pub fact: bool,
}

/// A note of the search: `(key, body)`, best first.
pub(crate) type Found<'a> = (&'a str, &'a str);

/// Whether the brain has not read the note yet: its event is past the facts cursor.
fn fresh(db: &mut dyn Db, key: &str) -> Result<bool, MemoryError> {
    let cursor = db.query("SELECT COALESCE(MAX(CAST(input_hash AS INTEGER)), 0) FROM smr_cycle WHERE unit = 'cursor:facts'", &[])?.first().and_then(|r| r.first()).and_then(Sql::int).unwrap_or(0);
    Ok(!db.query("SELECT 1 FROM smriti_mem_event WHERE key = ? AND id > ?", &[format!("ev:{key}").as_str().into(), cursor.into()])?.is_empty())
}

/// What a call really reads: `notes` when the store has no brain, or when an `auto` read finds no fact in it at all (with no
/// chat model the notes are read whole, neighbours and snippets included, as with `notes`).
pub(crate) fn effective(db: &mut dyn Db, source: Source) -> Result<Source, MemoryError> {
    let none = source == Source::Notes
        || db.query("SELECT 1 FROM sqlite_master WHERE name = 'smr_fact'", &[])?.is_empty()
        || (source == Source::Auto && db.query("SELECT 1 FROM smr_fact LIMIT 1", &[])?.is_empty());
    Ok(if none { Source::Notes } else { source })
}

/// The lines for `question`, facts first, or `None` when the call reads notes.
pub(crate) fn lines(db: &mut dyn Db, models: &mut Models, source: Source, question: &str, found: &[Found], scope: Option<&Scope>) -> Result<Option<Vec<Line>>, MemoryError> {
    if effective(db, source)? == Source::Notes {
        return Ok(None);
    }
    let cfg = config(models);
    let (model, vector) = match models.embed.as_mut() {
        Some(e) if cfg.vectors => (e.model().to_string(), e.embed(question, Kind::Query).ok()),
        _ => (String::new(), None),
    };
    let space = Space { model: &model, dim: cfg.dim, scale: cfg.scale };
    let keys: Vec<String> = found.iter().map(|f| f.0.to_string()).collect();
    let facts = factread::select(db, question, &keys, vector.as_deref().map(|v| (space, v)), scope)?;
    let facts = reranked(models, question, facts);
    let facts = factread::spread(db, facts, models.read.alike_cosine, models.read.alike_words)?;
    let budget = models.read.fact_budget;
    let said = source == Source::Auto && factread::asks_assistant(question);
    let share = match source {
        Source::Auto if said => budget * models.read.fact_share.min(SAID_SHARE) / 100,
        // A list or a count is answered by many facts between them: they get more of the budget than usual.
        Source::Auto if factread::asks_list(question) => budget * models.read.fact_share.max(models.read.list_share) / 100,
        Source::Auto => budget * models.read.fact_share / 100,
        _ => budget,
    };
    let mut out: Vec<Line> = Vec::new();
    let mut used = 0;
    // Notes the brain has not read yet come first: what was just said is not yet a fact.
    let mut read_raw: Vec<String> = Vec::new();
    for (key, body) in found.iter().take(factread::NOTES) {
        if read_raw.len() >= FRESH {
            break;
        }
        if fresh(db, key)? {
            used += raw(db, &mut out, key, body, question, budget.saturating_sub(used))?;
            read_raw.push((*key).to_string());
        }
    }
    let mut picked = 0;
    for f in facts {
        let text = f.line();
        let cost = text.chars().count() + 3;
        if used + cost > share {
            break;
        }
        used += cost;
        picked += 1;
        out.push(Line { key: f.key, kind: f.note_kind, subject: f.subject, at_ms: f.said_ms, text, score: f.score, fact: true });
    }
    if source == Source::Auto || picked < FEW {
        // Asked what an assistant said, its own messages are read first.
        let mut order: Vec<&Found> = found.iter().collect();
        let marked = if said { own::assistants(db)? } else { Vec::new() };
        if said {
            order.sort_by_key(|f| !by_assistant(f.1, &marked));
        }
        for &(key, body) in order {
            if read_raw.iter().any(|k| k == key) {
                continue;
            }
            let room = budget.saturating_sub(used);
            let took = if said && by_assistant(body, &marked) { raw_said(db, &mut out, key, body, question, room)? } else { raw(db, &mut out, key, body, question, room)? };
            if took == 0 {
                break;
            }
            used += took;
        }
    }
    Ok(Some(out))
}

/// The first `rerank_top` facts in the reranker's order, the rest after them as they were. As selected when there is no
/// reranker or it fails, and for a question about what an assistant said, whose facts selection already puts first.
fn reranked(models: &mut Models, question: &str, mut facts: Vec<factread::Fact>) -> Vec<factread::Fact> {
    let top = models.read.rerank_top.min(facts.len());
    let Some(model) = models.rerank.as_mut() else { return facts };
    if top < 2 || factread::asks_assistant(question) {
        return facts;
    }
    let lines: Vec<String> = facts[..top].iter().map(factread::Fact::line).collect();
    let texts: Vec<&str> = lines.iter().map(String::as_str).collect();
    match model.rerank(question, &texts) {
        Ok(scores) if scores.len() == top && scores.iter().all(|s| s.is_finite()) => {
            let rest = facts.split_off(top);
            let mut scored: Vec<(f32, factread::Fact)> = scores.into_iter().zip(facts).collect();
            scored.sort_by(|a, b| b.0.total_cmp(&a.0));
            scored.into_iter().map(|x| x.1).chain(rest).collect()
        }
        Ok(_) => {
            eprintln!("smriti: rerank reply does not fit the candidates; kept the order");
            facts
        }
        Err(e) => {
            eprintln!("smriti: rerank failed ({e}); kept the order");
            facts
        }
    }
}

/// Whether a note is one message of an AI assistant (`[day] Name: words`).
fn by_assistant(body: &str, marked: &[(String, String)]) -> bool {
    body.split_once("] ").and_then(|(_, r)| r.split_once(": ")).is_some_and(|(name, _)| own::is_assistant_role(name) || marked.iter().any(|(_, m)| m.to_lowercase() == name.trim().to_lowercase()))
}

/// Adds more of an assistant's message, saying whose words they are when the piece does not.
fn raw_said(db: &mut dyn Db, out: &mut Vec<Line>, key: &str, body: &str, question: &str, room: usize) -> Result<usize, MemoryError> {
    const SAYS: &str = "Assistant said: ";
    if room < 80 + SAYS.len() {
        return Ok(0);
    }
    let text = cheap::snippet(body, question, SAID_CHARS.min(room - SAYS.len()));
    let text = if text.starts_with('[') { text } else { format!("{SAYS}{text}") };
    add(db, out, key, text, room)
}

/// Adds the best sentences of a note, if they fit in `room`. Returns the characters used.
fn raw(db: &mut dyn Db, out: &mut Vec<Line>, key: &str, body: &str, question: &str, room: usize) -> Result<usize, MemoryError> {
    if room < 80 {
        return Ok(0);
    }
    let text = cheap::snippet(body, question, RAW_CHARS.min(room));
    add(db, out, key, text, room)
}

fn add(db: &mut dyn Db, out: &mut Vec<Line>, key: &str, text: String, room: usize) -> Result<usize, MemoryError> {
    let cost = text.chars().count() + 3;
    if cost > room + 3 {
        return Ok(0);
    }
    let Some(item) = store::get(db, key)?.filter(|i| i.state == State::Live) else { return Ok(0) };
    out.push(Line { key: key.to_string(), kind: item.kind, subject: item.subject, at_ms: item.valid_from_ms, text, score: 0.0, fact: false });
    Ok(cost)
}
