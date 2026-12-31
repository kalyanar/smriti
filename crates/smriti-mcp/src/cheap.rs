//! The cheap-read levers, every one configurable, defaults unchanged: smaller search results (`snippets`), a stable prompt prefix
//! for provider prompt caching, and an LRU cache of query embeddings. Each reports what it saved, in characters or calls, in the
//! reply's `cost` object and on the host's log, so a benchmark can measure it.
use std::collections::VecDeque;

/// What a read hands back: the whole note, or only the part of it that matches the question.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Notes,
    Snippets,
}
impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "notes" => Some(Mode::Notes),
            "snippets" => Some(Mode::Snippets),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self { Mode::Notes => "notes", Mode::Snippets => "snippets" }
    }
}

/// Host-level defaults for reads. Keys (environment on the laptop host, Worker vars on Cloudflare):
/// `SMRITI_SEARCH_MODE` (notes | snippets), `SMRITI_ANSWER_MODE` (notes | snippets), `SMRITI_SNIPPET_CHARS` (per hit, 80 to 4000),
/// `SMRITI_SEARCH_LIMIT` (default hits per search, 1 to MAX_LIMIT), `SMRITI_PROMPT_STABLE` (1: the answer prompt's system message is
/// identical on every call; the date and the question-specific hints move to the end).
/// Import grouping: `SMRITI_IMPORT_UNIT` (message | window | session), `SMRITI_IMPORT_WINDOW` (1 to 50), `SMRITI_IMPORT_OVERLAP`, `SMRITI_IMPORT_GAP_MIN`.
/// Fusion: `SMRITI_FUSION_KEYWORD`, `SMRITI_FUSION_VECTOR`, `SMRITI_FUSION_RRF_C`, `SMRITI_KEYWORD_MODE` (or | and | or_bigram | and_then_or), `SMRITI_KEYWORD_STOP` (none | small | large).
#[derive(Clone, Debug, PartialEq)]
pub struct ReadCfg {
    pub search_mode: Mode,
    pub answer_mode: Mode,
    pub snippet_chars: usize,
    pub default_limit: usize,
    pub stable_prompt: bool,
    /// How `memory_import_chat` groups messages into notes when the call does not say (`SMRITI_IMPORT_UNIT`, `_WINDOW`, `_OVERLAP`, `_GAP_MIN`).
    pub import: smriti_memory::brain::own::ImportOpts,
    /// Hybrid ranking overrides (`SMRITI_FUSION_KEYWORD`, `_VECTOR`, `_RRF_C`, `SMRITI_KEYWORD_MODE`, `SMRITI_KEYWORD_STOP`); `None`: the library's value.
    pub fusion: Fusion,
    /// Messages read on each side of a chat hit (`SMRITI_CONTEXT_ROUNDS`, 0 to 3, default 0: neighbours cost reader tokens and
    /// on the benchmarks did not pay for themselves). A round is a message and its reply.
    pub context_rounds: usize,
    /// The most characters of one neighbouring message (`SMRITI_CONTEXT_CHARS`, default 200): a long reply does not flood the reader.
    pub context_chars: usize,
    /// The most characters of all neighbouring messages of one read (`SMRITI_CONTEXT_BUDGET`, default 1200).
    pub context_budget: usize,
    /// `SMRITI_READ` (notes | facts | auto, default auto), or `read` on the call.
    pub source: Source,
    /// The most characters of the lines a `facts` or `auto` read returns (`SMRITI_FACT_BUDGET`, default 1958).
    pub fact_budget: usize,
    /// The part of that budget `auto` gives facts, in percent (`SMRITI_FACT_SHARE`, default 65).
    pub fact_share: usize,
    /// The part `auto` gives facts, in percent, when the question asks for a list or a count (`SMRITI_LIST_SHARE`, default
    /// 85; never less than `fact_share`).
    pub list_share: usize,
    /// How many of the best facts a reranker reorders, when the host has one (`SMRITI_RERANK_TOP`, default 60: all that
    /// selection keeps).
    pub rerank_top: usize,
    /// A fact this like a better one is read after all the others: by the cosine of their vectors (`SMRITI_ALIKE_COSINE`)
    /// or the share of their words (`SMRITI_ALIKE_WORDS`), in percent; 100 (the default) turns a test off.
    pub alike_cosine: usize,
    pub alike_words: usize,
    /// `SMRITI_INDEX_UNIT=round`: a chat message's vector is made from the message before it and itself (default `message`).
    pub index_round: bool,
    /// `SMRITI_TIME_QUERY` (rules | off, default rules): a time the question names puts notes of that time first.
    pub time_rules: bool,
    /// `SMRITI_DEDUPE` (default on): a note saying the same as a better one of the same day is not read.
    pub dedupe: bool,
    /// `SMRITI_SESSION_MAX`: the most hits one chat session (one day of one chat) may give before others (0, the default: no cap).
    pub per_session: usize,
    /// `SMRITI_READ_MODE=con`: the answer's reader notes what each dated note says before answering (default `plain`).
    pub read_con: bool,
}
/// What a read is answered from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Source {
    /// The matching notes.
    Notes,
    /// The brain's dated facts; notes only where facts are too few or not yet read.
    Facts,
    /// Facts in part of the budget, short pieces of the best notes in the rest; the matching notes when no fact has been read yet.
    #[default]
    Auto,
}
impl Source {
    pub fn parse(s: &str) -> Option<Source> {
        match s.trim().to_ascii_lowercase().as_str() {
            "notes" => Some(Source::Notes),
            "facts" => Some(Source::Facts),
            "auto" => Some(Source::Auto),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self { Source::Notes => "notes", Source::Facts => "facts", Source::Auto => "auto" }
    }
}

/// Overrides of the library's fusion defaults (keyword weight 1, vector weight 2, RRF constant 10, OR with phrase pairs, large stop list).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Fusion {
    pub w_keyword: Option<f64>,
    pub w_vector: Option<f64>,
    pub rrf_c: Option<f64>,
    pub keyword_mode: Option<smriti_memory::query::Mode>,
    pub keyword_stop: Option<smriti_memory::query::Stop>,
}
impl Fusion {
    /// `base` with the overrides applied.
    pub fn apply(&self, base: &mut smriti_memory::store::Config) {
        if let Some(v) = self.w_keyword { base.w_keyword = v }
        if let Some(v) = self.w_vector { base.w_vector = v }
        if let Some(v) = self.rrf_c { base.rrf_c = v }
        if let Some(v) = self.keyword_mode { base.mode = v }
        if let Some(v) = self.keyword_stop { base.stop = v }
    }
}
impl Default for ReadCfg {
    fn default() -> Self {
        ReadCfg { search_mode: Mode::Notes, answer_mode: Mode::Notes, snippet_chars: 400, default_limit: 5, stable_prompt: false, import: Default::default(), fusion: Fusion::default(), context_rounds: 0, context_chars: 200, context_budget: 1200, source: Source::Auto, fact_budget: 1958, fact_share: 65, list_share: 85, alike_cosine: 100, alike_words: 100, rerank_top: 60, index_round: false, time_rules: true, dedupe: true, per_session: 0, read_con: false }
    }
}
impl ReadCfg {
    /// Reads the keys through `get` (a bad value keeps the default and is returned as a warning for the host to log).
    pub fn from_lookup(get: &dyn Fn(&str) -> Option<String>) -> (ReadCfg, Vec<String>) {
        let (mut c, mut warn) = (ReadCfg::default(), Vec::new());
        let val = |k: &str| get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        for (key, slot) in [("SMRITI_SEARCH_MODE", 0), ("SMRITI_ANSWER_MODE", 1)] {
            if let Some(v) = val(key) {
                match Mode::parse(&v) {
                    Some(m) => if slot == 0 { c.search_mode = m } else { c.answer_mode = m },
                    None => warn.push(format!("{key}={v} is not notes or snippets; kept {}", if slot == 0 { c.search_mode.name() } else { c.answer_mode.name() })),
                }
            }
        }
        if let Some(v) = val("SMRITI_SNIPPET_CHARS") {
            match v.parse::<usize>() { Ok(n) if (80..=4000).contains(&n) => c.snippet_chars = n, _ => warn.push(format!("SMRITI_SNIPPET_CHARS={v} is not 80 to 4000; kept {}", c.snippet_chars)) }
        }
        if let Some(v) = val("SMRITI_SEARCH_LIMIT") {
            match v.parse::<usize>() { Ok(n) if (1..=crate::MAX_LIMIT).contains(&n) => c.default_limit = n, _ => warn.push(format!("SMRITI_SEARCH_LIMIT={v} is not 1 to {}; kept {}", crate::MAX_LIMIT, c.default_limit)) }
        }
        if let Some(v) = val("SMRITI_PROMPT_STABLE") {
            c.stable_prompt = matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes");
        }
        if let Some(v) = val("SMRITI_IMPORT_UNIT") {
            match smriti_memory::brain::own::Unit::parse(&v) { Some(u) => c.import.unit = u, None => warn.push(format!("SMRITI_IMPORT_UNIT={v} is not message, window or session; kept {}", c.import.unit.name())) }
        }
        if let Some(v) = val("SMRITI_IMPORT_WINDOW") {
            match v.parse::<usize>() { Ok(n) if (1..=50).contains(&n) => c.import.window = n, _ => warn.push(format!("SMRITI_IMPORT_WINDOW={v} is not 1 to 50; kept {}", c.import.window)) }
        }
        if let Some(v) = val("SMRITI_IMPORT_OVERLAP") {
            match v.parse::<usize>() { Ok(n) if n < 50 => c.import.overlap = n, _ => warn.push(format!("SMRITI_IMPORT_OVERLAP={v} is not 0 to 49; kept {}", c.import.overlap)) }
        }
        if let Some(v) = val("SMRITI_IMPORT_GAP_MIN") {
            match v.parse::<i64>() { Ok(n) if (1..=10_080).contains(&n) => c.import.gap_min = n, _ => warn.push(format!("SMRITI_IMPORT_GAP_MIN={v} is not 1 to 10080; kept {}", c.import.gap_min)) }
        }
        if let Some(v) = val("SMRITI_READ") {
            match Source::parse(&v) { Some(s) => c.source = s, None => warn.push(format!("SMRITI_READ={v} is not notes, facts or auto; kept {}", c.source.name())) }
        }
        for (key, slot, lo, hi) in [("SMRITI_CONTEXT_CHARS", &mut c.context_chars, 40usize, 2000usize), ("SMRITI_CONTEXT_BUDGET", &mut c.context_budget, 0, 20000), ("SMRITI_FACT_BUDGET", &mut c.fact_budget, 200, 20000), ("SMRITI_FACT_SHARE", &mut c.fact_share, 0, 100), ("SMRITI_LIST_SHARE", &mut c.list_share, 0, 100), ("SMRITI_ALIKE_COSINE", &mut c.alike_cosine, 50, 100), ("SMRITI_ALIKE_WORDS", &mut c.alike_words, 20, 100), ("SMRITI_RERANK_TOP", &mut c.rerank_top, 2, 60)] {
            if let Some(v) = val(key) {
                match v.parse::<usize>() { Ok(n) if (lo..=hi).contains(&n) => *slot = n, _ => warn.push(format!("{key}={v} is not {lo} to {hi}; kept {slot}")) }
            }
        }
        if let Some(v) = val("SMRITI_CONTEXT_ROUNDS") {
            match v.parse::<usize>() { Ok(n) if n <= smriti_memory::context::MAX_ROUNDS => c.context_rounds = n, _ => warn.push(format!("SMRITI_CONTEXT_ROUNDS={v} is not 0 to {}; kept {}", smriti_memory::context::MAX_ROUNDS, c.context_rounds)) }
        }
        if let Some(v) = val("SMRITI_SESSION_MAX") {
            match v.parse::<usize>() { Ok(n) if n <= crate::MAX_LIMIT => c.per_session = n, _ => warn.push(format!("SMRITI_SESSION_MAX={v} is not 0 to {}; kept {}", crate::MAX_LIMIT, c.per_session)) }
        }
        // Two-word switches: (key, the word that sets it, the other word).
        for (key, on, off) in [("SMRITI_INDEX_UNIT", "round", "message"), ("SMRITI_TIME_QUERY", "rules", "off"), ("SMRITI_DEDUPE", "on", "off"), ("SMRITI_READ_MODE", "con", "plain")] {
            let Some(v) = val(key) else { continue };
            let set = v.to_ascii_lowercase();
            if set != on && set != off { warn.push(format!("{key}={v} is not {on} or {off}; kept the default")); continue }
            let slot = match key { "SMRITI_INDEX_UNIT" => &mut c.index_round, "SMRITI_TIME_QUERY" => &mut c.time_rules, "SMRITI_DEDUPE" => &mut c.dedupe, _ => &mut c.read_con };
            *slot = set == on;
        }
        for (key, slot) in [("SMRITI_FUSION_KEYWORD", 0), ("SMRITI_FUSION_VECTOR", 1), ("SMRITI_FUSION_RRF_C", 2)] {
            if let Some(v) = val(key) {
                match v.parse::<f64>() {
                    Ok(n) if n.is_finite() && (if slot == 2 { n >= 1.0 } else { n >= 0.0 }) && n <= 1000.0 => match slot { 0 => c.fusion.w_keyword = Some(n), 1 => c.fusion.w_vector = Some(n), _ => c.fusion.rrf_c = Some(n) },
                    _ => warn.push(format!("{key}={v} is not a number from {} to 1000; kept the default", if slot == 2 { "1" } else { "0" })),
                }
            }
        }
        if let Some(v) = val("SMRITI_KEYWORD_MODE") {
            use smriti_memory::query::Mode as K;
            match v.to_ascii_lowercase().as_str() { "or" => c.fusion.keyword_mode = Some(K::Or), "and" => c.fusion.keyword_mode = Some(K::And), "or_bigram" => c.fusion.keyword_mode = Some(K::OrBigram), "and_then_or" => c.fusion.keyword_mode = Some(K::AndThenOr), _ => warn.push(format!("SMRITI_KEYWORD_MODE={v} is not or, and, or_bigram or and_then_or; kept the default")) }
        }
        if let Some(v) = val("SMRITI_KEYWORD_STOP") {
            use smriti_memory::query::Stop as S;
            match v.to_ascii_lowercase().as_str() { "none" => c.fusion.keyword_stop = Some(S::None), "small" => c.fusion.keyword_stop = Some(S::Small), "large" => c.fusion.keyword_stop = Some(S::Large), _ => warn.push(format!("SMRITI_KEYWORD_STOP={v} is not none, small or large; kept the default")) }
        }
        (c, warn)
    }
}

/// Lowercased words of a text (letters and digits).
fn words(t: &str) -> impl Iterator<Item = String> + '_ {
    t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase)
}
const STOP: [&str; 24] = ["the", "and", "for", "what", "when", "where", "which", "who", "how", "did", "does", "was", "were", "are", "have", "has", "had", "that", "this", "with", "about", "from", "you", "your"];
/// Words are compared by their first five letters, as the answer's window reader does.
fn stem(w: &str) -> String {
    w.chars().take(5).collect()
}

/// Splits a note into sentences (at `.`, `!`, `?` before a space, and at line breaks).
fn sentences(t: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, b) = (0, t.as_bytes());
    for i in 0..b.len() {
        let end = match b[i] {
            b'\n' => true,
            b'.' | b'!' | b'?' => b.get(i + 1).is_none_or(|n| n.is_ascii_whitespace()),
            _ => false,
        };
        if end {
            let s = t[start..=i].trim();
            if !s.is_empty() { out.push(s) }
            start = i + 1;
        }
    }
    let s = t[start..].trim();
    if !s.is_empty() { out.push(s) }
    out
}

fn take_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n { return s.to_string() }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The part of a note that answers `query`: the best sentence by overlap with the query's words (compared by five-letter stems, the same
/// stems the answer reader uses), up to two more matching sentences and the sentence before the best (its neighbour), in the order they
/// were written, at most `max_chars` characters. A note already that short comes back whole; a note no sentence of which matches (a hit
/// found by meaning only) comes back as its opening sentences.
pub fn snippet(body: &str, query: &str, max_chars: usize) -> String {
    if body.chars().count() <= max_chars { return body.to_string() }
    let terms: Vec<String> = words(query).filter(|w| (w.len() >= 3 || w.chars().all(|c| c.is_ascii_digit())) && !STOP.contains(&w.as_str())).map(|w| stem(&w)).collect();
    let sents = sentences(body);
    let scores: Vec<usize> = sents.iter().map(|s| {
        let have: Vec<String> = words(s).map(|w| stem(&w)).collect();
        let mut seen: Vec<&String> = Vec::new();
        terms.iter().filter(|t| have.contains(t) && { let new = !seen.contains(t); seen.push(t); new }).count()
    }).collect();
    let best = (0..sents.len()).filter(|&i| scores[i] > 0).max_by_key(|&i| (scores[i], std::cmp::Reverse(i)));
    let mut order: Vec<usize> = Vec::new();
    match best {
        Some(b) => {
            order.push(b);
            if b > 0 { order.push(b - 1) } else if b + 1 < sents.len() { order.push(b + 1) }
            let mut rest: Vec<usize> = (0..sents.len()).filter(|&i| scores[i] > 0 && !order.contains(&i)).collect();
            rest.sort_by_key(|&i| (std::cmp::Reverse(scores[i]), i));
            order.extend(rest.into_iter().take(2));
        }
        None => order.extend(0..sents.len()),
    }
    let (mut chosen, mut used): (Vec<usize>, usize) = (Vec::new(), 0);
    for i in order {
        let n = sents[i].chars().count() + 1;
        if chosen.is_empty() || used + n <= max_chars { chosen.push(i); used += n }
        if best.is_none() && used >= max_chars { break }
    }
    chosen.sort_unstable();
    let mut out = String::new();
    for (k, i) in chosen.iter().enumerate() {
        if k > 0 { out.push_str(if *i == chosen[k - 1] + 1 { " " } else { " … " }) }
        out.push_str(sents[*i]);
    }
    take_chars(&out, max_chars)
}

/// A query as the cache keys it: lowercased, whitespace collapsed.
pub fn normalize_query(q: &str) -> String {
    q.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>().join(" ")
}

/// A least-recently-used cache of query embeddings, keyed by the normalized query text, the model and the stored width. Size 0 is off.
#[derive(Debug, Default)]
pub struct QueryCache {
    max: usize,
    rows: VecDeque<(String, Vec<f32>)>,
    pub hits: u64,
    pub misses: u64,
}
impl QueryCache {
    pub fn new(max: usize) -> Self {
        QueryCache { max, ..Default::default() }
    }
    pub fn key(model: &str, dim: usize, text: &str) -> String {
        format!("{}\u{1}{model}\u{1}{dim}", normalize_query(text))
    }
    pub fn get(&mut self, key: &str) -> Option<Vec<f32>> {
        if self.max == 0 { return None }
        match self.rows.iter().position(|(k, _)| k == key) {
            Some(i) => {
                let row = self.rows.remove(i)?;
                let v = row.1.clone();
                self.rows.push_back(row);
                self.hits += 1;
                Some(v)
            }
            None => { self.misses += 1; None }
        }
    }
    pub fn put(&mut self, key: String, v: Vec<f32>) {
        if self.max == 0 { return }
        if let Some(i) = self.rows.iter().position(|(k, _)| *k == key) { self.rows.remove(i); }
        while self.rows.len() >= self.max { self.rows.pop_front(); }
        self.rows.push_back((key, v));
    }
    /// Drops every cached query (after a forget or an erase: a question may repeat a note's words).
    pub fn clear(&mut self) {
        self.rows.clear();
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snippet_keeps_the_matching_sentence_and_a_neighbour() {
        let body = "We met on Monday. The weather was grey. Maya said her flight to Lisbon leaves on 3 March. After that we had lunch. Nothing else happened that day at all, honestly. ".to_string() + &"Filler sentence number one. ".repeat(30);
        let s = snippet(&body, "when does Maya fly to Lisbon", 160);
        assert!(s.contains("Lisbon"), "{s}");
        assert!(s.contains("The weather was grey."), "neighbour before the best: {s}");
        assert!(s.chars().count() <= 160, "{}", s.chars().count());
        assert!(!s.contains("Filler"), "{s}");
    }
    #[test]
    fn a_short_note_is_whole_and_an_unmatched_one_opens() {
        assert_eq!(snippet("Short note.", "anything", 100), "Short note.");
        let long = "Alpha beta. ".repeat(100);
        let s = snippet(&long, "zebra", 60);
        assert!(s.starts_with("Alpha beta."), "{s}");
        assert!(s.chars().count() <= 60);
    }
    #[test]
    fn lru_normalizes_evicts_the_oldest_and_keys_on_model_and_dims() {
        let mut c = QueryCache::new(2);
        let k = |t: &str| QueryCache::key("m", 512, t);
        c.put(k("Hello  World"), vec![1.0]);
        assert_eq!(c.get(&k(" hello world ")), Some(vec![1.0]), "normalized");
        assert!(c.get(&QueryCache::key("m", 1024, "hello world")).is_none(), "dims are part of the key");
        assert!(c.get(&QueryCache::key("other", 512, "hello world")).is_none(), "model is part of the key");
        c.put(k("b"), vec![2.0]);
        c.get(&k("hello world")); // refreshes it: now `b` is the oldest
        c.put(k("c"), vec![3.0]);
        assert!(c.get(&k("b")).is_none(), "the least recently used went");
        assert!(c.get(&k("hello world")).is_some());
        assert_eq!(c.len(), 2);
        let mut off = QueryCache::new(0);
        off.put(k("x"), vec![1.0]);
        assert!(off.get(&k("x")).is_none());
    }
    #[test]
    fn config_reads_keys_and_warns_on_bad_values() {
        let get = |k: &str| match k { "SMRITI_SEARCH_MODE" => Some("snippets".into()), "SMRITI_SNIPPET_CHARS" => Some("20".into()), "SMRITI_SEARCH_LIMIT" => Some("3".into()), "SMRITI_PROMPT_STABLE" => Some("1".into()), _ => None };
        let (c, warn) = ReadCfg::from_lookup(&get);
        assert_eq!((c.search_mode, c.snippet_chars, c.default_limit, c.stable_prompt, c.answer_mode), (Mode::Snippets, 400, 3, true, Mode::Notes));
        assert_eq!(warn.len(), 1);
        assert_eq!(ReadCfg::from_lookup(&|_| None).0, ReadCfg::default());
    }
}
