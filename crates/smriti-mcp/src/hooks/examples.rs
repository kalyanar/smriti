//! Three small hooks that ship with Smriti, each a worked example of one stage: [`RedactWrites`] changes the input in `before`,
//! [`NotifyOnRemember`] reacts in `done`, and [`AuditRows`] writes inside the write's transaction in `in_txn`.
use super::{Ctx, FailPolicy, Hook, Op, OpSet, Verdict};
use crate::hooks::Outcome;
use smriti_memory::{Db, Sql};
use serde_json::{Value, json};

/// Masks e-mail addresses and phone numbers in the text of every note a call stores (`memory_remember`, including each note of
/// `notes`, and `memory_update`) before it reaches the store. It never refuses a call.
///
/// An e-mail address is replaced by `[email]`. A phone number is a run of digits with spaces, `-`, `.`, `(`, `)` or a leading `+`
/// that holds at least seven digits and is not a plain date (`2026-12-21`); it is replaced by `[phone]`.
#[derive(Default)]
pub struct RedactWrites;
impl Hook for RedactWrites {
    fn ops(&self) -> OpSet {
        OpSet::only(&["remember", "update"])
    }
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict {
        let mut masked = 0usize;
        let mut mask = |v: &mut Value| {
            if let Some(t) = v.as_str() {
                let (out, n) = redact(t);
                if n > 0 {
                    masked += n;
                    *v = Value::String(out);
                }
            }
        };
        mask(&mut op.args["text"]);
        if let Some(list) = op.args["notes"].as_array_mut() {
            for n in list {
                mask(&mut n["text"]);
            }
        }
        cx.scratch = json!({"masked": masked});
        Verdict::Allow
    }
}

/// `(text with addresses and numbers masked, how many were masked)`.
pub fn redact(text: &str) -> (String, usize) {
    let mut count = 0;
    // E-mail: a word with an `@` that has a dot in its domain part.
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        let ws_end = tail.find(|c: char| !c.is_whitespace()).unwrap_or(tail.len());
        let (ws, next) = tail.split_at(ws_end);
        let core_start = word.find(|c: char| c.is_alphanumeric()).unwrap_or(word.len());
        let core_end = word.rfind(|c: char| c.is_alphanumeric()).map_or(core_start, |i| i + word[i..].chars().next().map_or(1, char::len_utf8));
        let core = &word[core_start..core_end.max(core_start)];
        let is_mail = core.split_once('@').is_some_and(|(l, d)| !l.is_empty() && d.contains('.') && !d.starts_with('.') && !d.contains('@'));
        if is_mail {
            out.push_str(&word[..core_start]);
            out.push_str("[email]");
            out.push_str(&word[core_end..]);
            count += 1;
        } else {
            out.push_str(word);
        }
        out.push_str(ws);
        rest = next;
    }
    // Phone numbers: maximal runs of digits and separators.
    let chars: Vec<char> = out.chars().collect();
    let sep = |c: char| matches!(c, ' ' | '-' | '.' | '(' | ')' | '+');
    let mut res = String::with_capacity(out.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() || (chars[i] == '+' && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())) || (chars[i] == '(' && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())) {
            let mut j = i;
            while j < chars.len() && (chars[j].is_ascii_digit() || sep(chars[j])) {
                j += 1;
            }
            // trim trailing separators back to the last digit
            let mut e = j;
            while e > i && !chars[e - 1].is_ascii_digit() {
                e -= 1;
            }
            let run: String = chars[i..e].iter().collect();
            let digits = run.chars().filter(char::is_ascii_digit).count();
            let date = run.len() == 10 && run.as_bytes()[4] == b'-' && run.as_bytes()[7] == b'-';
            // a digit run glued to letters is an id, not a phone number
            let glued = (i > 0 && chars[i - 1].is_alphanumeric()) || chars.get(e).is_some_and(|c| c.is_alphanumeric());
            if digits >= 7 && !date && !glued {
                res.push_str("[phone]");
                count += 1;
            } else {
                res.push_str(&run);
            }
            i = e;
        } else {
            res.push(chars[i]);
            i += 1;
        }
    }
    (res, count)
}

/// Tells an outside listener (through `post`) that notes were remembered, after the call is over. It sends only what a
/// listener needs to know (the request id, and each note's kind and subject), never the text. A failure of `post` is ignored:
/// `done` cannot change or block anything.
/// Sends one event: `(url, json)`.
type Post = Box<dyn FnMut(&str, &Value) -> Result<(), String>>;
pub struct NotifyOnRemember {
    url: String,
    post: Post,
}
impl NotifyOnRemember {
    /// `post(url, json)` sends one event; a host passes its own HTTP client (the laptop server) or a service-binding call.
    pub fn new(url: &str, post: impl FnMut(&str, &Value) -> Result<(), String> + 'static) -> Self {
        NotifyOnRemember { url: url.to_string(), post: Box::new(post) }
    }
}
impl Hook for NotifyOnRemember {
    fn ops(&self) -> OpSet {
        OpSet::only(&["remember"])
    }
    fn failure(&self) -> FailPolicy {
        FailPolicy::Open
    }
    fn done(&mut self, cx: &Ctx, outcome: Outcome) {
        if outcome != Outcome::Effect {
            return;
        }
        let event = json!({"event":"notes_remembered","request_id":cx.request_id,"principal":cx.principal,"notes":cx.scratch["targets"]});
        let _ = (self.post)(&self.url, &event);
    }
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict {
        cx.scratch = json!({"targets": op.targets.iter().map(|t| json!({"kind":t.kind,"subject":t.subject})).collect::<Vec<_>>()});
        Verdict::Allow
    }
}

/// Writes one audit row for every write, inside the write's own transaction: the row exists if and only if the write does.
/// The table is `smr_hook_audit(request_id, op, principal, targets, at_s)`.
#[derive(Default)]
pub struct AuditRows;
impl Hook for AuditRows {
    fn ops(&self) -> OpSet {
        OpSet::only(&["writes"])
    }
    fn in_txn(&mut self, cx: &Ctx, op: &Op, db: &mut dyn Db) -> Result<(), String> {
        db.exec("CREATE TABLE IF NOT EXISTS smr_hook_audit(request_id TEXT NOT NULL, op TEXT NOT NULL, principal TEXT NOT NULL, targets TEXT NOT NULL, at_s INTEGER NOT NULL)", &[]).map_err(|e| e.to_string())?;
        let targets: Vec<String> = op.targets.iter().map(|t| format!("{}/{}", t.kind, t.subject)).collect();
        db.exec(
            "INSERT INTO smr_hook_audit(request_id, op, principal, targets, at_s) VALUES(?, ?, ?, ?, CAST(strftime('%s','now') AS INTEGER))",
            &[Sql::Text(cx.request_id.clone()), Sql::Text(op.name.clone()), Sql::Text(cx.principal.clone()), Sql::Text(targets.join(","))],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }
}
