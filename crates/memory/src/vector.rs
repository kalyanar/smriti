//! int8 vectors: quantise with a fixed per-model scale, dot products, and a brute-force top-k over a
//! packed segment. Every ordering is total (ties to the lower id), so a ranking cannot depend on the host.
use alloc::vec::Vec;

/// Truncates to `dim`, renormalises, and maps to int8 with `scale` (the value at which a component
/// reaches 127; a model's 99.9th percentile of |x|, measured once). `out` is `dim` long.
pub fn quantize(v: &[f32], dim: usize, scale: f32, out: &mut [i8]) {
    let d = dim.min(v.len()).min(out.len());
    let mut sum = 0f32;
    for x in &v[..d] {
        sum += x * x;
    }
    let norm = libm::sqrtf(sum);
    let inv = if norm > 0.0 { 1.0 / norm } else { 0.0 };
    for (o, x) in out[..d].iter_mut().zip(&v[..d]) {
        let y = (x * inv * scale).clamp(-127.0, 127.0);
        // Round half away from zero without std.
        *o = if y >= 0.0 {
            (y + 0.5) as i8
        } else {
            (y - 0.5) as i8
        };
    }
    for o in out[d..].iter_mut() {
        *o = 0;
    }
}

#[inline]
pub fn dot_i8(a: &[i8], b: &[i8]) -> i32 {
    let mut s = 0i32;
    for (x, y) in a.iter().zip(b) {
        s += (*x as i32) * (*y as i32);
    }
    s
}

/// Best first, ties to the lower id.
pub fn order(a: &(i64, i32), b: &(i64, i32)) -> core::cmp::Ordering {
    b.1.cmp(&a.1).then(a.0.cmp(&b.0))
}

/// Scores every allowed slot of one segment into `into`. `tags` has one byte per slot: 0 is empty (never
/// written, forgotten or superseded), otherwise the item's section code, which must be allowed.
/// Slot `i` is item id `base + i`.
pub fn scan_segment(
    query: &[i8],
    base: i64,
    tags: &[u8],
    vecs: &[u8],
    dim: usize,
    allowed: &[bool; 256],
    into: &mut Vec<(i64, i32)>,
) {
    let n = (vecs.len() / dim).min(tags.len());
    for (i, tag) in tags.iter().enumerate().take(n) {
        if *tag == 0 || !allowed[*tag as usize] {
            continue;
        }
        let v = &vecs[i * dim..(i + 1) * dim];
        let mut s = 0i32;
        for (x, y) in query.iter().zip(v) {
            s += (*x as i32) * (*y as i8 as i32);
        }
        into.push((base + i as i64, s));
    }
}

/// Keeps the best `k` of `all`, best first.
pub fn top(mut all: Vec<(i64, i32)>, k: usize) -> Vec<(i64, i32)> {
    if k == 0 {
        return Vec::new();
    }
    if all.len() > k {
        all.select_nth_unstable_by(k - 1, order);
        all.truncate(k);
    }
    all.sort_unstable_by(order);
    all
}

pub fn to_bytes(v: &[i8]) -> Vec<u8> {
    v.iter().map(|x| *x as u8).collect()
}
