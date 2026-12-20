//! The FTS5 MATCH expression from a question. Tokens are quoted, so no question text is ever FTS5 syntax.
//! The grid that chose these settings, and why AND alone is a straw man: docs/CLOUD-MEMORY-OPTIONS.md.
use alloc::string::String;
use alloc::vec::Vec;

/// How question terms are combined.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Or,
    And,
    /// OR of terms plus OR of adjacent-term phrases: phrases add to the BM25 sum. LongMemEval's choice.
    OrBigram,
    /// AND first, then OR for the rest: LoCoMo's choice on short turns. Two statements.
    AndThenOr,
}

/// Which words to drop from the question before matching. English only; other scripts keep every word.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stop {
    None,
    /// Function words only.
    Small,
    /// Function words plus question and chat filler.
    Large,
}

const SMALL: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "from", "if", "in", "into",
    "is", "it", "its", "of", "on", "or", "that", "the", "their", "then", "there", "these", "they",
    "this", "to", "was", "were", "will", "with",
];

const LARGE_EXTRA: &[&str] = &[
    "about", "after", "again", "all", "also", "am", "any", "been", "before", "being", "between",
    "both", "can", "could", "d", "did", "do", "does", "doing", "don", "down", "during", "each",
    "few", "had", "has", "have", "having", "he", "her", "here", "hers", "him", "his", "how", "i",
    "just", "ll", "m", "may", "me", "might", "more", "most", "my", "myself", "no", "nor", "not",
    "now", "off", "once", "only", "other", "our", "ours", "out", "over", "own", "re", "s", "same",
    "she", "should", "so", "some", "such", "t", "than", "them", "those", "through", "too", "under",
    "until", "up", "ve", "very", "we", "what", "when", "where", "which", "while", "who", "whom",
    "why", "would", "you", "your", "yours",
];

fn is_stop(word: &str, stop: Stop) -> bool {
    match stop {
        Stop::None => false,
        Stop::Small => SMALL.contains(&word),
        Stop::Large => SMALL.contains(&word) || LARGE_EXTRA.contains(&word),
    }
}

/// Lowercased runs of letters, digits and combining marks: how the FTS5 tokenizer with categories
/// `L* N* Co M*` cuts text, so a Devanagari word is one token here and in the index.
pub fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_alphanumeric() || is_mark(c) {
            for l in c.to_lowercase() {
                cur.push(l);
            }
        } else if !cur.is_empty() {
            out.push(core::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_mark(c: char) -> bool {
    // Devanagari vowel signs, virama and the block's other combining marks.
    matches!(c as u32, 0x0900..=0x0903 | 0x093A..=0x093C | 0x093E..=0x094F | 0x0951..=0x0957 | 0x0962..=0x0963)
}

fn quoted(out: &mut String, term: &str) {
    out.push('"');
    out.push_str(term);
    out.push('"');
}

/// The MATCH expression, at most `max_terms` distinct terms. Falls back to every term if stop words removed
/// them all. Empty when the question has no terms: the keyword leg is then skipped.
/// [`Mode::AndThenOr`] here is its AND half; [`build`] with [`Mode::Or`] is the other.
pub fn build(text: &str, mode: Mode, stop: Stop, max_terms: usize) -> String {
    let all = tokens(text);
    let mut kept: Vec<&str> = all
        .iter()
        .map(String::as_str)
        .filter(|w| !is_stop(w, stop))
        .collect();
    if kept.is_empty() {
        kept = all.iter().map(String::as_str).collect();
    }
    kept.truncate(max_terms.max(1) * 4);
    let mut unique: Vec<&str> = Vec::with_capacity(kept.len());
    for w in &kept {
        if !unique.contains(w) && unique.len() < max_terms {
            unique.push(w);
        }
    }
    let sep = if matches!(mode, Mode::And | Mode::AndThenOr) {
        " AND "
    } else {
        " OR "
    };
    let mut out = String::new();
    for (i, w) in unique.iter().enumerate() {
        if i > 0 {
            out.push_str(sep);
        }
        quoted(&mut out, w);
    }
    if mode == Mode::OrBigram {
        for pair in kept.windows(2).take(max_terms) {
            out.push_str(" OR \"");
            out.push_str(pair[0]);
            out.push(' ');
            out.push_str(pair[1]);
            out.push('"');
        }
    }
    out
}
