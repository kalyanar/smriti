//! Reciprocal rank fusion (Cormack et al. 2009), weighted: each list adds `w / (c + rank)`, rank from 1.
use alloc::vec::Vec;

/// Fused order of two ranked id lists, best first, ties to the lower id.
pub fn rrf(a: &[i64], b: &[i64], wa: f64, wb: f64, c: f64) -> Vec<(i64, f64)> {
    let mut all: Vec<(i64, f64)> = Vec::with_capacity(a.len() + b.len());
    for (i, id) in a.iter().enumerate() {
        all.push((*id, wa / (c + (i + 1) as f64)));
    }
    for (i, id) in b.iter().enumerate() {
        all.push((*id, wb / (c + (i + 1) as f64)));
    }
    all.sort_unstable_by_key(|x| x.0);
    let mut out: Vec<(i64, f64)> = Vec::with_capacity(all.len());
    for (id, s) in all {
        match out.last_mut() {
            Some(last) if last.0 == id => last.1 += s,
            _ => out.push((id, s)),
        }
    }
    out.sort_unstable_by(|x, y| {
        y.1.partial_cmp(&x.1)
            .unwrap_or(core::cmp::Ordering::Equal)
            .then(x.0.cmp(&y.0))
    });
    out
}
