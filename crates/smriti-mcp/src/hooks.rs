//! Lifecycle hooks: an ordered list of listeners that every operation passes through. A hook is one object with optional
//! methods (each has a no-op default), so one value can authorize, rewrite, filter, charge, audit and notify.
//!
//! One call (a `tools/call`) goes through five stages:
//!
//! 1. **`before`**, in list order, each hook seeing the earlier hooks' changes. A hook may allow, deny (with a reason) or change
//!    the input ([`Op::args`]) and narrow the call's [`Scope`]. The first deny stops the chain, and every hook that had already
//!    allowed is told `done(NoEffect)`, so nobody is left charged for a call that was refused. A hook may not change what the call
//!    is about (its targets) or widen its scope; the call is refused if it does.
//! 2. **`in_txn`**, for a write, inside the write's own storage transaction after the write itself. Every hook runs; any `Err`
//!    (from a fail-closed hook) rolls the whole write back. Only code running in the same process can join the transaction.
//! 3. **`after`**, in list order, on what the call is about to return (notes only). It can only remove notes or redact their text;
//!    anything it adds or retargets is dropped.
//! 4. **`done`**, once the call is over, with [`Outcome::Effect`] or [`Outcome::NoEffect`]. It reacts; it cannot change the reply.
//! 5. **`error`**, before `done(NoEffect)`, when the call failed after it was allowed.
//!
//! A hook picks the operations it listens to with [`Hook::ops`] and what happens when it cannot answer with [`Hook::failure`].
//! With an empty list nothing here runs and every tool behaves exactly as before. [`authorizer`] turns an old-style
//! [`Authorizer`](crate::authz::Authorizer) into a hook. Ready-made examples are in [`examples`].
use crate::authz::{Authorizer, Decision, Outcome, Target};
use smriti_memory::Db;
pub use smriti_memory::store::Scope;
use serde_json::Value;
use std::collections::BTreeSet;

/// What one hook listens to: every operation, or only the tools it names (`memory_remember` or just `remember`).
/// `"writes"` and `"reads"` stand for the groups of write and read tools.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct OpSet(Option<Vec<String>>);
impl OpSet {
    /// Every operation.
    pub const ALL: OpSet = OpSet(None);
    pub fn only(names: &[&str]) -> OpSet {
        OpSet(Some(names.iter().map(|n| n.to_string()).collect()))
    }
    pub fn contains(&self, op: &str) -> bool {
        let Some(names) = &self.0 else { return true };
        let short = op.strip_prefix("memory_").unwrap_or(op);
        names.iter().any(|n| {
            let n = n.strip_prefix("memory_").unwrap_or(n);
            n == short || (n == "writes" && is_write(op)) || (n == "reads" && !is_write(op))
        })
    }
}
/// The tools that change the store.
pub fn is_write(op: &str) -> bool {
    matches!(op, "memory_remember" | "memory_update" | "memory_forget" | "memory_erase" | "memory_import_chat" | "memory_resolve" | "memory_person")
}

/// What a hook does when it cannot answer (it failed, or a remote one timed out).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FailPolicy {
    /// The call is refused (`before`) or rolled back (`in_txn`). The default for anything that can deny.
    #[default]
    Closed,
    /// The failure is ignored and the call goes on.
    Open,
}

/// One target of a call, owned: the kind and subject of a note, and its key (empty for a new note).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedTarget {
    pub kind: String,
    pub subject: String,
    pub id: String,
}
impl OwnedTarget {
    pub fn as_target(&self) -> Target<'_> {
        Target { kind: &self.kind, subject: &self.subject, id: &self.id }
    }
}

/// The operation a hook is asked about. `args` is the tool's arguments; a `before` hook may change them (the text of a note to
/// store, a query). `targets` says which notes it is about (empty when it touches no single note) and cannot be changed.
/// `scope` is what the call may see; a hook may narrow it.
#[derive(Clone, Debug, PartialEq)]
pub struct Op {
    pub name: String,
    pub args: Value,
    pub targets: Vec<OwnedTarget>,
    pub scope: Option<Scope>,
}

/// Per-request context: the same value (and `request_id`) reaches every stage of one call.
#[derive(Clone, Debug)]
pub struct Ctx {
    pub request_id: String,
    pub principal: String,
    /// The position of this call in its message (a batch has several).
    pub seq: usize,
    /// This hook's own slot for this request: written in `before`, read again in `in_txn`, `after` and `done`.
    /// Each hook has its own; it starts as `null`.
    pub scratch: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Refuse the call, with a reason the caller sees.
    Deny(String),
    /// The hook could not decide (it failed or timed out); [`Hook::failure`] says what that means.
    Fail(String),
}

/// One note in what a call is about to return.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutNote {
    pub key: String,
    pub kind: String,
    pub subject: String,
    /// Empty for `memory_answer`, where a note is judged before its text is used.
    pub text: String,
}
/// What a call is about to return: its notes. `after` hooks may remove notes and redact text, nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub op: String,
    pub notes: Vec<OutNote>,
}

pub trait Hook {
    /// The operations this hook listens to. Default: all.
    fn ops(&self) -> OpSet {
        OpSet::ALL
    }
    /// What it means when this hook cannot answer. Default: fail closed.
    fn failure(&self) -> FailPolicy {
        FailPolicy::Closed
    }
    /// Before the call runs. Allow, deny, or change `op.args` / narrow `op.scope`.
    fn before(&mut self, _cx: &mut Ctx, _op: &mut Op) -> Verdict {
        Verdict::Allow
    }
    /// Inside the write's transaction, after the write and before commit. `Err` rolls the whole write back.
    fn in_txn(&mut self, _cx: &Ctx, _op: &Op, _db: &mut dyn Db) -> Result<(), String> {
        Ok(())
    }
    /// On the result, before it is returned: remove notes or redact text.
    fn after(&mut self, _cx: &Ctx, _out: &mut Output) {}
    /// The call is over (its result is already decided): `Effect`, or `NoEffect` when it failed or a later hook refused it.
    fn done(&mut self, _cx: &Ctx, _outcome: Outcome) {}
    /// The call failed after this hook allowed it, with this message. Called before `done(NoEffect)`.
    fn error(&mut self, _cx: &Ctx, _err: &str) {}
}

impl<T: Hook + ?Sized> Hook for &mut T {
    fn ops(&self) -> OpSet { (**self).ops() }
    fn failure(&self) -> FailPolicy { (**self).failure() }
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict { (**self).before(cx, op) }
    fn in_txn(&mut self, cx: &Ctx, op: &Op, db: &mut dyn Db) -> Result<(), String> { (**self).in_txn(cx, op, db) }
    fn after(&mut self, cx: &Ctx, out: &mut Output) { (**self).after(cx, out) }
    fn done(&mut self, cx: &Ctx, outcome: Outcome) { (**self).done(cx, outcome) }
    fn error(&mut self, cx: &Ctx, err: &str) { (**self).error(cx, err) }
}
impl<T: Hook + ?Sized> Hook for Box<T> {
    fn ops(&self) -> OpSet { (**self).ops() }
    fn failure(&self) -> FailPolicy { (**self).failure() }
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict { (**self).before(cx, op) }
    fn in_txn(&mut self, cx: &Ctx, op: &Op, db: &mut dyn Db) -> Result<(), String> { (**self).in_txn(cx, op, db) }
    fn after(&mut self, cx: &Ctx, out: &mut Output) { (**self).after(cx, out) }
    fn done(&mut self, cx: &Ctx, outcome: Outcome) { (**self).done(cx, outcome) }
    fn error(&mut self, cx: &Ctx, err: &str) { (**self).error(cx, err) }
}

/// The ordered list a host serves a connection with. `principal` is who the connection is.
pub struct Chain<'a> {
    pub principal: String,
    pub(crate) hooks: Vec<&'a mut dyn Hook>,
}
impl<'a> Chain<'a> {
    pub fn new(principal: &str) -> Chain<'a> {
        Chain { principal: principal.to_string(), hooks: Vec::new() }
    }
    /// Adds a hook at the end of the list.
    pub fn push(&mut self, hook: &'a mut dyn Hook) -> &mut Self {
        self.hooks.push(hook);
        self
    }
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }
    pub fn len(&self) -> usize {
        self.hooks.len()
    }
    /// Whether any hook listens to `op`.
    pub(crate) fn covers(&self, op: &str) -> bool {
        self.hooks.iter().any(|h| h.ops().contains(op))
    }
}

/// The state of one call as it goes through the chain.
pub(crate) struct Run {
    pub cx: Ctx,
    pub slots: Vec<Value>,
    /// The hooks that listen to this op and allowed it, in order.
    pub allowed: Vec<usize>,
}
impl Run {
    pub fn new(request_id: String, principal: &str, seq: usize, hooks: usize) -> Run {
        Run { cx: Ctx { request_id, principal: principal.to_string(), seq, scratch: Value::Null }, slots: vec![Value::Null; hooks], allowed: Vec::new() }
    }
}

impl Chain<'_> {
    /// Runs `before` in order. `Err(reason)`: refused; the hooks that had allowed were told `done(NoEffect)`.
    pub(crate) fn before(&mut self, run: &mut Run, op: &mut Op) -> Result<(), String> {
        for i in 0..self.hooks.len() {
            if !self.hooks[i].ops().contains(&op.name) {
                continue;
            }
            run.cx.scratch = std::mem::take(&mut run.slots[i]);
            let v = self.hooks[i].before(&mut run.cx, op);
            run.slots[i] = std::mem::take(&mut run.cx.scratch);
            let v = match v {
                Verdict::Fail(r) => match self.hooks[i].failure() {
                    FailPolicy::Closed => Verdict::Deny(r),
                    FailPolicy::Open => Verdict::Allow,
                },
                v => v,
            };
            match v {
                Verdict::Allow => run.allowed.push(i),
                Verdict::Deny(reason) => {
                    self.release(run);
                    return Err(reason);
                }
                Verdict::Fail(_) => unreachable!(),
            }
        }
        Ok(())
    }
    /// Tells every hook that allowed that nothing happened.
    pub(crate) fn release(&mut self, run: &mut Run) {
        for i in std::mem::take(&mut run.allowed) {
            run.cx.scratch = std::mem::take(&mut run.slots[i]);
            self.hooks[i].done(&run.cx, Outcome::NoEffect);
            run.cx.scratch = Value::Null;
        }
    }
    /// Runs `in_txn` for every hook that allowed. The first fail-closed error is the result (the caller rolls back).
    pub(crate) fn in_txn(&mut self, run: &mut Run, op: &Op, db: &mut dyn Db) -> Result<(), String> {
        for k in 0..run.allowed.len() {
            let i = run.allowed[k];
            run.cx.scratch = std::mem::take(&mut run.slots[i]);
            let r = self.hooks[i].in_txn(&run.cx, op, db);
            run.slots[i] = std::mem::take(&mut run.cx.scratch);
            if let Err(e) = r
                && self.hooks[i].failure() == FailPolicy::Closed
            {
                return Err(e);
            }
        }
        Ok(())
    }
    /// Runs `after` in order on `out`; after each hook, anything it added, retargeted or moved to another subject is dropped,
    /// so the result is always a subset of what the call would have returned.
    pub(crate) fn after(&mut self, run: &mut Run, out: &mut Output) {
        for k in 0..run.allowed.len() {
            let i = run.allowed[k];
            let before = out.clone();
            run.cx.scratch = std::mem::take(&mut run.slots[i]);
            self.hooks[i].after(&run.cx, out);
            run.slots[i] = std::mem::take(&mut run.cx.scratch);
            narrow_only(&before, out);
        }
    }
    /// The call is over.
    pub(crate) fn finish(&mut self, run: &mut Run, result: &Result<(), String>) {
        let outcome = if result.is_ok() { Outcome::Effect } else { Outcome::NoEffect };
        for k in 0..run.allowed.len() {
            let i = run.allowed[k];
            run.cx.scratch = std::mem::take(&mut run.slots[i]);
            if let Err(e) = result {
                self.hooks[i].error(&run.cx, e);
            }
            self.hooks[i].done(&run.cx, outcome);
            run.slots[i] = std::mem::take(&mut run.cx.scratch);
        }
        run.allowed.clear();
    }
}

/// Keeps in `new` only notes that were in `old` with the same kind and subject, once each.
fn narrow_only(old: &Output, new: &mut Output) {
    let mut seen = BTreeSet::new();
    new.op = old.op.clone();
    new.notes.retain(|n| old.notes.iter().any(|o| o.key == n.key && o.kind == n.kind && o.subject == n.subject) && seen.insert(n.key.clone()));
}

/// An old-style [`Authorizer`] as a hook: `scope` and `check` run in `before`, `commit` in `in_txn`, `allow_result` in `after`
/// (for `memory_answer`), and `settle` in `done`. The authorizer sees exactly the calls it saw before hooks existed.
pub fn authorizer<A: Authorizer>(a: A) -> impl Hook {
    AuthorizerHook { a, scope_asked: false, scope: None }
}
/// [`authorizer`] for a connection whose scope was already fetched (`Access::connect` did it).
pub(crate) fn connected<A: Authorizer>(a: A) -> impl Hook {
    AuthorizerHook { a, scope_asked: true, scope: None }
}
struct AuthorizerHook<A> {
    a: A,
    scope_asked: bool,
    scope: Option<Scope>,
}
impl<A: Authorizer> Hook for AuthorizerHook<A> {
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict {
        if !self.scope_asked {
            match self.a.scope(&cx.principal) {
                Ok(s) if s.subjects.is_some() || s.kinds.is_some() => self.scope = Some(s),
                Ok(_) => {}
                Err(e) => return Verdict::Deny(e),
            }
            self.scope_asked = true;
        }
        if let Some(s) = &self.scope {
            op.scope = Some(match &op.scope { Some(c) => c.narrow(s), None => s.clone() });
        }
        // Every target is asked, even after a denial (a planner needs to see them all); the first denial is the answer.
        let (mut allowed_any, mut denied) = (false, None);
        for t in &op.targets {
            match self.a.check(&cx.request_id, &op.name, &t.as_target()) {
                Decision::Allow => allowed_any = true,
                Decision::Deny(r) => {
                    denied.get_or_insert(r);
                }
            }
        }
        if op.targets.is_empty() {
            match self.a.check(&cx.request_id, &op.name, &Target::NONE) {
                Decision::Allow => allowed_any = true,
                Decision::Deny(r) => denied = Some(r),
            }
        }
        match denied {
            None => Verdict::Allow,
            Some(r) => {
                // One of several targets was allowed: that charge is released here, because the chain only releases earlier hooks.
                if allowed_any {
                    self.a.settle(&cx.request_id, Outcome::NoEffect);
                }
                Verdict::Deny(r)
            }
        }
    }
    fn in_txn(&mut self, cx: &Ctx, op: &Op, db: &mut dyn Db) -> Result<(), String> {
        if op.targets.is_empty() {
            return self.a.commit(&cx.request_id, &op.name, &Target::NONE, db);
        }
        for t in &op.targets {
            self.a.commit(&cx.request_id, &op.name, &t.as_target(), db)?;
        }
        Ok(())
    }
    fn after(&mut self, cx: &Ctx, out: &mut Output) {
        if out.op == "memory_answer" {
            out.notes.retain(|n| self.a.allow_result(&cx.request_id, "memory_answer", &Target { kind: &n.kind, subject: &n.subject, id: &n.key }));
        }
    }
    fn done(&mut self, cx: &Ctx, outcome: Outcome) {
        self.a.settle(&cx.request_id, outcome);
    }
}

/// What a message would do, without running anything: for every call that reaches its `before`, its position, name, arguments
/// and targets (each is then refused, so nothing is read out or written). A host that must fetch its hooks' answers
/// asynchronously (the Cloudflare object) plans first, fetches, then runs the message with a [`Preset`].
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    pub seq: usize,
    pub name: String,
    pub args: Value,
    pub targets: Vec<OwnedTarget>,
}
pub fn plan(db: &mut dyn Db, env: &dyn crate::Env, scope: Option<Scope>, scopes: crate::Scopes, body: &str, models: &mut crate::Models) -> Vec<Planned> {
    struct Planner(Vec<Planned>);
    impl Hook for Planner {
        fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict {
            self.0.push(Planned { seq: cx.seq, name: op.name.clone(), args: op.args.clone(), targets: op.targets.clone() });
            Verdict::Deny("planning".into())
        }
    }
    let mut p = Planner(Vec::new());
    let mut chain = Chain::new("");
    chain.push(&mut p);
    crate::handle_hooked(db, env, &mut crate::authz::Access { scopes, scope, authorizer: None }, &mut chain, body, models);
    drop(chain);
    p.0
}

/// The answer a host fetched for one call.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub seq: usize,
    pub name: String,
    pub deny: Option<String>,
    /// The arguments after the remote hooks' changes (`None`: unchanged).
    pub args: Option<Value>,
    /// What the remote hooks narrowed the call's scope to.
    pub scope: Option<Scope>,
}
/// A hook whose answers were fetched beforehand (see [`plan`]). A call nobody fetched an answer for is refused. It records
/// each call's outcome for the host to send on afterwards, and, for `memory_answer`, keeps only the notes the host's remote
/// `after` hooks let through (`answer_keys`; `None`: all).
pub struct Presets {
    pub calls: Vec<Preset>,
    pub answer_keys: Option<BTreeSet<String>>,
    /// `(seq, outcome)` for each call that reached `done`, in order.
    pub finished: Vec<(usize, Outcome)>,
}
impl Presets {
    pub fn new(calls: Vec<Preset>, answer_keys: Option<BTreeSet<String>>) -> Presets {
        Presets { calls, answer_keys, finished: Vec::new() }
    }
}
impl Hook for Presets {
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict {
        let Some(p) = self.calls.iter().find(|p| p.seq == cx.seq && p.name == op.name) else { return Verdict::Deny("no decision was fetched for this call".into()) };
        if let Some(r) = &p.deny {
            return Verdict::Deny(r.clone());
        }
        if let Some(a) = &p.args {
            op.args = a.clone();
        }
        if let Some(s) = &p.scope {
            op.scope = Some(match &op.scope { Some(c) => c.narrow(s), None => s.clone() });
        }
        Verdict::Allow
    }
    fn after(&mut self, _cx: &Ctx, out: &mut Output) {
        if out.op == "memory_answer"
            && let Some(keys) = &self.answer_keys
        {
            out.notes.retain(|n| keys.contains(&n.key));
        }
    }
    fn done(&mut self, cx: &Ctx, outcome: Outcome) {
        self.finished.push((cx.seq, outcome));
    }
}

pub mod examples;
