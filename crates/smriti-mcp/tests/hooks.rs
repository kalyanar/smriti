//! Lifecycle hooks, with synthetic notes only.
use smriti_memory::native::Native;
use smriti_memory::{Db as _, MemoryError};
use serde_json::{Value, json};
use smriti_mcp::access::{Access, Scope};
use smriti_mcp::hooks::examples::{AuditRows, NotifyOnRemember, RedactWrites, redact};
use smriti_mcp::hooks::{self, Chain, Ctx, FailPolicy, Hook, Op, OpSet, Outcome, OutNote, Output, Verdict};
use smriti_mcp::{Env, Models, Scopes, handle, handle_hooked};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

struct E(Cell<i64>, Cell<u8>);
impl Env for E {
    fn now_ms(&self) -> i64 { self.0.set(self.0.get() + 1000); self.0.get() }
    fn random(&self, out: &mut [u8]) { for b in out { self.1.set(self.1.get().wrapping_add(7)); *b = self.1.get() } }
}
fn env() -> E { E(Cell::new(1_700_000_000_000), Cell::new(0)) }
fn db() -> Native {
    let mut d = Native::in_memory().unwrap();
    smriti_mcp::create(&mut d).unwrap();
    d
}
fn body(tool: &str, args: Value) -> String {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string()
}
fn plain(d: &mut Native, e: &E, tool: &str, args: Value) -> Value {
    serde_json::from_str(&handle(d, e, Scopes::ALL, &body(tool, args), &mut Models::none()).0.unwrap()).unwrap()
}
fn hooked(d: &mut Native, e: &E, chain: &mut Chain, tool: &str, args: Value) -> Value {
    let mut a = Access::open(Scopes::ALL);
    serde_json::from_str(&handle_hooked(d, e, &mut a, chain, &body(tool, args), &mut Models::none()).0.unwrap()).unwrap()
}
fn ok(v: &Value) -> &Value { assert_eq!(v["result"]["isError"], false, "{v}"); &v["result"]["structuredContent"] }
fn failed(v: &Value) -> String { assert_eq!(v["result"]["isError"], true, "{v}"); v["result"]["content"][0]["text"].as_str().unwrap().to_string() }

type Log = Rc<RefCell<Vec<String>>>;
/// A hook that writes what it sees into a shared log and can be told to do things.
struct Probe {
    name: &'static str,
    log: Log,
    deny: Option<&'static str>,
    fail: Option<&'static str>,
    policy: FailPolicy,
    append: Option<&'static str>,
    txn_err: Option<&'static str>,
    txn_row: bool,
    drop_keys: bool,
    redact_after: bool,
    cheat_after: bool,
    ops: OpSet,
}
impl Probe {
    fn new(name: &'static str, log: &Log) -> Probe {
        Probe { name, log: log.clone(), deny: None, fail: None, policy: FailPolicy::Closed, append: None, txn_err: None, txn_row: false, drop_keys: false, redact_after: false, cheat_after: false, ops: OpSet::ALL }
    }
    fn say(&self, what: &str) { self.log.borrow_mut().push(format!("{}:{what}", self.name)) }
}
impl Hook for Probe {
    fn ops(&self) -> OpSet { self.ops.clone() }
    fn failure(&self) -> FailPolicy { self.policy }
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict {
        self.say(&format!("before {} text={}", op.name, op.args["text"].as_str().unwrap_or("-")));
        cx.scratch = json!({"seen": cx.request_id});
        if let Some(a) = self.append
            && let Some(t) = op.args["text"].as_str()
        {
            op.args["text"] = json!(format!("{t}{a}"));
        }
        if let Some(f) = self.fail { return Verdict::Fail(f.into()) }
        match self.deny { Some(r) => Verdict::Deny(r.into()), None => Verdict::Allow }
    }
    fn in_txn(&mut self, cx: &Ctx, _op: &Op, db: &mut dyn smriti_memory::Db) -> Result<(), String> {
        assert_eq!(cx.scratch["seen"], cx.request_id.as_str(), "the scratch slot carries state from before");
        self.say("in_txn");
        if self.txn_row {
            db.exec("CREATE TABLE IF NOT EXISTS probe(who TEXT)", &[]).map_err(|e| e.to_string())?;
            db.exec("INSERT INTO probe(who) VALUES(?)", &[self.name.into()]).map_err(|e| e.to_string())?;
        }
        self.txn_err.map_or(Ok(()), |e| Err(e.into()))
    }
    fn after(&mut self, _cx: &Ctx, out: &mut Output) {
        self.say(&format!("after {} notes={}", out.op, out.notes.len()));
        if self.drop_keys { out.notes.retain(|n| !n.text.contains("secret")) }
        if self.redact_after { for n in &mut out.notes { n.text = n.text.replace("tea", "[x]") } }
        if self.cheat_after {
            out.notes.push(OutNote { key: "n/forged".into(), kind: "note".into(), subject: "me".into(), text: "added".into() });
            for n in &mut out.notes { n.subject = "someone-else".into() }
        }
    }
    fn done(&mut self, cx: &Ctx, outcome: Outcome) {
        assert_eq!(cx.scratch["seen"], cx.request_id.as_str());
        self.say(&format!("done {outcome:?}"));
    }
    fn error(&mut self, _cx: &Ctx, err: &str) { self.say(&format!("error {err}")) }
}
fn chain<'b>(hs: &'b mut [&mut dyn Hook]) -> Chain<'b> {
    let mut c = Chain::new("p1");
    for h in hs.iter_mut() { c.push(&mut **h); }
    c
}
fn log() -> Log { Rc::new(RefCell::new(Vec::new())) }
fn count(d: &mut Native) -> i64 { ok(&plain(d, &env(), "memory_export", json!({})))["count"].as_i64().unwrap() }

#[test]
fn hooks_run_in_order_and_each_sees_the_earlier_change() {
    let (mut d, e, l) = (db(), env(), log());
    let (mut a, mut b) = (Probe::new("a", &l), Probe::new("b", &l));
    a.append = Some("-a");
    b.append = Some("-b");
    let mut hs: [&mut dyn Hook; 2] = [&mut a, &mut b];
    let r = hooked(&mut d, &e, &mut chain(&mut hs), "memory_remember", json!({"text":"x"}));
    let key = ok(&r)["key"].as_str().unwrap().to_string();
    assert_eq!(ok(&plain(&mut d, &e, "memory_item", json!({"key":key})))["text"], "x-a-b");
    let seen = l.borrow().clone();
    assert_eq!(seen, ["a:before memory_remember text=x", "b:before memory_remember text=x-a", "a:in_txn", "b:in_txn", "a:done Effect", "b:done Effect"]);
}

#[test]
fn the_first_deny_stops_the_chain_and_earlier_hooks_get_no_effect() {
    let (mut d, e, l) = (db(), env(), log());
    let (mut a, mut b, mut c) = (Probe::new("a", &l), Probe::new("b", &l), Probe::new("c", &l));
    b.deny = Some("over budget");
    let mut hs: [&mut dyn Hook; 3] = [&mut a, &mut b, &mut c];
    let r = hooked(&mut d, &e, &mut chain(&mut hs), "memory_remember", json!({"text":"x"}));
    assert_eq!(failed(&r), "Not allowed: over budget");
    assert_eq!(count(&mut d), 0);
    let seen = l.borrow().clone();
    assert_eq!(seen, ["a:before memory_remember text=x", "b:before memory_remember text=x", "a:done NoEffect"], "c never ran; the denier is not told done");
}

#[test]
fn in_txn_error_rolls_back_the_whole_write_across_hooks() {
    let (mut d, e, l) = (db(), env(), log());
    let (mut a, mut b) = (Probe::new("a", &l), Probe::new("b", &l));
    a.txn_row = true;
    b.txn_err = Some("write refused");
    let mut hs: [&mut dyn Hook; 2] = [&mut a, &mut b];
    let r = hooked(&mut d, &e, &mut chain(&mut hs), "memory_remember", json!({"text":"x"}));
    assert!(failed(&r).contains("write refused"));
    assert_eq!(count(&mut d), 0, "the note is gone");
    let rows = d.query("SELECT count(*) FROM probe", &[]).map(|r| r[0][0].int()).unwrap_or(Some(0));
    assert_eq!(rows, Some(0), "so is the first hook's row");
    let seen = l.borrow().clone();
    assert!(seen.contains(&"a:error Not allowed: write refused".to_string()), "{seen:?}");
    assert_eq!(&seen[seen.len() - 4..], ["a:error Not allowed: write refused", "a:done NoEffect", "b:error Not allowed: write refused", "b:done NoEffect"]);
}

#[test]
fn after_can_remove_and_redact_but_never_widen() {
    let (mut d, e, l) = (db(), env(), log());
    plain(&mut d, &e, "memory_remember", json!({"text":"tea order one pot"}));
    plain(&mut d, &e, "memory_remember", json!({"text":"secret tea plan"}));
    let mut a = Probe::new("a", &l);
    a.drop_keys = true;
    a.redact_after = true;
    let mut hs: [&mut dyn Hook; 1] = [&mut a];
    let r = hooked(&mut d, &e, &mut chain(&mut hs), "memory_search", json!({"query":"tea"}));
    assert_eq!(ok(&r)["count"], 1);
    assert_eq!(ok(&r)["hits"][0]["text"], "[x] order one pot");
    // a hook that adds a note or moves one to another subject changes nothing: the result is cut back to what the call returned
    let mut c = Probe::new("c", &l);
    c.cheat_after = true;
    let mut hs: [&mut dyn Hook; 1] = [&mut c];
    let r = hooked(&mut d, &e, &mut chain(&mut hs), "memory_search", json!({"query":"tea"}));
    assert_eq!(ok(&r)["count"], 0, "retargeted notes are dropped, the forged one is dropped");
    let r = hooked(&mut d, &e, &mut chain(&mut hs), "memory_export", json!({}));
    assert!(ok(&r)["notes"].as_array().unwrap().iter().all(|n| n["key"] != "n/forged"));
}

#[test]
fn a_hook_cannot_retarget_a_call_or_widen_its_scope() {
    struct Retarget;
    impl Hook for Retarget {
        fn before(&mut self, _: &mut Ctx, op: &mut Op) -> Verdict { op.args["subject"] = json!("ben"); Verdict::Allow }
    }
    struct Widen;
    impl Hook for Widen {
        fn before(&mut self, _: &mut Ctx, op: &mut Op) -> Verdict { op.scope = None; Verdict::Allow }
    }
    let (mut d, e) = (db(), env());
    let mut r = Retarget;
    let mut hs: [&mut dyn Hook; 1] = [&mut r];
    let out = hooked(&mut d, &e, &mut chain(&mut hs), "memory_remember", json!({"text":"x","subject":"ana"}));
    assert!(failed(&out).contains("what the call is about"));
    assert_eq!(count(&mut d), 0);
    // an unscoped hook cannot widen the connection's scope
    plain(&mut d, &e, "memory_remember", json!({"text":"ana note","subject":"ana"}));
    plain(&mut d, &e, "memory_remember", json!({"text":"ben note","subject":"ben"}));
    let mut w = Widen;
    let mut hs: [&mut dyn Hook; 1] = [&mut w];
    let mut c = chain(&mut hs);
    let mut a = Access { scopes: Scopes::ALL, scope: Some(Scope { subjects: Some(vec!["ana".into()]), kinds: None, ..Scope::default() }) };
    let r: Value = serde_json::from_str(&handle_hooked(&mut d, &e, &mut a, &mut c, &body("memory_search", json!({"query":"note"})), &mut Models::none()).0.unwrap()).unwrap();
    assert_eq!(ok(&r)["count"], 1);
}

#[test]
fn done_cannot_change_the_reply() {
    let (mut d1, mut d2, e1, e2, l) = (db(), db(), env(), env(), log());
    let mut a = Probe::new("a", &l);
    let mut hs: [&mut dyn Hook; 1] = [&mut a];
    let with = hooked(&mut d1, &e1, &mut chain(&mut hs), "memory_remember", json!({"text":"same"}));
    let without = plain(&mut d2, &e2, "memory_remember", json!({"text":"same"}));
    // the same reply, except for the note's key (the hooks drew a request id from the same random source first)
    assert_eq!(ok(&with)["stored"], ok(&without)["stored"]);
    assert_eq!(with["result"]["isError"], without["result"]["isError"]);
    assert_eq!(l.borrow().last().unwrap(), "a:done Effect");
}

#[test]
fn failure_policy_closed_refuses_and_open_goes_on() {
    let (mut d, e, l) = (db(), env(), log());
    let mut closed = Probe::new("c", &l);
    closed.fail = Some("backend down");
    let mut hs: [&mut dyn Hook; 1] = [&mut closed];
    let r = hooked(&mut d, &e, &mut chain(&mut hs), "memory_remember", json!({"text":"x"}));
    assert!(failed(&r).contains("backend down"));
    assert_eq!(count(&mut d), 0);
    let mut open = Probe::new("o", &l);
    open.fail = Some("backend down");
    open.policy = FailPolicy::Open;
    let mut hs: [&mut dyn Hook; 1] = [&mut open];
    let r = hooked(&mut d, &e, &mut chain(&mut hs), "memory_remember", json!({"text":"x"}));
    ok(&r);
    assert_eq!(count(&mut d), 1);
    // an open hook whose in_txn fails does not undo the write; a closed one does
    let mut open_txn = Probe::new("ot", &l);
    open_txn.policy = FailPolicy::Open;
    open_txn.txn_err = Some("audit table full");
    let mut hs: [&mut dyn Hook; 1] = [&mut open_txn];
    ok(&hooked(&mut d, &e, &mut chain(&mut hs), "memory_remember", json!({"text":"y"})));
    assert_eq!(count(&mut d), 2);
}

#[test]
fn an_empty_chain_and_a_hook_that_listens_to_nothing_here_change_nothing() {
    let calls = [
        ("memory_remember", json!({"text":"Asha prefers green tea"})),
        ("memory_remember", json!({"notes":[{"text":"second tea note"},{"text":"third","subject":"ana"}]})),
        ("memory_search", json!({"query":"tea"})),
        ("memory_item", json!({"key":"n/none"})),
        ("memory_export", json!({})),
        ("memory_forget", json!({"key":"n/none"})),
    ];
    let run = |mode: u8| -> Vec<String> {
        let (mut d, e, l) = (db(), env(), log());
        let mut p = Probe::new("p", &l);
        p.ops = OpSet::only(&["answer"]);
        let mut out = Vec::new();
        for (t, a) in &calls {
            let b = body(t, a.clone());
            let r = match mode {
                0 => handle(&mut d, &e, Scopes::ALL, &b, &mut Models::none()).0,
                1 => handle_hooked(&mut d, &e, &mut Access::open(Scopes::ALL), &mut Chain::new(""), &b, &mut Models::none()).0,
                _ => { let mut hs: [&mut dyn Hook; 1] = [&mut p]; handle_hooked(&mut d, &e, &mut Access::open(Scopes::ALL), &mut chain(&mut hs), &b, &mut Models::none()).0 }
            };
            out.push(r.unwrap());
        }
        if mode == 2 { assert!(l.borrow().is_empty()) }
        out
    };
    assert_eq!(run(0), run(1));
    assert_eq!(run(0), run(2));
}

#[test]
fn a_hook_listening_to_a_call_that_cannot_run_is_not_asked() {
    let (mut d, e, l) = (db(), env(), log());
    let mut a = Probe::new("a", &l);
    let mut hs: [&mut dyn Hook; 1] = [&mut a];
    let r = hooked(&mut d, &e, &mut chain(&mut hs), "memory_remember", json!({"text":"x","subject":"Not Valid"}));
    assert!(failed(&r).contains("subject must be"));
    assert!(l.borrow().is_empty());
    let r = hooked(&mut d, &e, &mut chain(&mut hs), "memory_item", json!({"key":"n/none"}));
    assert!(failed(&r).contains("No note"));
    assert!(l.borrow().is_empty());
}

#[test]
fn a_plain_hook_can_do_access_control() {
    // before narrows the scope and denies a kind, in_txn runs inside the write, after drops a note, done reports what happened.
    #[derive(Default)]
    struct Limits { seen: Rc<RefCell<Vec<String>>> }
    impl Hook for Limits {
        fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict {
            self.seen.borrow_mut().push(format!("before {} {} {}", cx.principal, op.name, op.targets.first().map_or("", |t| t.subject.as_str())));
            op.scope = Some(Scope { subjects: Some(vec!["ana".into()]), kinds: None, ..Scope::default() });
            if op.targets.iter().any(|t| t.kind == "secret") { Verdict::Deny("no".into()) } else { Verdict::Allow }
        }
        fn in_txn(&mut self, _: &Ctx, op: &Op, _: &mut dyn smriti_memory::Db) -> Result<(), String> { self.seen.borrow_mut().push(format!("in_txn {}", op.name)); Ok(()) }
        fn after(&mut self, _: &Ctx, out: &mut Output) { out.notes.retain(|n| n.key != "hidden") }
        fn done(&mut self, _: &Ctx, o: Outcome) { self.seen.borrow_mut().push(format!("done {o:?}")) }
    }
    let (mut d, e) = (db(), env());
    plain(&mut d, &e, "memory_remember", json!({"text":"ana tea","subject":"ana"}));
    plain(&mut d, &e, "memory_remember", json!({"text":"ben tea","subject":"ben"}));
    let h = Limits::default();
    let seen = h.seen.clone();
    let mut h = h;
    let mut hs: [&mut dyn Hook; 1] = [&mut h];
    let mut c = chain(&mut hs);
    let r = hooked(&mut d, &e, &mut c, "memory_search", json!({"query":"tea"}));
    assert_eq!(ok(&r)["count"], 1, "the hook's scope narrowed the read");
    let r = hooked(&mut d, &e, &mut c, "memory_remember", json!({"text":"mine","subject":"ana"}));
    ok(&r);
    let r = hooked(&mut d, &e, &mut c, "memory_remember", json!({"text":"mine","subject":"ana","kind":"secret"}));
    assert!(failed(&r).contains("Not allowed: no"));
    assert_eq!(*seen.borrow(), ["before p1 memory_search ", "done Effect", "before p1 memory_remember ana", "in_txn memory_remember", "done Effect", "before p1 memory_remember ana"]);
}

#[test]
fn the_example_hooks() {
    let (mut d, e) = (db(), env());
    // redaction masks e-mail and phone numbers on writes (also in batches and updates), leaves dates and ids alone
    assert_eq!(redact("mail ana.k@example.org or call +1 (555) 010-2030, on 2026-12-21, ref a1234567b").0, "mail [email] or call [phone], on 2026-12-21, ref a1234567b");
    assert_eq!(redact("no secrets here, 12345 only").1, 0);
    let sent: Rc<RefCell<Vec<(String, Value)>>> = Rc::new(RefCell::new(Vec::new()));
    let s2 = sent.clone();
    let (mut red, mut note, mut audit) = (RedactWrites, NotifyOnRemember::new("https://hooks.example/notes", move |u, v| { s2.borrow_mut().push((u.into(), v.clone())); Ok(()) }), AuditRows);
    let mut hs: [&mut dyn Hook; 3] = [&mut red, &mut note, &mut audit];
    let mut c = chain(&mut hs);
    let r = hooked(&mut d, &e, &mut c, "memory_remember", json!({"text":"write to bob@example.com or 020 7946 0958","subject":"ana"}));
    let key = ok(&r)["key"].as_str().unwrap().to_string();
    assert_eq!(ok(&plain(&mut d, &e, "memory_item", json!({"key":key})))["text"], "write to [email] or [phone]");
    let r = hooked(&mut d, &e, &mut c, "memory_remember", json!({"notes":[{"text":"a@b.io"},{"text":"fine"}]}));
    let keys: Vec<String> = ok(&r)["keys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().into()).collect();
    assert_eq!(ok(&plain(&mut d, &e, "memory_item", json!({"key":keys[0]})))["text"], "[email]");
    // the webhook heard of both remembered calls (and nothing of a search), without any note text
    hooked(&mut d, &e, &mut c, "memory_search", json!({"query":"fine"}));
    let s = sent.borrow();
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].0, "https://hooks.example/notes");
    assert_eq!(s[0].1["notes"], json!([{"kind":"note","subject":"ana"}]));
    assert!(!s[0].1.to_string().contains("example.com"));
    drop(s);
    // an audit row for each write, in the same transaction
    let rows = d.query("SELECT op, targets FROM smr_hook_audit ORDER BY rowid", &[]).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][0].text(), Some("memory_remember"));
    assert_eq!(rows[0][1].text(), Some("note/ana"));
    // a refused write leaves no audit row: the row is rolled back with it
    struct Refuse;
    impl Hook for Refuse {
        fn in_txn(&mut self, _: &Ctx, _: &Op, _: &mut dyn smriti_memory::Db) -> Result<(), String> { Err("no".into()) }
    }
    let mut refuse = Refuse;
    let mut hs: [&mut dyn Hook; 2] = [&mut audit, &mut refuse];
    assert!(failed(&hooked(&mut d, &e, &mut chain(&mut hs), "memory_remember", json!({"text":"z"}))).contains("no"));
    assert_eq!(d.query("SELECT count(*) FROM smr_hook_audit", &[]).unwrap()[0][0].int(), Some(2));
}

#[test]
fn plan_then_presets_runs_with_fetched_answers() {
    use hooks::{Preset, Presets};
    let (mut d, e) = (db(), env());
    let mut m = Models::none();
    let b = body("memory_remember", json!({"text":"hello ana@example.org","subject":"ana"}));
    let planned = hooks::plan(&mut d, &e, None, Scopes::ALL, &b, &mut m);
    assert_eq!(planned.len(), 1);
    assert_eq!((planned[0].seq, planned[0].name.as_str(), planned[0].targets.len()), (0, "memory_remember", 1));
    assert_eq!(count(&mut d), 0, "planning writes nothing");
    // fetched: change the text
    let mut p = Presets::new(vec![Preset { seq: 0, name: "memory_remember".into(), deny: None, args: Some(json!({"text":"hello [email]","subject":"ana"})), scope: None }], None);
    let mut c = Chain::new("");
    c.push(&mut p);
    let r: Value = serde_json::from_str(&handle_hooked(&mut d, &e, &mut Access::open(Scopes::ALL), &mut c, &b, &mut m).0.unwrap()).unwrap();
    let key = ok(&r)["key"].as_str().unwrap().to_string();
    drop(c);
    assert_eq!(p.finished, vec![(0, Outcome::Effect)]);
    assert_eq!(ok(&plain(&mut d, &e, "memory_item", json!({"key":key})))["text"], "hello [email]");
    // nothing fetched: refused
    let mut p = Presets::new(vec![], None);
    let mut c = Chain::new("");
    c.push(&mut p);
    let r: Value = serde_json::from_str(&handle_hooked(&mut d, &e, &mut Access::open(Scopes::ALL), &mut c, &b, &mut m).0.unwrap()).unwrap();
    assert!(failed(&r).contains("no decision was fetched"));
    let _ = MemoryError("".into());
}
