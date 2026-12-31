//! Pages and claims (the brain notes 9.1 and 9.2). A page is a **view over claims**: each claim is one sentence with cites to
//! the rows it came from, `compiled` is regenerated from the claims that stand, and nothing edits it by hand. A claim
//! with no cite is never written; a claim whose cite no longer resolves becomes `unverified` and leaves `compiled`
//! ([`verify`], the mechanical half of the claim check).
//!
//! Design: claim units; an unverified claim is kept out of the published text. The text is a template over the claims, so
//! the same rows give the same bytes on every host.
use crate::json::{self, Value};
use super::verify;
use crate::{Db, MemoryError, Result, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

/// Claims a page holds at most (a bound on every read and write of one page).
pub const MAX_CLAIMS: usize = 40;
/// Rows `list` returns at most.
pub const MAX_LIST: i64 = 100;
/// The claim states (the brain notes 6): `proposed` is what the cycle writes, `confirmed` a person's (or the mapping's) word,
/// `unverified` a claim whose cites failed, `contested` and `withdrawn` are later slices'.
pub const PROPOSED: &str = "proposed";
pub const CONFIRMED: &str = "confirmed";
pub const UNVERIFIED: &str = "unverified";
/// A claim the owner took back (the brain notes 11.1): out of the text, and its hash is in `smr_withdrawn` so it never returns.
pub const WITHDRAWN: &str = "withdrawn";

/// A source of a claim: a reference the answering tools also return (`note:<key>`, `event:<key>`) and an optional span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cite {
    pub r: String,
    pub span: String,
}
impl Cite {
    pub fn new(r: &str) -> Cite {
        Cite { r: r.to_string(), span: String::new() }
    }
}

/// A claim to write.
#[derive(Clone, Debug)]
pub struct ClaimIn {
    pub text: String,
    /// `fact`, `take` or `computed` (the brain notes 9.2).
    pub kind: &'static str,
    pub section: String,
    pub cites: Vec<Cite>,
    /// For `computed`: a JSON object, the recipe and the numbers the text was made from (dates are the reader's).
    pub compute: String,
    pub status: &'static str,
    pub confirmed_by: &'static str,
}

/// A page to write.
pub struct PageIn<'a> {
    pub slug: &'a str,
    pub subject: &'a str,
    pub section: &'a str,
    pub kind: &'a str,
    pub title: &'a str,
    pub extractor: &'a str,
    pub claims: Vec<ClaimIn>,
    pub now_ms: i64,
}

/// What [`put`] did.
#[derive(Debug, PartialEq, Eq)]
pub struct Put {
    pub rev: i64,
    /// False: the sources were as before, nothing was rewritten.
    pub changed: bool,
    /// Claims left out for having no cite.
    pub dropped: usize,
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 15) as usize] as char);
    }
    s
}

/// The SHA-256 of the parts, each followed by a zero byte, as hex: the hash of a claim's words, a pair, an evidence row.
pub fn digest(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0]);
    }
    hex(&h.finalize())
}

/// The cites as the JSON the table keeps: `[{"ref":..,"span":..}]`.
pub fn cites_json(cites: &[Cite]) -> String {
    Value::Arr(
        cites
            .iter()
            .map(|c| Value::Obj(alloc::vec![("ref".to_string(), Value::s(&c.r)), ("span".to_string(), Value::s(&c.span))]))
            .collect(),
    )
    .write()
}
fn cites_of(text: &str) -> Vec<Cite> {
    json::parse(text)
        .map(|v| v.arr().iter().map(|c| Cite { r: c.text("ref").to_string(), span: c.text("span").to_string() }).collect())
        .unwrap_or_default()
}

/// The text a page shows: its title, then each standing claim as a line with its cites numbered in order of first use,
/// then the numbered list of cites. `unverified` and `withdrawn` claims are not in it; a `proposed` one says so.
pub fn render(title: &str, claims: &[ClaimIn]) -> String {
    let mut out = format!("# {title}\n");
    let mut refs: Vec<&str> = Vec::new();
    for c in claims.iter().filter(|c| c.status == PROPOSED || c.status == CONFIRMED) {
        let mut line = format!("- {}", c.text);
        if c.status == PROPOSED {
            line.push_str(" (not yet confirmed)");
        }
        for cite in &c.cites {
            let at = match refs.iter().position(|r| *r == cite.r) {
                Some(i) => i,
                None => {
                    refs.push(&cite.r);
                    refs.len() - 1
                }
            };
            line.push_str(&format!(" [{}]", at + 1));
        }
        out.push_str(&line);
        out.push('\n');
    }
    for (i, r) in refs.iter().enumerate() {
        out.push_str(&format!("[{}] {}\n", i + 1, r));
    }
    out
}

/// The hash a page's sources make: the title, kind and every claim with its cites, in order.
pub fn source_hash(p: &PageIn) -> String {
    let mut h = Sha256::new();
    for part in [p.kind, p.title, p.section] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    for c in &p.claims {
        for part in [c.text.as_str(), c.kind, c.section.as_str(), c.compute.as_str(), c.status, c.confirmed_by, &cites_json(&c.cites)] {
            h.update(part.as_bytes());
            h.update([0]);
        }
        h.update([1]);
    }
    hex(&h.finalize())
}

/// Writes a page and its claims in one transaction. Unchanged sources (the same hash) rewrite nothing and keep `rev`;
/// otherwise the claims are replaced, `compiled` regenerated and `rev` raised. A claim with no cite is left out and
/// counted. At most [`MAX_CLAIMS`] claims.
pub fn put(db: &mut dyn Db, p: &PageIn) -> Result<Put> {
    // A claim the owner withdrew never comes back (the brain notes 11.1): its words' hash is in `smr_withdrawn`.
    let gone = super::withdraw::hashes(db, p.subject)?;
    let kept: Vec<ClaimIn> = p
        .claims
        .iter()
        .filter(|c| !c.cites.is_empty() && (gone.is_empty() || !gone.contains(&super::withdraw::hash(&c.text))))
        .take(MAX_CLAIMS)
        .cloned()
        .collect();
    let dropped = p.claims.iter().filter(|c| c.cites.is_empty() || (!gone.is_empty() && gone.contains(&super::withdraw::hash(&c.text)))).count();
    let p = PageIn { slug: p.slug, subject: p.subject, section: p.section, kind: p.kind, title: p.title, extractor: p.extractor, claims: kept, now_ms: p.now_ms };
    let hash = source_hash(&p);
    let mut out = Put { rev: 0, changed: false, dropped };
    db.transaction(&mut |db| {
        let old = db.query("SELECT rev, source_hash FROM smr_page WHERE slug = ?", &[p.slug.into()])?;
        let (rev, same) = match old.first() {
            Some(r) => (r.first().and_then(Sql::int).unwrap_or(0), r.get(1).and_then(Sql::text) == Some(hash.as_str())),
            None => (0, false),
        };
        if same {
            // A page whose sources are as they were is not touched (a second cycle over an unchanged household writes no page row);
            // one marked stale is marked fresh.
            db.exec("UPDATE smr_page SET stale = 0, built_ms = ? WHERE slug = ? AND stale != 0", &[p.now_ms.into(), p.slug.into()])?;
            out = Put { rev, changed: false, dropped };
            return Ok(());
        }
        let compiled = render(p.title, &p.claims);
        let status = if p.claims.iter().any(|c| c.status == CONFIRMED) && p.claims.iter().all(|c| c.status != PROPOSED) { CONFIRMED } else { PROPOSED };
        db.exec(
            "INSERT INTO smr_page(slug, subject, section, kind, title, compiled, timeline, rev, source_hash, stale, status, built_ms, extractor, recorded_ms) \
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, '', 1, ?7, 0, ?8, ?9, ?10, ?9) \
             ON CONFLICT(slug) DO UPDATE SET section = ?3, kind = ?4, title = ?5, compiled = ?6, rev = rev + 1, source_hash = ?7, stale = 0, status = ?8, built_ms = ?9, extractor = ?10",
            &[p.slug.into(), p.subject.into(), p.section.into(), p.kind.into(), p.title.into(), compiled.as_str().into(), hash.as_str().into(), status.into(), p.now_ms.into(), p.extractor.into()],
        )?;
        db.exec("DELETE FROM smr_claim WHERE page = ?", &[p.slug.into()])?;
        for (i, c) in p.claims.iter().enumerate() {
            db.exec(
                "INSERT INTO smr_claim(page, idx, subject, section, text, kind, cites, compute, status, holder, confirmed_by, recorded_ms) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, '', ?, ?)",
                &[
                    p.slug.into(),
                    (i as i64).into(),
                    p.subject.into(),
                    c.section.as_str().into(),
                    c.text.as_str().into(),
                    c.kind.into(),
                    cites_json(&c.cites).as_str().into(),
                    c.compute.as_str().into(),
                    c.status.into(),
                    c.confirmed_by.into(),
                    p.now_ms.into(),
                ],
            )?;
        }
        out = Put { rev: rev + 1, changed: true, dropped };
        Ok(())
    })?;
    Ok(out)
}

/// Renders the page again from the claims it holds now (a claim was withdrawn, or one failed): the title, then the standing
/// claims; `rev` goes up so a reader sees it changed. One page's claims, at most [`MAX_CLAIMS`].
pub fn recompile(db: &mut dyn Db, slug: &str, now_ms: i64) -> Result<()> {
    let Some(page) = get(db, slug)? else { return Ok(()) };
    let standing: Vec<ClaimIn> = claims(db, slug)?
        .into_iter()
        .map(|c| ClaimIn {
            text: c.text,
            kind: "fact",
            section: c.section,
            cites: c.cites,
            compute: c.compute,
            status: if c.status == CONFIRMED { CONFIRMED } else if c.status == PROPOSED { PROPOSED } else { UNVERIFIED },
            confirmed_by: "",
        })
        .collect();
    db.exec(
        "UPDATE smr_page SET compiled = ?, rev = rev + 1, built_ms = ? WHERE slug = ?",
        &[render(&page.title, &standing).as_str().into(), now_ms.into(), slug.into()],
    )?;
    Ok(())
}

/// The timeline lines a page holds (the brain notes 9.1): dated entries from event rows, newest first, each with its cite, made by
/// [`set_timeline`]. Empty for a page with none.
pub fn timeline_of(db: &mut dyn Db, slug: &str) -> Result<Vec<String>> {
    let rows = match db.query("SELECT timeline FROM smr_page WHERE slug = ?", &[slug.into()]) {
        Ok(rows) => rows,
        Err(e) if e.0.contains("no such table") => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(rows.first().and_then(|r| r.first()).and_then(Sql::text).map(|t| t.lines().filter(|l| !l.is_empty()).map(String::from).collect()).unwrap_or_default())
}

/// Stores the page's timeline text (one line per entry, newest first). Written only when it differs, so an unchanged
/// timeline is no write. `true` when it changed.
pub fn set_timeline(db: &mut dyn Db, slug: &str, lines: &[String]) -> Result<bool> {
    let text = lines.join("\n");
    Ok(db.exec("UPDATE smr_page SET timeline = ?1 WHERE slug = ?2 AND timeline != ?1", &[text.as_str().into(), slug.into()])? > 0)
}

/// A page as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageRow {
    pub slug: String,
    pub subject: String,
    pub section: String,
    pub kind: String,
    pub title: String,
    pub compiled: String,
    pub rev: i64,
    pub stale: bool,
    pub status: String,
    pub built_ms: i64,
}
const PAGE_COLUMNS: &str = "slug, subject, section, kind, title, compiled, rev, stale, status, built_ms";
fn page_of(r: &[Sql]) -> Result<PageRow> {
    let t = |i: usize| r.get(i).and_then(Sql::text).map(str::to_string).ok_or_else(|| MemoryError("Unreadable page row".into()));
    let n = |i: usize| r.get(i).and_then(Sql::int).ok_or_else(|| MemoryError("Unreadable page row".into()));
    Ok(PageRow { slug: t(0)?, subject: t(1)?, section: t(2)?, kind: t(3)?, title: t(4)?, compiled: t(5)?, rev: n(6)?, stale: n(7)? != 0, status: t(8)?, built_ms: n(9)? })
}

/// One page by slug.
pub fn get(db: &mut dyn Db, slug: &str) -> Result<Option<PageRow>> {
    let rows = match db.query(&format!("SELECT {PAGE_COLUMNS} FROM smr_page WHERE slug = ?"), &[slug.into()]) {
        Ok(rows) => rows,
        Err(e) if e.0.contains("no such table") => return Ok(None),
        Err(e) => return Err(e),
    };
    rows.first().map(|r| page_of(r)).transpose()
}

/// Pages of a kind and/or a subject, by slug, at most `limit` (never above [`MAX_LIST`]). A store with no pages table
/// (the cycle never ran) has none.
pub fn list(db: &mut dyn Db, kind: Option<&str>, subject: Option<&str>, limit: i64) -> Result<Vec<PageRow>> {
    let limit = limit.clamp(1, MAX_LIST);
    let rows = match db.query(
        &format!("SELECT {PAGE_COLUMNS} FROM smr_page WHERE (?1 = '' OR kind = ?1) AND (?2 = '' OR subject = ?2) ORDER BY slug LIMIT ?3"),
        &[kind.unwrap_or("").into(), subject.unwrap_or("").into(), limit.into()],
    ) {
        Ok(rows) => rows,
        Err(e) if e.0.contains("no such table") => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    rows.iter().map(|r| page_of(r)).collect()
}

/// A claim as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimRow {
    pub idx: i64,
    pub section: String,
    pub text: String,
    pub kind: String,
    pub cites: Vec<Cite>,
    pub compute: String,
    pub status: String,
    pub confirmed_by: String,
}

/// A page's claims in order (at most [`MAX_CLAIMS`]).
pub fn claims(db: &mut dyn Db, slug: &str) -> Result<Vec<ClaimRow>> {
    let rows = match db.query(
        "SELECT idx, section, text, kind, cites, compute, status, confirmed_by FROM smr_claim WHERE page = ? ORDER BY idx LIMIT ?",
        &[slug.into(), (MAX_CLAIMS as i64).into()],
    ) {
        Ok(rows) => rows,
        Err(e) if e.0.contains("no such table") => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let bad = || MemoryError("Unreadable claim row".into());
    rows.iter()
        .map(|r| {
            let t = |i: usize| r.get(i).and_then(Sql::text).map(str::to_string).ok_or_else(bad);
            Ok(ClaimRow {
                idx: r.first().and_then(Sql::int).ok_or_else(bad)?,
                section: t(1)?,
                text: t(2)?,
                kind: t(3)?,
                cites: cites_of(&t(4)?),
                compute: t(5)?,
                status: t(6)?,
                confirmed_by: t(7)?,
            })
        })
        .collect()
}

/// Whether one cite still resolves: a note that is live, an event that is kept, a loop, a fact, a take, a contradiction, an
/// `alias:<norm>|<target>` while it is not rejected, or (for any other kind) whatever a domain extension says. A table that does not exist has no such row. `spec:` is the cite of a
/// part that is not built yet and always stands.
fn resolves(db: &mut dyn Db, r: &str) -> Result<bool> {
    let Some((kind, key)) = r.split_once(':') else { return Ok(false) };
    let two = |k: &'static str| key.split_once('|').map(|(a, b)| (a.to_string(), b.to_string())).filter(|_| !k.is_empty());
    let (sql, params): (&str, Vec<Sql>) = match kind {
        "spec" => return Ok(true),
        "note" => ("SELECT 1 FROM smriti_mem_item WHERE key = ? AND state = 0", alloc::vec![key.into()]),
        "event" => ("SELECT 1 FROM smriti_mem_event WHERE key = ?", alloc::vec![key.into()]),
        "loop" => ("SELECT 1 FROM smriti_mem_loop WHERE id = ?", alloc::vec![key.parse::<i64>().unwrap_or(-1).into()]),
        // B5: a fact or a take the owner has not rejected, an edge proposal that is not rejected, a contradiction not dismissed.
        "fact" => ("SELECT 1 FROM smr_fact WHERE id = ? AND status != 'rejected'", alloc::vec![key.parse::<i64>().unwrap_or(-1).into()]),
        "take" => ("SELECT 1 FROM smr_take WHERE id = ? AND status != 'rejected'", alloc::vec![key.parse::<i64>().unwrap_or(-1).into()]),
        "contradiction" => ("SELECT 1 FROM smr_contradiction WHERE id = ? AND status = 'open'", alloc::vec![key.parse::<i64>().unwrap_or(-1).into()]),
        "alias" => match two("a") {
            Some((n, t)) => ("SELECT 1 FROM smr_alias WHERE norm = ? AND target = ? AND status != 'rejected'", alloc::vec![n.as_str().into(), t.as_str().into()]),
            None => return Ok(false),
        },
        // Any other kind belongs to a domain extension.
        _ => return Ok(crate::domain::get().cite_resolves(db, kind, key)?.unwrap_or(false)),
    };
    match db.query(sql, &params) {
        Ok(rows) => Ok(!rows.is_empty()),
        Err(e) if e.0.contains("no such table") => Ok(false),
        Err(e) => Err(e),
    }
}


/// The name an entity target goes by in this store: the entity layer's title for a person or skill, the word after the colon
/// otherwise (a medicine).
pub fn title_of(db: &mut dyn Db, target: &str) -> Result<String> {
    if target.is_empty() {
        return Ok(String::new());
    }
    match db.query("SELECT title FROM smr_entity WHERE target = ? LIMIT 1", &[target.into()]) {
        Ok(rows) => {
            if let Some(t) = rows.first().and_then(|r| r.first()).and_then(Sql::text) {
                return Ok(t.to_string());
            }
        }
        Err(e) if e.0.contains("no such table") => {}
        Err(e) => return Err(e),
    }
    Ok(target.split_once(':').map(|(_, x)| x.replace('_', " ")).unwrap_or_default())
}

/// A cited row of the B5 tables as the claim checks read it: `(text, sender, at, holder)`. A fact's sender is who said it (so
/// "X said" holds), a take's holder is who believes it (so "X thinks" holds), an edge reads as its own words.
#[allow(clippy::type_complexity)]
pub fn brain_row(db: &mut dyn Db, r: &str) -> Result<Option<(String, String, Option<i64>, String)>> {
    let Some((kind, key)) = r.split_once(':') else { return Ok(None) };
    let Ok(id) = key.parse::<i64>() else { return Ok(None) };
    let q = |db: &mut dyn Db, sql: &str| -> Result<Option<Vec<Sql>>> {
        match db.query(sql, &[id.into()]) {
            Ok(rows) => Ok(rows.into_iter().next()),
            Err(e) if e.0.contains("no such table") => Ok(None),
            Err(e) => Err(e),
        }
    };
    let s = |row: &[Sql], i: usize| row.get(i).and_then(Sql::text).unwrap_or("").to_string();
    Ok(match kind {
        "fact" => match q(db, "SELECT claim, attributed_to, valid_from_ms FROM smr_fact WHERE id = ? AND status != 'rejected'")? {
            Some(row) => Some((s(&row, 0), title_of(db, &s(&row, 1))?, row.get(2).and_then(Sql::int), String::new())),
            None => None,
        },
        "take" => match q(db, "SELECT claim, holder, since_ms FROM smr_take WHERE id = ? AND status != 'rejected'")? {
            Some(row) => {
                let holder = title_of(db, &s(&row, 1))?;
                Some((format!("{holder} {}", s(&row, 0)), String::new(), row.get(2).and_then(Sql::int), holder))
            }
            None => None,
        },
        "contradiction" => match q(db, "SELECT entity, attribute FROM smr_contradiction WHERE id = ? AND status = 'open'")? {
            Some(row) => Some((format!("{} {}", title_of(db, &s(&row, 0))?, s(&row, 1).replace('_', " ")), String::new(), None, String::new())),
            None => None,
        },
        _ => crate::domain::get().cite_text(db, kind, key)?,
    })
}

/// A cite as the checker reads it: its text (empty when only a key), the sender it names and its time.
type Loaded = (String, String, Option<i64>);

/// The display name of the person who sent the event `key` (the graph's name for the node its sender address resolved
/// to, through the entity layer), or empty when the graph does not name them.
fn sender_title(db: &mut dyn Db, key: &str) -> Result<String> {
    let Some(ev) = crate::events::get(db, key)? else { return Ok(String::new()) };
    let Some(node) = ev.node_of(&ev.from) else { return Ok(String::new()) };
    match db.query("SELECT title FROM smr_entity WHERE subject = ? AND target = ? LIMIT 1", &[ev.subject.as_str().into(), format!("person:{node}").as_str().into()]) {
        Ok(rows) => Ok(rows.first().and_then(|r| r.first()).and_then(Sql::text).map(str::to_string).unwrap_or_default()),
        Err(e) if e.0.contains("no such table") => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// The text a cite holds, for the claim checks: a note's body (and, for an imported message's note, the name of the person
/// who sent it), an event's title and quote (and its note's body when `body` asks), with the sender it names and its time. A
/// row of another kind that exists has no text the checker reads.
pub fn load(db: &mut dyn Db, r: &str, body: bool) -> Result<Option<Loaded>> {
    let Some((kind, key)) = r.split_once(':') else { return Ok(None) };
    let got = |rows: &[Vec<Sql>], i: usize| rows.first().and_then(|r| r.get(i).and_then(Sql::text).map(str::to_string));
    match kind {
        "note" => match db.query("SELECT body, valid_from_ms FROM smriti_mem_item WHERE key = ? AND state = 0", &[key.into()]) {
            Ok(rows) => {
                let Some(text) = got(&rows, 0) else { return Ok(None) };
                let sender = match key.strip_prefix("wa-note:") {
                    Some(ev) => sender_title(db, ev)?,
                    None => String::new(),
                };
                Ok(Some((text, sender, rows.first().and_then(|r| r.get(1)).and_then(Sql::int))))
            }
            Err(e) if e.0.contains("no such table") => Ok(None),
            Err(e) => Err(e),
        },
        "event" => match db.query("SELECT title || ' ' || quote, note, at_ms FROM smriti_mem_event WHERE key = ?", &[key.into()]) {
            Ok(rows) => {
                let Some(mut text) = got(&rows, 0) else { return Ok(None) };
                let at = rows.first().and_then(|r| r.get(2)).and_then(Sql::int);
                let note = got(&rows, 1).unwrap_or_default();
                if body
                    && !note.is_empty()
                    && let Ok(n) = db.query("SELECT body FROM smriti_mem_item WHERE key = ?", &[note.as_str().into()])
                    && let Some(b) = got(&n, 0)
                {
                    text.push(' ');
                    text.push_str(&b);
                }
                let sender = sender_title(db, key)?;
                Ok(Some((text, sender, at)))
            }
            Err(e) if e.0.contains("no such table") => Ok(None),
            Err(e) => Err(e),
        },
        _ => Ok(if resolves(db, r)? { Some((String::new(), String::new(), None)) } else { None }),
    }
}

/// One failed page claim: its index and the check and rule that failed it.
pub type Unverified = (i64, &'static str, &'static str);

/// The claim check of a page (the brain notes 9.2, 13.6): every standing claim of the page goes
/// through the same verifier the answer contract runs ([`super::verify::page_claim`]): its cites resolve and are
/// readable, its numbers and dates are cells of its `compute` or of the cited rows, a quote is a substring of a cited row,
/// a person it names is in a cited row, "X said" cites a row X sent, and "X thinks" is refused (takes are B5). A claim
/// that fails becomes `unverified` and the page is recompiled without it. Returns what was checked and what failed.
/// One indexed lookup per cite (and one more for an event's note when the claim quotes), at most [`MAX_CLAIMS`] claims;
/// no model is called, so no judge: a page claim is a template or a restatement.
pub fn verify_detail(db: &mut dyn Db, slug: &str, now_ms: i64) -> Result<(usize, Vec<Unverified>)> {
    let Some(page) = get(db, slug)? else { return Ok((0, Vec::new())) };
    let mut have = claims(db, slug)?;
    let mut known: Option<Vec<String>> = None;
    let mut failed: Vec<Unverified> = Vec::new();
    let mut repaired = 0;
    for c in have.iter_mut().filter(|c| c.status == PROPOSED || c.status == CONFIRMED) {
        let mut verdict: Option<(&'static str, &'static str)> = None;
        let mut cited = verify::Cited::default();
        let quotes = c.text.contains('"') || c.text.contains('\u{201c}');
        if c.cites.is_empty() {
            verdict = Some(("cites", "no_cite"));
        }
        for cite in &c.cites {
            if matches!(cite.r.split_once(':').map(|x| x.0), Some("fact" | "take" | "edge" | "contradiction")) {
                match brain_row(db, &cite.r)? {
                    Some((text, sender, at, holder)) => {
                        cited.add_text(&text, &sender, at);
                        cited.add_holder(&holder);
                        cited.add_ref(&cite.r);
                    }
                    None => verdict = Some(("cites", "cite_unresolved")),
                }
                continue;
            }
            match load(db, &cite.r, quotes)? {
                Some((text, sender, at)) => {
                    if !text.is_empty() {
                        cited.add_text(&text, &sender, at);
                    }
                    // The cite's own key is a cell too (a count the page made from `event:12` may name 12).
                    cited.add_ref(&cite.r);
                }
                None => verdict = Some(("cites", "cite_unresolved")),
            }
        }
        if verdict.is_none() {
            cited.seal();
            if known.is_none() && c.kind != "computed" {
                known = Some(entity_names(db, &page.subject)?.into_iter().filter(|n| *n != page.title).collect());
            }
            match verify::page_claim(&c.kind, &c.text, &c.compute, &cited, known.as_deref().unwrap_or(&[])) {
                Ok(Some(fixed)) => {
                    // A near-miss quote becomes the row's exact words (never fabricate; a slice is verbatim).
                    db.exec("UPDATE smr_claim SET text = ? WHERE page = ? AND idx = ?", &[fixed.as_str().into(), slug.into(), c.idx.into()])?;
                    c.text = fixed;
                    repaired += 1;
                }
                Ok(None) => {}
                Err(f) => verdict = Some((f.check.name(), f.rule)),
            }
        }
        if let Some((check, rule)) = verdict {
            failed.push((c.idx, check, rule));
            db.exec("UPDATE smr_claim SET status = ? WHERE page = ? AND idx = ?", &[UNVERIFIED.into(), slug.into(), c.idx.into()])?;
            c.status = UNVERIFIED.to_string();
        }
    }
    if !failed.is_empty() || repaired > 0 {
        let standing: Vec<ClaimIn> = have
            .iter()
            .map(|c| ClaimIn {
                text: c.text.clone(),
                kind: "fact",
                section: c.section.clone(),
                cites: c.cites.clone(),
                compute: c.compute.clone(),
                status: if c.status == CONFIRMED { CONFIRMED } else if c.status == PROPOSED { PROPOSED } else { UNVERIFIED },
                confirmed_by: "",
            })
            .collect();
        db.exec(
            "UPDATE smr_page SET compiled = ?, rev = rev + 1, built_ms = ? WHERE slug = ?",
            &[render(&page.title, &standing).as_str().into(), now_ms.into(), slug.into()],
        )?;
    }
    Ok((have.len(), failed))
}

/// Display names of the people the store's entity layer knows (at most 60), for the name and attribution checks (the page's
/// own subject is left out by the caller: a page about X names X by construction).
fn entity_names(db: &mut dyn Db, subject: &str) -> Result<Vec<String>> {
    match db.query(&format!("SELECT title FROM smr_entity WHERE subject = ? AND kind IN ({}) LIMIT 60", crate::domain::person_kinds_sql()), &[subject.into()]) {
        Ok(rows) => Ok(rows.iter().filter_map(|r| r.first().and_then(Sql::text).map(str::to_string)).collect()),
        Err(e) if e.0.contains("no such table") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// [`verify_detail`]'s counts: `(checked, failed)`.
pub fn verify(db: &mut dyn Db, slug: &str, now_ms: i64) -> Result<(usize, usize)> {
    verify_detail(db, slug, now_ms).map(|(n, failed)| (n, failed.len()))
}

/// Marks every page as due for a rebuild (a source changed): the next cycle compiles them again.
pub fn mark_stale(db: &mut dyn Db) -> Result<u64> {
    let n = db.exec("UPDATE smr_page SET stale = 1 WHERE stale = 0", &[])?;
    db.exec("UPDATE smr_entity SET dirty = 1 WHERE dirty = 0", &[])?;
    Ok(n)
}
