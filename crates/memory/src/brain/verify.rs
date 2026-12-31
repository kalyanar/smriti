//! The claim verifier (the brain notes 13.6, slice B4). One module, three callers, so both hubs run the same bytes:
//! the answer contract's checker ([`crate::tools`], a claim of the `answer` tool), the host's check of a plain final
//! message (sentence by sentence, [`vet_plain`]) and [`super::page::verify`] over a page's claims ([`page_claim`]).
//!
//! Design: a claim is a unit; quote, attribution, number and decision checks; a failing unit leaves the text and is kept as
//! unverified; the verify runs before the write. The
//! quote repair keeps the rule: a replacement is always a verbatim slice of a cited row, never new words.
//!
//! The checks, in the spec's order, mechanical first. A [`Failure`] names the check that failed:
//! 1. [`Check::Cites`]: the cited result or row exists and is readable by this asker.
//! 2. [`Check::Numbers`]: every number and date equals a cell of a cited row.
//! 3. [`Check::Names`]: a person named is named in a cited row (display names from the graph).
//! 4. [`Check::Quotes`]: words in double quotes are a substring of a cited row after normalisation; a near miss is
//!    repaired to the exact slice ([`find_quote`]).
//! 5. [`Check::Attribution`]: "X said" cites a message whose sender is X; "X thinks" needs a take (B5, not built: refused).
//! 6. [`Check::Paraphrase`]: a claim that is neither a quote nor a restatement of its rows goes to a judge behind the
//!    host port ([`Judge`]). With no judge, a non-mechanical paraphrase about a person is not allowed.
//!
//! **A trend word on a page claim (B4.2).** A page claim that carries a skill's reading (`compute.reading`, written by
//! code: `rising`, `falling`, `no clear trend`, `not enough data`) may use a word of rising only on `rising` and of falling
//! only on `falling` ([`page_trend`], rule `trend_reading_mismatch`), the same rule the answer path applies to
//! `skill_progress`.
//!
//! **A plain final message has no paraphrase judge, by decision (B4.3, 18 Dec).** A plain message (no `answer` claims, so no
//! cites) gets the mechanical checks only, sentence by sentence ([`vet_plain`]): numbers, dates, names, quotes, attribution,
//! trend and cause words against the turn's own tool results. A sentence that merely rephrases a row is therefore allowed
//! when it adds none of those, and a judge is never called for it: a judge needs a claim and its cited rows, which a plain
//! sentence does not carry, and guessing which rows it paraphrases would make the judge's verdict about the guess. The
//! paraphrase judge stays on the `answer` tool's claims (check 6 above). Changing this needs the answer layer to carry cites
//! on plain sentences first; it is not a verifier change.
//!
//! The reply fallback table (what a turn says, 13.6 and 13.5):
//!
//! | Outcome | Reply |
//! |---|---|
//! | Every claim holds | The checked reply, claims as the model wrote them (quotes repaired to the verbatim slice) |
//! | Some claims fail, one stands | The claims that stand, then "I could not confirm part of this answer ... I looked at: <tools>"; each removed claim recorded `unverified` with its check |
//! | No claim stands | The plain cited list of what the tools returned, after the notice |
//! | The contract's frame fails (asks dropped, no status) | One repair prompt twice, then the plain list |
//! | A plain final message with failing sentences | Its other sentences, the notice; with none left, the checked reply or the plain list |
//! | The turn looked nothing up | "I have not looked that up in the records yet" |
use crate::json::Value;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// The six checks, in order, plus the wording rules (dosing, trend, thin data) the answer contract also runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Cites,
    Numbers,
    Names,
    Quotes,
    Attribution,
    Wording,
    Paraphrase,
}
impl Check {
    pub fn name(self) -> &'static str {
        match self {
            Check::Cites => "cites",
            Check::Numbers => "numbers",
            Check::Names => "names",
            Check::Quotes => "quotes",
            Check::Attribution => "attribution",
            Check::Wording => "wording",
            Check::Paraphrase => "paraphrase",
        }
    }
}

/// Why a claim failed: the check, the stable rule name a repair prompt carries, and the words for the model.
#[derive(Clone, Debug)]
pub struct Failure {
    pub check: Check,
    pub rule: &'static str,
    pub detail: String,
}
pub fn bad(check: Check, rule: &'static str, detail: &str) -> Failure {
    Failure { check, rule, detail: detail.to_string() }
}

// ---- the judge port (13.6 check 6) -----------------------------------------------------------------------------

/// One claim and the cited rows' text the judge reads (each row cut short).
#[derive(Clone, Debug)]
pub struct JudgeItem {
    pub claim: String,
    pub rows: Vec<String>,
}
/// Whether the cited rows support a paraphrase. A host implements it where the data class allows: the home hub's local
/// model for a person's data; on the cloud, nothing until a policy allows it (a cloud object passes no judge).
/// One call carries every paraphrase claim of an answer, so an answer costs at most one call. `None` for an item is
/// "could not tell", which counts as not supported. Never an unvetted model for a store.
pub trait Judge {
    fn supports(&mut self, items: &[JudgeItem]) -> Vec<Option<bool>>;
}

/// A judge for tests: one fixed answer, and a count of the calls it received.
#[cfg(any(test, feature = "check"))]
pub struct FakeJudge {
    pub says: bool,
    pub calls: u32,
    pub seen: Vec<JudgeItem>,
}
#[cfg(any(test, feature = "check"))]
impl FakeJudge {
    pub fn new(says: bool) -> Self {
        FakeJudge { says, calls: 0, seen: Vec::new() }
    }
}
#[cfg(any(test, feature = "check"))]
impl Judge for FakeJudge {
    fn supports(&mut self, items: &[JudgeItem]) -> Vec<Option<bool>> {
        self.calls += 1;
        self.seen.extend(items.iter().cloned());
        items.iter().map(|_| Some(self.says)).collect()
    }
}

// ---- text helpers --------------------------------------------------------------------------------------------------

fn lower(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}
fn plain_char(c: char) -> char {
    match c {
        '\u{2018}' | '\u{2019}' | '\u{02bc}' => '\'',
        '\u{201c}' | '\u{201d}' => '"',
        '\u{2013}' | '\u{2014}' => '-',
        other => other,
    }
}
/// The lower-case words of a text with their punctuation taken off, for comparing a quote with a row.
pub fn qwords(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|w| w.chars().map(plain_char).collect::<String>())
        .map(|w| lower(w.trim_matches(|c: char| !c.is_alphanumeric())))
        .filter(|w| !w.is_empty())
        .collect()
}
/// Words of a text with the byte range of each (punctuation outside the word left out), for slicing a row verbatim.
fn spans(s: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    let b = s.as_bytes();
    while i < b.len() {
        while i < b.len() && (b[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < b.len() && !(b[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        if start == i {
            break;
        }
        // Move to char boundaries (multi-byte letters never contain ASCII whitespace bytes).
        let raw = &s[start..i];
        let trimmed_start = raw.find(|c: char| c.is_alphanumeric());
        let trimmed_end = raw.rfind(|c: char| c.is_alphanumeric());
        if let (Some(a), Some(z)) = (trimmed_start, trimmed_end) {
            let zl = z + raw[z..].chars().next().map_or(1, char::len_utf8);
            let word: String = lower(&raw[a..zl].chars().map(plain_char).collect::<String>());
            out.push((start + a, start + zl, word));
        }
    }
    out
}

/// Whether one letter changed, added or left out turns `a` into `b`. A quote search asks this of every pair of words, so it
/// allocates nothing.
fn char_edit_le1(a: &str, b: &str) -> bool {
    let (la, lb) = (a.chars().count(), b.chars().count());
    if la.abs_diff(lb) > 1 {
        return false;
    }
    let (mut a, mut b) = (a.chars(), b.chars());
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) if x == y => {}
            // The first difference: what is left must be the same, past the letter the longer word has more.
            (Some(x), Some(y)) => {
                return match la.cmp(&lb) {
                    core::cmp::Ordering::Equal => a.eq(b),
                    core::cmp::Ordering::Greater => core::iter::once(y).chain(b).eq(a),
                    core::cmp::Ordering::Less => core::iter::once(x).chain(a).eq(b),
                };
            }
            _ => return true,
        }
    }
}
fn word_eq(a: &str, b: &str) -> bool {
    a == b || (a.chars().count() >= 5 && b.chars().count() >= 5 && char_edit_le1(a, b))
}
/// Word-level edit distance between a quote and a window of a row.
fn word_dist(q: &[String], w: &[&str]) -> usize {
    let mut prev: Vec<usize> = (0..=w.len()).collect();
    let mut cur: Vec<usize> = Vec::with_capacity(w.len() + 1);
    for (i, qa) in q.iter().enumerate() {
        cur.clear();
        cur.push(i + 1);
        for (j, wb) in w.iter().enumerate() {
            let sub = prev[j] + usize::from(!word_eq(qa, wb));
            cur.push(sub.min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        core::mem::swap(&mut prev, &mut cur);
    }
    prev[w.len()]
}

/// How many words of a quote the checker reads at most.
const MAX_QUOTE_WORDS: usize = 60;
/// How much row text a quote search reads at most.
const MAX_HAY: usize = 24_000;

/// Finds `quote` in the rows: `Some((slice, exact))` where `slice` is the row's own words (a verbatim slice of the
/// original text) and `exact` says the quote was already that slice. `None`: no row holds it, not even as a near miss
/// (a quote of five or more words may differ by one word in five, or by one letter in a long word).
pub fn find_quote(quote: &str, hay: &[String]) -> Option<(String, bool)> {
    let q = qwords(quote);
    let n = q.len();
    if n == 0 || n > MAX_QUOTE_WORDS {
        return None;
    }
    let tol = if n >= 5 { n / 5 } else { 0 };
    let mut best: Option<(usize, String)> = None;
    let mut read = 0;
    for text in hay {
        read += text.len();
        if read > MAX_HAY {
            break;
        }
        let sp = spans(text);
        let words: Vec<&str> = sp.iter().map(|s| s.2.as_str()).collect();
        for len in [n, n.saturating_sub(1), n + 1] {
            if len == 0 || len > words.len() || (len != n && tol == 0) {
                continue;
            }
            for start in 0..=(words.len() - len) {
                let d = word_dist(&q, &words[start..start + len]);
                if d <= tol && best.as_ref().is_none_or(|b| d < b.0) {
                    best = Some((d, text[sp[start].0..sp[start + len - 1].1].to_string()));
                    if d == 0 {
                        break;
                    }
                }
            }
            if matches!(best, Some((0, _))) {
                break;
            }
        }
        if matches!(best, Some((0, _))) {
            break;
        }
    }
    best.map(|(d, slice)| {
        let exact = d == 0 && slice.trim() == quote.trim();
        (slice, exact)
    })
}

/// The byte ranges of the words inside double quotes (straight or curly) in `text`.
pub fn quoted_spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut open: Option<usize> = None;
    for (i, c) in text.char_indices() {
        if c == '"' || c == '\u{201c}' || c == '\u{201d}' {
            match open.take() {
                Some(a) => out.push((a, i)),
                None => open = Some(i + c.len_utf8()),
            }
        }
    }
    out
}
/// `text` with each quoted span replaced by a space (what is left is the claim's own prose).
pub fn outside_quotes(text: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    for (a, z) in quoted_spans(text) {
        let open = a - text[..a].chars().next_back().map_or(0, char::len_utf8);
        out.push_str(&text[at..open]);
        out.push(' ');
        at = z + text[z..].chars().next().map_or(0, char::len_utf8);
    }
    out.push_str(&text[at..]);
    out
}

/// Check 4. Every quoted span of `text` (at least `min_words` words) must be words of a cited row; a near miss is
/// replaced by the row's exact slice. Returns the text and how many quotes were repaired. `kind == "quote"` demands
/// at least one quote.
pub fn check_quotes(text: &str, kind: &str, hay: &[String]) -> Result<(String, usize), Failure> {
    let min_words = if kind == "quote" { 1 } else { 3 };
    let spans_found: Vec<(usize, usize)> = quoted_spans(text).into_iter().filter(|(a, z)| qwords(&text[*a..*z]).len() >= min_words).collect();
    if kind == "quote" && spans_found.is_empty() {
        return Err(bad(Check::Quotes, "quote_not_in_cite", "A quote claim puts the exact words in double quotes, taken from a cited row's text"));
    }
    let mut out = String::new();
    let (mut at, mut fixed) = (0, 0);
    for (a, z) in spans_found {
        match find_quote(&text[a..z], hay) {
            Some((slice, exact)) => {
                out.push_str(&text[at..a]);
                out.push_str(&slice);
                at = z;
                fixed += usize::from(!exact);
            }
            None => return Err(bad(Check::Quotes, "quote_not_in_cite", "A quote claim puts the exact words in double quotes, taken from a cited row's text")),
        }
    }
    out.push_str(&text[at..]);
    Ok((out, fixed))
}

// ---- rows: what a claim's cites hold -------------------------------------------------------------------------------

/// Every string of a value, whole (the text a quote may be a slice of).
pub fn strings_of(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Str(s) => out.push(s.clone()),
        Value::Arr(a) => a.iter().for_each(|x| strings_of(x, out)),
        Value::Obj(f) => f.iter().for_each(|(_, x)| strings_of(x, out)),
        _ => {}
    }
}
/// Every `holder` string of the rows (a `takes` result's rows name who holds each take).
fn holders_of(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Arr(a) => a.iter().for_each(|x| holders_of(x, out)),
        Value::Obj(f) => f.iter().for_each(|(k, x)| match (k.as_str(), x) {
            ("holder", Value::Str(h)) if !h.is_empty() => {
                if !out.iter().any(|o| o == h) {
                    out.push(h.clone());
                }
            }
            _ => holders_of(x, out),
        }),
        _ => {}
    }
}
/// The senders a row names: the strings under `from`, `who`, `by`, `person`, `sender` and `holder`, anywhere in it.
fn senders_of(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Arr(a) => a.iter().for_each(|x| senders_of(x, out)),
        Value::Obj(f) => {
            for (k, x) in f {
                match x {
                    Value::Str(s) if matches!(k.as_str(), "from" | "who" | "by" | "person" | "sender" | "holder") => out.push(lower(s)),
                    other => senders_of(other, out),
                }
            }
        }
        _ => {}
    }
}
fn message_rows(v: &Value, out: &mut Vec<(String, String)>) {
    match v {
        Value::Arr(a) => a.iter().for_each(|x| message_rows(x, out)),
        Value::Obj(f) => {
            let who = ["from", "who", "by", "sender"].iter().map(|k| v.text(k)).find(|s| !s.is_empty());
            if let (Some(who), true) = (who, !v.text("text").is_empty()) {
                out.push((v.text("text").to_string(), lower(who)));
            }
            f.iter().for_each(|(_, x)| message_rows(x, out));
        }
        _ => {}
    }
}
fn numbers_of(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Num(n) => out.push(n.clone()),
        Value::Arr(a) => a.iter().for_each(|x| numbers_of(x, out)),
        Value::Obj(f) => f.iter().for_each(|(_, x)| numbers_of(x, out)),
        _ => {}
    }
}

/// What the cited rows of one claim hold, gathered once.
#[derive(Default)]
pub struct Cited {
    /// Whole strings, original case.
    pub texts: Vec<String>,
    /// Lower-case senders.
    pub senders: Vec<String>,
    /// Lower-case words of every string and key.
    pub words: BTreeSet<String>,
    /// Lower-case corpus text (names are looked for whole-word in it).
    pub corpus: String,
    /// Message-like rows (an object with a `text` and a sender): the text and the lower-case sender, so a quote is bound to
    /// the row it came from.
    pub messages: Vec<(String, String)>,
    /// Rows whose text was loaded (a page claim's cite of a note or event); `0` for rows that are only keys.
    pub loaded: usize,
    /// The times (ms) of the loaded rows.
    pub times: Vec<i64>,
    /// Number cells of the cited rows (a count, a grade, a trial).
    pub cells: Vec<String>,
    /// Every digit run of the rows' text and cells (set by `seal`): a number a claim restates verbatim is one of them.
    pub digits: Vec<u64>,
    /// Day and week counts between the dates of the turn's results (plain messages only).
    pub derived: Vec<u64>,
    /// A plain message's known numbers: the turn's text and cells outside dates, and with the parts of its dates.
    pub hay_digits: Vec<u64>,
    pub hay_dates: Vec<u64>,
    /// What a number the turn's results do not hold may be computed from : its numbers, dates, row counts and the
    /// reply's lists.
    pub pool: crate::brain::derive::Pool,
    /// Lower-case first names of the medicines this turn's results name (a plain message's dosing rule reads only sentences
    /// about a medicine).
    pub medicines: Vec<String>,
    /// Display names (original case) of the people who hold the takes this claim cites (B5): what a person "thinks" is the
    /// record of a take with that holder.
    pub holders: Vec<String>,
}
impl Cited {
    /// A cited take's holder.
    pub fn add_holder(&mut self, name: &str) {
        if !name.is_empty() && !self.holders.iter().any(|h| h == name) {
            self.holders.push(name.to_string());
        }
    }
    pub fn add(&mut self, v: &Value) {
        strings_of(v, &mut self.texts);
        numbers_of(v, &mut self.cells);
        senders_of(v, &mut self.senders);
        message_rows(v, &mut self.messages);
        holders_of(v, &mut self.holders);
    }
    /// A loaded row: its text, the sender it names and its time.
    pub fn add_text(&mut self, text: &str, sender: &str, at_ms: Option<i64>) {
        self.loaded += 1;
        self.texts.push(text.to_string());
        if !sender.is_empty() {
            self.senders.push(lower(sender));
            self.messages.push((text.to_string(), lower(sender)));
        }
        self.times.extend(at_ms);
    }
    /// A cite that is only a key (`event:12`): a cell a count may name.
    pub fn add_ref(&mut self, r: &str) {
        self.texts.push(r.to_string());
    }
    /// Builds the word set and the corpus once all rows are added.
    pub fn seal(&mut self) {
        for t in &self.texts {
            for w in qwords(&t.replace('_', " ")) {
                self.words.insert(w);
            }
            self.corpus.push(' ');
            self.corpus.push_str(&lower(t));
        }
        self.corpus.push(' ');
        self.corpus.push_str(&self.senders.join(" "));
        let mut all = self.texts.join(" ");
        for c in &self.cells {
            all.push(' ');
            all.push_str(c);
        }
        // The day, month and year of a date a row holds are not numbers a claim may type on their own (they are written as
        // placeholders): only the digits outside `YYYY-MM-DD` count.
        self.digits = digit_runs(&iso_dates(&all).1, false);
    }
    /// Whether every number of `text` (outside list markers) is one the rows hold, written as they write it.
    pub fn holds_numbers(&self, text: &str) -> bool {
        digit_runs(text, true).iter().all(|n| self.digits.contains(n))
    }
}

pub fn add_keys(v: &Value, words: &mut BTreeSet<String>) {
    match v {
        Value::Arr(a) => a.iter().for_each(|x| add_keys(x, words)),
        Value::Obj(f) => f.iter().for_each(|(k, x)| {
            for w in qwords(&k.replace('_', " ")) {
                words.insert(w);
            }
            add_keys(x, words)
        }),
        _ => {}
    }
}

// ---- names and attribution (checks 3 and 5) ------------------------------------------------------------------------

const SAID: &[&str] = &[
    "said", "says", "wrote", "writes", "messaged", "replied", "replies", "told", "tells", "asked", "asks", "sent", "mentioned", "mentions", "noted", "reported", "texted", "emailed", "confirmed", "suggested",
    "recommended", "reminded",
];
const THINKS: &[&str] = &["thinks", "think", "believes", "believe", "feels", "reckons", "finds", "considers", "prefers", "suspects", "opines"];
const NEGATORS: &[&str] = &["not", "no", "never", "hasn't", "haven't", "isn't", "aren't", "wasn't", "didn't", "doesn't", "don't", "without", "hardly"];

/// The token a person is called by: the first name, lower case (a surname is shared by a family, so it names nobody).
fn name_tokens(name: &str) -> Vec<String> {
    qwords(name).into_iter().find(|t| t.chars().count() >= 3 && !matches!(t.as_str(), "the" | "dr" | "mrs" | "ms" | "mr")).into_iter().collect()
}
/// Whether the (lower-case) words of a sentence name the holder `h` (by first name).
pub fn holder_named(words: &[String], h: &str) -> bool {
    has_word(words, &name_tokens(h)).is_some()
}
fn has_word(words: &[String], tokens: &[String]) -> Option<usize> {
    words.iter().position(|w| tokens.iter().any(|t| t == w || w.strip_suffix("'s") == Some(t.as_str())))
}
fn corpus_has(corpus: &str, token: &str) -> bool {
    corpus.match_indices(token).any(|(i, m)| {
        let before = corpus[..i].chars().next_back();
        let after = corpus[i + m.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// People named in `text` (outside quotes) among `known` display names.
pub fn named_in<'a>(text: &str, known: &'a [String]) -> Vec<&'a String> {
    let ws = qwords(&outside_quotes(text));
    known.iter().filter(|k| {
        let t = name_tokens(k);
        !t.is_empty() && has_word(&ws, &t).is_some()
    }).collect()
}

/// Check 3: each person the prose names appears in the cited rows (or, for a plain message, in this turn's results).
pub fn check_names(text: &str, known: &[String], cited: &Cited) -> Result<(), Failure> {
    for name in named_in(text, known) {
        let t = name_tokens(name);
        if !t.iter().any(|tok| corpus_has(&cited.corpus, tok)) {
            return Err(bad(Check::Names, "name_not_cited", "A person is named who is in none of the cited rows: cite the row that names them, or leave the name out"));
        }
    }
    Ok(())
}

/// Check 5: "X said ..." needs a cited row sent by X; "X thinks ..." needs a take, and takes are not built (B5).
pub fn check_attribution(text: &str, known: &[String], cited: &Cited) -> Result<(), Failure> {
    let ws = qwords(&outside_quotes(text));
    // The cited messages the claim's quotes are words of. Finding them searches every message, and it is the same for
    // every name in the claim, so it is done once, when the first name needs it.
    let mut bound: Option<Vec<&(String, String)>> = None;
    for name in known {
        let toks = name_tokens(name);
        if toks.is_empty() {
            continue;
        }
        for (i, w) in ws.iter().enumerate() {
            if !toks.iter().any(|t| t == w || w.strip_suffix("'s") == Some(t.as_str())) {
                continue;
            }
            let near = &ws[i + 1..(i + 4).min(ws.len())];
            let before = &ws[i.saturating_sub(3)..i];
            let negated = near.iter().take(2).chain(before.iter()).any(|x| NEGATORS.contains(&x.as_str()) || x.ends_with("n't"));
            if negated {
                continue;
            }
            // The verb sits right after the name (at most one adverb between).
            let verb_at = |list: &[&str]| near.iter().take(2).any(|x| list.contains(&x.as_str()));
            // "X thinks ...": a take held by X is among the cited rows (a `takes` result row, or a profile's take claim).
            if verb_at(THINKS) && !cited.holders.iter().any(|h| name_tokens(h).iter().any(|t| toks.contains(t))) {
                return Err(bad(Check::Attribution, "take_unsupported", "What someone thinks needs a recorded take held by them: cite a result of the takes tool whose holder is that person, or quote their own words from a cited message, or state only what the record says"));
            }
            // A quote is bound to the row it came from: the sender of that row must be the person.
            let bound = bound.get_or_insert_with(|| {
                let quotes: Vec<String> = quoted_spans(text).into_iter().map(|(a, z)| text[a..z].to_string()).filter(|q| qwords(q).len() >= 2).collect();
                cited.messages.iter().filter(|m| quotes.iter().any(|q| find_quote(q, core::slice::from_ref(&m.0)).is_some())).collect()
            });
            let held = if bound.is_empty() { cited.senders.iter().any(|s| toks.iter().any(|t| corpus_has(s, t))) } else { bound.iter().any(|m| toks.iter().any(|t| corpus_has(&m.1, t))) };
            if verb_at(SAID) && !held {
                return Err(bad(Check::Attribution, "wrong_holder", "Someone is said to have written this, but no cited message was sent by them: cite their own message or say who did"));
            }
        }
    }
    Ok(())
}

// ---- check 6: is the claim a restatement of its rows? -------------------------------------------------------------

const STOP: &[&str] = &[
    "that", "this", "with", "from", "have", "were", "been", "they", "them", "their", "there", "than", "then", "when", "what", "which", "will", "would", "could", "should", "about", "also", "only", "into", "over", "after", "before",
    "since", "until", "your", "yours", "some", "more", "most", "very", "just", "still", "does", "done", "make", "made", "like", "each", "other", "both", "same", "said", "says", "note", "notes", "last", "first", "next", "time",
    "times", "days", "week", "weeks", "month", "months", "today", "yesterday", "record", "records", "message", "messages", "wrote", "sent", "session", "sessions", "held", "missed", "cancelled", "homework", "task", "tasks",
    "open", "waiting", "reply", "replies", "skill", "skills", "reading", "graded", "attempts", "enough", "data", "clear", "change", "trend", "yet", "not", "listed", "shows", "show", "found", "look", "looked", "parent",
    "mark", "marks", "confirmed", "status",
];
fn stem(w: &str) -> String {
    w.chars().take(5).collect()
}

/// Check 6's gate: false when every content word of the claim's own prose is a word of the cited rows (a restatement)
/// or a word of the fixed templates, so no judge is needed. True: a paraphrase, which only a judge may pass.
pub fn is_paraphrase(prose: &str, cited: &Cited, keys: &BTreeSet<String>) -> bool {
    let have: BTreeSet<String> = cited.words.iter().chain(keys.iter()).map(|w| stem(w)).collect();
    let (mut content, mut missing) = (0usize, 0usize);
    for w in qwords(prose) {
        if w.chars().count() < 4 || STOP.contains(&w.as_str()) || crate::domain::get().stop_words().contains(&w.as_str()) || !w.chars().all(char::is_alphabetic) {
            continue;
        }
        content += 1;
        if !have.contains(&stem(&w)) && !TREND_WORDS.contains(&w.as_str()) {
            missing += 1;
        }
    }
    content > 0 && missing * 10 > content * 3
}
/// The trend and cause words of the answer contract (also allowed as claim prose when the reading carries them).
pub const TREND_WORDS: &[&str] = &[
    "improving", "improved", "improve", "improves", "improvement", "better", "progress", "progressing", "progressed", "gaining", "advancing", "worse", "worsening", "worsened", "declining", "declined", "decline",
    "regressing", "regressed", "regression", "slipping", "slipped", "deteriorating", "because", "caused", "causes", "relates", "related", "relation", "linked", "link", "responsible", "rising", "falling", "stable",
];

/// What the judge reads for one claim: the claim as shown and the cited rows' text, each cut short.
pub fn judge_item(claim: &str, c: &Cited) -> JudgeItem {
    JudgeItem { claim: claim.to_string(), rows: c.texts.iter().take(8).map(|t| t.chars().take(400).collect()).collect() }
}

// ---- digit runs (a plain message's numbers) ----------------------------------------------------------------------

/// Digit runs of a text, as numbers; a list marker (`1.` or `2)` at a line start) is not one when `strip_markers`.
pub fn digit_runs(text: &str, strip_markers: bool) -> Vec<u64> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut line = line.trim_start();
        if strip_markers {
            let n = line.chars().take_while(char::is_ascii_digit).count();
            if n > 0 && n <= 2 && matches!(line[n..].chars().next(), Some('.' | ')')) {
                line = &line[n + 1..];
            }
        }
        let mut run = String::new();
        for ch in line.chars().chain(core::iter::once(' ')) {
            if ch.is_ascii_digit() {
                run.push(ch);
            } else if !run.is_empty() {
                out.push(run.parse::<u64>().unwrap_or(u64::MAX));
                run.clear();
            }
        }
    }
    out
}
fn value_text(v: &Value, out: &mut String) {
    match v {
        Value::Str(s) => {
            out.push_str(s);
            out.push(' ');
        }
        Value::Num(n) => {
            out.push_str(n);
            out.push(' ');
        }
        Value::Arr(a) => a.iter().for_each(|x| value_text(x, out)),
        Value::Obj(f) => f.iter().for_each(|(_, x)| value_text(x, out)),
        _ => {}
    }
}

// ---- a plain final message, sentence by sentence -----------------------------------------------------------------

const PLAIN_UP: &[&str] = &["improving", "improved", "improve", "improves", "improvement", "progress", "progressing", "progressed", "gaining"];
const PLAIN_DOWN: &[&str] = &["worse", "worsening", "worsened", "declining", "declined", "decline", "regressing", "regressed", "regression", "slipping", "slipped", "deteriorating"];
const PLAIN_CAUSE: &[&str] = &["because", "caused", "causes", "responsible"];

/// People this turn's results name: strings under `from`, `who`, `by`, `person` and the names of person candidates.
pub fn names_in_results(results: &[(String, String, Value)], extra: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = extra.to_vec();
    fn walk(v: &Value, seen: &mut Vec<String>) {
        match v {
            Value::Arr(a) => a.iter().for_each(|x| walk(x, seen)),
            Value::Obj(f) => {
                let person = v.text("kind") == "person";
                for (k, x) in f {
                    match x {
                        Value::Str(s) if matches!(k.as_str(), "from" | "who" | "by" | "person") || (person && k == "name") => {
                            // `by` is a sender's name and relation, "Name (relation)": the person is the name, once. A
                            // relation is no one's name, and each extra entry is looked for in every claim again.
                            let s = if k == "by" { s.rsplit_once(" (").filter(|_| s.ends_with(')')).map_or(s.as_str(), |x| x.0) } else { s.as_str() };
                            if !s.trim().is_empty() && lower(s) != "the parent" && !seen.iter().any(|x| x == s) {
                                seen.push(s.to_string());
                            }
                        }
                        other => walk(other, seen),
                    }
                }
            }
            _ => {}
        }
    }
    for r in results {
        walk(&r.2, &mut seen);
    }
    seen.retain(|s| s.chars().count() <= 60);
    seen
}

/// Phrases with which a sentence says it does not know or cannot say: such a sentence claims nothing, so a trend or
/// cause word after one is not a claim about the records.
const REFUSALS: &[&[&str]] = &[
    &["can't"], &["cannot"], &["can", "not"], &["couldn't"], &["unable"], &["don't", "have"], &["do", "not", "have"], &["doesn't", "have"], &["no", "records"], &["no", "record"],
    &["no", "information"], &["no", "data"], &["no", "recent"], &["not", "documented"], &["isn't", "documented"], &["aren't", "documented"], &["not", "recorded"], &["isn't", "recorded"],
    &["aren't", "recorded"], &["not", "enough"], &["don't", "know"], &["do", "not", "know"], &["unclear"], &["not", "sure"], &["nothing", "in"], &["no", "way", "to"],
];
/// The words of a sentence that it asserts: those after "I can't tell ..." or "... isn't documented" are left out until a
/// "but" or "however" turns the sentence back to a claim.
pub fn asserted_words(ws: &[String]) -> Vec<String> {
    let (mut out, mut unsure) = (Vec::new(), false);
    for i in 0..ws.len() {
        if matches!(ws[i].as_str(), "but" | "however" | "although" | "though" | "yet" | "whereas") {
            unsure = false;
        } else if !unsure && REFUSALS.iter().any(|p| i + p.len() <= ws.len() && p.iter().enumerate().all(|(k, w)| ws[i + k] == *w)) {
            unsure = true;
        }
        if !unsure {
            out.push(ws[i].clone());
        }
    }
    out
}

/// Day and week counts between the dates of a text (today is one of them: a plan's `today`, a focus's `to`), so "6 days
/// ago" is computed from cells and not typed from nowhere. At most the 40 latest distinct dates are paired.
fn derived_counts(hay: &str) -> Vec<u64> {
    let (mut days, _) = iso_dates(hay);
    days.sort_unstable_by(|a, b| b.cmp(a));
    days.dedup();
    days.truncate(40);
    let mut out = Vec::new();
    for (i, a) in days.iter().enumerate() {
        for b in &days[i + 1..] {
            let d = (a - b).unsigned_abs();
            out.push(d);
            out.push(d / 7);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The first rule one sentence of a plain message breaks, if any. `refers`: the whole message sends the reader to
/// someone qualified (so a refusal that names a figure is the answer, not advice).
pub fn plain_sentence(results: &[(String, String, Value)], known: &[String], hay: &str, cited: &Cited, text: &str, refers: bool) -> Option<Failure> {
    // An extension's wording rule (a lint over a sentence about something the answer must not advise on).
    if let Some((code, message)) = crate::domain::get().wording(text, &cited.medicines, refers) {
        return Some(bad(Check::Wording, code, message));
    }
    let lowered = lower(text);
    // The parts of a date count only in a sentence that writes a date (a month or a weekday names it).
    const DATE_WORDS: &[&str] = &[
        "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december", "jan", "feb", "mar", "apr", "jun", "jul", "aug", "sep", "sept",
        "oct", "nov", "dec", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "mon", "tue", "tues", "wed", "thu", "thur", "thurs", "fri", "sat", "sun", "today", "yesterday",
    ];
    let writes_date = qwords(text).iter().any(|w| DATE_WORDS.contains(&w.as_str()));
    let known_nums: &Vec<u64> = if writes_date { &cited.hay_dates } else { &cited.hay_digits };
    let _ = hay;
    let counted = |n: &u64| ["day", "week"].iter().any(|u| lowered.contains(&format!("{n} {u}")) || lowered.contains(&format!("{n}-{u}")) || lowered.contains(&format!("{n} **{u}")));
    let held = |n: &u64| known_nums.contains(n) || (cited.derived.contains(n) && counted(n));
    // A `YYYY-MM-DD` date the reply writes is a cell when some result of the turn holds that day (13.6 check 2); it is set
    // aside (blanked, so offsets stay) and the other numbers are read as before. A day no result holds stays a bare number.
    let masked = cited.pool.mask_known_dates(text);
    let (text_n, text) = (text, masked.as_str());
    if digit_runs(text, true).iter().any(|n| !held(n)) {
        // A number the rows do not hold may still be computed from numbers they do (13.6 check 2; `derive`): the verifier
        // recomputes it. Anything it cannot reproduce stays a bare number.
        let one = |n: &crate::brain::derive::Num| digit_runs(&text[n.start..n.end], false).iter().all(held);
        if !crate::brain::derive::explains(text, &cited.pool, &one) {
            return Some(bad(Check::Numbers, "bare_number", "A number or date no result of this turn holds"));
        }
    }
    let text = text_n;
    if crate::brain::derive::weekday_agrees(text, &cited.pool.days) == Some(false) {
        return Some(bad(Check::Numbers, "wrong_weekday", "The weekday is not the weekday of that date"));
    }
    if let Err(f) = check_quotes(text, "plain", &cited.texts) {
        return Some(f);
    }
    if let Err(f) = check_attribution(text, known, cited) {
        return Some(f);
    }
    // A lead-in that ends in a colon ("Here is the progress:") only introduces what follows, which is read on its own.
    let lead_in = text.trim_end().trim_end_matches(['*', '_', ' ']).ends_with(':');
    // A bold or plain label before the first colon ("**Real-life progress:** On 11 December ...") names the line, it asserts nothing.
    let body = {
        let t = text.trim_start_matches(|c: char| matches!(c, '-' | '*' | '_' | '#' | ' ' | '.' | ')') || c.is_ascii_digit());
        match t.find(':') {
            Some(i) if i <= 48 && t[..i].split_whitespace().count() <= 5 && !t[..i].ends_with(|c: char| c.is_ascii_digit()) => &t[i + 1..],
            _ => text,
        }
    };
    let ws_body = qwords(&outside_quotes(body));
    let live = if lead_in { Vec::new() } else { asserted_words(&ws_body) };
    // "went from 14 to 16": a sentence that shows its own two cells carries the direction they have (numbers the results hold).
    let (mut rises, mut falls) = (false, false);
    for i in 0..ws_body.len() {
        if ws_body[i] == "from" {
            let num = |w: Option<&String>| w.and_then(|w| w.parse::<u64>().ok());
            let x = num(ws_body.get(i + 1));
            let mut j = i + 2;
            if ws_body.get(j).map(String::as_str) == Some("to") {
                j += 1;
                while ws_body.get(j).is_some_and(|w| matches!(w.as_str(), "about" | "around" | "roughly" | "nearly" | "almost")) {
                    j += 1;
                }
                if let (Some(a), Some(b)) = (x, num(ws_body.get(j))) {
                    let known = |n: u64| known_nums.contains(&n);
                    if known(a) && known(b) {
                        rises |= a < b;
                        falls |= a > b;
                    }
                }
            }
        }
    }
    let negated = |i: usize| live[i.saturating_sub(3)..i].iter().any(|w| NEGATORS.contains(&w.as_str()) || w.ends_with("n't"));
    let flagged = |list: &[&str]| live.iter().enumerate().any(|(i, w)| list.contains(&w.as_str()) && !negated(i));
    let engine = results.iter().any(|r| matches!(r.1.as_str(), "correlate" | "side_effects"));
    let reading = |want: &str| results.iter().any(|r| r.1 == "skill_progress" && r.2.text("reading") == want);
    if flagged(PLAIN_UP) && !(reading("rising") || engine || rises) {
        return Some(bad(Check::Wording, "trend_reading_mismatch", "A trend word no reading of this turn carries"));
    }
    if flagged(PLAIN_DOWN) && !(reading("falling") || engine || falls) {
        return Some(bad(Check::Wording, "trend_reading_mismatch", "A trend word no reading of this turn carries"));
    }
    if flagged(PLAIN_CAUSE) && !engine {
        return Some(bad(Check::Wording, "cause_without_engine", "A cause word without the engine"));
    }
    None
}

/// Sentences of one line: split after `.`, `!` or `?` followed by a space, but not after a list marker, an
/// abbreviation or a lone initial.
fn sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    for (k, &(i, c)) in chars.iter().enumerate() {
        if !matches!(c, '.' | '!' | '?') {
            continue;
        }
        let next = chars.get(k + 1).map(|x| x.1);
        if next.is_some_and(|n| !n.is_whitespace() && !matches!(n, '*' | '_' | '"' | ')' | '\'' | '\u{201d}' | '\u{2019}')) {
            continue;
        }
        let word = line[start..i].split_whitespace().next_back().unwrap_or("");
        let w = lower(word.trim_matches(|c: char| !c.is_alphanumeric()));
        let marker = !w.is_empty() && w.len() <= 2 && w.chars().all(|c| c.is_ascii_digit()) && line[start..i].trim() == word;
        if marker || matches!(w.as_str(), "dr" | "mr" | "mrs" | "ms" | "vs" | "etc" | "eg" | "ie" | "st") || (w.len() == 1 && c == '.') {
            continue;
        }
        // Closing marks that belong to the sentence (a quote, markdown emphasis or a bracket after the full stop).
        let mut end = i + c.len_utf8();
        while let Some(m) = line[end..].chars().next().filter(|m| matches!(m, '"' | '*' | '_' | ')' | '\'' | '\u{201d}' | '\u{2019}')) {
            end += m.len_utf8();
        }
        if line[end..].chars().next().is_some_and(|n| !n.is_whitespace()) {
            continue;
        }
        out.push(&line[start..end]);
        start = end;
    }
    if start < line.len() {
        out.push(&line[start..]);
    }
    out
}

/// `s` without a trailing relative phrase ("..., 6 days ago", "(3 weeks ago)"), and the phrase: the part of a sentence that
/// counts from a day this turn's results do not hold. `None` when it has none.
fn without_relative(s: &str) -> Option<(String, String)> {
    let low = lower(s);
    let at = low.rfind(" ago")?;
    let words_before: Vec<&str> = low[..at].split_whitespace().collect();
    let [.., n, unit] = words_before.as_slice() else { return None };
    let unit = unit.trim_end_matches(['*', ')', ',']);
    if !n.trim_matches(|c: char| !c.is_ascii_digit()).chars().all(|c| c.is_ascii_digit()) || n.trim_matches(|c: char| !c.is_ascii_digit()).is_empty() || !matches!(unit, "day" | "days" | "week" | "weeks" | "month" | "months" | "year" | "years") {
        return None;
    }
    // Back to the separator before the number (", ", " - ", " (") when there is one.
    let num_at = low[..at].rfind(n)?;
    let head = &s[..num_at];
    let cut = ["— ", "– ", ", ", "(", "- "].iter().filter_map(|sep| head.rfind(sep).map(|i| (i, sep.len()))).max_by_key(|(i, _)| *i);
    let start = match cut {
        Some((i, _)) if head[i..].chars().count() <= 6 => i,
        _ => num_at,
    };
    let mut end = at + " ago".len();
    while s[end..].starts_with([')', '*']) {
        end += 1;
    }
    let tail = &s[end..];
    let rest = format!("{}{}", s[..start].trim_end(), tail);
    Some((rest, s[start..end].trim().to_string()))
}

/// What [`vet_plain`] found.
#[derive(Debug)]
pub struct Vetted {
    /// The message with the failing sentences left out.
    pub kept: String,
    pub removed: usize,
    /// Sentences read (fragments of fewer than two words are not counted).
    pub total: usize,
    /// The rule each removed sentence broke, in order.
    pub rules: Vec<&'static str>,
    /// The removed sentences themselves, for a host's trace and a replay (never shown to the parent).
    pub gone: Vec<String>,
    /// Sentences kept with an unverifiable relative phrase ("6 days ago") taken out.
    pub trimmed: usize,
}

/// A plain final message held to the rules sentence by sentence: each sentence is a claim; one that breaks a rule is
/// left out. `asked`: the parent's own words (whose numbers a reply may repeat).
pub fn vet_plain(asked: &str, results: &[(String, String, Value)], text: &str) -> Vetted {
    let mut hay = String::from(asked);
    hay.push(' ');
    let mut cited = Cited::default();
    for r in results {
        value_text(&r.2, &mut hay);
        cited.add(&r.2);
    }
    // The parent's own words may be quoted back (a scare quote of their question).
    cited.texts.push(asked.to_string());
    cited.seal();
    cited.derived = derived_counts(&hay);
    cited.hay_digits = digit_runs(&iso_dates(&hay).1, false);
    cited.hay_dates = digit_runs(&hay, false);
    cited.pool = crate::brain::derive::Pool::new(&iso_dates(&hay).1, &iso_dates(&hay).0, results);
    cited.pool.all_days = iso_dates(&hay).0;
    cited.pool.read_lists(text);
    fn medicine_names(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Arr(a) => a.iter().for_each(|x| medicine_names(x, out)),
            Value::Obj(f) => {
                for (k, x) in f {
                    match x {
                        Value::Str(n) if k == "medicine" || (k == "name" && v.text("kind") == "medicine") => out.extend(name_tokens(n)),
                        other => medicine_names(other, out),
                    }
                }
            }
            _ => {}
        }
    }
    for r in results {
        medicine_names(&r.2, &mut cited.medicines);
    }
    let known = names_in_results(results, &[]);
    let refers = crate::domain::get().refers(text);
    let mut out = Vetted { kept: String::new(), removed: 0, total: 0, rules: Vec::new(), gone: Vec::new(), trimmed: 0 };
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let mut keep: Vec<String> = Vec::new();
        let mut had = false;
        for s in sentences(line) {
            let counted = s.split_whitespace().count() >= 2;
            had |= !s.trim().is_empty();
            if counted {
                out.total += 1;
                if let Some(f) = plain_sentence(results, &known, &hay, &cited, s, refers) {
                    // A failing relative phrase ("..., 6 days ago") is cut and the rest, if it stands, is kept.
                    if f.rule == "bare_number"
                        && let Some((rest, phrase)) = without_relative(s)
                        && plain_sentence(results, &known, &hay, &cited, &rest, refers).is_none()
                    {
                        out.trimmed += 1;
                        out.rules.push(f.rule);
                        out.gone.push(phrase);
                        keep.push(rest.trim().to_string());
                        continue;
                    }
                    out.removed += 1;
                    out.rules.push(f.rule);
                    out.gone.push(s.trim().to_string());
                    continue;
                }
            }
            keep.push(s.trim().to_string());
        }
        if keep.is_empty() && had {
            continue;
        }
        lines.push(keep.join(" "));
    }
    out.kept = lines.join("\n").trim().to_string();
    out
}

/// A sentence that opens with the same words twice ("Ravi is Ravi is Mina's piano teacher"): a model that put its
/// own lead in front of a cell that is already a whole sentence. The first run is dropped (up to six words; a longer repeat is
/// not read as a stutter). Case and trailing punctuation do not matter; the rest is untouched.
pub fn destutter(text: &str) -> String {
    let words: Vec<&str> = text.split(' ').collect();
    let same = |a: &str, b: &str| a.trim_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case(b.trim_matches(|c: char| !c.is_alphanumeric()));
    for k in 2..=6usize {
        if words.len() > 2 * k && (0..k).all(|i| same(words[i], words[k + i])) && words[..k].iter().all(|w| !w.is_empty()) {
            return words[k..].join(" ");
        }
    }
    text.to_string()
}

/// The standard notice after a reply that lost claims, with what the turn looked at (tool names only, never rows).
pub fn notice(results: &[(String, String, Value)]) -> String {
    let mut tools: Vec<&str> = Vec::new();
    for r in results {
        if !matches!(r.1.as_str(), "plan" | "resolve_dates" | "resolve_entity") && !tools.contains(&r.1.as_str()) {
            tools.push(&r.1);
        }
    }
    if tools.is_empty() {
        return "I could not confirm part of this answer against the records, so I left it out.".to_string();
    }
    format!("I could not confirm part of this answer against the records, so I left it out. I looked at: {}.", tools.join(", "))
}

// ---- a page's claims (13.6: the same verifier in `verify`) --------------------------------------------------------

/// The numbers of a `compute` JSON, and its `*_ms` times.
fn compute_cells(compute: &str, nums_out: &mut Vec<u64>, times: &mut Vec<i64>) {
    let Ok(v) = crate::json::parse(compute) else { return };
    let mut nums = Vec::new();
    numbers_of(&v, &mut nums);
    for n in nums {
        if let Ok(x) = n.parse::<i64>() {
            if x.unsigned_abs() > 100_000_000_000 {
                times.push(x);
            } else {
                nums_out.push(x.unsigned_abs());
            }
        }
    }
}

/// The text with its `YYYY-MM-DD` dates taken out.
pub(crate) fn strip_iso_dates(text: &str) -> String {
    iso_dates(text).1
}

/// `YYYY-MM-DD` dates of a text as civil day numbers, and the text with them taken out.
pub(crate) fn iso_dates(text: &str) -> (Vec<i64>, String) {
    let b = text.as_bytes();
    let (mut days, mut rest) = (Vec::new(), String::new());
    let (mut i, mut at) = (0, 0);
    while i + 10 <= b.len() {
        let d = |k: usize| b[i + k].is_ascii_digit();
        if d(0) && d(1) && d(2) && d(3) && b[i + 4] == b'-' && d(5) && d(6) && b[i + 7] == b'-' && d(8) && d(9) && (i == 0 || !b[i - 1].is_ascii_digit()) && b.get(i + 10).is_none_or(|c| !c.is_ascii_digit()) {
            let n = |a: usize, z: usize| text[i + a..i + z].parse::<i64>().unwrap_or(0);
            let (y, m, dd) = (n(0, 4), n(5, 7) as u32, n(8, 10) as u32);
            if (1..=12).contains(&m) && dd >= 1 && dd <= crate::time::days_in_month(y, m) {
                days.push(crate::time::days_from_civil(y, m, dd));
                rest.push_str(&text[at..i]);
                rest.push(' ');
                i += 10;
                at = i;
                continue;
            }
        }
        i += 1;
    }
    rest.push_str(&text[at..]);
    (days, rest)
}

/// Words a page claim may not use unless its reading is `rising`, and unless it is `falling` (a profile says "rising" and
/// "falling" itself, as the reading's own words).
const PAGE_UP: &[&str] = &["improving", "improved", "improve", "improves", "improvement", "better", "progress", "progressing", "progressed", "gaining", "advancing", "rising", "rises", "rose", "increasing", "increased"];
const PAGE_DOWN: &[&str] = &["worse", "worsening", "worsened", "declining", "declined", "decline", "regressing", "regressed", "regression", "slipping", "slipped", "deteriorating", "falling", "falls", "fell", "decreasing", "decreased"];

/// The trend check of a page claim (13.6 check 6; the brain notes B4 "a trend word on a flat reading"): a claim whose `compute`
/// carries a `reading` (the profile's skill readings: `rising`, `falling`, `no clear trend` or `not enough data`, written by
/// code from the attempts) may use a word of rising only on `rising` and a word of falling only on `falling`. The skill's own
/// name (`label` in the `compute`) and anything in quotation marks are not read as prose, and neither is a sentence after
/// "not enough data" or "can't tell" (a refusal claims nothing). A claim with no `reading` is not a trend claim and is left alone.
fn page_trend(text: &str, compute: &str) -> Result<(), Failure> {
    let Some(v) = crate::json::parse(compute).ok() else { return Ok(()) };
    let Some(reading) = v.get("reading").and_then(Value::str) else { return Ok(()) };
    let label = lower(v.text("label"));
    let mut body = lower(&outside_quotes(text));
    if !label.is_empty() {
        body = body.replace(&label, " ");
    }
    let ws = qwords(&body);
    let live = asserted_words(&ws);
    let used = |list: &[&str]| live.iter().enumerate().any(|(i, w)| list.contains(&w.as_str()) && !live[i.saturating_sub(3)..i].iter().any(|n| NEGATORS.contains(&n.as_str()) || n.ends_with("n't")));
    if (used(PAGE_UP) && reading != "rising") || (used(PAGE_DOWN) && reading != "falling") {
        return Err(bad(Check::Wording, "trend_reading_mismatch", "A trend word the claim's reading does not carry"));
    }
    Ok(())
}

/// Checks one page claim (kind, text, `compute`) against its cited rows with checks 2 to 5 (cites are checked by the
/// caller, which loads the rows). `known`: display names of the people the store names. A date a claim writes as
/// `YYYY-MM-DD` must be the day of a cited row or of a time in its `compute` (in any zone, since a page shows the reader's
/// day); with no cited row that has a time it cannot be read and stands. A number must be a cell of the `compute` or of a
/// cited row's text. A claim of kind `computed` has its names from its entity, so only its numbers and quotes are held;
/// names and attribution are checked when a cited note or event text was loaded.
pub fn page_claim(kind: &str, text: &str, compute: &str, cited: &Cited, known: &[String]) -> Result<Option<String>, Failure> {
    // 2. numbers and dates.
    let (mut cells, mut times) = (Vec::new(), cited.times.clone());
    compute_cells(compute, &mut cells, &mut times);
    let mut row_nums = String::new();
    for t in &cited.texts {
        row_nums.push_str(t);
        row_nums.push(' ');
    }
    cells.extend(digit_runs(&row_nums, false));
    let (dates, rest) = iso_dates(&outside_quotes(text));
    if !dates.is_empty() && !times.is_empty() {
        let mut allowed: Vec<i64> = Vec::new();
        for ms in &times {
            for off in (-12..=14).map(|h| h * 60) {
                allowed.push(crate::time::local_day(*ms, off));
            }
        }
        if dates.iter().any(|d| !allowed.contains(d)) {
            return Err(bad(Check::Numbers, "date_not_in_cites", "A date in this claim is the day of none of its cited rows"));
        }
    }
    if kind != "pending" && digit_runs(&rest, true).iter().any(|run| !cells.contains(run)) {
        return Err(bad(Check::Numbers, "number_not_in_cites", "A number in this claim is no cell of its cited rows"));
    }
    // 6. a trend word (B4.2): a claim whose `compute` carries a skill's reading says no more than the reading does.
    page_trend(text, compute)?;
    // 4. quotes.
    let (text2, fixed) = check_quotes(text, kind, &cited.texts)?;
    let repaired = (fixed > 0).then_some(text2);
    if kind == "computed" || kind == "pending" || cited.loaded == 0 {
        return Ok(repaired);
    }
    // 3. names and 5. attribution.
    check_names(text, known, cited)?;
    check_attribution(text, known, cited)?;
    // A take names its holder (the brain notes 13.5): "Karthik thinks ...", with a cited take that Karthik holds.
    if kind == "take" {
        let ws = qwords(&outside_quotes(text));
        if !cited.holders.iter().any(|h| holder_named(&ws, h)) {
            return Err(bad(Check::Attribution, "take_unsupported", "A take claim names the person who holds it, and cites a take held by them"));
        }
    }
    Ok(repaired)
}

#[cfg(test)]
mod one_letter {
    #[test]
    fn one_letter_changed_added_or_left_out_and_no_more() {
        for (a, b) in [("requests", "request"), ("request", "requests"), ("karthik", "karthim"), ("water", "wager"), ("water", "water"), ("ater", "water"), ("waer", "water"), ("கார்த்திக்", "கார்த்திக")] {
            assert!(super::char_edit_le1(a, b), "{a} {b}");
        }
        for (a, b) in [("requests", "reques"), ("water", "wagon"), ("abcde", "bcdea"), ("karthik", "kartihk"), ("water", "waters2")] {
            assert!(!super::char_edit_le1(a, b), "{a} {b}");
        }
    }
}
