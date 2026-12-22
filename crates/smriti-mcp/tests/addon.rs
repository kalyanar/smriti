//! An add-on crate's own operations under the hook chain (`Chain::run_op`, `handle_hooked_addon`), with synthetic data only.
use serde_json::{Value, json};
use smriti_mcp::access::Access;
use smriti_mcp::hooks::Outcome;
use smriti_mcp::hooks::{Chain, Ctx, FailPolicy, Hook, Op, OpDesc, OpKind, OpSet, Output, Verdict};
use smriti_mcp::{AddOn, AddOnTool, Env, Models, Scopes, handle_hooked_addon};
use smriti_memory::native::Native;
use smriti_memory::{Db, MemoryError};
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
    d.exec("CREATE TABLE IF NOT EXISTS extra(v TEXT)", &[]).unwrap();
    d
}
fn rows(d: &mut Native, table: &str) -> usize { d.query(&format!("SELECT * FROM {table}"), &[]).map(|r| r.len()).unwrap_or(0) }

type Log = Rc<RefCell<Vec<String>>>;
struct Probe {
    log: Log,
    ops: OpSet,
    deny: Option<&'static str>,
    fail: Option<&'static str>,
    policy: FailPolicy,
    audit: bool,
    txn_err: Option<&'static str>,
    redact: bool,
}
impl Probe {
    fn new(log: &Log) -> Probe { Probe { log: log.clone(), ops: OpSet::ALL, deny: None, fail: None, policy: FailPolicy::Closed, audit: false, txn_err: None, redact: false } }
}
impl Hook for Probe {
    fn ops(&self) -> OpSet { self.ops.clone() }
    fn failure(&self) -> FailPolicy { self.policy }
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict {
        self.log.borrow_mut().push(format!("before {} {}", op.name, cx.principal));
        if let Some(f) = self.fail { return Verdict::Fail(f.into()) }
        match self.deny { Some(r) => Verdict::Deny(r.into()), None => Verdict::Allow }
    }
    fn in_txn(&mut self, cx: &Ctx, op: &Op, db: &mut dyn Db) -> Result<(), String> {
        if self.audit {
            db.exec("CREATE TABLE IF NOT EXISTS audit(request_id TEXT, op TEXT)", &[]).map_err(|e| e.to_string())?;
            db.exec("INSERT INTO audit(request_id, op) VALUES(?, ?)", &[cx.request_id.as_str().into(), op.name.as_str().into()]).map_err(|e| e.to_string())?;
        }
        self.txn_err.map_or(Ok(()), |e| Err(e.into()))
    }
    fn after(&mut self, _cx: &Ctx, out: &mut Output) {
        if self.redact { for n in &mut out.notes { n.text = n.text.replace("secret", "[x]") } }
    }
    fn done(&mut self, _cx: &Ctx, outcome: Outcome) { self.log.borrow_mut().push(format!("done {outcome:?}")) }
    fn error(&mut self, _cx: &Ctx, err: &str) { self.log.borrow_mut().push(format!("error {err}")) }
}

fn write_op(d: &mut Native, e: &E, chain: &mut Chain, name: &str) -> Result<Value, MemoryError> {
    chain.run_op(d, e, OpDesc::new(name, OpKind::Write, json!({"v":"one"})), |tx, op| {
        tx.exec("INSERT INTO extra(v) VALUES(?)", &[op.args["v"].as_str().unwrap().into()])?;
        Ok(json!({"ok":true}))
    })
}

#[test]
fn an_addon_op_denied_in_before_never_runs() {
    let (mut d, e, log) = (db(), env(), Log::default());
    let mut p = Probe::new(&log);
    p.deny = Some("no");
    let mut chain = Chain::new("alice");
    chain.push(&mut p);
    let r = write_op(&mut d, &e, &mut chain, "x_note");
    assert_eq!(r.unwrap_err().to_string(), "Not allowed: no");
    assert_eq!(rows(&mut d, "extra"), 0);
    assert_eq!(*log.borrow(), vec!["before x_note alice".to_string()]);
}

#[test]
fn an_in_txn_audit_row_lives_and_dies_with_the_write() {
    let (mut d, e, log) = (db(), env(), Log::default());
    let mut p = Probe::new(&log);
    p.audit = true;
    {
        let mut chain = Chain::new("alice");
        chain.push(&mut p);
        write_op(&mut d, &e, &mut chain, "x_note").unwrap();
    }
    assert_eq!((rows(&mut d, "extra"), rows(&mut d, "audit")), (1, 1));
    assert_eq!(log.borrow().last().unwrap(), "done Effect");
    // A fail-closed in_txn error undoes the write and the audit row; the hook hears error, then done(NoEffect).
    p.txn_err = Some("disk full");
    {
        let mut chain = Chain::new("alice");
        chain.push(&mut p);
        let e2 = write_op(&mut d, &e, &mut chain, "x_note").unwrap_err();
        assert_eq!(e2.to_string(), "disk full");
    }
    assert_eq!((rows(&mut d, "extra"), rows(&mut d, "audit")), (1, 1));
    let l = log.borrow();
    assert_eq!(&l[l.len() - 2..], ["error disk full".to_string(), "done NoEffect".to_string()]);
}

#[test]
fn after_redacts_the_notes_of_an_addon_read() {
    let (mut d, e, log) = (db(), env(), Log::default());
    let mut p = Probe::new(&log);
    p.redact = true;
    let mut chain = Chain::new("alice");
    chain.push(&mut p);
    let v = chain
        .run_op(&mut d, &e, OpDesc::new("x_list", OpKind::Read, json!({})), |_, _| {
            Ok(json!({"count":1,"notes":[{"key":"k1","kind":"fact","subject":"s","text":"a secret here"}]}))
        })
        .unwrap();
    assert_eq!(v["notes"][0]["text"], "a [x] here");
    assert_eq!(v["count"], 1);
}

#[test]
fn fail_policy_closed_refuses_and_open_goes_on() {
    let (mut d, e, log) = (db(), env(), Log::default());
    let mut p = Probe::new(&log);
    p.fail = Some("unreachable");
    {
        let mut chain = Chain::new("alice");
        chain.push(&mut p);
        assert_eq!(write_op(&mut d, &e, &mut chain, "x_note").unwrap_err().to_string(), "Not allowed: unreachable");
    }
    assert_eq!(rows(&mut d, "extra"), 0);
    p.policy = FailPolicy::Open;
    {
        let mut chain = Chain::new("alice");
        chain.push(&mut p);
        write_op(&mut d, &e, &mut chain, "x_note").unwrap();
    }
    assert_eq!(rows(&mut d, "extra"), 1);
}

#[test]
fn an_opset_filters_addon_ops_by_name_and_by_kind() {
    let (mut d, e, log) = (db(), env(), Log::default());
    let mut p = Probe::new(&log);
    p.deny = Some("no");
    p.ops = OpSet::only(&["x_other"]);
    {
        let mut chain = Chain::new("alice");
        chain.push(&mut p);
        write_op(&mut d, &e, &mut chain, "x_note").unwrap(); // not named: the hook is never asked
        assert!(write_op(&mut d, &e, &mut chain, "x_other").is_err());
    }
    assert_eq!(rows(&mut d, "extra"), 1);
    // The "writes" group follows the kind the add-on declares, not the name.
    p.ops = OpSet::only(&["writes"]);
    let mut chain = Chain::new("alice");
    chain.push(&mut p);
    assert!(write_op(&mut d, &e, &mut chain, "x_note").is_err());
    let r = chain.run_op(&mut d, &e, OpDesc::new("x_note", OpKind::Read, json!({})), |_, _| Ok(json!({"read":true})));
    assert_eq!(r.unwrap()["read"], true);
}

#[test]
fn a_hook_may_not_change_what_an_addon_call_is_about() {
    struct Retarget;
    impl Hook for Retarget {
        fn before(&mut self, _: &mut Ctx, op: &mut Op) -> Verdict {
            op.targets.push(smriti_mcp::hooks::OwnedTarget { kind: "k".into(), subject: "s".into(), id: "".into() });
            Verdict::Allow
        }
    }
    let (mut d, e) = (db(), env());
    let mut h = Retarget;
    let mut chain = Chain::new("alice");
    chain.push(&mut h);
    assert!(write_op(&mut d, &e, &mut chain, "x_note").unwrap_err().to_string().contains("what the call is about"));
    assert_eq!(rows(&mut d, "extra"), 0);
}

struct Tools;
impl AddOn for Tools {
    fn tools(&self) -> Vec<AddOnTool> {
        vec![AddOnTool { name: "x_note".into(), description: "Write a row".into(), input_schema: json!({"type":"object"}), kind: OpKind::Write }]
    }
    fn call(&mut self, _name: &str, op: &Op, db: &mut dyn Db) -> Result<Value, MemoryError> {
        db.exec("INSERT INTO extra(v) VALUES(?)", &[op.args["v"].as_str().unwrap_or("?").into()])?;
        Ok(json!({"saved":true}))
    }
}

#[test]
fn addon_tools_are_listed_and_called_through_the_chain() {
    let (mut d, e, log) = (db(), env(), Log::default());
    let mut p = Probe::new(&log);
    p.audit = true;
    let mut chain = Chain::new("local");
    chain.push(&mut p);
    let mut a = Tools;
    let send = |d: &mut Native, chain: &mut Chain, a: &mut Tools, scopes: Scopes, m: Value| -> Value {
        let (r, _) = handle_hooked_addon(d, &e, &mut Access::open(scopes), chain, Some(a), &m.to_string(), &mut Models::none());
        serde_json::from_str(&r.unwrap()).unwrap()
    };
    let l = send(&mut d, &mut chain, &mut a, Scopes::ALL, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
    assert!(l["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "x_note"));
    let call = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"x_note","arguments":{"v":"hi"}}});
    let r = send(&mut d, &mut chain, &mut a, Scopes::ALL, call.clone());
    assert_eq!(r["result"]["structuredContent"]["saved"], true, "{r}");
    assert_eq!((rows(&mut d, "extra"), rows(&mut d, "audit")), (1, 1));
    // A read-only sign-in neither sees nor may call it.
    let l = send(&mut d, &mut chain, &mut a, Scopes::parse("smriti:read"), json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
    assert!(!l["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "x_note"));
    assert_eq!(send(&mut d, &mut chain, &mut a, Scopes::parse("smriti:read"), call)["result"]["isError"], true);
}
