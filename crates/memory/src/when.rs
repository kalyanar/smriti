//! The time a question names, read by rules (no model call): "last week", "two months ago", "in October", "before March",
//! "since 2025". The result is a soft window of days relative to the day the question is asked: a reader prefers notes inside it
//! and falls back to the others (time-aware query expansion, LongMemEval, Wu et al. 2025).
use crate::time::{MONTHS, WEEKDAYS, civil_from_days, days_from_civil, days_in_month, iso_date, weekday_of_day};
use alloc::string::String;
use alloc::vec::Vec;

/// Days since 1970-01-01: `since` inclusive, `until` exclusive; `None` is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub since: Option<i64>,
    pub until: Option<i64>,
}
impl Window {
    pub fn contains(&self, day: i64) -> bool {
        self.since.is_none_or(|s| day >= s) && self.until.is_none_or(|u| day < u)
    }
    /// Both ends known.
    pub fn bounded(&self) -> Option<(i64, i64)> {
        Some((self.since?, self.until?))
    }
    /// The first and last day inside, as `YYYY-MM-DD`.
    pub fn dates(&self) -> (Option<String>, Option<String>) {
        (self.since.map(iso_date), self.until.map(|u| iso_date(u - 1)))
    }
}

fn win(since: i64, until: i64) -> Window {
    Window { since: Some(since), until: Some(until) }
}

fn number(w: &str) -> Option<i64> {
    const N: [&str; 12] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve"];
    if w == "a" || w == "an" {
        return Some(1);
    }
    w.parse::<i64>().ok().filter(|n| (1..=1000).contains(n)).or_else(|| N.iter().position(|x| *x == w).map(|i| i as i64 + 1))
}

fn month_no(w: &str) -> Option<u32> {
    MONTHS.iter().position(|m| w == *m || (w.len() == 3 && w != "may" && m.starts_with(w))).map(|i| i as u32 + 1)
}

fn year_no(w: &str) -> Option<i64> {
    (w.len() == 4).then(|| w.parse::<i64>().ok()).flatten().filter(|y| (1970..=2200).contains(y))
}

fn day_no(w: &str) -> Option<u32> {
    let n = w.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    (matches!(&w[n.len()..], "" | "st" | "nd" | "rd" | "th") && !n.is_empty() && n.len() <= 2).then(|| n.parse::<u32>().ok()).flatten().filter(|d| (1..=31).contains(d))
}

fn month_window(y: i64, m: u32) -> (i64, i64) {
    let a = days_from_civil(y, m, 1);
    (a, a + i64::from(days_in_month(y, m)))
}

/// The date, month or year that starts at `words[i]`, as `[first day, day after)`. A month with no year is the latest one that has started.
fn point(words: &[&str], i: usize, today: i64) -> Option<(i64, i64)> {
    let w = *words.get(i)?;
    let (ty, tm, _) = civil_from_days(today);
    let at = |k: usize| words.get(i + k).copied();
    // 2023-05-07 arrives as three words.
    if let (Some(y), Some(m), Some(d)) = (year_no(w), at(1).and_then(|x| x.parse::<u32>().ok()), at(2).and_then(day_no))
        && (1..=12).contains(&m)
        && d <= days_in_month(y, m)
    {
        let a = days_from_civil(y, m, d);
        return Some((a, a + 1));
    }
    let latest = |m: u32| if m <= tm { ty } else { ty - 1 };
    if let Some(m) = month_no(w) {
        // "May 7", "May 7 2023", "May 2023", "May".
        if let Some(d) = at(1).and_then(day_no) {
            let y = at(2).and_then(year_no).unwrap_or_else(|| latest(m));
            let a = days_from_civil(y, m, d.min(days_in_month(y, m)));
            return Some((a, a + 1));
        }
        let y = at(1).and_then(year_no).unwrap_or_else(|| latest(m));
        return Some(month_window(y, m));
    }
    // "7 May 2023".
    if let (Some(d), Some(m)) = (day_no(w), at(1).and_then(month_no)) {
        let y = at(2).and_then(year_no).unwrap_or_else(|| latest(m));
        let a = days_from_civil(y, m, d.min(days_in_month(y, m)));
        return Some((a, a + 1));
    }
    year_no(w).map(|y| (days_from_civil(y, 1, 1), days_from_civil(y + 1, 1, 1)))
}

/// The window `question` names when asked on day `today`, or `None` when it names no time.
pub fn parse(question: &str, today: i64) -> Option<Window> {
    let q = question.to_lowercase();
    let words: Vec<&str> = q.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let (ty, tm, _) = civil_from_days(today);
    let size = |unit: &str| match unit.trim_end_matches('s') {
        "day" => Some((1i64, 1i64)),
        "week" => Some((7, 3)),
        "month" => Some((30, 10)),
        "year" => Some((365, 45)),
        _ => None,
    };
    for (i, w) in words.iter().enumerate() {
        let next = words.get(i + 1).copied().unwrap_or("");
        match *w {
            "ago" if i >= 2 => {
                if let (Some((n, slack)), Some(k)) = (size(words[i - 1]), number(words[i - 2])) {
                    let at = today - k * n;
                    return Some(win(at - slack, at + slack + 1));
                }
            }
            "yesterday" => return Some(win(today - 1, today)),
            "last" | "past" => {
                // "last two weeks", "past 10 days": everything from then to now.
                if let (Some(k), Some((n, _))) = (number(next), words.get(i + 2).and_then(|u| size(u))) {
                    return Some(win(today - k * n, today + 1));
                }
                match next {
                    "week" if *w == "last" => return Some(win(today - 14, today - 5)),
                    "month" if *w == "last" => return Some(win(today - 40, today - 20)),
                    "year" if *w == "last" => return Some(win(days_from_civil(ty - 1, 1, 1), days_from_civil(ty, 1, 1))),
                    "week" => return Some(win(today - 7, today + 1)),
                    "month" => return Some(win(today - 31, today + 1)),
                    "year" => return Some(win(today - 365, today + 1)),
                    "weekend" => {
                        let back = (1..8).find(|b| weekday_of_day(today - b) == 6)?;
                        return Some(win(today - back - 1, today - back + 1));
                    }
                    _ => {}
                }
                if let Some(wd) = WEEKDAYS.iter().position(|d| *d == next) {
                    // The most recent such weekday before today, with a day of slack on each side.
                    let back = (1..8).find(|b| weekday_of_day(today - b) as usize == wd)?;
                    return Some(win(today - back - 1, today - back + 2));
                }
                if let Some(m) = month_no(next) {
                    let (a, b) = month_window(if m < tm { ty } else { ty - 1 }, m);
                    return Some(win(a, b));
                }
            }
            "this" => match next {
                "week" => return Some(win(today - i64::from(weekday_of_day(today)), today + 1)),
                "month" => return Some(win(days_from_civil(ty, tm, 1), today + 1)),
                "year" => return Some(win(days_from_civil(ty, 1, 1), today + 1)),
                _ => {}
            },
            "in" | "during" | "on" | "before" | "after" | "since" | "until" | "by" => {
                let k = if matches!(next, "the" | "early" | "late" | "mid") { i + 2 } else { i + 1 };
                // "in 3 days" is not a date: only a month, a year or a full date counts.
                let looks = words.get(k).is_some_and(|x| month_no(x).is_some() || year_no(x).is_some() || (day_no(x).is_some() && words.get(k + 1).is_some_and(|y| month_no(y).is_some())));
                if let Some((a, b)) = looks.then(|| point(&words, k, today)).flatten() {
                    return Some(match *w {
                        "before" => Window { since: None, until: Some(a) },
                        "until" | "by" => Window { since: None, until: Some(b) },
                        "after" => Window { since: Some(b), until: None },
                        "since" => win(a, (today + 1).max(b)),
                        _ => win(a, b),
                    });
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(y: i64, m: u32, day: u32) -> i64 {
        days_from_civil(y, m, day)
    }
    fn span(q: &str) -> Option<(Option<String>, Option<String>)> {
        parse(q, d(2023, 11, 15)).map(|w| w.dates())
    }
    fn some(a: &str, b: &str) -> Option<(Option<String>, Option<String>)> {
        Some((Some(a.into()), Some(b.into())))
    }
    #[test]
    fn relative_spans() {
        assert_eq!(span("What did I buy two months ago?"), some("2023-09-06", "2023-09-26"));
        assert_eq!(span("What did I do yesterday?"), some("2023-11-14", "2023-11-14"));
        assert_eq!(span("What happened last week?"), some("2023-11-01", "2023-11-09"));
        assert_eq!(span("Where did I go in the past 10 days?"), some("2023-11-05", "2023-11-15"));
        assert_eq!(span("How much did I spend last year?"), some("2022-01-01", "2022-12-31"));
        assert_eq!(span("What did we do last December?"), some("2022-12-01", "2022-12-31"));
    }
    #[test]
    fn months_years_and_bounds() {
        assert_eq!(span("What did Ana paint in October?"), some("2023-10-01", "2023-10-31"));
        assert_eq!(span("What did Ana paint in December?"), some("2022-12-01", "2022-12-31"), "the latest one that has started");
        assert_eq!(span("Where was she in May 2022?"), some("2022-05-01", "2022-05-31"));
        assert_eq!(span("What did he do on 7 May 2023?"), some("2023-05-07", "2023-05-07"));
        assert_eq!(span("Events on 2023-03-02?"), some("2023-03-02", "2023-03-02"));
        assert_eq!(span("Who visited before March?"), Some((None, Some("2023-02-28".into()))));
        assert_eq!(span("What changed after June 2023?"), Some((Some("2023-07-01".into()), None)));
        assert_eq!(span("What has she read since 2022?"), some("2022-01-01", "2023-11-15"));
    }
    #[test]
    fn no_time_is_none() {
        for q in ["What is my favourite colour?", "May I have the recipe?", "How long ago was it?", "What happened before the trip?", "Remind me in 3 days", "Who is in the photo?"] {
            assert_eq!(span(q), None, "{q}");
        }
    }
}
