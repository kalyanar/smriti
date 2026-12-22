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
pub use smriti_memory::store::{OWN_SUBJECT, Scope};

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
        if self.scope.as_ref().is_some_and(|s| s.subjects.is_none() && s.kinds.is_none()) {
            self.scope = None;
        }
        self
    }
}

/// The scope a call's `scope` argument names: `{subjects?: [string], kinds?: [string]}`. It can only narrow the connection's.
pub fn parse_scope(v: &serde_json::Value) -> Result<Option<Scope>, String> {
    let bad = || "scope must be {subjects?: [text], kinds?: [text]}".to_string();
    if v.is_null() {
        return Ok(None);
    }
    let o = v.as_object().ok_or_else(bad)?;
    if o.keys().any(|k| k != "subjects" && k != "kinds") {
        return Err(bad());
    }
    let list = |name: &str| -> Result<Option<Vec<String>>, String> {
        match o.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::Array(a)) if a.len() <= 500 => a
                .iter()
                .map(|x| x.as_str().filter(|s| s.len() <= 64).map(String::from).ok_or_else(bad))
                .collect::<Result<_, _>>()
                .map(Some),
            _ => Err(bad()),
        }
    };
    Ok(Some(Scope { subjects: list("subjects")?, kinds: list("kinds")?, ..Scope::default() }))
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
