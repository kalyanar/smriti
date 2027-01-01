//! What a connection may see, and what a call is about.
//!
//! A [`Scope`] (subjects and kinds) limits every read of a connection, inside the query, before ranking and the result
//! limit. A call's own `scope` argument can only narrow it ([`parse_scope`]). A [`Target`] is what a call is about: for one
//! note (`memory_item`, `memory_update`, `memory_forget`) that note's own kind and subject, which only Smriti knows; for a
//! new note the kind and subject being written, with an empty id; for a tool that touches no single note, empty.
//!
//! Hooks ([`crate::hooks`]) are the extension mechanism: they see the targets, may narrow the scope, and filter results.
use crate::Scopes;
use smriti_memory::Db;
pub use smriti_memory::store::{Marks, OWN_SUBJECT, Rule, Scope};

/// What a call is about. `subject` is never empty when a note is meant (a note stored without one counts as [`OWN_SUBJECT`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target<'a> {
    pub kind: &'a str,
    pub subject: &'a str,
    pub id: &'a str,
}
impl Target<'static> {
    /// A call that is about no single note (a search, an export, a question).
    pub const NONE: Target<'static> = Target { kind: "", subject: "", id: "" };
}

/// What a host hands `handle_with`: the sign-in's scopes and the connection's scope.
pub struct Access {
    pub scopes: Scopes,
    /// What the connection may see. `None` limits nothing.
    pub scope: Option<Scope>,
}
impl Access {
    /// No limit on what the connection sees: [`crate::handle`] is this.
    pub fn open(scopes: Scopes) -> Access {
        Access { scopes, scope: None }
    }
    /// A scope that limits nothing is no scope.
    pub fn normalized(mut self) -> Self {
        if self.scope.as_ref().is_some_and(Scope::is_open) {
            self.scope = None;
        }
        self
    }
}

/// Limits on a scope given as JSON: rules in a group, groups, entries in a list, and the length of an entry.
const MAX_RULES: usize = 64;
const MAX_GROUPS: usize = 16;
const MAX_LIST: usize = 500;
const MAX_VALUE: usize = 200;

/// The scope a call's `scope` argument names: `{subjects?: [text], kinds?: [text], any_of?: [rule], and_any_of?: [[rule]]}`, where
/// a rule is `{authors?, subjects?, labels?, origins?, keys?: [text], unlabelled?: bool}` and `authors`, `labels` and `origins`
/// may hold `null` (a note that has none). A note must pass one rule of `any_of` and one of each list in `and_any_of` (how a
/// host writes two scopes narrowed together). It can only narrow the connection's.
pub fn parse_scope(v: &serde_json::Value) -> Result<Option<Scope>, String> {
    let bad = || "scope must be {subjects?: [text], kinds?: [text], any_of?: [{authors?, subjects?, labels?, origins?, keys?, unlabelled?}]}".to_string();
    if v.is_null() {
        return Ok(None);
    }
    let o = v.as_object().ok_or_else(bad)?;
    if o.keys().any(|k| !matches!(k.as_str(), "subjects" | "kinds" | "any_of" | "and_any_of")) {
        return Err(bad());
    }
    let group = |v: &serde_json::Value| -> Result<Vec<Rule>, String> {
        v.as_array().filter(|a| a.len() <= MAX_RULES).ok_or_else(bad)?.iter().map(|r| rule(r).ok_or_else(bad)).collect()
    };
    let mut any_of = Vec::new();
    if let Some(g) = o.get("any_of").filter(|v| !v.is_null()) {
        any_of.push(group(g)?);
    }
    if let Some(more) = o.get("and_any_of").filter(|v| !v.is_null()) {
        for g in more.as_array().filter(|a| a.len() <= MAX_GROUPS).ok_or_else(bad)? {
            any_of.push(group(g)?);
        }
    }
    Ok(Some(Scope { subjects: texts(o.get("subjects")).ok_or_else(bad)?, kinds: texts(o.get("kinds")).ok_or_else(bad)?, any_of, ..Scope::default() }))
}
/// A list of texts or nulls, `Some(None)` when it is absent; `None` when it is something else.
fn values(v: Option<&serde_json::Value>) -> Option<Option<Vec<Option<String>>>> {
    match v {
        None | Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::Array(a)) if a.len() <= MAX_LIST => a
            .iter()
            .map(|x| if x.is_null() { Some(None) } else { x.as_str().filter(|s| s.len() <= MAX_VALUE).map(|s| Some(s.to_string())) })
            .collect::<Option<_>>()
            .map(Some),
        _ => None,
    }
}
fn texts(v: Option<&serde_json::Value>) -> Option<Option<Vec<String>>> {
    match values(v)? {
        None => Some(None),
        Some(list) => list.into_iter().collect::<Option<Vec<_>>>().map(Some),
    }
}
fn rule(v: &serde_json::Value) -> Option<Rule> {
    let o = v.as_object()?;
    if o.keys().any(|k| !matches!(k.as_str(), "authors" | "subjects" | "labels" | "origins" | "keys" | "unlabelled")) {
        return None;
    }
    let unlabelled = match o.get("unlabelled") {
        None => false,
        Some(b) => b.as_bool()?,
    };
    Some(Rule { authors: values(o.get("authors"))?, subjects: texts(o.get("subjects"))?, labels: values(o.get("labels"))?, origins: values(o.get("origins"))?, keys: texts(o.get("keys"))?, unlabelled })
}

/// A scope as [`parse_scope`] reads it (time limits aside), as a hook is told it.
pub fn scope_value(s: &Scope) -> serde_json::Value {
    use serde_json::json;
    let rule = |r: &Rule| {
        let mut v = json!({});
        if let Some(l) = &r.authors { v["authors"] = json!(l) }
        if let Some(l) = &r.subjects { v["subjects"] = json!(l) }
        if let Some(l) = &r.labels { v["labels"] = json!(l) }
        if let Some(l) = &r.origins { v["origins"] = json!(l) }
        if let Some(l) = &r.keys { v["keys"] = json!(l) }
        if r.unlabelled { v["unlabelled"] = true.into() }
        v
    };
    let mut groups = s.any_of.iter().map(|g| g.iter().map(rule).collect::<Vec<_>>());
    let mut v = json!({"subjects": s.subjects, "kinds": s.kinds});
    if let Some(first) = groups.next() { v["any_of"] = json!(first) }
    let rest: Vec<_> = groups.collect();
    if !rest.is_empty() { v["and_any_of"] = json!(rest) }
    v
}

/// What a call runs under: the scope it may see, and (when hooks are in play) the chain and the call's state, so that the
/// per-result filter of `memory_answer` can ask the hooks' `after`.
pub(crate) struct Gate<'g, 'a> {
    /// What this call may see: the connection's scope, narrowed by the hooks.
    pub scope: Option<Scope>,
    hooks: Option<(&'g mut crate::hooks::Chain<'a>, &'g mut crate::hooks::Run)>,
}
impl<'g, 'a> Gate<'g, 'a> {
    pub fn new(scope: Option<Scope>) -> Gate<'static, 'static> {
        Gate { scope, hooks: None }
    }
    pub fn hooked(scope: Option<Scope>, chain: &'g mut crate::hooks::Chain<'a>, run: &'g mut crate::hooks::Run) -> Self {
        Gate { scope, hooks: Some((chain, run)) }
    }
    /// A scope or a hook is in play: results that carry no subject (pages, facts, people) must not be offered.
    pub fn active(&self) -> bool {
        self.scope.is_some() || self.hooks.is_some()
    }
    /// What this call may see: the call's scope narrowed by the call's own `scope` argument.
    pub fn effective(&self, args: &serde_json::Value) -> Result<Option<Scope>, smriti_memory::MemoryError> {
        let asked = parse_scope(&args["scope"]).map_err(smriti_memory::MemoryError)?;
        Ok(match (&self.scope, asked) {
            (Some(c), Some(a)) => Some(c.narrow(&a)),
            (Some(c), None) => Some(c.clone()),
            (None, a) => a,
        })
    }
    /// Whether one note may be offered to the model: the hooks' `after` is asked, and keeps or drops it.
    pub fn allow_note(&mut self, op: &str, t: &Target) -> bool {
        let Some((chain, run)) = self.hooks.as_mut() else { return true };
        let mut out = crate::hooks::Output { op: op.into(), notes: vec![crate::hooks::OutNote { key: t.id.into(), kind: t.kind.into(), subject: t.subject.into(), text: String::new() }] };
        chain.after(run, &mut out);
        !out.notes.is_empty()
    }
    /// The hooks' `in_txn`, inside the write's transaction.
    pub fn in_txn(&mut self, op: &crate::hooks::Op, db: &mut dyn Db) -> Result<(), smriti_memory::MemoryError> {
        let Some((chain, run)) = self.hooks.as_mut() else { return Ok(()) };
        chain.in_txn(run, op, db).map_err(|e| smriti_memory::MemoryError(format!("Not allowed: {e}")))
    }
}
