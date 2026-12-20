//! Derived values in a plain final message (the brain notes 13.6 check 2, 9.2 `computed`): a number the reply states that no row
//! holds, but that the reply's own cited numbers and the turn's dates *compute to*. The verifier recomputes it, so it stays
//! mechanical: a sum, a difference, a product, a ratio or a mean of numbers the rows hold; a count of the items the reply
//! lists or of the rows a result returned; a day, week, month or year count between two dates the rows hold. A number
//! that no such computation reproduces is still `bare_number`.
//!
//! No model and no clock. The operands are always numbers some row of this turn holds (never a number the reply typed
//! from nowhere), the candidate set for one number is small (the numbers of its own sentence, the lines of the list it
//! sits in, the dates of the turn), and a number is explained only when a candidate equals it at the precision it is
//! written with.
use crate::json::Value;
use alloc::string::String;
use alloc::vec::Vec;

const MONTHS: &[&str] = &[
    "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december", "jan", "feb", "mar", "apr", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec",
];

/// One number as a reply writes it.
#[derive(Clone, Debug)]
pub struct Num {
    pub v: f64,
    /// Digits after the decimal point as written.
    pub dec: u32,
    /// Part of a date (a day beside a month name, an ordinal, a year, an ISO date): never an operand.
    pub datey: bool,
    /// Written with a currency sign before it.
    pub money: bool,
    pub start: usize,
    pub end: usize,
    /// The word after it, lower case (`days`, `weeks`, `months`, `years`...), or empty.
    pub unit: String,
}

fn word_at(text: &str, from: usize) -> String {
    text[from..].trim_start_matches([' ', '*', '_']).chars().take_while(|c| c.is_alphabetic()).flat_map(char::to_lowercase).collect()
}
fn word_before(text: &str, to: usize) -> String {
    let head = text[..to].trim_end_matches([' ', '*', '_', '$']);
    let rev: String = head.chars().rev().take_while(|c| c.is_alphabetic()).collect();
    rev.chars().rev().flat_map(char::to_lowercase).collect()
}

/// The numbers of a text, in order: digits with thousands commas and one decimal point. A list marker at the start
/// (`1.` or `2)`) is not one.
pub fn parse_numbers(text: &str) -> Vec<Num> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let lead = text.len() - text.trim_start().len();
    let t = &text[lead..];
    let n = t.chars().take_while(char::is_ascii_digit).count();
    if n > 0 && n <= 2 && matches!(t[n..].chars().next(), Some('.' | ')')) {
        i = lead + n + 1;
    }
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        let mut raw = String::new();
        let mut dec = 0u32;
        let mut seen_dot = false;
        while i < b.len() {
            let c = b[i];
            if c.is_ascii_digit() {
                raw.push(c as char);
                if seen_dot {
                    dec += 1;
                }
                i += 1;
            } else if c == b',' && !seen_dot && b.get(i + 1..i + 4).is_some_and(|d| d.iter().all(u8::is_ascii_digit)) && !b.get(i + 4).is_some_and(u8::is_ascii_digit) {
                i += 1;
            } else if c == b'.' && !seen_dot && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                seen_dot = true;
                raw.push('.');
                i += 1;
            } else {
                break;
            }
        }
        let Ok(v) = raw.parse::<f64>() else { continue };
        let before = text[..start].chars().next_back();
        let money = matches!(before, Some('$' | '£' | '€')) || (before == Some(' ') && matches!(text[..start].trim_end().chars().next_back(), Some('$' | '£' | '€')));
        let suffix: String = text[i..].chars().take(2).flat_map(char::to_lowercase).collect();
        let ordinal = matches!(suffix.as_str(), "st" | "nd" | "rd" | "th") && !text[i + 2..].chars().next().is_some_and(char::is_alphabetic);
        let iso = before == Some('-') || b.get(i) == Some(&b'-') && b.get(i + 1).is_some_and(u8::is_ascii_digit);
        let near_month = MONTHS.contains(&word_before(text, start).as_str()) || MONTHS.contains(&word_at(text, i).as_str());
        let year = dec == 0 && (1900.0..=2100.0).contains(&v) && !money;
        out.push(Num { v, dec, datey: ordinal || iso || near_month || year, money, start, end: i, unit: word_at(text, i) });
    }
    out
}

/// The numbers a turn's rows hold, the dates they hold, the row counts of their results, and the lists the reply writes.
#[derive(Clone, Debug, Default)]
pub struct Pool {
    pub known: Vec<f64>,
    /// Civil day numbers of the `YYYY-MM-DD` dates of the turn (the latest 40).
    pub days: Vec<i64>,
    /// Every day the turn's results hold (`days` keeps only the latest 40 for pairing).
    pub all_days: Vec<i64>,
    /// How many rows each array of the results holds.
    pub rows: Vec<usize>,
    pub runs: Vec<Run>,
}

/// A list the reply writes (consecutive bullet or numbered lines): how many items, and what its known numbers add to.
#[derive(Clone, Debug, Default)]
pub struct Run {
    pub count: usize,
    pub ops: Vec<f64>,
    pub money: Vec<f64>,
}

fn rows_of(v: &Value, out: &mut Vec<usize>) {
    // Only a result's own `rows`: the rows a tool returned, not every list inside them.
    if let Some(Value::Arr(a)) = v.get("rows") {
        out.push(a.len());
    }
}

fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

impl Pool {
    /// `hay`: the text of the turn's results (and the question); `results`: their data.
    pub fn new(hay: &str, days: &[i64], results: &[(String, String, Value)]) -> Pool {
        let mut known: Vec<f64> = parse_numbers(hay).into_iter().map(|n| n.v).collect();
        known.sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
        known.dedup_by(|a, b| same(*a, *b));
        let mut ds: Vec<i64> = days.to_vec();
        ds.sort_unstable_by(|a, b| b.cmp(a));
        ds.dedup();
        ds.truncate(40);
        let mut rows = Vec::new();
        for r in results {
            rows_of(&r.2, &mut rows);
        }
        rows.sort_unstable();
        rows.dedup();
        Pool { known, days: ds, all_days: days.to_vec(), rows, runs: Vec::new() }
    }
    /// `text` with each `YYYY-MM-DD` date that a result of the turn holds blanked out (same length).
    pub fn mask_known_dates(&self, text: &str) -> String {
        let b = text.as_bytes();
        let mut out = String::from(text);
        let mut i = 0;
        while i + 10 <= b.len() {
            let d = |k: usize| b[i + k].is_ascii_digit();
            if d(0) && d(1) && d(2) && d(3) && b[i + 4] == b'-' && d(5) && d(6) && b[i + 7] == b'-' && d(8) && d(9) && (i == 0 || !b[i - 1].is_ascii_digit()) && b.get(i + 10).is_none_or(|c| !c.is_ascii_digit()) {
                let n = |a: usize, z: usize| text[i + a..i + z].parse::<i64>().unwrap_or(0);
                let (y, m, dd) = (n(0, 4), n(5, 7) as u32, n(8, 10) as u32);
                if (1..=12).contains(&m) && dd >= 1 && dd <= crate::time::days_in_month(y, m) && self.all_days.contains(&crate::time::days_from_civil(y, m, dd)) {
                    out.replace_range(i..i + 10, "          ");
                    i += 10;
                    continue;
                }
            }
            i += 1;
        }
        out
    }
    pub fn knows(&self, v: f64) -> bool {
        self.known.iter().any(|k| same(*k, v))
    }
    /// The lists of a reply, with the known numbers of each item (dates and years set aside).
    pub fn read_lists(&mut self, reply: &str) {
        self.runs.clear();
        let mut cur: Option<Run> = None;
        for line in reply.lines() {
            let t = line.trim_start();
            let marked = t.starts_with("- ") || t.starts_with("* ") || t.starts_with("• ") || {
                let n = t.chars().take_while(char::is_ascii_digit).count();
                n > 0 && n <= 2 && matches!(t[n..].chars().next(), Some('.' | ')'))
            };
            if marked {
                let run = cur.get_or_insert_with(Run::default);
                run.count += 1;
                let body = t.trim_start_matches(|c: char| matches!(c, '-' | '*' | '•') || c.is_whitespace());
                for n in parse_numbers(body) {
                    if !n.datey && self.knows(n.v) {
                        run.ops.push(n.v);
                        if n.money {
                            run.money.push(n.v);
                        }
                    }
                }
            } else if !t.is_empty() {
                if let Some(r) = cur.take() {
                    self.runs.push(r);
                }
            }
        }
        if let Some(r) = cur.take() {
            self.runs.push(r);
        }
        self.runs.retain(|r| r.count >= 2);
    }
}

/// Whether `c` is `n` at the precision `n` is written with (a whole number also matches a candidate it rounds or truncates from).
fn is(n: &Num, c: f64) -> bool {
    if !c.is_finite() {
        return false;
    }
    let tol = 0.5 * libm::pow(10.0, -(n.dec as f64)) + 1e-9;
    (c - n.v).abs() <= tol || (n.dec == 0 && libm::floor(c + 1e-9) == n.v)
}

/// The months between two civil day numbers (`a` after `b`), counted in whole calendar months and a fraction of the last.
fn months_between(a: i64, b: i64) -> f64 {
    let (ya, ma, da) = crate::time::civil_from_days(a);
    let (yb, mb, db) = crate::time::civil_from_days(b);
    let whole = (ya - yb) * 12 + i64::from(ma) - i64::from(mb) - i64::from(da < db);
    let anchor = {
        let total = yb * 12 + i64::from(mb) - 1 + whole;
        crate::time::days_from_civil(total.div_euclid(12), (total.rem_euclid(12) + 1) as u32, db.min(28))
    };
    whole as f64 + (a - anchor) as f64 / 30.4375
}

fn dates_explain(n: &Num, pool: &Pool) -> bool {
    let unit = n.unit.trim_end_matches('s');
    if !matches!(unit, "day" | "week" | "month" | "year") {
        return false;
    }
    for (i, a) in pool.days.iter().enumerate() {
        for b in &pool.days[i + 1..] {
            let d = (a - b).abs() as f64;
            let (hi, lo) = if a > b { (*a, *b) } else { (*b, *a) };
            let c = match unit {
                "day" => d,
                "week" => d / 7.0,
                "month" => months_between(hi, lo),
                _ => d / 365.25,
            };
            if is(n, c) || (unit == "month" && n.dec == 0 && is(n, libm::round(c))) {
                return true;
            }
        }
    }
    false
}

fn sums(ops: &[f64], n: &Num) -> bool {
    let k = ops.len().min(10);
    for mask in 1u32..(1u32 << k) {
        if mask.count_ones() < 2 {
            continue;
        }
        let s: f64 = (0..k).filter(|i| mask >> i & 1 == 1).map(|i| ops[i]).sum();
        if is(n, s) {
            return true;
        }
    }
    false
}

/// Whether the number is computed from `ops` (the known numbers of its sentence) and the pool.
fn computed(n: &Num, ops: &[f64], pool: &Pool) -> bool {
    if dates_explain(n, pool) {
        return true;
    }
    if n.dec == 0 && !n.datey && pool.rows.contains(&(n.v as usize)) && n.v >= 0.0 {
        return true;
    }
    if ops.len() >= 2 {
        if sums(ops, n) {
            return true;
        }
        let mean = ops.iter().sum::<f64>() / ops.len() as f64;
        if is(n, mean) {
            return true;
        }
    }
    for (i, &a) in ops.iter().enumerate() {
        for (j, &b) in ops.iter().enumerate() {
            if i == j {
                continue;
            }
            if is(n, a - b) || is(n, a * b) || (b != 0.0 && (is(n, a / b) || is(n, a / b * 100.0))) {
                return true;
            }
        }
    }
    for r in &pool.runs {
        let opsum: f64 = r.ops.iter().sum();
        if is(n, r.count as f64) || (!r.ops.is_empty() && (is(n, opsum) || is(n, opsum / r.ops.len() as f64))) {
            return true;
        }
        let msum: f64 = r.money.iter().sum();
        if !r.money.is_empty() && (is(n, msum) || is(n, msum / r.money.len() as f64)) {
            return true;
        }
    }
    false
}

/// Whether every number of `sentence` that `held` (the plain check's own rule, per number) does not pass is computed from
/// numbers this turn holds. Subtotals count as operands of the totals after them in the same sentence.
pub fn explains(sentence: &str, pool: &Pool, held: &dyn Fn(&Num) -> bool) -> bool {
    let nums = parse_numbers(sentence);
    let mut ops: Vec<f64> = nums.iter().filter(|n| !n.datey && pool.knows(n.v)).map(|n| n.v).collect();
    let mut open: Vec<&Num> = nums.iter().filter(|n| !held(n) && !(!n.datey && pool.knows(n.v))).collect();
    while !open.is_empty() {
        let before = open.len();
        let mut rest = Vec::new();
        for n in open {
            if !n.datey && computed(n, &ops, pool) {
                ops.push(n.v);
            } else {
                rest.push(n);
            }
        }
        open = rest;
        if open.len() == before {
            return false;
        }
    }
    true
}

/// The weekday (0 = Monday) a sentence gives a date and the date it means, when it writes both: a weekday name next to a
/// day and month (`Tuesday 23 May`, `May 23 (Tue)`) whose year is the one the turn's dates give. `Some(false)`: the weekday is
/// not that date's. `None`: nothing to check.
pub fn weekday_agrees(sentence: &str, days: &[i64]) -> Option<bool> {
    const WD: &[(&str, u32)] = &[
        ("monday", 0), ("mon", 0), ("tuesday", 1), ("tue", 1), ("tues", 1), ("wednesday", 2), ("wed", 2), ("thursday", 3), ("thu", 3), ("thur", 3), ("thurs", 3), ("friday", 4), ("fri", 4), ("saturday", 5), ("sat", 5), ("sunday", 6), ("sun", 6),
    ];
    let words: Vec<String> = sentence.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect();
    let wd = words.iter().position(|w| WD.iter().any(|(n, _)| n == w))?;
    let want = WD.iter().find(|(n, _)| *n == words[wd]).map(|x| x.1)?;
    // The nearest day number and month name within three words of the weekday.
    let lo = wd.saturating_sub(3);
    let hi = (wd + 4).min(words.len());
    let near = &words[lo..hi];
    let month = near.iter().find_map(|w| MONTHS.iter().position(|m| m == w).map(|i| if i < 12 { i as u32 + 1 } else { [1, 2, 3, 4, 6, 7, 8, 9, 9, 10, 11, 12][i - 12] }))?;
    let day: u32 = near.iter().find_map(|w| w.trim_end_matches(|c: char| c.is_alphabetic()).parse::<u32>().ok().filter(|d| (1..=31).contains(d)))?;
    let mut years: Vec<i64> = days.iter().map(|d| crate::time::civil_from_days(*d).0).collect();
    years.sort_unstable();
    years.dedup();
    let mut verdict = None;
    for y in years {
        if day > crate::time::days_in_month(y, month) {
            continue;
        }
        // A date the turn holds is one of its days: the sentence's date must be one of them for the year to be sure.
        if days.contains(&crate::time::days_from_civil(y, month, day)) {
            let w = crate::time::weekday_of_day(crate::time::days_from_civil(y, month, day));
            if w == want {
                return Some(true);
            }
            verdict = Some(false);
        }
    }
    verdict
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::time::days_from_civil;

    fn pool(hay: &str, days: &[i64]) -> Pool {
        Pool::new(hay, days, &[])
    }
    fn ok(p: &Pool, s: &str) -> bool {
        explains(s, p, &|n| p.knows(n.v) && n.dec == 0 || p.knows(n.v))
    }

    #[test]
    fn parses_decimals_money_and_thousands() {
        let n = parse_numbers("paid $1,250.50 for 3 items on 23 May 2023");
        assert!((n[0].v - 1250.5).abs() < 1e-9 && n[0].dec == 2 && n[0].money);
        assert_eq!(n[1].v, 3.0);
        assert!(n[2].datey && n[3].datey);
    }
    #[test]
    fn a_sum_a_difference_and_a_mean_of_held_numbers_pass() {
        let p = pool("workshop $200 $350 $170 age 55 58 75 78 32", &[]);
        assert!(ok(&p, "You paid $200 + $350 + $170 = $720 in all."));
        assert!(ok(&p, "That is $200 plus $350, so $550 together."));
        assert!(ok(&p, "$350 is $150 more than $200."));
        assert!(ok(&p, "The ages 55, 58, 75, 78 and 32 average 59.6."));
    }
    #[test]
    fn a_planted_wrong_derivation_fails() {
        let p = pool("workshop $200 $350 $170 age 55 58 75 78 32", &[]);
        assert!(!ok(&p, "You paid $200 + $350 + $170 = $730 in all."));
        assert!(!ok(&p, "The ages 55, 58, 75, 78 and 32 average 61.2."));
        assert!(!ok(&p, "You paid $999 in all."));
    }
    #[test]
    fn date_differences_in_every_unit() {
        let a = days_from_civil(2023, 2, 1);
        let b = days_from_civil(2023, 2, 22);
        let c = days_from_civil(2023, 5, 1);
        let d = days_from_civil(2024, 5, 1);
        let p = pool("", &[a, b, c, d]);
        assert!(ok(&p, "That was 3 weeks later."));
        assert!(ok(&p, "That was 21 days later."));
        assert!(ok(&p, "It was 3 months after the first."));
        assert!(ok(&p, "About 1 year apart."));
        assert!(!ok(&p, "That was 4 weeks later."));
        assert!(!ok(&p, "It was 7 months after the first."));
    }
    #[test]
    fn decimals_of_weeks() {
        let p = pool("", &[days_from_civil(2023, 1, 1), days_from_civil(2023, 1, 25)]);
        assert!(ok(&p, "It took 3.4 weeks."));
        assert!(!ok(&p, "It took 3.9 weeks."));
    }
    #[test]
    fn a_count_of_the_items_the_reply_lists() {
        let mut p = pool("rachel jen emily", &[]);
        p.read_lists("You attended 3 weddings:\n- Rachel's wedding\n- Jen's wedding\n- Emily's wedding");
        assert!(ok(&p, "You attended 3 weddings:"));
        assert!(!ok(&p, "You attended 5 weddings:"));
    }
    #[test]
    fn a_total_of_the_numbers_a_list_holds() {
        let mut p = pool("fee $200 fee $350 fee $170", &[]);
        p.read_lists("- Writing fee $200\n- Business fee $350\n- Design fee $170");
        assert!(ok(&p, "In all that is $720."));
        assert!(!ok(&p, "In all that is $700."));
    }
    #[test]
    fn a_count_of_the_rows_a_result_returned() {
        let rows = Value::Arr(alloc::vec![Value::s("a"), Value::s("b"), Value::s("c")]);
        let p = Pool::new("", &[], &[("r1".into(), "search".into(), Value::Obj(alloc::vec![("rows".into(), rows)]))]);
        assert!(ok(&p, "The search found 3 rows."));
        assert!(!ok(&p, "The search found 4 rows."));
    }
    #[test]
    fn the_weekday_of_a_date_the_turn_holds() {
        let d = days_from_civil(2023, 5, 23); // a Tuesday
        assert_eq!(weekday_agrees("That was Tuesday 23 May.", &[d]), Some(true));
        assert_eq!(weekday_agrees("That was Friday, May 23.", &[d]), Some(false));
        assert_eq!(weekday_agrees("That was a Friday.", &[d]), None);
    }
}
