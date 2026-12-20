//! Latin to Tamil transliteration for the alias layer (the brain notes 12.2), distilled from AI4Bharat IndicXlit.
//!
//! **What this is.** The standard transliterator is IndicXlit (en-indic v1.0, MIT, a 6+6 layer transformer, 11 M
//! parameters, 132 MB as shipped). It cannot run in the cloud object (wasm size budget), and aliases must be the same
//! rows on both hubs. So the model was run once over names, skill words and common Tanglish words, and a small chunk
//! table was learned from its outputs (`tools/translit/distill.py`: many-to-many alignment by EM, then rules keyed on
//! the chunk and the letters either side, decoded by Viterbi in integer scores so both hubs give the same bytes). The
//! table is data ; the full model stays a host adapter for the hub (`adapters/indicxlit/`, the CTranslate2 worker;
//! [`super::xlit`] writes its rows) and is the referee for the table (`tests/brain.rs` pins a sample of its outputs).
//!
//! It runs on **names and short skill phrases only**, never on a person's narrative text (the brain notes 12.2), at the time an
//! alias is written, not when one is looked up.
use alloc::string::String;
use alloc::vec::Vec;

/// The distilled table: `C<TAB>chunk<TAB>score`, `R<TAB>key<TAB>units<TAB>score` and `D<TAB>word<TAB>tamil` lines, each kind sorted.
const TABLE: &str = include_str!("translit_table.txt");
const MAX_CHUNK: usize = 4;
const NEG: i64 = i64::MIN / 4;

/// The parsed table (a few thousand short lines; build one per batch of names, not one per name).
pub struct Xlit {
    chunks: Vec<(&'static str, i32)>,
    rules: Vec<(&'static str, &'static str, i32)>,
    words: Vec<(&'static str, &'static str)>,
}

impl Default for Xlit {
    fn default() -> Self {
        Self::new()
    }
}

/// Context letters either side of a chunk at each rule level, most specific first (the table's `LEVELS`).
const LEVELS: [(usize, usize); 7] = [(2, 2), (2, 1), (1, 2), (1, 1), (0, 1), (1, 0), (0, 0)];

impl Xlit {
    pub fn new() -> Xlit {
        let (mut chunks, mut rules, mut words) = (Vec::new(), Vec::new(), Vec::new());
        for line in TABLE.lines() {
            let mut f = line.split('\t');
            match (f.next(), f.next(), f.next(), f.next()) {
                (Some("C"), Some(c), Some(s), None) => chunks.push((c, s.parse().unwrap_or(0))),
                (Some("R"), Some(k), Some(u), Some(s)) => rules.push((k, u, s.parse().unwrap_or(0))),
                (Some("D"), Some(w), Some(t), None) => words.push((w, t)),
                _ => {}
            }
        }
        Xlit { chunks, rules, words }
    }

    fn chunk(&self, c: &str) -> Option<i32> {
        self.chunks.binary_search_by(|(k, _)| (*k).cmp(c)).ok().map(|i| self.chunks[i].1)
    }
    fn rule(&self, key: &str) -> Option<(&'static str, i32)> {
        self.rules.binary_search_by(|(k, _, _)| (*k).cmp(key)).ok().map(|i| (self.rules[i].1, self.rules[i].2))
    }

    /// The best rule for the chunk `cs[i..i + a]`: the most specific context first (two letters either side), then fewer
    /// letters, then the chunk alone. `^` and `$` pad the word's ends.
    fn lookup(&self, cs: &[char], i: usize, a: usize) -> Option<(&'static str, i32)> {
        let mut key = String::new();
        for (lvl, (lk, rk)) in LEVELS.iter().enumerate() {
            key.clear();
            key.push((b'0' + lvl as u8) as char);
            for d in (1..=*lk).rev() {
                key.push(if i >= d { cs[i - d] } else { '^' });
            }
            key.push(',');
            key.extend(&cs[i..i + a]);
            key.push(',');
            for d in 0..*rk {
                key.push(cs.get(i + a + d).copied().unwrap_or('$'));
            }
            if let Some(v) = self.rule(&key) {
                return Some(v);
            }
        }
        None
    }

    /// One Latin word (letters a to z only; anything else is dropped) as Tamil script. Empty when nothing fits. A word
    /// in the table's dictionary (common given names, run through the full IndicXlit model) is exact; any other word is
    /// the chunk table's best reading (about half of unseen names come out as the model's spelling once Tamil spelling
    /// variants are folded: `tests/brain.rs`, the brain notes 12.3 B6 report).
    pub fn word(&self, w: &str) -> String {
        let cs: Vec<char> = w.chars().filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_lowercase()).collect();
        let n = cs.len();
        if n == 0 {
            return String::new();
        }
        let whole: String = cs.iter().collect();
        if let Ok(i) = self.words.binary_search_by(|(k, _)| (*k).cmp(whole.as_str())) {
            return self.words[i].1.into();
        }
        let mut best: Vec<(i64, usize, &'static str)> = alloc::vec![(NEG, 0, ""); n + 1];
        best[0].0 = 0;
        let mut buf = String::new();
        for i in 0..n {
            if best[i].0 == NEG {
                continue;
            }
            for a in 1..=MAX_CHUNK.min(n - i) {
                buf.clear();
                buf.extend(&cs[i..i + a]);
                let Some(cs_score) = self.chunk(&buf) else { continue };
                let Some((units, rs)) = self.lookup(&cs, i, a) else { continue };
                let sc = best[i].0 + i64::from(cs_score) + i64::from(rs);
                if sc > best[i + a].0 {
                    best[i + a] = (sc, i, units);
                }
            }
        }
        if best[n].0 == NEG {
            return String::new();
        }
        let mut parts: Vec<&str> = Vec::new();
        let mut i = n;
        while i > 0 {
            parts.push(best[i].2);
            i = best[i].1;
        }
        parts.iter().rev().copied().collect()
    }

/// A phrase: each Latin word transliterated, other words (digits, Tamil) kept; `None` when it has no Latin word.
    pub fn phrase(&self, text: &str) -> Option<String> {
        let mut out: Vec<String> = Vec::new();
        let mut any = false;
        for w in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            if w.chars().all(|c| c.is_ascii_alphabetic()) {
                let t = self.word(w);
                if t.is_empty() {
                    return None;
                }
                any = true;
                out.push(t);
            } else {
                out.push(w.into());
            }
        }
        any.then(|| out.join(" "))
    }
}

/// A Tamil word folded to what spellings of one name share (the brain notes 12.2): long and short vowels one, the dental, the
/// alveolar and the retroflex nasals one, the three l-sounds one, the two r-sounds one, the sibilants one, a doubled
/// consonant one, no final pulli, no joiners. This is orthography (what Tamil writers vary), not transliteration.
pub fn fold_tamil(word: &str) -> String {
    let mut out = String::new();
    let cs: Vec<char> = word.chars().filter(|c| !matches!(*c, '\u{200c}' | '\u{200d}')).collect();
    let mut i = 0;
    while i < cs.len() {
        let c = match cs[i] {
            'ஆ' => 'அ',
            'ஈ' => 'இ',
            'ஊ' => 'உ',
            'ஏ' => 'எ',
            'ஓ' => 'ஒ',
            'ீ' => 'ி',
            'ூ' => 'ு',
            'ே' => 'ெ',
            'ோ' => 'ொ',
            'ண' | 'ன' => 'ந',
            'ள' | 'ழ' => 'ல',
            'ற' => 'ர',
            'ஷ' | 'ஸ' | 'ஜ' => 'ச',
            'ட' => 'த',
            'ஃ' => {
                i += 1;
                continue;
            }
            // The long a sign: written or not, one name.
            'ா' => {
                i += 1;
                continue;
            }
            c => c,
        };
        // A doubled consonant (C pulli C) is one consonant: drop the first two letters of the group.
        if cs.get(i + 1) == Some(&'்') && cs.get(i + 2).map(|n| fold_char(*n)) == Some(c) && ('க'..='ஹ').contains(&c) {
            i += 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
    if out.ends_with('்') {
        out.pop();
    }
    out
}
fn fold_char(c: char) -> char {
    match c {
        'ண' | 'ன' => 'ந',
        'ள' | 'ழ' => 'ல',
        'ற' => 'ர',
        'ஷ' | 'ஸ' | 'ஜ' => 'ச',
        'ட' => 'த',
        c => c,
    }
}
