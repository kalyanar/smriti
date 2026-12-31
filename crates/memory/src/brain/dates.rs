//! Relative time words in a claim, made absolute by code. A claim is read weeks or years after the message it came from, so
//! "last week" in it would be counted again from the day of reading. Code counts it once, from the day the message was sent,
//! and writes the result into the claim at the phrase's own precision: a day, a week, a weekend, a month or a year.
use crate::time::{self, DAY_MS, MONTHS, WEEKDAYS};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// One word of a text: where it starts and ends, and the word in lower case.
struct Word {
    start: usize,
    end: usize,
    low: String,
}

fn words(text: &str) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::new();
    let mut from = None;
    for (i, c) in text.char_indices().chain(core::iter::once((text.len(), ' '))) {
        if c.is_alphanumeric() {
            from.get_or_insert(i);
        } else if let Some(s) = from.take() {
            out.push(Word { start: s, end: i, low: text[s..i].to_lowercase() });
        }
    }
    out
}

fn count(w: &str) -> Option<i64> {
    const N: [&str; 12] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve"];
    match w {
        "a" | "an" => Some(1),
        _ => w.parse::<i64>().ok().filter(|n| (1..=600).contains(n)).or_else(|| N.iter().position(|x| *x == w).map(|i| i as i64 + 1)),
    }
}

fn month_name(y: i64, m: u32) -> String {
    let n = MONTHS[(m - 1) as usize];
    let mut up: String = n.chars().take(1).flat_map(char::to_uppercase).collect();
    up.push_str(&n[1..]);
    format!("{up} {y}")
}

fn month_back(day: i64, back: i64) -> (i64, String) {
    let (y, m, _) = time::civil_from_days(day);
    let total = y * 12 + i64::from(m) - 1 - back;
    let (y, m) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
    (time::days_from_civil(y, m, 1), month_name(y, m))
}

/// A period as `(its first day, the preposition it takes, its words)`.
type Period = (i64, &'static str, String);

fn on(day: i64) -> Period {
    (day, "on", time::iso_date(day))
}
fn week(day: i64) -> Period {
    let monday = day - i64::from(time::weekday_of_day(day));
    (monday, "in", format!("the week of {}", time::iso_date(monday)))
}
/// The weekend `back` weekends before the message's own week (-1: the next one).
fn weekend(today: i64, back: i64) -> Period {
    let saturday = today - i64::from(time::weekday_of_day(today)) + 5 - 7 * back;
    (saturday, "on", format!("the weekend of {}", time::iso_date(saturday)))
}
fn month(today: i64, back: i64) -> Period {
    let (first, name) = month_back(today, back);
    (first, "in", name)
}
fn year(today: i64, back: i64) -> Period {
    let y = time::civil_from_days(today).0 - back;
    (time::days_from_civil(y, 1, 1), "in", y.to_string())
}

/// The relative phrase that starts at word `i`: how many words it is and the period it names.
fn phrase(w: &[Word], i: usize, today: i64) -> Option<(usize, Period)> {
    let at = |k: usize| w.get(i + k).map_or("", |x| x.low.as_str());
    let wd = |s: &str| WEEKDAYS.iter().position(|d| *d == s).map(|x| x as i64);
    let now = i64::from(time::weekday_of_day(today));
    // "two weeks ago", "a month ago".
    if let Some(n) = count(at(0))
        && at(2) == "ago"
    {
        let p = match at(1) {
            "day" | "days" => on(today - n),
            "week" | "weeks" => week(today - 7 * n),
            "weekend" | "weekends" => weekend(today, n),
            "month" | "months" => month(today, n),
            "year" | "years" => year(today, n),
            _ => return None,
        };
        return Some((3, p));
    }
    // "the day before yesterday".
    if at(0) == "the" && at(1) == "day" && at(2) == "before" && at(3) == "yesterday" {
        return Some((4, on(today - 2)));
    }
    let one = match at(0) {
        "today" | "tonight" => Some(on(today)),
        "yesterday" => Some(on(today - 1)),
        "tomorrow" => Some(on(today + 1)),
        _ => None,
    };
    if let Some(p) = one {
        return Some((1, p));
    }
    let back = match at(0) {
        "last" | "past" => 1,
        "this" => 0,
        "next" | "coming" => -1,
        _ => return None,
    };
    let p = match at(1) {
        "morning" | "afternoon" | "evening" if back == 0 => on(today),
        "night" | "evening" if back == 1 => on(today - 1),
        "week" => week(today - 7 * back),
        "weekend" => weekend(today, back),
        "month" => month(today, back),
        "year" => year(today, back),
        d => {
            let target = wd(d)?;
            // The nearest such weekday before (last) or after (next, this) the message's day.
            let day = match back {
                1 => today - ((now - target + 6) % 7 + 1),
                0 => today + (target - now),
                _ => today + ((target - now + 6) % 7 + 1),
            };
            on(day)
        }
    };
    // "the past week" is a span that ends today, not the calendar week before.
    if at(0) == "past" && matches!(at(1), "week" | "month" | "year") {
        return None;
    }
    Some((2, p))
}

/// The day (ms) a relative phrase names, for a message sent at `at_ms`; `None` when `text` holds no relative phrase.
pub fn resolve(text: &str, at_ms: i64) -> Option<i64> {
    let today = at_ms.div_euclid(DAY_MS);
    let w = words(text);
    (0..w.len()).find_map(|i| phrase(&w, i, today)).map(|(_, p)| p.0 * DAY_MS)
}

/// `claim` with every relative time phrase replaced by the period it names, counted from the day the message was sent.
/// Returns the claim and the day (ms) of its first such phrase.
pub fn absolute(claim: &str, at_ms: i64) -> (String, Option<i64>) {
    let today = at_ms.div_euclid(DAY_MS);
    let w = words(claim);
    let (mut out, mut copied, mut first) = (String::new(), 0usize, None);
    let mut i = 0;
    while i < w.len() {
        let Some((n, (day, prep, text))) = phrase(&w, i, today) else {
            i += 1;
            continue;
        };
        out.push_str(&claim[copied..w[i].start]);
        let before = if i == 0 { "" } else { w[i - 1].low.as_str() };
        if !matches!(before, "on" | "in" | "since" | "from" | "until" | "by" | "for" | "of" | "during" | "before" | "after" | "the") {
            out.push_str(prep);
            out.push(' ');
        }
        out.push_str(&text);
        copied = w[i + n - 1].end;
        first.get_or_insert(day * DAY_MS);
        i += n;
    }
    out.push_str(&claim[copied..]);
    (out, first)
}

/// The period a relative phrase names, as words with their preposition ("in the week of 2023-06-26").
pub fn named(text: &str, at_ms: i64) -> Option<String> {
    let w = words(text);
    let today = at_ms.div_euclid(DAY_MS);
    (0..w.len()).find_map(|i| phrase(&w, i, today)).map(|(_, p)| format!("{} {}", p.1, p.2))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Monday 8 May 2023.
    fn sent() -> i64 {
        time::days_from_civil(2023, 5, 8) * DAY_MS + 3_600_000
    }

    #[test]
    fn a_claim_keeps_no_relative_word() {
        for (from, to) in [
            ("Maya went to the group yesterday.", "Maya went to the group on 2023-05-07."),
            ("Robin ran a race last Saturday.", "Robin ran a race on 2023-05-06."),
            ("Maya joined a course last week.", "Maya joined a course in the week of 2023-05-01."),
            ("Maya painted a lake last weekend.", "Maya painted a lake on the weekend of 2023-05-06."),
            ("Robin is moving next month.", "Robin is moving in June 2023."),
            ("Maya moved here four years ago.", "Maya moved here in 2019."),
            ("Robin met Alex two days ago.", "Robin met Alex on 2023-05-06."),
            ("Maya has swum since last year.", "Maya has swum since 2022."),
            ("Robin has a dentist visit on next Friday.", "Robin has a dentist visit on 2023-05-12."),
        ] {
            assert_eq!(absolute(from, sent()).0, to, "{from}");
        }
    }

    #[test]
    fn nothing_relative_is_left_alone() {
        for s in ["Maya likes the last book of the series.", "Robin walks every week.", "Maya is 4 years old."] {
            assert_eq!(absolute(s, sent()), (s.to_string(), None));
        }
    }

    #[test]
    fn the_second_pass_changes_nothing() {
        let (once, day) = absolute("Maya went yesterday and returns next week.", sent());
        assert_eq!(day, Some(time::days_from_civil(2023, 5, 7) * DAY_MS));
        assert_eq!(absolute(&once, sent() + 40 * DAY_MS), (once.clone(), None));
    }
}
