//! The example add-on, end to end through MCP messages and the hook chain. Synthetic data only.
use serde_json::{Value, json};
use smriti_addon_example::{Journal, install};
use smriti_mcp::access::Access;
use smriti_mcp::hooks::Outcome;
use smriti_mcp::hooks::{Chain, Ctx, Hook, Op, OpSet, Output, Verdict};
use smriti_mcp::{Env, Models, Scopes, handle_hooked_addon};
use smriti_memory::Db;
use smriti_memory::native::Native;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

struct E(Cell<i64>);
impl Env for E {
    fn now_ms(&self) -> i64 { self.0.set(self.0.get() + 1000); self.0.get() }
    fn random(&self, out: &mut [u8]) { out.iter_mut().enumerate().for_each(|(i, b)| *b = i as u8 * 7 + 1) }
}

fn db() -> Native {
    let mut d = Native::in_memory().unwrap();
    smriti_mcp::create(&mut d).unwrap();
    install(&mut d).unwrap();
    d
}

fn send(d: &mut Native, chain: &mut Chain, scopes: Scopes, method: &str, params: Value) -> Value {
    let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
    let (r, _) = handle_hooked_addon(d, &E(Cell::new(1_700_000_000_000)), &mut Access::open(scopes), chain, Some(&mut Journal), &body, &mut Models::none());
    serde_json::from_str(&r.unwrap()).unwrap()
}
fn call(d: &mut Native, chain: &mut Chain, tool: &str, args: Value) -> Value {
    send(d, chain, Scopes::ALL, "tools/call", json!({"name": tool, "arguments": args}))
}

/// A hook that masks the word "secret" in journal text, in what is written and in what is listed, and records the stages it saw.
struct Mask(Rc<RefCell<Vec<String>>>);
impl Hook for Mask {
    fn ops(&self) -> OpSet { OpSet::only(&["journal_add", "journal_list"]) }
    fn before(&mut self, _cx: &mut Ctx, op: &mut Op) -> Verdict {
        self.0.borrow_mut().push(format!("before {}", op.name));
        if let Some(t) = op.args["text"].as_str() {
            if t.contains("forbidden") { return Verdict::Deny("not for the journal".into()) }
            op.args["text"] = json!(t.replace("secret", "[x]"));
        }
        Verdict::Allow
    }
    fn after(&mut self, _cx: &Ctx, out: &mut Output) { out.notes.retain(|n| !n.text.contains("hidden")) }
    fn done(&mut self, _cx: &Ctx, o: Outcome) { self.0.borrow_mut().push(format!("done {o:?}")) }
}

#[test]
fn tools_are_listed_with_their_scope() {
    let mut d = db();
    let mut chain = Chain::new("local");
    let all = send(&mut d, &mut chain, Scopes::ALL, "tools/list", json!({}));
    let names: Vec<&str> = all["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"journal_add") && names.contains(&"journal_list") && names.contains(&"memory_remember"));
    let ro = send(&mut d, &mut chain, Scopes::parse("smriti:read"), "tools/list", json!({}));
    let names: Vec<&str> = ro["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"journal_list") && !names.contains(&"journal_add"));
}

#[test]
fn write_and_read_with_no_hooks() {
    let mut d = db();
    let mut chain = Chain::new("local");
    let r = call(&mut d, &mut chain, "journal_add", json!({"text": "first line", "subject": "ana"}));
    assert_eq!(r["result"]["structuredContent"]["saved"], true, "{r}");
    let l = call(&mut d, &mut chain, "journal_list", json!({}));
    assert_eq!(l["result"]["structuredContent"]["notes"][0]["text"], "first line");
}

#[test]
fn hooks_rewrite_deny_and_filter_the_addon() {
    let (mut d, log) = (db(), Rc::new(RefCell::new(Vec::new())));
    let mut mask = Mask(log.clone());
    let mut chain = Chain::new("local");
    chain.push(&mut mask);
    call(&mut d, &mut chain, "journal_add", json!({"text": "the secret plan"}));
    call(&mut d, &mut chain, "journal_add", json!({"text": "hidden line"}));
    let denied = call(&mut d, &mut chain, "journal_add", json!({"text": "forbidden"}));
    assert_eq!(denied["result"]["isError"], true);
    assert!(denied["result"]["content"][0]["text"].as_str().unwrap().contains("Not allowed: not for the journal"), "{denied}");
    let l = call(&mut d, &mut chain, "journal_list", json!({}));
    let notes = l["result"]["structuredContent"]["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{l}");
    assert_eq!(notes[0]["text"], "the [x] plan");
    // The table holds all rows that were allowed (the hidden one was only trimmed from the reply) and none of the denied one.
    assert_eq!(d.query("SELECT text FROM journal", &[]).unwrap().len(), 2);
    assert!(log.borrow().iter().any(|e| e == "done Effect"));
}

#[test]
fn a_failing_in_txn_hook_rolls_the_addon_write_back() {
    struct Veto;
    impl Hook for Veto {
        fn in_txn(&mut self, _cx: &Ctx, _op: &Op, _db: &mut dyn Db) -> Result<(), String> { Err("audit store is down".into()) }
    }
    let mut d = db();
    let mut v = Veto;
    let mut chain = Chain::new("local");
    chain.push(&mut v);
    let r = call(&mut d, &mut chain, "journal_add", json!({"text": "x"}));
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert_eq!(d.query("SELECT * FROM journal", &[]).unwrap().len(), 0);
}
