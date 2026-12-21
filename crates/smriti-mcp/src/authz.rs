//! The authorizer port: an optional outside decider that sits in front of the tools. Smriti knows nothing about who it is
//! or how it decides; it only asks, at four places:
//!
//! 1. **At connection** ([`Authorizer::scope`]): what the principal may see at all, as a [`Scope`] (subjects and kinds).
//!    It limits every read of that connection, inside the query, before ranking and the result limit.
//! 2. **Before a tool runs** ([`Authorizer::check`]): the action (the tool's name) and the target's kind, subject and id.
//!    For one note (`memory_item`, `memory_update`, `memory_forget`) the target is that note's own kind and subject,
//!    which only Smriti knows; for a new note it is the kind and subject being written, with an empty id; for a tool
//!    that touches no single note it is empty.
//! 3. **After the tool** ([`Authorizer::settle`]): the call had an effect or had none (it failed). Called once for each
//!    request that was allowed; never for one that was denied.
//! 4. **Per result** ([`Authorizer::allow_result`]): each note `memory_answer` would offer to the model, before it is used.
//!
//! With no authorizer, none of this runs and the tools behave exactly as before.
//!
//! A write also gets one more seam, [`Authorizer::commit`], called inside the storage transaction of the write itself,
//! after the write and before it commits. An authorizer that keeps its charge ledger in the same store can charge there,
//! so check, charge and effect commit together or not at all; an `Err` rolls the write back.
use crate::Scopes;
use smriti_memory::Db;
pub use smriti_memory::store::{OWN_SUBJECT, Scope};
use std::collections::BTreeSet;

pub use crate::hooks::authorizer;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The call ran and finished.
    Effect,
    /// The call failed, or a later check of the same call was denied: nothing happened, release any charge.
    NoEffect,
}

/// The decider. One value serves one connection; a host that serves many makes one per connection.
pub trait Authorizer {
    /// What `principal` may see, asked once when the connection is made. `Scope::default()` limits nothing.
    /// An `Err` refuses the connection.
    fn scope(&mut self, principal: &str) -> Result<Scope, String>;
    /// Whether the call may run. `request_id` is Smriti's id for this call (one per `tools/call`); a call that touches
    /// several notes (`memory_remember` with `notes`) is checked once for each distinct kind and subject under the same id.
    fn check(&mut self, request_id: &str, action: &str, target: &Target) -> Decision;
    /// Runs inside the write's storage transaction, after the write and before commit, once for each target checked.
    /// `db` is the store the write went to. `Err` rolls the whole write back and the call fails with that reason.
    fn commit(&mut self, _request_id: &str, _action: &str, _target: &Target, _db: &mut dyn Db) -> Result<(), String> {
        Ok(())
    }
    /// The call is over. Called for every `request_id` that had at least one allowed check.
    fn settle(&mut self, request_id: &str, outcome: Outcome);
    /// Whether one note may be used in the answer to `memory_answer`. `target.id` is the note's key.
    fn allow_result(&mut self, request_id: &str, action: &str, target: &Target) -> bool;
}

impl<T: Authorizer + ?Sized> Authorizer for &mut T {
    fn scope(&mut self, principal: &str) -> Result<Scope, String> { (**self).scope(principal) }
    fn check(&mut self, request_id: &str, action: &str, target: &Target) -> Decision { (**self).check(request_id, action, target) }
    fn commit(&mut self, request_id: &str, action: &str, target: &Target, db: &mut dyn Db) -> Result<(), String> { (**self).commit(request_id, action, target, db) }
    fn settle(&mut self, request_id: &str, outcome: Outcome) { (**self).settle(request_id, outcome) }
    fn allow_result(&mut self, request_id: &str, action: &str, target: &Target) -> bool { (**self).allow_result(request_id, action, target) }
}

/// What a host hands `handle_with`: the sign-in's scopes, the connection's scope and the optional authorizer.
pub struct Access<'a> {
    pub scopes: Scopes,
    /// What the connection may see. `None` limits nothing.
    pub scope: Option<Scope>,
    pub authorizer: Option<&'a mut dyn Authorizer>,
}
impl<'a> Access<'a> {
    /// No authorizer: [`crate::handle`] is this.
    pub fn open(scopes: Scopes) -> Access<'static> {
        Access { scopes, scope: None, authorizer: None }
    }
    /// Asks the authorizer for the principal's scope, once. `Err`: refuse the connection with that reason.
    pub fn connect(scopes: Scopes, principal: &str, authorizer: &'a mut dyn Authorizer) -> Result<Access<'a>, String> {
        let scope = authorizer.scope(principal)?;
        Ok(Access { scopes, scope: Some(scope), authorizer: Some(authorizer) }.normalized())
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
    Ok(Some(Scope { subjects: list("subjects")?, kinds: list("kinds")? }))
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

/// An authorizer whose answers were fetched beforehand, for a host that has to make its calls to the decider asynchronously
/// (the Cloudflare object's wasm cannot wait on a network call). The host first runs [`plan`] to learn what the call will
/// check, asks the decider, then runs the call with the answers in a `Decided`; whatever is not covered by an answer is
/// denied. It records the settlements for the host to send afterwards.
pub struct Decided {
    calls: Vec<Planned>,
    used: Vec<bool>,
    seen: Vec<(String, usize)>,
    allowed_results: Option<BTreeSet<String>>,
    /// `(host request id, outcome)`, in order, for the host to send to the decider after the call.
    pub settled: Vec<(String, Outcome)>,
}
/// One check the host asked about, with the host's own request id and the answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub request_id: String,
    pub action: String,
    pub kind: String,
    pub subject: String,
    pub id: String,
    pub decision: Decision,
}
impl Decided {
    /// `allowed_results`: the keys the per-result filter let through (`None`: none were asked about, so none pass).
    pub fn new(calls: Vec<Planned>, allowed_results: Option<BTreeSet<String>>) -> Self {
        let used = vec![false; calls.len()];
        Decided { calls, used, seen: Vec::new(), allowed_results, settled: Vec::new() }
    }
}
impl Authorizer for Decided {
    fn scope(&mut self, _principal: &str) -> Result<Scope, String> {
        Ok(Scope::default())
    }
    fn check(&mut self, request_id: &str, action: &str, t: &Target) -> Decision {
        let at = self.calls.iter().enumerate().position(|(i, c)| !self.used[i] && c.action == action && c.kind == t.kind && c.subject == t.subject && c.id == t.id);
        let Some(i) = at else { return Decision::Deny("no decision was fetched for this call".into()) };
        self.used[i] = true;
        if self.calls[i].decision == Decision::Allow && !self.seen.iter().any(|(r, _)| r == request_id) {
            self.seen.push((request_id.to_string(), i));
        }
        self.calls[i].decision.clone()
    }
    fn settle(&mut self, request_id: &str, outcome: Outcome) {
        if let Some((_, i)) = self.seen.iter().find(|(r, _)| r == request_id) {
            self.settled.push((self.calls[*i].request_id.clone(), outcome));
        }
    }
    fn allow_result(&mut self, _request_id: &str, _action: &str, t: &Target) -> bool {
        self.allowed_results.as_ref().is_some_and(|s| s.contains(t.id))
    }
}

/// One check a message would make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub action: String,
    pub kind: String,
    pub subject: String,
    pub id: String,
}

/// What a message would ask the authorizer, in order, without running anything: every `tools/call` that reaches its check
/// (each is answered "denied" so that nothing is read out or written). A host fetches the decider's answers for these, then
/// runs the message with a [`Decided`].
pub fn plan(db: &mut dyn Db, env: &dyn crate::Env, scope: Option<Scope>, scopes: Scopes, body: &str, models: &mut crate::Models) -> Vec<Asked> {
    struct Planner(Vec<Asked>);
    impl Authorizer for Planner {
        fn scope(&mut self, _: &str) -> Result<Scope, String> {
            Ok(Scope::default())
        }
        fn check(&mut self, _: &str, action: &str, t: &Target) -> Decision {
            self.0.push(Asked { action: action.into(), kind: t.kind.into(), subject: t.subject.into(), id: t.id.into() });
            Decision::Deny("planning".into())
        }
        fn settle(&mut self, _: &str, _: Outcome) {}
        fn allow_result(&mut self, _: &str, _: &str, _: &Target) -> bool {
            false
        }
    }
    let mut p = Planner(Vec::new());
    let mut access = Access { scopes, scope, authorizer: Some(&mut p) };
    crate::handle_with(db, env, &mut access, body, models);
    p.0
}
