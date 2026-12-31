//! Scopes and plain hooks that limit what a call sees or does, with synthetic notes only.
use smriti_memory::native::Native;
use smriti_memory::{Db as _, Embedder, Kind, MemoryError};
use serde_json::{Value, json};
use smriti_mcp::access::{Access, Scope};
use smriti_mcp::hooks::{Chain, Ctx, Hook, Op, Outcome, Output, Verdict};
use smriti_mcp::{Chat, Env, Models, Scopes, handle, handle_hooked, handle_with};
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
    d.exec("CREATE TABLE audit(rid TEXT)", &[]).unwrap();
    d
}
fn body(tool: &str, args: Value) -> String {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string()
}
fn plain(db: &mut Native, e: &E, tool: &str, args: Value) -> Value {
    serde_json::from_str(&handle(db, e, Scopes::ALL, &body(tool, args), &mut Models::none()).0.unwrap()).unwrap()
}
fn ok(v: &Value) -> &Value { assert_eq!(v["result"]["isError"], false, "{v}"); &v["result"]["structuredContent"] }
fn failed(v: &Value) -> String { assert_eq!(v["result"]["isError"], true, "{v}"); v["result"]["content"][0]["text"].as_str().unwrap().to_string() }

/// What the hook saw, shared so the test can read it while the hook is borrowed by the call.
#[derive(Default)]
struct Log {
    before: Vec<(String, String, String, String, String)>, // request id, op, kind, subject, id
    done: Vec<(String, Outcome)>,
    in_txn: Vec<String>,
    after_keys: Vec<String>,
}
/// A plain hook that limits a call: narrows the scope, denies a kind or subject, hides one note id from `after`, can fail its
/// `in_txn`, and writes a row into the same store inside the transaction.
struct Limit {
    log: Rc<RefCell<Log>>,
    deny_kind: Option<&'static str>,
    deny_subject: Option<&'static str>,
    hide: Option<String>,
    fail_in_txn: bool,
    scope: Option<Scope>,
}
impl Limit {
    fn new(log: &Rc<RefCell<Log>>) -> Limit {
        Limit { log: log.clone(), deny_kind: None, deny_subject: None, hide: None, fail_in_txn: false, scope: None }
    }
}
impl Hook for Limit {
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict {
        let mut denied = false;
        for t in &op.targets {
            self.log.borrow_mut().before.push((cx.request_id.clone(), op.name.clone(), t.kind.clone(), t.subject.clone(), t.id.clone()));
            denied |= self.deny_kind == Some(t.kind.as_str()) || self.deny_subject == Some(t.subject.as_str());
        }
        if op.targets.is_empty() {
            self.log.borrow_mut().before.push((cx.request_id.clone(), op.name.clone(), String::new(), String::new(), String::new()));
        }
        if let Some(s) = &self.scope {
            op.scope = Some(match &op.scope { Some(c) => c.narrow(s), None => s.clone() });
        }
        if denied { Verdict::Deny("policy".into()) } else { Verdict::Allow }
    }
    fn in_txn(&mut self, cx: &Ctx, _op: &Op, db: &mut dyn smriti_memory::Db) -> Result<(), String> {
        // The row is written in the same store, inside the same transaction as the note.
        db.exec("INSERT INTO audit(rid) VALUES(?)", &[cx.request_id.as_str().into()]).map_err(|e| e.to_string())?;
        self.log.borrow_mut().in_txn.push(cx.request_id.clone());
        if self.fail_in_txn { Err("refused".into()) } else { Ok(()) }
    }
    fn after(&mut self, _cx: &Ctx, out: &mut Output) {
        for n in &out.notes {
            self.log.borrow_mut().after_keys.push(n.key.clone());
        }
        out.notes.retain(|n| self.hide.as_deref() != Some(n.key.as_str()));
    }
    fn done(&mut self, cx: &Ctx, outcome: Outcome) { self.log.borrow_mut().done.push((cx.request_id.clone(), outcome)) }
}
/// One call through the hook (and through a connection scope, when one is given).
fn with(db: &mut Native, e: &E, h: &mut Limit, tool: &str, args: Value, models: &mut Models) -> Value {
    let mut chain = Chain::new("p");
    chain.push(h);
    serde_json::from_str(&handle_hooked(db, e, &mut Access::open(Scopes::ALL), &mut chain, &body(tool, args), models).0.unwrap()).unwrap()
}
fn scoped(subjects: &[&str]) -> Scope { Scope { subjects: Some(subjects.iter().map(|s| s.to_string()).collect()), kinds: None, ..Scope::default() } }

/// Two subjects write notes that match the same words; `ben`'s match better, so they would rank first.
fn two_people(db: &mut Native, e: &E) -> (String, String) {
    let a = ok(&plain(db, e, "memory_remember", json!({"text":"ana tea order: one pot of tea","subject":"ana"}))).clone();
    let b = ok(&plain(db, e, "memory_remember", json!({"text":"ben tea tea tea tea order, tea for everyone","subject":"ben","kind":"secret"}))).clone();
    plain(db, e, "memory_remember", json!({"text":"ben tea tea tea tea again","subject":"ben"}));
    (a["key"].as_str().unwrap().into(), b["key"].as_str().unwrap().into())
}

#[test]
fn subject_is_written_and_shown() {
    let (mut d, e) = (db(), env());
    let r = plain(&mut d, &e, "memory_remember", json!({"text":"default owner note"}));
    let k = ok(&r)["key"].as_str().unwrap().to_string();
    assert_eq!(ok(&plain(&mut d, &e, "memory_item", json!({"key":k})))["subject"], "me");
    let r = plain(&mut d, &e, "memory_remember", json!({"text":"explicit note","subject":"kid-a"}));
    let k2 = ok(&r)["key"].as_str().unwrap().to_string();
    assert_eq!(ok(&plain(&mut d, &e, "memory_search", json!({"query":"explicit"})))["hits"][0]["subject"], "kid-a");
    // a batch: each note's own subject, else the call's
    let r = plain(&mut d, &e, "memory_remember", json!({"subject":"ana","notes":[{"text":"batch one"},{"text":"batch two","subject":"ben"}]}));
    assert_eq!(ok(&r)["stored"], 2);
    let ex = plain(&mut d, &e, "memory_export", json!({}));
    let subjects: Vec<&str> = ok(&ex)["notes"].as_array().unwrap().iter().map(|n| n["subject"].as_str().unwrap()).collect();
    assert_eq!(subjects, ["me", "kid-a", "ana", "ben"]);
    // an update keeps the note's subject
    let r = plain(&mut d, &e, "memory_update", json!({"key":k2,"text":"explicit note, changed"}));
    let k3 = ok(&r)["key"].as_str().unwrap().to_string();
    assert_eq!(ok(&plain(&mut d, &e, "memory_item", json!({"key":k3})))["subject"], "kid-a");
    // a bad subject is refused
    assert!(failed(&plain(&mut d, &e, "memory_remember", json!({"text":"x","subject":"Not Valid"}))).contains("subject must be"));
    // a note stored by an older version with no subject reads as the person's own
    d.exec("UPDATE smriti_mem_item SET subject = '' WHERE key = ?", &[k.as_str().into()]).unwrap();
    assert_eq!(ok(&plain(&mut d, &e, "memory_item", json!({"key":k})))["subject"], "me");
    let mine = plain(&mut d, &e, "memory_search", json!({"query":"owner","scope":{"subjects":["me"]}}));
    assert_eq!(ok(&mine)["count"], 1);
}

#[test]
fn out_of_scope_notes_are_never_returned_or_counted() {
    let (mut d, e) = (db(), env());
    let (ana, ben) = two_people(&mut d, &e);
    let log = Rc::new(RefCell::new(Log::default()));
    let mut a = Limit::new(&log);
    a.scope = Some(scoped(&["ana"]));
    let mut m = Models::none();
    // search with limit 1: ben's notes would rank first, and must not take the slot
    let r = with(&mut d, &e, &mut a, "memory_search", json!({"query":"tea","limit":1}), &mut m);
    assert_eq!(ok(&r)["count"], 1);
    assert_eq!(ok(&r)["hits"][0]["key"], ana.as_str());
    // item: out of scope looks like a missing note
    assert_eq!(failed(&with(&mut d, &e, &mut a, "memory_item", json!({"key":ben}), &mut m)), "No note with that key");
    assert_eq!(ok(&with(&mut d, &e, &mut a, "memory_item", json!({"key":ana}), &mut m))["subject"], "ana");
    // export: only ana's, and the count is of what is returned
    let r = with(&mut d, &e, &mut a, "memory_export", json!({}), &mut m);
    assert_eq!(ok(&r)["count"], 1);
    assert_eq!(ok(&r)["notes"][0]["key"], ana.as_str());
    // the scope in the call can narrow but never widen
    let r = with(&mut d, &e, &mut a, "memory_search", json!({"query":"tea","scope":{"subjects":["ana","ben"]}}), &mut m);
    assert_eq!(ok(&r)["count"], 1);
    let r = with(&mut d, &e, &mut a, "memory_search", json!({"query":"tea","scope":{"subjects":["ben"]}}), &mut m);
    assert_eq!(ok(&r)["count"], 0);
    // update, forget and write outside the scope are refused as if the note did not exist or by scope
    assert_eq!(failed(&with(&mut d, &e, &mut a, "memory_update", json!({"key":ben,"text":"changed"}), &mut m)), "No note with that key");
    assert_eq!(failed(&with(&mut d, &e, &mut a, "memory_forget", json!({"key":ben}), &mut m)), "No note with that key");
    assert!(failed(&with(&mut d, &e, &mut a, "memory_remember", json!({"text":"x","subject":"ben"}), &mut m)).contains("may not write"));
    // tools that carry no subject are not available to a limited connection
    assert!(failed(&with(&mut d, &e, &mut a, "memory_facts", json!({}), &mut m)).contains("not available"));
    assert!(failed(&with(&mut d, &e, &mut a, "memory_erase", json!({"confirm":"erase everything"}), &mut m)).contains("not available"));
    // ben's notes are all still there
    assert_eq!(ok(&plain(&mut d, &e, "memory_export", json!({})))["count"], 3);
}

#[test]
fn kind_scope_and_empty_scope() {
    let (mut d, e) = (db(), env());
    let (_, ben_secret) = two_people(&mut d, &e);
    let no_secret_only = |d: &mut Native, scope: Value| -> Value { plain(d, &e, "memory_search", json!({"query":"tea","limit":10,"scope":scope})) };
    assert_eq!(ok(&no_secret_only(&mut d, json!({"kinds":["secret"]})))["hits"][0]["key"], ben_secret.as_str());
    assert_eq!(ok(&no_secret_only(&mut d, json!({"kinds":["secret"]})))["count"], 1);
    assert_eq!(ok(&no_secret_only(&mut d, json!({"kinds":["note"],"subjects":["ben"]})))["count"], 1);
    assert_eq!(ok(&no_secret_only(&mut d, json!({"subjects":[]})))["count"], 0, "an empty list matches nothing");
    assert_eq!(ok(&no_secret_only(&mut d, json!({})))["count"], 3, "no lists limit nothing");
    assert!(failed(&no_secret_only(&mut d, json!({"subjects":"ana"}))).contains("scope must be"));
    assert!(failed(&no_secret_only(&mut d, json!({"other":1}))).contains("scope must be"));
}

/// A toy embedder: every note and query is a vector, so the vector leg has to honour the scope too.
struct Toy;
impl Embedder for Toy {
    fn model(&self) -> &str { "toy" }
    fn embed(&mut self, text: &str, _k: Kind) -> Result<Vec<f32>, MemoryError> {
        let mut v = vec![0.0f32; 8];
        for w in text.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
            if ["car", "automobile", "vehicle"].contains(&w) { v[0] += 1.0 }
            if ["tea", "chai"].contains(&w) { v[1] += 1.0 }
        }
        Ok(v)
    }
}
#[test]
fn the_vector_leg_honours_the_scope() {
    let (mut d, e) = (db(), env());
    let mut toy = Toy;
    let mut put = |d: &mut Native, text: &str, subject: &str| {
        let mut m = Models { read: Default::default(), embed: Some(&mut toy), chat: None, dim: 8, brain: false, floor: None, rerank: None };
        let b = body("memory_remember", json!({"text":text,"subject":subject}));
        handle(d, &e, Scopes::ALL, &b, &mut m);
    };
    put(&mut d, "ben drives a car", "ben");
    put(&mut d, "ben has a vehicle too", "ben");
    put(&mut d, "ana has an automobile", "ana");
    let mut m = Models { read: Default::default(), embed: Some(&mut toy), chat: None, dim: 8, brain: false, floor: None, rerank: None };
    let b = body("memory_search", json!({"query":"car","limit":1,"scope":{"subjects":["ana"]}}));
    let r: Value = serde_json::from_str(&handle(&mut d, &e, Scopes::ALL, &b, &mut m).0.unwrap()).unwrap();
    assert_eq!(ok(&r)["vector"], "used");
    assert_eq!(ok(&r)["count"], 1, "{r}");
    assert_eq!(ok(&r)["hits"][0]["subject"], "ana");
}

struct Spy(Rc<RefCell<String>>);
impl Chat for Spy {
    fn model(&self) -> &str { "spy" }
    fn complete(&mut self, m: &Value) -> Result<String, MemoryError> {
        *self.0.borrow_mut() = m.to_string();
        Ok(r#"{"working":"w","answer":null,"cites":[]}"#.into())
    }
}
#[test]
fn answer_never_sees_out_of_scope_or_filtered_notes() {
    let (mut d, e) = (db(), env());
    let (ana, _) = two_people(&mut d, &e);
    let seen = Rc::new(RefCell::new(String::new()));
    let log = Rc::new(RefCell::new(Log::default()));
    // by scope
    let mut a = Limit::new(&log);
    a.scope = Some(scoped(&["ana"]));
    let mut chat = Spy(seen.clone());
    let mut m = Models { read: Default::default(), embed: None, chat: Some(&mut chat), dim: 0, brain: true, floor: None, rerank: None };
    with(&mut d, &e, &mut a, "memory_answer", json!({"question":"what is the tea order"}), &mut m);
    let prompt = seen.borrow().clone();
    assert!(prompt.contains("one pot of tea"), "{prompt}");
    assert!(!prompt.contains("everyone") && !prompt.contains("again"), "{prompt}");
    // by the hook's `after`: it hides ana's note
    seen.borrow_mut().clear();
    let log2 = Rc::new(RefCell::new(Log::default()));
    let mut a = Limit::new(&log2);
    a.hide = Some(ana.clone());
    let mut chat = Spy(seen.clone());
    let mut m = Models { read: Default::default(), embed: None, chat: Some(&mut chat), dim: 0, brain: true, floor: None, rerank: None };
    with(&mut d, &e, &mut a, "memory_answer", json!({"question":"what is the tea order"}), &mut m);
    let prompt = seen.borrow().clone();
    assert!(!prompt.contains("one pot of tea"), "a hidden note reached the model: {prompt}");
    assert!(prompt.contains("everyone"), "{prompt}");
    assert!(log2.borrow().after_keys.contains(&ana), "the hook was asked about each note");
    // export is not routed through the answer hook, but is still scoped
    assert_eq!(log2.borrow().done.last().unwrap().1, Outcome::Effect);
}

#[test]
fn deny_blocks_the_write_and_is_not_done() {
    let (mut d, e) = (db(), env());
    let log = Rc::new(RefCell::new(Log::default()));
    let mut a = Limit::new(&log);
    a.deny_kind = Some("secret");
    let mut m = Models::none();
    let r = with(&mut d, &e, &mut a, "memory_remember", json!({"text":"classified","kind":"secret"}), &mut m);
    assert!(failed(&r).contains("Not allowed: policy"));
    assert_eq!(ok(&plain(&mut d, &e, "memory_export", json!({})))["count"], 0, "nothing was written");
    assert!(log.borrow().done.is_empty(), "a denied call never ran, so `done` is not called for it");
    assert!(log.borrow().in_txn.is_empty());
    // a batch with one refused target writes none of its notes
    let r = with(&mut d, &e, &mut a, "memory_remember", json!({"notes":[{"text":"fine"},{"text":"classified too","kind":"secret"}]}), &mut m);
    assert!(failed(&r).contains("Not allowed"));
    assert_eq!(ok(&plain(&mut d, &e, "memory_export", json!({})))["count"], 0);
    // an allowed kind goes through, is checked with its kind and subject, and ends as an effect
    let r = with(&mut d, &e, &mut a, "memory_remember", json!({"text":"fine","subject":"ana"}), &mut m);
    let key = ok(&r)["key"].as_str().unwrap().to_string();
    let l = log.borrow();
    let c = l.before.last().unwrap();
    assert_eq!((c.1.as_str(), c.2.as_str(), c.3.as_str(), c.4.as_str()), ("memory_remember", "note", "ana", ""));
    assert_eq!(l.done.last().unwrap().1, Outcome::Effect);
    drop(l);
    // a read of a note is checked with that note's own kind and subject
    with(&mut d, &e, &mut a, "memory_item", json!({"key":key}), &mut m);
    let l = log.borrow();
    let c = l.before.last().unwrap();
    assert_eq!((c.1.as_str(), c.2.as_str(), c.3.as_str(), c.4.as_str()), ("memory_item", "note", "ana", key.as_str()));
}

#[test]
fn deny_by_subject_blocks_update_and_forget() {
    let (mut d, e) = (db(), env());
    let (_, ben) = two_people(&mut d, &e);
    let log = Rc::new(RefCell::new(Log::default()));
    let mut a = Limit::new(&log);
    a.deny_subject = Some("ben");
    let mut m = Models::none();
    assert!(failed(&with(&mut d, &e, &mut a, "memory_update", json!({"key":ben,"text":"changed"}), &mut m)).contains("Not allowed"));
    assert!(failed(&with(&mut d, &e, &mut a, "memory_forget", json!({"key":ben}), &mut m)).contains("Not allowed"));
    assert_eq!(ok(&plain(&mut d, &e, "memory_item", json!({"key":ben})))["state"], "live");
}

#[test]
fn done_is_no_effect_on_failure_and_a_failed_in_txn_undoes_the_write() {
    let (mut d, e) = (db(), env());
    let r = plain(&mut d, &e, "memory_remember", json!({"text":"to be forgotten"}));
    let key = ok(&r)["key"].as_str().unwrap().to_string();
    plain(&mut d, &e, "memory_forget", json!({"key":key}));
    let log = Rc::new(RefCell::new(Log::default()));
    let mut a = Limit::new(&log);
    let mut m = Models::none();
    // allowed, then the tool fails (a forgotten note cannot be updated): done says no effect
    let r = with(&mut d, &e, &mut a, "memory_update", json!({"key":key,"text":"again"}), &mut m);
    assert!(failed(&r).contains("Only a live note"));
    assert_eq!(log.borrow().done.last().unwrap().1, Outcome::NoEffect);
    assert_eq!(log.borrow().in_txn.len(), 0, "no in_txn when the write failed");
    // the hook failing inside the transaction undoes the note and its row, and done says no effect
    let mut a = Limit::new(&log);
    a.fail_in_txn = true;
    let before = ok(&plain(&mut d, &e, "memory_export", json!({})))["count"].as_i64().unwrap();
    let r = with(&mut d, &e, &mut a, "memory_remember", json!({"text":"audited note"}), &mut m);
    assert!(failed(&r).contains("refused"));
    assert_eq!(ok(&plain(&mut d, &e, "memory_export", json!({})))["count"].as_i64().unwrap(), before, "the note was rolled back");
    let rows = d.query("SELECT count(*) FROM audit", &[]).unwrap();
    assert_eq!(rows[0][0].int(), Some(0), "the row was rolled back with it");
    assert_eq!(log.borrow().done.last().unwrap().1, Outcome::NoEffect);
    // and when it passes, the note and the row are committed together, once per request id
    let mut a = Limit::new(&log);
    let r = with(&mut d, &e, &mut a, "memory_remember", json!({"text":"audited note"}), &mut m);
    ok(&r);
    let rows = d.query("SELECT count(*) FROM audit", &[]).unwrap();
    assert_eq!(rows[0][0].int(), Some(1));
    assert_eq!(log.borrow().done.last().unwrap().1, Outcome::Effect);
    let (rid, _) = log.borrow().done.last().unwrap().clone();
    assert_eq!(log.borrow().in_txn.last().unwrap(), &rid);
}

#[test]
fn a_hook_can_refuse_every_call_of_a_principal() {
    struct Refuse;
    impl Hook for Refuse {
        fn before(&mut self, cx: &mut Ctx, _: &mut Op) -> Verdict { if cx.principal == "stranger" { Verdict::Deny("unknown principal".into()) } else { Verdict::Allow } }
    }
    let (mut d, e) = (db(), env());
    let mut h = Refuse;
    let mut c = Chain::new("stranger");
    c.push(&mut h);
    let r: Value = serde_json::from_str(&handle_hooked(&mut d, &e, &mut Access::open(Scopes::ALL), &mut c, &body("memory_search", json!({"query":"x"})), &mut Models::none()).0.unwrap()).unwrap();
    assert!(failed(&r).contains("unknown principal"));
}

#[test]
fn without_hooks_it_is_the_same_as_before() {
    // The same calls through `handle` and through `handle_with` + `Access::open` give the same replies and the same store.
    let run = |open: bool| -> Vec<String> {
        let (mut d, e) = (db(), env());
        let mut out = Vec::new();
        let calls = [
            ("memory_remember", json!({"text":"Asha prefers green tea"})),
            ("memory_remember", json!({"notes":[{"text":"second tea note"},{"text":"third"}]})),
            ("memory_search", json!({"query":"tea"})),
            ("memory_export", json!({})),
        ];
        for (t, a) in calls {
            let b = body(t, a);
            let r = if open { handle_with(&mut d, &e, &mut Access::open(Scopes::ALL), &b, &mut Models::none()).0 } else { handle(&mut d, &e, Scopes::ALL, &b, &mut Models::none()).0 };
            out.push(r.unwrap());
        }
        out
    };
    assert_eq!(run(true), run(false));
}

/// One call on a connection that carries its own scope, with no hooks.
fn limited(db: &mut Native, e: &E, a: &mut Access, tool: &str, args: Value, models: &mut Models) -> Value {
    serde_json::from_str(&smriti_mcp::handle_with(db, e, a, &body(tool, args), models).0.unwrap()).unwrap()
}

#[test]
fn snippets_never_leak_out_of_scope_text() {
    let (mut d, e) = (db(), env());
    let filler = "A long sentence about nothing at all that pads the note. ".repeat(12);
    plain(&mut d, &e, "memory_remember", json!({"text":format!("{filler}Ana drinks jasmine tea every morning. {filler}"),"subject":"ana"}));
    plain(&mut d, &e, "memory_remember", json!({"text":format!("{filler}Ben hides the vault code under the teapot, tea tea tea. {filler}"),"subject":"ben","kind":"secret"}));
    let mut a = Access::open(Scopes::ALL);
    a.scope = Some(scoped(&["ana"]));
    let mut m = Models::none();
    // asked per call, and as the host default: both are cut from in-scope hits only
    for (args, default_snippets) in [(json!({"query":"tea","limit":10,"mode":"snippets"}), false), (json!({"query":"tea","limit":10}), true)] {
        if default_snippets { m.read.search_mode = smriti_mcp::cheap::Mode::Snippets }
        let r = limited(&mut d, &e, &mut a, "memory_search", args, &mut m);
        let text = ok(&r).to_string();
        assert_eq!(ok(&r)["count"], 1, "{text}");
        assert!(text.contains("jasmine"), "{text}");
        assert!(!text.contains("vault") && !text.contains("teapot") && !text.contains("Ben"), "out-of-scope text in a snippet: {text}");
        assert_eq!(ok(&r)["hits"][0]["snippet"], true);
        assert!(ok(&r)["cost"]["chars_saved"].as_u64().unwrap() > 0);
    }
}

/// Every tool, on a connection limited to `ana`: `ben`'s records are never read or changed.
#[test]
fn no_tool_reads_or_changes_another_owners_record() {
    let (mut d, e) = (db(), env());
    let (ana, ben) = two_people(&mut d, &e);
    let dump = |d: &mut Native| {
        let rows = d.query("SELECT key, subject, body, state FROM smriti_mem_item WHERE subject = 'ben' ORDER BY id", &[]).unwrap();
        format!("{rows:?}")
    };
    let before = dump(&mut d);
    let mut models = Models::none();
    let mut a = Access::open(Scopes::ALL);
    a.scope = Some(scoped(&["ana"]));
    let reads = [("memory_search", json!({"query":"tea"})), ("memory_export", json!({})), ("memory_item", json!({"key":ana}))];
    for (tool, args) in reads {
        let r = limited(&mut d, &e, &mut a, tool, args, &mut models);
        assert!(!ok(&r).to_string().contains("ben"), "{tool}: {r}");
    }
    let refused = [
        ("memory_item", json!({"key":ben})), ("memory_update", json!({"key":ben,"text":"changed"})), ("memory_forget", json!({"key":ben})),
        ("memory_remember", json!({"text":"planted","subject":"ben"})), ("memory_pages", json!({})), ("memory_people", json!({})),
        ("memory_facts", json!({})), ("memory_resolve", json!({"id":1,"side":"a"})), ("memory_person", json!({"action":"remove","person":"ben"})),
        ("memory_import_chat", json!({"text":"15/03/2026, 9:00 am - Ben: hi"})), ("memory_erase", json!({"confirm":"erase everything"})),
    ];
    for (tool, args) in refused {
        failed(&limited(&mut d, &e, &mut a, tool, args, &mut models));
    }
    assert_eq!(dump(&mut d), before);
}

/// With the brain on, another subject's note keeps its subject on every record and derives nothing under the owner.
#[test]
fn another_subjects_note_derives_nothing_under_the_owner() {
    let (mut d, e) = (db(), env());
    let mut models = Models { brain: true, ..Models::none() };
    let mut a = Access::open(Scopes::ALL);
    let r = limited(&mut d, &e, &mut a, "memory_remember", json!({"text":"Ben met Nirmala at the market. Nirmala likes mangoes.","subject":"ben"}), &mut models);
    let key = ok(&r)["key"].as_str().unwrap().to_string();
    ok(&limited(&mut d, &e, &mut a, "memory_update", json!({"key":key,"text":"Ben met Nirmala at the park. Nirmala likes plums."}), &mut models));
    for i in 0..40 {
        smriti_mcp::brain_step(&mut d, 1_800_000_000_000 + i, None).unwrap();
    }
    let count = |d: &mut Native, q: &str| d.query(q, &[]).unwrap()[0][0].int().unwrap();
    assert_eq!(count(&mut d, "SELECT COUNT(*) FROM smriti_mem_event WHERE subject = 'ben'"), 2);
    assert_eq!(count(&mut d, "SELECT COUNT(*) FROM smriti_mem_event WHERE subject <> 'ben'"), 0);
    assert_eq!(count(&mut d, "SELECT COUNT(*) FROM smr_triage"), 0);
    assert_eq!(count(&mut d, "SELECT COUNT(*) FROM smr_page WHERE compiled LIKE '%Nirmala%' OR compiled LIKE '%Ben %'"), 0);
}
