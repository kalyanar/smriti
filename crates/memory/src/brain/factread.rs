//! Facts read first. Each fact's claim has a vector, packed like the notes' (`smr_fact_vec`, 1,024 facts a row). A
//! question's candidates are the facts nearest its vector (a wide pool), the facts of the notes the hybrid search found
//! and the facts linked to a rarely linked name it writes. Each is scored by adding four signals: the cosine of its
//! vector, its words against the question's (BM25 over the candidates, squashed by a sigmoid whose midpoint grows with
//! the question), a boost for a name the question writes that the claim is linked to (`names`), damped for a name
//! linked to very many facts, and how high the search ranked the note the fact was read from. No model is called here and nothing reads the whole history but the vector rows.
//!
//! The additive scoring, the keyword sigmoid and the damped name boost are adapted from Mem0 (github.com/mem0ai/mem0,
//! mem0/utils/scoring.py and mem0/memory/main.py, commit 01e7109), Copyright Mem0, Apache License 2.0, rewritten and
//! modified. See `NOTICE`.
use crate::store::Scope;
use crate::time::{DAY_MS, iso_date};
use crate::{Db, Result, Sql, vector};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::alias;
use super::names;
use super::own::{self, ME};

/// Fact ids one vector row holds.
pub const SEGMENT: i64 = 1024;
/// Notes of the hybrid search whose facts are candidates.
pub const NOTES: usize = 20;
/// Facts taken by vector alone: for a plain question, and for one that asks for a list.
const NEAR: usize = 60;
const NEAR_LIST: usize = 100;
/// A candidate with a vector less like the question's than this is left out, whatever else it has.
const FLOOR: f64 = 0.1;
/// The most a linked name adds to a score (the vector's and the keywords' shares are at most 1 each).
const BOOST: f64 = 0.5;
/// A name linked to more facts than this brings in no candidates of its own; it only boosts those found otherwise.
const RARE: usize = 30;
/// Links read for one name of a question.
const LINKS: i64 = 500;
/// The weights of what is added to the cosine: the keyword score, the name boost, and the rank of the fact's note in the
/// hybrid search (`NOTE_C / (NOTE_C + rank)`). With Mem0's equal weights, shared words and names pushed out the facts that
/// answer; these were picked by which facts a set of questions needs.
const W_WORDS: f64 = 0.15;
const W_NAMES: f64 = 0.15;
const W_NOTE: f64 = 0.3;
const NOTE_C: f64 = 3.0;
/// What an assistant said is put forward when the question asks what it said, and held back a little otherwise, so it does
/// not push the owner's own facts out of the budget.
const ASSISTANT_ASKED: f64 = 0.25;
const ASSISTANT_OTHER: f64 = -0.1;

/// Whether the question asks what an assistant said in an earlier chat ("what did you recommend", "our last conversation").
pub fn asks_assistant(question: &str) -> bool {
    let l = question.to_lowercase();
    let words: Vec<&str> = l.split(|c: char| !c.is_alphanumeric() && !('\u{0B80}'..='\u{0BFF}').contains(&c)).filter(|w| !w.is_empty()).collect();
    const SAID: &[&str] = &["recommended", "suggested", "told", "said", "mentioned", "gave", "listed", "provided", "explained", "wrote", "shared", "advised", "described", "created", "generated", "proposed", "offered"];
    const ASK: &[&str] = &["recommend", "suggest", "tell", "say", "mention", "give", "list", "provide", "explain", "write", "share", "advise", "describe", "create", "generate", "propose", "offer"];
    let you = words.iter().enumerate().any(|(i, w)| {
        *w == "you" && (words.iter().skip(i + 1).take(3).any(|x| SAID.contains(x)) || i > 0 && words[i - 1] == "did" && words.get(i + 1).is_some_and(|x| ASK.contains(x)))
    });
    // The words of an earlier chat with the reader.
    let chat = ["our previous conversation", "our previous chat", "our last conversation", "our last chat", "our earlier conversation", "our earlier chat", "our conversation about", "our chat about", "we were discussing", "we discussed", "we talked about", "we were talking", "nee sonna", "neenga sonna", "நீ சொன்ன", "நீங்க சொன்ன", "நீங்கள் சொன்ன"];
    you || chat.iter().any(|p| l.contains(p))
}

fn rows(db: &mut dyn Db, sql: &str, p: &[Sql]) -> Result<Vec<Vec<Sql>>> {
    match db.query(sql, p) {
        Ok(r) => Ok(r),
        Err(e) if e.0.contains("no such table") || e.0.contains("no such column") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}
fn text(r: &[Sql], i: usize) -> String {
    r.get(i).and_then(Sql::text).unwrap_or("").to_string()
}
fn int(r: &[Sql], i: usize) -> i64 {
    r.get(i).and_then(Sql::int).unwrap_or(0)
}

/// The vector space facts are stored in: model, width and quantisation scale.
#[derive(Clone, Copy, Debug)]
pub struct Space<'a> {
    pub model: &'a str,
    pub dim: usize,
    pub scale: f32,
}
impl Space<'_> {
    fn tag(&self) -> String {
        format!("{}|{}|{}", self.model, self.dim, self.scale)
    }
}

/// Facts with no vector yet, oldest first: `(fact id, claim)`, what a host embeds. Read through a partial index.
pub fn missing(db: &mut dyn Db, limit: usize) -> Result<Vec<(i64, String)>> {
    Ok(rows(db, "SELECT id, claim FROM smr_fact WHERE vec = 0 ORDER BY id LIMIT ?", &[(limit as i64).into()])?.iter().map(|r| (int(r, 0), text(r, 1))).collect())
}

fn stored_tag(db: &mut dyn Db) -> Result<Option<String>> {
    Ok(rows(db, "SELECT v FROM smriti_mem_meta WHERE k = 'fact_vectors'", &[])?.first().map(|r| text(r, 0)))
}

/// Drops every fact vector when they are another model's or width than `space`, so each fact is embedded again.
pub fn reconcile(db: &mut dyn Db, space: Space) -> Result<bool> {
    match stored_tag(db)? {
        Some(t) if t != space.tag() => {
            db.exec("DELETE FROM smr_fact_vec", &[])?;
            db.exec("UPDATE smr_fact SET vec = 0 WHERE vec != 0", &[])?;
            db.exec("DELETE FROM smriti_mem_meta WHERE k = 'fact_vectors'", &[])?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// One vector row: its width, a tag per slot and the vectors.
type Segment = (usize, Vec<u8>, Vec<u8>);

fn segment(db: &mut dyn Db, subject: &str, seg: i64) -> Result<Option<Segment>> {
    let r = rows(db, "SELECT dim, tags FROM smr_fact_vec WHERE subject = ? AND seg = ?", &[subject.into(), seg.into()])?;
    let Some(r) = r.first() else { return Ok(None) };
    let tags = r.get(1).and_then(Sql::blob).map(<[u8]>::to_vec).unwrap_or_default();
    let dim = int(r, 0).max(0) as usize;
    let vecs = db.blob("SELECT vecs FROM smr_fact_vec WHERE subject = ? AND seg = ?", &[subject.into(), seg.into()])?.unwrap_or_default();
    Ok((dim > 0 && tags.len() == SEGMENT as usize).then_some((dim, tags, vecs)))
}

fn put_segment(db: &mut dyn Db, subject: &str, seg: i64, dim: usize, tags: Vec<u8>, vecs: Vec<u8>) -> Result<()> {
    db.exec("INSERT OR REPLACE INTO smr_fact_vec(subject, seg, dim, tags, vecs) VALUES(?, ?, ?, ?, ?)", &[subject.into(), seg.into(), (dim as i64).into(), tags.into(), vecs.into()])?;
    Ok(())
}

/// Stores the vector of fact `id`. A fact that is gone by now is left alone.
pub fn put(db: &mut dyn Db, space: Space, id: i64, v: &[f32]) -> Result<()> {
    reconcile(db, space)?;
    let Some(subject) = rows(db, "SELECT subject FROM smr_fact WHERE id = ?", &[id.into()])?.first().map(|r| text(r, 0)) else { return Ok(()) };
    if v.len() < space.dim || space.dim == 0 {
        return Err(crate::MemoryError("A fact vector is shorter than the configured dimension".into()));
    }
    db.transaction(&mut |db| {
        if stored_tag(db)?.is_none() {
            db.exec("INSERT INTO smriti_mem_meta(k, v) VALUES('fact_vectors', ?)", &[space.tag().as_str().into()])?;
        }
        let (seg, slot) = (id / SEGMENT, (id % SEGMENT) as usize);
        let (dim, mut tags, mut vecs) = segment(db, &subject, seg)?.unwrap_or_else(|| (space.dim, vec![0u8; SEGMENT as usize], Vec::new()));
        let mut q = vec![0i8; dim];
        vector::quantize(v, dim, space.scale, &mut q);
        if vecs.len() < (slot + 1) * dim {
            vecs.resize((slot + 1) * dim, 0);
        }
        vecs[slot * dim..(slot + 1) * dim].copy_from_slice(&vector::to_bytes(&q));
        tags[slot] = 1;
        put_segment(db, &subject, seg, dim, tags, vecs)?;
        db.exec("UPDATE smr_fact SET vec = 1 WHERE id = ?", &[id.into()])?;
        Ok(())
    })
}

/// Destroys the vector of a fact that is being deleted.
pub fn drop_vector(db: &mut dyn Db, subject: &str, id: i64) -> Result<()> {
    let (seg, slot) = (id / SEGMENT, (id % SEGMENT) as usize);
    let Some((dim, mut tags, mut vecs)) = segment(db, subject, seg)? else { return Ok(()) };
    if tags[slot] == 0 {
        return Ok(());
    }
    tags[slot] = 0;
    if vecs.len() >= (slot + 1) * dim {
        vecs[slot * dim..(slot + 1) * dim].fill(0);
    }
    put_segment(db, subject, seg, dim, tags, vecs)
}

/// The `k` facts nearest the question's vector, each with its cosine, and the cosine of every fact in `also`. One pass
/// over the vector rows.
fn nearest(db: &mut dyn Db, space: Space, q: &[f32], k: usize, also: &[i64], within: Option<&BTreeSet<i64>>) -> Result<(Vec<i64>, BTreeMap<i64, f64>)> {
    let mut cosines = BTreeMap::new();
    if q.len() < space.dim || space.scale <= 0.0 || stored_tag(db)?.is_none_or(|t| t != space.tag()) {
        return Ok((Vec::new(), cosines));
    }
    let mut qi = vec![0i8; space.dim];
    vector::quantize(q, space.dim, space.scale, &mut qi);
    let mut allowed = [false; 256];
    allowed[1] = true;
    let unit = f64::from(space.scale) * f64::from(space.scale);
    let mut best: Vec<(i64, i32)> = Vec::new();
    for r in rows(db, "SELECT seg FROM smr_fact_vec WHERE subject = ? ORDER BY seg", &[ME.into()])? {
        let seg = int(&r, 0);
        if let Some((dim, tags, vecs)) = segment(db, ME, seg)?
            && dim == space.dim
        {
            let before = best.len();
            vector::scan_segment(&qi, seg * SEGMENT, &tags, &vecs, dim, &allowed, &mut best);
            if let Some(ids) = within {
                // A fact outside the scope takes none of the places.
                let mut at = before;
                while at < best.len() {
                    if ids.contains(&best[at].0) { at += 1; } else { best.swap_remove(at); }
                }
            }
            best = vector::top(best, k);
            let wanted: Vec<i64> = also.iter().copied().filter(|id| id / SEGMENT == seg).collect();
            if wanted.is_empty() {
                continue;
            }
            let mut only = vec![0u8; tags.len()];
            for id in &wanted {
                only[(id % SEGMENT) as usize] = tags[(id % SEGMENT) as usize];
            }
            let mut got = Vec::new();
            vector::scan_segment(&qi, seg * SEGMENT, &only, &vecs, dim, &allowed, &mut got);
            cosines.extend(got.into_iter().map(|(id, dot)| (id, f64::from(dot) / unit)));
        }
    }
    cosines.extend(best.iter().map(|&(id, dot)| (id, f64::from(dot) / unit)));
    Ok((best.into_iter().map(|x| x.0).collect(), cosines))
}

/// The names the question writes that facts are linked to, each as the facts it stands for: a name as linked, and for a
/// person on record (the owner too) every fact about them or naming them by another spelling.
fn named_facts(db: &mut dyn Db, question: &str) -> Result<Vec<BTreeSet<i64>>> {
    let words: Vec<String> = question.split(|c: char| !c.is_alphanumeric() && !('\u{0B80}'..='\u{0BFF}').contains(&c)).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    let mut out: Vec<BTreeSet<i64>> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for n in 1..=4 {
        for run in words.windows(n) {
            // A run that starts or ends with a little word is not a name ("the", "did"): "The Nightingale" is still read as "nightingale".
            if run.iter().any(|w| w == "s") || [run.first(), run.last()].iter().flatten().any(|w| little(w)) {
                continue;
            }
            let norm = alias::norm(&run.join(" "));
            if norm.chars().count() < 2 || !seen.insert(norm.clone()) {
                continue;
            }
            let found: BTreeSet<i64> = names::linked(db, ME, &norm, LINKS)?.into_iter().collect();
            if !found.is_empty() {
                out.push(found);
            }
        }
    }
    let book = match alias::Book::load(db, ME) {
        Ok(b) => b,
        Err(e) if e.0.contains("no such table") => return Ok(out),
        Err(e) => return Err(e),
    };
    let mut people: Vec<String> = book.find(question).into_iter().map(|(t, _)| t).filter(|t| t.starts_with("person:")).collect();
    let owner = own::owner_name(db)?.map(|n| alias::norm(&n)).filter(|n| !n.is_empty());
    if owner.is_some_and(|n| seen.contains(&n)) {
        people.push(format!("person:{ME}"));
    }
    for person in people {
        let found: BTreeSet<i64> = rows(db, "SELECT id FROM smr_fact WHERE subject = ? AND entity = ? ORDER BY valid_from_ms DESC LIMIT ?", &[ME.into(), person.as_str().into(), LINKS.into()])?.iter().map(|r| int(r, 0)).collect();
        if !found.is_empty() {
            out.push(found);
        }
    }
    Ok(out)
}

/// A fact picked for a question.
#[derive(Clone, Debug)]
pub struct Fact {
    pub id: i64,
    /// The note it was read from, and that note's kind, subject and time.
    pub key: String,
    pub note_kind: String,
    pub subject: String,
    pub said_ms: i64,
    pub claim: String,
    pub until_ms: Option<i64>,
    pub score: f64,
}
impl Fact {
    /// The line a reader is given: the day it was said, the claim, and when it stopped being so.
    pub fn line(&self) -> String {
        let until = self.until_ms.map(|u| format!(" (until {})", iso_date(u.div_euclid(DAY_MS)))).unwrap_or_default();
        format!("[said {}] {}{until}", iso_date(self.said_ms.div_euclid(DAY_MS)), self.claim)
    }
}

const COMMON: &[&str] = &[
    "what", "when", "where", "which", "who", "whom", "whose", "why", "how", "does", "did", "has", "have", "had", "the", "and", "for", "with", "that", "this", "are", "was", "were", "been", "her", "his", "their", "they", "she", "him", "them", "would", "could", "should", "will", "can", "may", "about", "from", "into", "some", "any", "all", "many", "much", "long", "often", "kind", "kinds", "type", "types", "list", "name", "after", "before", "during", "since", "than", "then", "there",
];

fn little(w: &str) -> bool {
    w.chars().count() < 3 && w.is_ascii() || COMMON.contains(&w) || ["is", "do", "a", "an", "of", "in", "on", "to", "my", "me", "i"].contains(&w)
}

/// The words that say what a text is about, as five-letter stems, in order and with repeats.
fn terms(t: &str) -> Vec<String> {
    t.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| w.chars().count() >= 3 && !COMMON.contains(&w.as_str()))
        .map(|w| w.chars().take(5).collect())
        .collect()
}

/// Each candidate's keyword score in 0 to 1 (0: none of the question's words): BM25 over the candidates, squashed by a
/// sigmoid whose midpoint and steepness follow the number of words asked (Mem0 `get_bm25_params`).
fn keywords(question: &str, docs: &BTreeMap<i64, Vec<String>>) -> BTreeMap<i64, f64> {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    let asked: BTreeSet<String> = terms(question).into_iter().collect();
    let (mid, steep) = match asked.len() {
        0..=3 => (5.0, 0.7),
        4..=6 => (7.0, 0.6),
        7..=9 => (9.0, 0.5),
        10..=15 => (10.0, 0.5),
        _ => (12.0, 0.5),
    };
    let n = docs.len() as f64;
    let mean = docs.values().map(|d| d.len() as f64).sum::<f64>() / n.max(1.0);
    let idf: BTreeMap<&String, f64> = asked
        .iter()
        .map(|w| {
            let df = docs.values().filter(|d| d.contains(w)).count() as f64;
            (w, libm::log(1.0 + (n - df + 0.5) / (df + 0.5)))
        })
        .collect();
    docs.iter()
        .filter_map(|(id, d)| {
            let norm = K1 * (1.0 - B + B * d.len() as f64 / mean.max(1.0));
            let raw: f64 = idf
                .iter()
                .map(|(w, idf)| {
                    let tf = d.iter().filter(|x| x == w).count() as f64;
                    idf * tf * (K1 + 1.0) / (tf + norm)
                })
                .sum();
            (raw > 0.0).then(|| (*id, 1.0 / (1.0 + libm::exp(-steep * (raw - mid)))))
        })
        .collect()
}

/// Whether the question asks for several things that different messages give between them.
fn wants_list(question: &str) -> bool {
    let l = question.to_lowercase();
    ["how many", "list ", "which ", "activities", "what are", "what has", "what have", "what does", "what do ", "in what ways", "both"].iter().any(|w| l.contains(w))
        || l.starts_with("what ") && l.split(|c: char| !c.is_alphabetic()).nth(1).is_some_and(|w| w.len() > 3 && w.ends_with('s') && !w.ends_with("ss"))
}

/// Whether the question asks for a list or a count, which facts from several messages answer between them.
pub fn asks_list(question: &str) -> bool {
    let l = question.to_lowercase();
    wants_list(question) || ["where has", "where have", "what kind", "what type", "how often", "what all"].iter().any(|w| l.contains(w))
}

/// Each fact's stored vector, by fact id, for those that have one.
fn stored(db: &mut dyn Db, facts: &[Fact]) -> Result<BTreeMap<i64, Vec<i8>>> {
    let mut segs: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for f in facts {
        segs.entry(f.id / SEGMENT).or_default().push(f.id);
    }
    let mut out = BTreeMap::new();
    for (seg, ids) in segs {
        let Some((dim, tags, vecs)) = segment(db, ME, seg)? else { continue };
        for id in ids {
            let slot = (id % SEGMENT) as usize;
            if tags[slot] != 0 && vecs.len() >= (slot + 1) * dim {
                out.insert(id, vecs[slot * dim..(slot + 1) * dim].iter().map(|b| i8::from_ne_bytes([*b])).collect());
            }
        }
    }
    Ok(out)
}

fn cosine(a: &[i8], b: &[i8]) -> f64 {
    let size = libm::sqrt(f64::from(vector::dot_i8(a, a)) * f64::from(vector::dot_i8(b, b)));
    if a.len() != b.len() || size <= 0.0 { 0.0 } else { f64::from(vector::dot_i8(a, b)) / size }
}

/// Puts variety first: a fact too like a better one is moved behind all the others (not dropped), so that a budget is
/// spent on different things before it is spent on another wording of one. "Too like" is a cosine of their stored vectors
/// of at least `cos` percent, or a share of their words of at least `words` percent; 100 or more turns a test off. No
/// model is called.
pub fn spread(db: &mut dyn Db, facts: Vec<Fact>, cos: usize, words: usize) -> Result<Vec<Fact>> {
    if cos >= 100 && words >= 100 {
        return Ok(facts);
    }
    let vectors = if cos < 100 { stored(db, &facts)? } else { BTreeMap::new() };
    let said: Vec<BTreeSet<String>> = facts.iter().map(|f| terms(&f.claim).into_iter().collect()).collect();
    let mut first: Vec<usize> = Vec::new();
    let mut held: Vec<usize> = Vec::new();
    for i in 0..facts.len() {
        let like = first.iter().any(|&k| {
            let near = cos < 100 && vectors.get(&facts[i].id).zip(vectors.get(&facts[k].id)).is_some_and(|(a, b)| cosine(a, b) * 100.0 >= cos as f64);
            let both = said[i].intersection(&said[k]).count();
            near || words < 100 && both > 0 && both * 100 >= (said[i].len() + said[k].len() - both) * words
        });
        if like { held.push(i) } else { first.push(i) }
    }
    let mut slots: Vec<Option<Fact>> = facts.into_iter().map(Some).collect();
    Ok(first.into_iter().chain(held).filter_map(|i| slots[i].take()).collect())
}

/// The facts for a question, best first: not rejected or merged, from a live note inside `scope`, no two saying nearly the same.
/// `notes` are the keys of the hybrid search's hits, best first; `vector` is the question's, with the space it lives in.
pub fn select(db: &mut dyn Db, question: &str, notes: &[String], vector: Option<(Space, &[f32])>, scope: Option<&Scope>) -> Result<Vec<Fact>> {
    let list = wants_list(question);
    // Under a scope, the facts of notes outside it are not candidates at all: they are neither read, scored nor ranked.
    let within: Option<BTreeSet<i64>> = match scope {
        Some(s) => {
            let (visible, mut params) = crate::store::visible_sql("f.source", s);
            params.insert(0, ME.into());
            Some(rows(db, &format!("SELECT f.id FROM smr_fact f WHERE f.subject = ? AND {visible}"), &params)?.iter().map(|r| int(r, 0)).collect())
        }
        None => None,
    };
    let inside = |id: &i64| within.as_ref().is_none_or(|w| w.contains(id));
    let assistant = if asks_assistant(question) { ASSISTANT_ASKED } else { ASSISTANT_OTHER };
    const COLS: &str = "SELECT id, claim, source, valid_until_ms, extractor = 'brain-model@1/assistant' FROM smr_fact WHERE";
    let mut said_by_assistant: BTreeSet<i64> = BTreeSet::new();
    let mut found: BTreeMap<i64, (String, String, Option<i64>)> = BTreeMap::new();
    let mut note_rank: BTreeMap<i64, usize> = BTreeMap::new();
    for (rank, key) in notes.iter().take(NOTES).enumerate() {
        for r in rows(db, &format!("{COLS} subject = ? AND source = ? AND status NOT IN ('rejected', 'merged')"), &[ME.into(), format!("note:{key}").as_str().into()])? {
            if !inside(&int(&r, 0)) {
                continue;
            }
            found.insert(int(&r, 0), (text(&r, 1), text(&r, 2), r.get(3).and_then(Sql::int)));
            if int(&r, 4) != 0 {
                said_by_assistant.insert(int(&r, 0));
            }
            note_rank.insert(int(&r, 0), rank);
        }
    }
    let linked = named_facts(db, question)?;
    let rare: Vec<i64> = linked.iter().filter(|f| f.len() <= RARE).flatten().copied().collect();
    let mut also: Vec<i64> = found.keys().copied().chain(rare.iter().copied().filter(&inside)).collect();
    also.sort_unstable();
    also.dedup();
    let (near, cosines) = match vector {
        Some((space, q)) => nearest(db, space, q, if list { NEAR_LIST } else { NEAR }, &also, within.as_ref())?,
        None => (Vec::new(), BTreeMap::new()),
    };
    let more: BTreeSet<i64> = near.iter().chain(rare.iter()).copied().filter(|id| !found.contains_key(id) && inside(id)).collect();
    if !more.is_empty() {
        let ids: Vec<String> = more.iter().map(ToString::to_string).collect();
        for r in rows(db, &format!("{COLS} subject = ? AND id IN ({}) AND status NOT IN ('rejected', 'merged')", ids.join(",")), &[ME.into()])? {
            found.insert(int(&r, 0), (text(&r, 1), text(&r, 2), r.get(3).and_then(Sql::int)));
            if int(&r, 4) != 0 {
                said_by_assistant.insert(int(&r, 0));
            }
        }
    }
    let docs: BTreeMap<i64, Vec<String>> = found.iter().map(|(id, f)| (*id, terms(&f.0))).collect();
    let by_words = keywords(question, &docs);
    let mut boost: BTreeMap<i64, f64> = BTreeMap::new();
    for facts in &linked {
        let n = facts.len() as f64 - 1.0;
        let b = BOOST / (1.0 + 0.001 * n * n);
        for id in facts.iter().filter(|id| found.contains_key(id)) {
            let at = boost.entry(*id).or_insert(0.0);
            *at = at.max(b);
        }
    }
    let mut scored: Vec<(i64, f64)> = found
        .keys()
        .filter(|id| cosines.get(id).is_none_or(|c| *c >= FLOOR))
        .map(|id| {
            let note = note_rank.get(id).map_or(0.0, |r| NOTE_C / (NOTE_C + *r as f64));
            let s = cosines.get(id).copied().unwrap_or(0.0) + W_WORDS * by_words.get(id).copied().unwrap_or(0.0) + W_NAMES * boost.get(id).copied().unwrap_or(0.0) + W_NOTE * note + if said_by_assistant.contains(id) { assistant } else { 0.0 };
            (*id, s)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let words: BTreeMap<i64, BTreeSet<String>> = docs.into_iter().map(|(id, d)| (id, d.into_iter().collect())).collect();
    let mut out: Vec<Fact> = Vec::new();
    let mut kept: Vec<BTreeSet<String>> = Vec::new();
    for (id, score) in scored {
        if out.len() >= 60 {
            break;
        }
        let Some((claim, source, until_ms)) = found.get(&id) else { continue };
        let w = words.get(&id).cloned().unwrap_or_default();
        if kept.iter().any(|k| {
            let both = k.intersection(&w).count();
            both * 5 >= (k.len() + w.len() - both) * 4
        }) {
            continue;
        }
        let key = match source.split_once(':') {
            Some(("note", k)) => k.to_string(),
            Some(("event", e)) => match rows(db, "SELECT note FROM smriti_mem_event WHERE key = ?", &[e.into()])?.first() {
                Some(r) => text(r, 0),
                None => continue,
            },
            _ => continue,
        };
        let Some(item) = crate::store::get(db, &key)? else { continue };
        if item.state != crate::store::State::Live || scope.is_some_and(|s| !s.allows_note(&item) || !s.in_window(item.valid_from_ms)) {
            continue;
        }
        // The day a fact stopped being so comes from the message that ended it: said only to one who may see that message.
        let until_ms = match (scope, until_ms) {
            (Some(s), Some(u)) => {
                let ended_by = rows(db, "SELECT ended_by FROM smr_fact WHERE id = ?", &[id.into()])?.first().map_or_else(String::new, |r| text(r, 0));
                let (visible, mut params) = crate::store::visible_sql("e.r", s);
                params.insert(0, ended_by.as_str().into());
                (ended_by.is_empty() || !rows(db, &format!("SELECT 1 FROM (SELECT ? AS r) e WHERE {visible}"), &params)?.is_empty()).then_some(*u)
            }
            _ => *until_ms,
        };
        kept.push(w);
        out.push(Fact { id, key, note_kind: item.kind, subject: item.subject, said_ms: item.valid_from_ms, claim: claim.clone(), until_ms, score });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_question_for_a_list_or_a_count_is_told_from_one_for_a_thing() {
        for q in ["Where has Melanie camped?", "What kind of music does he play?", "How many times did they meet?", "Which cities has Sam visited?", "What activities does Ana do?"] {
            assert!(super::asks_list(q), "{q}");
        }
        for q in ["When is my dentist visit?", "Where is the hose?", "Who mended the gate?"] {
            assert!(!super::asks_list(q), "{q}");
        }
    }

    #[test]
    fn a_question_about_what_the_assistant_said_is_told_from_one_about_the_owner() {
        for q in [
            "Which restaurant did you suggest for the anniversary?",
            "Can you remind me of that cartoon you mentioned?",
            "Going back to our previous conversation about beer, what type was it?",
            "What did you tell me about the refinery?",
            "nee sonna cafe peru enna?",
        ] {
            assert!(super::asks_assistant(q), "{q}");
        }
        for q in ["Can you tell me when my dentist visit is?", "What did Maria say about the trip?", "Do you know what car I drive?", "Where did I say I would go?"] {
            assert!(!super::asks_assistant(q), "{q}");
        }
    }
}
