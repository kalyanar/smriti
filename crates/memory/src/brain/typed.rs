//! What a typed attribute of a fact is, read by code from the message's own words (the brain notes 10.3, 14.5).
//!
//! The typed contradiction pass compares **the same attribute of the same thing**: two strengths of one medicine, two days of one
//! lesson's sessions, two schools, two times of one routine. The model may *name* the attribute it thinks a fact has, but on the
//! 19 Dec 2026 acceptance corpus it named `weekday` and `routine_time` for session days, left the value empty for a school and gave
//! no thing the value is of, so no pair ever compared (recall 0). Here code reads the value and what it is of from the words, and
//! the model's name is only the first to be tried. A value that code cannot read leaves the fact untyped (it can still be judged).
//!
//! `qualifier` is what the value belongs to: the medicine, the kind of session, the routine. Two facts are compared only when the
//! attribute and the qualifier are equal.
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// A typed reading: the attribute (one of [`super::ask::ATTRIBUTES`]), its value in one canonical spelling, and what it is of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Typed {
    pub attribute: &'static str,
    pub value: String,
    pub qualifier: String,
}

const UNITS: [&str; 5] = ["mg", "mcg", "g", "ml", "iu"];
const WEEKDAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
const SESSION_WORDS: [&str; 10] =
    ["session", "sessions", "class", "classes", "appointment", "appointments", "lesson", "lessons", "visit", "visits"];
/// Words that are not the thing a value is of.
const STOP: [&str; 36] = [
    "to", "on", "of", "is", "at", "from", "by", "now", "the", "and", "takes", "take", "taking", "started", "increased", "raised", "changed",
    "dose", "dosage", "every", "night", "per", "an", "has", "have", "his", "her", "their", "our", "my", "new", "same", "next", "last", "one", "also",
];
const ROUTINES: [(&str, &str); 9] = [
    ("bedtime", "bedtime"),
    ("wakeup", "wake-up"),
    ("dinner", "dinner"),
    ("lunch", "lunch"),
    ("breakfast", "breakfast"),
    ("nap", "nap"),
    ("naptime", "nap"),
    ("bathtime", "bath"),
    ("wake", "wake-up"),
];

/// The words of a text, in their own case: letters and digits, with a `.` or `:` kept inside a number (`0.5`, `8:30`).
fn words(text: &str) -> Vec<String> {
    let cs: Vec<char> = text.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for (i, &c) in cs.iter().enumerate() {
        let inner = (c == '.' || c == ':') && cur.chars().last().is_some_and(|p| p.is_ascii_digit()) && cs.get(i + 1).is_some_and(char::is_ascii_digit);
        if c.is_alphanumeric() || inner {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push(core::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}
fn lower(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}
fn is_number(s: &str) -> bool {
    !s.is_empty() && s.chars().next().is_some_and(|c| c.is_ascii_digit()) && s.chars().all(|c| c.is_ascii_digit() || c == '.')
}
/// The thing before position `i` that a value is of: the nearest earlier word of three letters or more that is not a stop word.
fn thing_before(lw: &[String], i: usize) -> String {
    for k in (0..i).rev().take(4) {
        let w = &lw[k];
        if w.chars().count() >= 3 && w.chars().all(char::is_alphabetic) && !STOP.contains(&w.as_str()) {
            return w.trim_end_matches("'s").to_string();
        }
    }
    String::new()
}

fn medicine_strength(w: &[String]) -> Option<Typed> {
    let lw: Vec<String> = w.iter().map(|x| lower(x)).collect();
    for i in 0..lw.len().saturating_sub(1) {
        if is_number(&lw[i]) && UNITS.contains(&lw[i + 1].as_str()) {
            let qualifier = thing_before(&lw, i);
            if qualifier.is_empty() {
                return None;
            }
            return Some(Typed { attribute: "medicine_strength", value: alloc::format!("{} {}", lw[i], lw[i + 1]), qualifier });
        }
    }
    None
}

fn session_day(w: &[String]) -> Option<Typed> {
    let lw: Vec<String> = w.iter().map(|x| lower(x)).collect();
    let s = lw.iter().position(|x| SESSION_WORDS.contains(&x.as_str()) || crate::domain::get().session_words().contains(&x.as_str()))?;
    let mut days: Vec<String> = Vec::new();
    for x in &lw {
        let d = x.trim_end_matches('s');
        if let Some(n) = WEEKDAYS.iter().find(|n| n.trim_end_matches('s') == d || **n == x.as_str())
            && !days.iter().any(|y| y == n)
        {
            days.push(n.to_string());
        }
    }
    if days.is_empty() {
        return None;
    }
    // "speech sessions": the word before the session word; "the session": nothing.
    let qualifier = thing_before(&lw, s);
    days.sort();
    Some(Typed { attribute: "session_day", value: days.join("/"), qualifier })
}

fn school(w: &[String]) -> Option<Typed> {
    for i in 1..w.len() {
        if lower(&w[i]) != "school" {
            continue;
        }
        let mut name: Vec<String> = Vec::new();
        let mut k = i;
        while k > 0 && name.len() < 3 {
            let p = &w[k - 1];
            let cap = p.chars().next().is_some_and(char::is_uppercase) && p.chars().all(char::is_alphabetic);
            if !cap || matches!(lower(p).as_str(), "the" | "his" | "her" | "my" | "our" | "their" | "a" | "this" | "that" | "new" | "old") {
                break;
            }
            name.insert(0, lower(p));
            k -= 1;
        }
        if !name.is_empty() {
            return Some(Typed { attribute: "school", value: name.join(" "), qualifier: String::new() });
        }
    }
    None
}

/// A measured score: two whole numbers of a few digits, the first no larger than the second, with at most three short words between them
/// (`3 out of 5`, `3/5`, `3 de 5`, `4 la 5`), and the skill written before the first. It is a point on a trend, so it is read as the
/// attribute `result` and the typed pass and the judge never compare two of them. The qualifier is the skill: the words before the
/// score, back to a colon or a few words; without any, the score is of nothing and the fact is not written.
fn result(w: &[String]) -> Option<Typed> {
    let lw: Vec<String> = w.iter().map(|x| lower(x)).collect();
    let int = |s: &str| -> Option<u32> { (s.len() <= 2 && !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())).then(|| s.parse().ok()).flatten() };
    for i in 0..lw.len() {
        let Some(a) = int(&lw[i]) else { continue };
        for j in i + 1..lw.len().min(i + 5) {
            if let Some(b) = int(&lw[j]) {
                let units_after = lw.get(j + 1).is_some_and(|n| UNITS.contains(&n.as_str()) || n == "am" || n == "pm");
                if a <= b && b >= 2 && !units_after && lw[i + 1..j].iter().all(|x| x.chars().count() <= 5 && x.chars().all(char::is_alphabetic)) {
                    let from = i.saturating_sub(4);
                    let qualifier = lw[from..i].join(" ");
                    return Some(Typed { attribute: "result", value: alloc::format!("{a}/{b}"), qualifier });
                }
                break;
            }
        }
    }
    None
}

fn routine_time(w: &[String]) -> Option<Typed> {
    let lw: Vec<String> = w.iter().map(|x| lower(x)).collect();
    let mut routine = None;
    for (i, x) in lw.iter().enumerate() {
        let hit = if x == "bed" && lw.get(i + 1).is_some_and(|n| n == "time") { Some("bedtime") } else { ROUTINES.iter().find(|(k, _)| k == x).map(|(_, v)| *v) };
        if hit.is_some() {
            routine = hit;
            break;
        }
    }
    // The time of a tablet ("the evening tablet is at 8 pm"): the routine is the part of the day with the tablet, so two times of one tablet
    // compare, and a tablet's time never meets a strength or another routine.
    let tablet = lw.iter().position(|x| matches!(x.as_str(), "tablet" | "tablets" | "pill" | "pills" | "medicine" | "medication"));
    let routine: String = match (routine, tablet) {
        (Some(r), _) => r.to_string(),
        (None, Some(t)) => match t.checked_sub(1).map(|i| lw[i].as_str()) {
            Some(d @ ("morning" | "afternoon" | "evening" | "night" | "noon" | "bedtime")) => alloc::format!("{d} tablet"),
            _ => "tablet".to_string(),
        },
        (None, None) => return None,
    };
    for (i, x) in lw.iter().enumerate() {
        let digits: String = x.chars().take_while(|c| c.is_ascii_digit() || *c == ':' || *c == '.').collect();
        if digits.is_empty() || !digits.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            continue;
        }
        let suffix = &x[digits.len()..];
        let ampm = if suffix == "am" || suffix == "pm" {
            suffix
        } else if suffix.is_empty() && lw.get(i + 1).is_some_and(|n| n == "am" || n == "pm") {
            lw[i + 1].as_str()
        } else {
            continue;
        };
        return Some(Typed { attribute: "routine_time", value: alloc::format!("{} {ampm}", digits.replace('.', ":")), qualifier: routine });
    }
    None
}

/// The typed reading of a message span, trying the attribute the model named first. `None` when the words hold no readable value.
pub fn detect(text: &str, hint: &str) -> Option<Typed> {
    let w = words(text);
    let reader = |a: &str| -> Option<Typed> {
        match a {
            "medicine_strength" => medicine_strength(&w),
            "session_day" => session_day(&w),
            "school" => school(&w),
            "routine_time" => routine_time(&w),
            "result" => result(&w),
            _ => None,
        }
    };
    if let Some(t) = reader(hint) {
        return Some(t);
    }
    ["medicine_strength", "session_day", "school", "routine_time", "result"].iter().find_map(|a| reader(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Option<(String, String, String)> {
        detect(text, "").map(|t| (t.attribute.to_string(), t.value, t.qualifier))
    }
    #[test]
    fn reads_the_planted_corpus_forms() {
        assert_eq!(d("Ravi is on Zolpar 1 mg every night now."), Some(("medicine_strength".into(), "1 mg".into(), "zolpar".into())));
        assert_eq!(d("The office wrote that Ravi takes Zolpar 2 mg at night."), Some(("medicine_strength".into(), "2 mg".into(), "zolpar".into())));
        assert_eq!(d("Dr Rao increased the Zolpar to 1 mg at bedtime from 4 August."), Some(("medicine_strength".into(), "1 mg".into(), "zolpar".into())));
        assert_eq!(d("Dr Rao has started Ravi on Zolpar 0.5 mg at bedtime"), Some(("medicine_strength".into(), "0.5 mg".into(), "zolpar".into())));
        assert_eq!(d("Reminder: Ravi's speech sessions are on Tuesdays at 4 pm."), Some(("session_day".into(), "tuesday".into(), "speech".into())));
        assert_eq!(d("We have Ravi's speech session on Thursdays, right?"), Some(("session_day".into(), "thursday".into(), "speech".into())));
        assert_eq!(d("Ravi's piano lesson is on Fridays at 5 pm."), Some(("session_day".into(), "friday".into(), "piano".into())));
        assert_eq!(d("Ravi goes to Greenfield school, his teacher there is very kind."), Some(("school".into(), "greenfield".into(), String::new())));
        assert_eq!(d("I spoke to the staff at Hillcrest school where Ravi studies"), Some(("school".into(), "hillcrest".into(), String::new())));
        assert_eq!(d("Ravi's bedtime is 9 pm these days."), Some(("routine_time".into(), "9 pm".into(), "bedtime".into())));
        assert_eq!(d("We moved Ravi's bedtime to 8:30 pm from 26 September"), Some(("routine_time".into(), "8:30 pm".into(), "bedtime".into())));
    }
    #[test]
    fn a_score_is_read_from_its_numbers_not_from_english_words() {
        let r = |s: &str| detect(s, "").map(|t| (t.attribute, t.qualifier));
        assert_eq!(r("Today Ravi did pencil grip: 5 out of 5 trials on his own, the rest with a prompt."), Some(("result", "ravi did pencil grip".into())));
        assert_eq!(r("Hoy Ravi hizo recorte con tijeras: 3 de 5 intentos solo."), Some(("result", "hizo recorte con tijeras".into())));
        assert_eq!(r("Innikku Ravi pencil grip: 4 la 5 thaniya pannan"), Some(("result", "innikku ravi pencil grip".into())));
        assert_eq!(r("Ravi scissor cutting 3/5 on his own"), Some(("result", "ravi scissor cutting".into())));
        // a fragment with no skill before the score has an empty qualifier (the writer drops it); a single number is no score
        assert_eq!(r("4 out of 5 trials on his own"), Some(("result", String::new())));
        assert_eq!(r("Ravi did 5 trials on his own"), None);
        // times, amounts and dates are not scores
        assert_eq!(r("Ravi sleeps from 8 to 9 pm"), None);
    }
    #[test]
    fn leaves_the_rest_untyped() {
        assert_eq!(d("Ravi sleeps through the whole night now."), None);
        assert_eq!(d("Ravi has no food allergies as far as we know."), None);
        assert_eq!(d("Ravi said mama clearly for the first time on 21 July."), None);
        assert_eq!(d("Ravi eats rice with curd happily."), None);
    }
}
