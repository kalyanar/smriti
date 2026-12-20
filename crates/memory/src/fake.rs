//! A deterministic embedder for tests on every host: hashed bag of words, with a small table of synonyms
//! mapped to one bucket, so the vector leg finds a paraphrase the keyword leg cannot. Not a model.
use crate::{Embedder, Kind, Result};
use alloc::vec;
use alloc::vec::Vec;

/// Words that mean the same thing here, by group. A word in a group embeds as the group's first word.
const SYNONYMS: &[&[&str]] = &[
    &["doctor", "physician", "gp", "paediatrician"],
    &["allergy", "allergic", "allergies", "intolerance"],
    &["car", "vehicle", "automobile"],
    &["mother", "mom", "mum", "mummy"],
    &["lesson", "classes", "class"],
    &["birthday", "born"],
    // Never a real word: check-flavours (OBJECT_TEST_ONLY) looks for it to prove this fake is only in test builds.
    &["zqfake-embedder-marker", "zqfake-embedder-synonym"],
];

pub struct FakeEmbedder {
    pub dim: usize,
    /// Makes every call fail: for the keyword-only fallback.
    pub broken: bool,
}
impl FakeEmbedder {
    pub fn new(dim: usize) -> Self {
        FakeEmbedder { dim, broken: false }
    }
}

fn fnv(word: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in word.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

impl Embedder for FakeEmbedder {
    fn model(&self) -> &str {
        "smriti-fake-hash-1"
    }
    fn embed(&mut self, text: &str, _: Kind) -> Result<Vec<f32>> {
        if self.broken {
            return Err("fake embedder is down".into());
        }
        let mut v = vec![0f32; self.dim.max(1)];
        for word in crate::query::tokens(text) {
            let canonical = SYNONYMS
                .iter()
                .find(|g| g.contains(&word.as_str()))
                .map_or(word.as_str(), |g| g[0]);
            if canonical.len() < 3 {
                continue;
            }
            let h = fnv(canonical);
            let at = (h % v.len() as u64) as usize;
            v[at] += if (h >> 63) == 0 { 1.0 } else { -1.0 };
        }
        Ok(v)
    }
}
