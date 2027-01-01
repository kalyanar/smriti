//! The local server's hook list (docs/HOOKS.md, "Local server"). The same JSON list as the Cloudflare `SMRITI_HOOKS`:
//!
//! ```json
//! ["redact", "audit", "notify:http://127.0.0.1:9000/events",
//!  {"id": "log", "url": "http://127.0.0.1:8797", "ops": ["writes"], "failure": "open", "timeout_ms": 3000}]
//! ```
//!
//! A string is a built-in (`redact`, `audit`, `notify:<url>`). An object is a remote hook (`/before`, `/after`, `/done`, `/error`). The bearer token of an object is
//! `$SMRITI_HOOK_TOKEN_<ID>` (the id upper-cased, other characters as `_`). The list is read once at start; a list that does not parse
//! stops the server (it never runs without the hooks the owner asked for).
use serde_json::{Value, json};
use smriti_mcp::hooks::examples::{AuditRows, NotifyOnRemember, RedactWrites};
use smriti_mcp::hooks::{Ctx, FailPolicy, Hook, Op, OpSet, Outcome, Output, Scope, Verdict};
use std::sync::Arc;
use std::time::Duration;

/// One configured entry.
pub enum Spec {
    Redact,
    Audit,
    Notify(String),
    Hook(Arc<Remote>),
}

/// A remote entry: where it is, what it listens to, and what a failure means.
pub struct Remote {
    id: String,
    base: String,
    ops: Option<Vec<String>>,
    failure: FailPolicy,
    token: Option<String>,
    agent: ureq::Agent,
}
impl Remote {
    fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        let mut req = self.agent.post(&format!("{}{path}", self.base)).header("content-type", "application/json");
        if let Some(t) = &self.token {
            req = req.header("authorization", &format!("Bearer {t}"));
        }
        let mut resp = req.send(body.to_string().as_bytes()).map_err(|e| format!("hook {} {path}: {e}", self.id))?;
        resp.body_mut().read_json::<Value>().map_err(|e| format!("hook {} {path}: {e}", self.id))
    }
    fn opset(&self) -> OpSet {
        match &self.ops {
            Some(v) => OpSet::only(&v.iter().map(String::as_str).collect::<Vec<_>>()),
            None => OpSet::ALL,
        }
    }
}

/// Reads the list from `--hooks FILE` or `$SMRITI_HOOKS` (a file name, or the JSON itself when it starts with `[`).
pub fn load(file: Option<&std::path::Path>) -> Result<Vec<Spec>, String> {
    let text = match (file, std::env::var("SMRITI_HOOKS").ok().filter(|v| !v.trim().is_empty())) {
        (Some(f), _) => std::fs::read_to_string(f).map_err(|e| format!("cannot read {}: {e}", f.display()))?,
        (None, Some(v)) if v.trim_start().starts_with('[') => v,
        (None, Some(v)) => std::fs::read_to_string(&v).map_err(|e| format!("cannot read {v}: {e}"))?,
        (None, None) => return Ok(Vec::new()),
    };
    parse(&text)
}

pub fn parse(text: &str) -> Result<Vec<Spec>, String> {
    let list: Value = serde_json::from_str(text).map_err(|e| format!("hooks: not JSON: {e}"))?;
    let list = list.as_array().ok_or("hooks: must be a JSON list")?;
    list.iter().enumerate().map(|(i, c)| entry(i, c)).collect()
}

fn entry(i: usize, c: &Value) -> Result<Spec, String> {
    if let Some(s) = c.as_str() {
        return match s {
            "redact" => Ok(Spec::Redact),
            "audit" => Ok(Spec::Audit),
            _ => match s.strip_prefix("notify:") {
                Some(u) if u.starts_with("http://") || u.starts_with("https://") => Ok(Spec::Notify(u.to_string())),
                _ => Err(format!("hooks[{i}]: \"{s}\" is not a built-in (redact, audit, notify:<url>)")),
            },
        };
    }
    let id = c["id"].as_str().map_or_else(|| format!("h{i}"), str::to_string);
    let kind = c["kind"].as_str().unwrap_or("hook");
    if kind == "authorizer" {
        return Err(format!("hooks[{i}]: kind \"authorizer\" was removed in 0.6.0; list it as a plain hook (before / after / done / error). See \"Migrating from an authorizer\" in CHANGELOG.md (0.6.0)"));
    }
    if kind != "hook" {
        return Err(format!("hooks[{i}]: kind must be \"hook\""));
    }
    let failure = match c["failure"].as_str().unwrap_or("closed") {
        "closed" => FailPolicy::Closed,
        "open" => FailPolicy::Open,
        _ => return Err(format!("hooks[{i}]: failure must be \"closed\" or \"open\"")),
    };
    if c["binding"].is_string() {
        return Err(format!("hooks[{i}]: a service binding is Cloudflare only; use url here"));
    }
    let base = c["url"].as_str().ok_or_else(|| format!("hooks[{i}]: url is required"))?.trim_end_matches('/').to_string();
    let ops = match &c["ops"] {
        Value::Null => None,
        Value::Array(a) if a.iter().all(Value::is_string) => Some(a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()),
        _ => return Err(format!("hooks[{i}]: ops must be a list of names")),
    };
    let ms = c["timeout_ms"].as_u64().filter(|m| *m > 0).unwrap_or(5000);
    let token = std::env::var(format!("SMRITI_HOOK_TOKEN_{}", id.to_uppercase().chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' }).collect::<String>())).ok();
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_millis(ms))).http_status_as_error(true).build().into();
    let r = Arc::new(Remote { id, base, ops, failure, token, agent });
    Ok(Spec::Hook(r))
}

/// A fresh set of hooks for one request, in list order. The caller puts them in a `Chain`.
pub fn instantiate(specs: &[Spec]) -> Vec<Box<dyn Hook>> {
    instantiate_for(specs, "owner")
}

/// [`instantiate`] for one store of a server that holds many: `{store}` in a hook's url becomes the store's name, as on Cloudflare.
pub fn instantiate_for(specs: &[Spec], store: &str) -> Vec<Box<dyn Hook>> {
    specs
        .iter()
        .map(|s| -> Box<dyn Hook> {
            match s {
                Spec::Redact => Box::new(RedactWrites),
                Spec::Audit => Box::new(AuditRows),
                Spec::Notify(url) => {
                    let url = &url.replace("{store}", store);
                    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).build().into();
                    Box::new(NotifyOnRemember::new(url, move |u, ev| agent.post(u).header("content-type", "application/json").send(ev.to_string().as_bytes()).map(|_| ()).map_err(|e| e.to_string())))
                }
                Spec::Hook(r) if r.base.contains("{store}") => {
                    Box::new(HttpHook(Arc::new(Remote { id: r.id.clone(), base: r.base.replace("{store}", store), ops: r.ops.clone(), failure: r.failure, token: r.token.clone(), agent: r.agent.clone() })))
                }
                Spec::Hook(r) => Box::new(HttpHook(r.clone())),
            }
        })
        .collect()
}

fn scope_json(s: &Option<Scope>) -> Value {
    s.as_ref().map_or(Value::Null, smriti_mcp::access::scope_value)
}
fn op_json(op: &Op) -> Value {
    json!({"name": op.name, "args": op.args, "targets": op.targets.iter().map(|t| json!({"kind": t.kind, "subject": t.subject, "id": t.id})).collect::<Vec<_>>(), "scope": scope_json(&op.scope)})
}
fn list(v: &Value) -> Option<Vec<String>> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
}

/// A remote hook over HTTP: the same four calls as the Cloudflare host's `kind: "hook"`.
struct HttpHook(Arc<Remote>);
/// Adds the optional `client` field to a request body when the connection has one (absent otherwise, so old hooks see no change).
fn who(cx: &Ctx, mut body: Value) -> Value {
    if !cx.client.is_empty() {
        body["client"] = json!(cx.client);
    }
    body
}

impl Hook for HttpHook {
    fn ops(&self) -> OpSet {
        self.0.opset()
    }
    fn failure(&self) -> FailPolicy {
        self.0.failure
    }
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict {
        cx.scratch = json!({"op": op.name});
        let r = match self.0.post("/before", &who(cx, json!({"request_id": cx.request_id, "principal": cx.principal, "op": op_json(op)}))) {
            Ok(r) => r,
            Err(e) => return Verdict::Fail(e),
        };
        match r["verdict"].as_str() {
            Some("deny") => Verdict::Deny(r["reason"].as_str().map_or("denied".into(), |s| s.chars().take(200).collect())),
            Some("allow") => {
                if r["args"].is_object() {
                    op.args = r["args"].clone();
                }
                let ruled = !r["scope"]["any_of"].is_null() || !r["scope"]["and_any_of"].is_null();
                if ruled || r["scope"]["subjects"].is_array() || r["scope"]["kinds"].is_array() {
                    let mut s = Scope { subjects: list(&r["scope"]["subjects"]), kinds: list(&r["scope"]["kinds"]), ..Scope::default() };
                    if ruled {
                        // A rule that cannot be read refuses the call, whatever the hook's failure policy: it was meant to hide notes.
                        match smriti_mcp::access::parse_scope(&json!({"any_of": r["scope"]["any_of"], "and_any_of": r["scope"]["and_any_of"]})) {
                            Ok(Some(rules)) => s.any_of = rules.any_of,
                            _ => return Verdict::Deny(format!("hook {} gave a scope that cannot be read", self.0.id)),
                        }
                    }
                    op.scope = Some(match &op.scope { Some(c) => c.narrow(&s), None => s });
                }
                Verdict::Allow
            }
            _ => Verdict::Fail(format!("hook {} gave no verdict", self.0.id)),
        }
    }
    fn after(&mut self, cx: &Ctx, out: &mut Output) {
        let notes: Vec<Value> = out.notes.iter().map(|n| json!({"key": n.key, "kind": n.kind, "subject": n.subject, "text": n.text})).collect();
        match self.0.post("/after", &who(cx, json!({"request_id": cx.request_id, "principal": cx.principal, "op": out.op, "output": {"notes": notes}}))) {
            // A reply without a `notes` array is no answer (as on Cloudflare): closed removes every note, open leaves them.
            Ok(r) if !r["notes"].is_array() => {
                if self.0.failure == FailPolicy::Closed {
                    out.notes.clear();
                }
            }
            Ok(r) => {
                let keep = r["notes"].as_array().cloned().unwrap_or_default();
                let have: Vec<(&str, &str)> = out.notes.iter().map(|n| (n.key.as_str(), n.text.as_str())).collect();
                let got: Vec<(&str, &str)> = keep.iter().map(|k| (k["key"].as_str().unwrap_or(""), k["text"].as_str().unwrap_or(""))).collect();
                let found = smriti_mcp::hooks::match_back(&have, &got);
                out.notes = std::mem::take(&mut out.notes).into_iter().zip(found).filter_map(|(mut n, at)| {
                    if let Some(t) = keep[at?]["text"].as_str() && !n.text.is_empty() {
                        n.text = t.to_string();
                    }
                    Some(n)
                }).collect();
            }
            // Closed: nothing leaves that the hook did not clear. Open: the notes stay as they are.
            Err(_) if self.0.failure == FailPolicy::Closed => out.notes.clear(),
            Err(_) => {}
        }
    }
    fn done(&mut self, cx: &Ctx, outcome: Outcome) {
        let body = who(cx, json!({"request_id": cx.request_id, "principal": cx.principal, "op": cx.scratch["op"], "outcome": if outcome == Outcome::Effect { "effect" } else { "no_effect" }}));
        for _ in 0..2 {
            if self.0.post("/done", &body).is_ok() {
                break;
            }
        }
    }
    fn error(&mut self, cx: &Ctx, err: &str) {
        let _ = self.0.post("/error", &who(cx, json!({"request_id": cx.request_id, "principal": cx.principal, "op": cx.scratch["op"], "error": err})));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_list_parses_built_ins_and_remote_entries() {
        let l = parse(r#"["redact","audit","notify:http://127.0.0.1:1/x",{"id":"log","url":"http://127.0.0.1:2/","ops":["writes"],"failure":"open"}]"#).unwrap();
        assert_eq!(l.len(), 4);
        assert_eq!(instantiate(&l).len(), 4);
    }
    #[test]
    fn a_former_authorizer_entry_stops_startup_with_a_pointer_to_the_migration_note() {
        let e = parse(r#"[{"id":"x","kind":"authorizer","url":"http://127.0.0.1:3"}]"#).err().expect("must fail");
        assert!(e.contains("authorizer") && e.contains("removed in 0.6.0") && e.contains("CHANGELOG.md"), "{e}");
    }
    #[test]
    fn a_bad_list_is_an_error() {
        for bad in [r#"{"a":1}"#, r#"["nope"]"#, r#"[{"id":"x"}]"#, r#"[{"url":"http://h","kind":"x"}]"#, r#"[{"url":"http://h","failure":"maybe"}]"#, r#"[{"binding":"B"}]"#, "[1"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
