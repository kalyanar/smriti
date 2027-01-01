//! Read-time context for chat notes (one note per message): the messages around a hit, near-duplicate collapse and session
//! diversity. Nothing is stored for it: an import numbers its notes `wa/<file>/<line>` and writes them in order, so the
//! neighbours of a note are the rows next to it.
use crate::store::Scope;
use crate::{Db, Result, Sql};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// The most neighbours a read asks for on each side.
pub const MAX_ROUNDS: usize = 3;
/// Rows looked at beyond the neighbours wanted, for notes written in between or forgotten.
const SLACK: i64 = 3;
/// How many row ids back the message before a note is looked for.
pub const BACK: i64 = SLACK + 1;

/// The file tag and line of a one-message chat note's key (`wa/<tag>/<line>`); `None` for any other note.
pub fn chat_line(key: &str) -> Option<(&str, u32)> {
    let (tag, line) = key.strip_prefix("wa/")?.split_once('/')?;
    Some((tag, line.parse().ok()?))
}

/// A message of a chat next to a hit.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub id: i64,
    pub line: u32,
    pub key: String,
    pub kind: String,
    pub subject: String,
    pub body: String,
    pub at_ms: i64,
}

/// The note `key` (row `id`) with up to `before + 1` messages before it and `after + 1` after it in the same chat, oldest first,
/// stopping at a silence longer than `gap_ms`, and only notes inside `scope`. The last one on each side is there to tell whether
/// two windows touch; the caller keeps `rounds` of them. Empty when `key` is not a chat message. Reads a short range of row ids.
pub fn around(db: &mut dyn Db, id: i64, key: &str, rounds: usize, gap_ms: i64, scope: Option<&Scope>) -> Result<Vec<Line>> {
    let Some((tag, at)) = chat_line(key) else { return Ok(Vec::new()) };
    let reach = rounds.min(MAX_ROUNDS) as i64 + 1 + SLACK;
    let (limit, mut params) = scope.map_or_else(Default::default, Scope::clause);
    params.insert(0, (id - reach).into());
    params.insert(1, (id + reach).into());
    let rows = db.query(&format!("SELECT i.id, i.key, i.kind, i.subject, i.body, i.valid_from_ms FROM smriti_mem_item i WHERE i.id >= ? AND i.id <= ? AND i.state = 0{limit} ORDER BY i.id"), &params)?;
    let text = |r: &[Sql], n: usize| r.get(n).and_then(Sql::text).unwrap_or_default().to_string();
    let mut all: Vec<Line> = rows
        .iter()
        .filter_map(|r| {
            let key = text(r, 1);
            let (t, line) = chat_line(&key)?;
            (t == tag).then(|| Line { id: r.first().and_then(Sql::int).unwrap_or(0), line, kind: text(r, 2), subject: text(r, 3), body: text(r, 4), at_ms: r.get(5).and_then(Sql::int).unwrap_or(0), key })
        })
        .collect();
    all.sort_by_key(|l| l.line);
    let Some(mid) = all.iter().position(|l| l.line == at) else { return Ok(Vec::new()) };
    let want = rounds.min(MAX_ROUNDS) + 1;
    let mut lo = mid;
    while lo > 0 && mid - lo < want && all[lo].at_ms - all[lo - 1].at_ms <= gap_ms {
        lo -= 1;
    }
    let mut hi = mid;
    while hi + 1 < all.len() && hi - mid < want && all[hi + 1].at_ms - all[hi].at_ms <= gap_ms {
        hi += 1;
    }
    Ok(all.drain(lo..=hi).collect())
}

/// The text of the message before note `id` in its chat (within [`BACK`] rows and `gap_ms`); `None` when there is none.
pub fn previous(db: &mut dyn Db, id: i64, gap_ms: i64) -> Result<Option<String>> {
    let rows = db.query("SELECT key, valid_from_ms FROM smriti_mem_item WHERE id = ?", &[id.into()])?;
    let Some(r) = rows.first() else { return Ok(None) };
    let (Some(key), Some(at)) = (r.first().and_then(Sql::text), r.get(1).and_then(Sql::int)) else { return Ok(None) };
    let Some((tag, _)) = chat_line(key) else { return Ok(None) };
    let own = format!("note:{key}");
    let rows = db.query("SELECT key, body, valid_from_ms FROM smriti_mem_item WHERE id >= ? AND id < ? AND state = 0 ORDER BY id DESC", &[(id - BACK).into(), id.into()])?;
    let found = rows.iter().find(|r| r.first().and_then(Sql::text).and_then(chat_line).is_some_and(|(t, _)| t == tag))
        .filter(|r| at - r.get(2).and_then(Sql::int).unwrap_or(0) <= gap_ms);
    let Some(found) = found else { return Ok(None) };
    // A message marked otherwise than this one is not read with it: a vector must not carry the other's words.
    let before = format!("note:{}", found.first().and_then(Sql::text).unwrap_or_default());
    if crate::store::group_of(db, &before)? != crate::store::group_of(db, &own)? {
        return Ok(None);
    }
    Ok(found.get(1).and_then(Sql::text).map(str::to_string))
}

/// One block of consecutive messages: the hits it holds (positions in the ranked list given) and its lines in order.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub hits: Vec<usize>,
    pub lines: Vec<Line>,
}

/// A block being built, the ids it holds, and those ids with their neighbours.
type Building = (Block, BTreeSet<i64>, BTreeSet<i64>);

/// Cuts each hit's [`around`] to `rounds` a side and merges the windows that share or touch a message, so no message is read twice.
/// `windows[i]` is hit `i`'s (empty: not a chat message, it is its own block with no lines). Blocks come in the order of their best hit.
pub fn blocks(windows: Vec<(i64, Vec<Line>)>, rounds: usize) -> Vec<Block> {
    let mut out: Vec<Option<Building>> = Vec::new();
    for (hit, (id, window)) in windows.into_iter().enumerate() {
        let mid = window.iter().position(|l| l.id == id);
        let (mut held, mut near) = (BTreeSet::new(), BTreeSet::new());
        let mut lines = Vec::new();
        // Not a chat message: it holds no line and joins nothing.
        if let Some(mid) = mid {
            for (n, l) in window.into_iter().enumerate() {
                let far = n.abs_diff(mid);
                if far <= rounds {
                    held.insert(l.id);
                    lines.push(l.clone());
                }
                if far <= rounds + 1 {
                    near.insert(l.id);
                }
            }
        }
        let mut block = Block { hits: alloc::vec![hit], lines };
        let mut into: Option<usize> = None;
        for (i, slot) in out.iter_mut().enumerate() {
            if !slot.as_ref().is_some_and(|(_, h, n)| !h.is_disjoint(&near) || !n.is_disjoint(&held)) {
                continue;
            }
            let Some((b, h, n)) = slot.take() else { continue };
            held.extend(h);
            near.extend(n);
            let mut merged: BTreeMap<(u32, i64), Line> = b.lines.into_iter().chain(core::mem::take(&mut block.lines)).map(|l| ((l.line, l.id), l)).collect();
            block.lines = core::mem::take(&mut merged).into_values().collect();
            block.hits.extend(b.hits);
            into = Some(into.map_or(i, |x| x.min(i)));
        }
        block.hits.sort_unstable();
        match into {
            Some(i) => out[i] = Some((block, held, near)),
            None => out.push(Some((block, held, near))),
        }
    }
    out.into_iter().flatten().map(|x| x.0).collect()
}

/// A note's text without its leading `[YYYY-MM-DD] `, and that date.
pub fn split_date(body: &str) -> (&str, &str) {
    match body.strip_prefix('[').and_then(|r| r.split_once("] ")) {
        Some((d, rest)) if d.len() == 10 => (d, rest),
        _ => ("", body),
    }
}

fn words(t: &str) -> BTreeSet<String> {
    t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// Which of the ranked notes (day, text) to read: a note saying the same as an earlier one of the same day (nine words in ten
/// shared) is left out.
pub fn distinct(notes: &[(i64, &str)]) -> Vec<bool> {
    let mut kept: Vec<(i64, BTreeSet<String>)> = Vec::new();
    notes
        .iter()
        .map(|(day, text)| {
            let w = words(split_date(text).1);
            let dup = !w.is_empty() && kept.iter().any(|(d, k)| d == day && {
                let both = k.intersection(&w).count();
                both * 10 >= (k.len() + w.len() - both) * 9
            });
            if !dup {
                kept.push((*day, w));
            }
            !dup
        })
        .collect()
}

/// The order to take ranked notes in when one session may give at most `per_session` of them: the ones within the cap first,
/// the rest after (they still fill the list when nothing else does). A note with no session (`None`) is never capped.
pub fn spread(sessions: &[Option<(String, i64)>], per_session: usize) -> Vec<usize> {
    let mut seen: BTreeMap<&(String, i64), usize> = BTreeMap::new();
    let (mut first, mut rest) = (Vec::new(), Vec::new());
    for (i, s) in sessions.iter().enumerate() {
        let n = s.as_ref().map_or(0, |s| {
            let n = seen.entry(s).or_insert(0);
            *n += 1;
            *n
        });
        if per_session == 0 || n <= per_session { first.push(i) } else { rest.push(i) }
    }
    first.extend(rest);
    first
}

#[cfg(test)]
mod tests {
    use super::*;
    fn l(id: i64) -> Line {
        Line { id, line: id as u32, key: format!("wa/t/{id}"), kind: "chat_message".into(), subject: String::new(), body: format!("[2023-01-01] A: {id}"), at_ms: id }
    }
    fn w(id: i64, rounds: i64) -> (i64, Vec<Line>) {
        (id, (id - rounds - 1..=id + rounds + 1).filter(|x| *x > 0).map(l).collect())
    }
    fn ids(b: &Block) -> Vec<i64> {
        b.lines.iter().map(|l| l.id).collect()
    }
    #[test]
    fn overlapping_and_adjacent_windows_merge_and_apart_ones_do_not() {
        // 5 and 7 share 6; 20 is apart; 10 touches 7's window (8 next to 9).
        let got = blocks(alloc::vec![w(5, 1), w(20, 1), w(7, 1), w(10, 1)], 1);
        assert_eq!(got.len(), 2);
        assert_eq!(ids(&got[0]), [4, 5, 6, 7, 8, 9, 10, 11]);
        assert_eq!(got[0].hits, [0, 2, 3]);
        assert_eq!(ids(&got[1]), [19, 20, 21]);
        assert_eq!(blocks(alloc::vec![w(5, 1), w(9, 1)], 1).len(), 2, "a message between them is missing: two blocks");
    }
    #[test]
    fn a_hit_that_is_not_a_chat_message_stands_alone() {
        let got = blocks(alloc::vec![(3, Vec::new()), w(4, 1)], 1);
        assert_eq!(got.len(), 2);
        assert!(got[0].lines.is_empty());
    }
    #[test]
    fn duplicates_of_one_day_collapse_and_sessions_are_capped() {
        let keep = distinct(&[(1, "[2023-01-01] A: see you soon"), (1, "[2023-01-01] A: See you soon!"), (2, "[2023-01-02] A: see you soon"), (1, "[2023-01-01] B: see you soon")]);
        assert_eq!(keep, [true, false, true, true]);
        let s = |d: i64| Some(("t".to_string(), d));
        assert_eq!(spread(&[s(1), s(1), s(1), s(2), None], 2), [0, 1, 3, 4, 2]);
        assert_eq!(spread(&[s(1), s(1)], 0), [0, 1]);
    }
}
