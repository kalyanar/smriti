//! The authorizer port, with a stub authorizer and synthetic notes only.
use smriti_memory::native::Native;
use smriti_memory::{Db as _, Embedder, Kind, MemoryError};
use serde_json::{Value, json};
use smriti_mcp::authz::{Access, Authorizer, Asked, Decided, Decision, Outcome, Planned, Scope, Target};
use smriti_mcp::{Chat, Env, Models, Scopes, handle, handle_with};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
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
    d.exec("CREATE TABLE charge(rid TEXT)", &[]).unwrap();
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

/// What the stub saw, shared so the test can read it while the stub is borrowed by the call.
#[derive(Default)]
struct Log {
    checks: Vec<(String, String, String, String, String)>, // request id, action, kind, subject, id
    settled: Vec<(String, Outcome)>,
    commits: Vec<String>,
    asked_results: Vec<String>,
}
/// Denies a kind, hides one note id from `allow_result`, can fail its `commit`, and charges a counter inside the transaction.
struct Stub {
    log: Rc<RefCell<Log>>,
    deny_kind: Option<&'static str>,
    deny_subject: Option<&'static str>,
    hide: Option<String>,
    fail_commit: bool,
    scope: Scope,
}
impl Stub {
    fn new(log: &Rc<RefCell<Log>>) -> Stub {
        Stub { log: log.clone(), deny_kind: None, deny_subject: None, hide: None, fail_commit: false, scope: Scope::default() }
    }
}
impl Authorizer for Stub {
    fn scope(&mut self, _principal: &str) -> Result<Scope, String> { Ok(self.scope.clone()) }
    fn check(&mut self, rid: &str, action: &str, t: &Target) -> Decision {
        self.log.borrow_mut().checks.push((rid.into(), action.into(), t.kind.into(), t.subject.into(), t.id.into()));
        if self.deny_kind == Some(t.kind) || self.deny_subject == Some(t.subject) { Decision::Deny("policy".into()) } else { Decision::Allow }
    }
    fn commit(&mut self, rid: &str, _action: &str, _t: &Target, db: &mut dyn smriti_memory::Db) -> Result<(), String> {
        // The charge is a row in the same store, written inside the same transaction as the note.
        db.exec("INSERT INTO charge(rid) VALUES(?)", &[rid.into()]).map_err(|e| e.to_string())?;
        self.log.borrow_mut().commits.push(rid.into());
        if self.fail_commit { Err("charge refused".into()) } else { Ok(()) }
    }
    fn settle(&mut self, rid: &str, outcome: Outcome) { self.log.borrow_mut().settled.push((rid.into(), outcome)) }
    fn allow_result(&mut self, _rid: &str, _action: &str, t: &Target) -> bool {
        self.log.borrow_mut().asked_results.push(t.id.into());
        self.hide.as_deref() != Some(t.id)
    }
}
fn with(db: &mut Native, e: &E, a: &mut Access, tool: &str, args: Value, models: &mut Models) -> Value {
    serde_json::from_str(&handle_with(db, e, a, &body(tool, args), models).0.unwrap()).unwrap()
}
fn scoped(subjects: &[&str]) -> Scope { Scope { subjects: Some(subjects.iter().map(|s| s.to_string()).collect()), kinds: None } }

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
    let mut stub = Stub::new(&log);
    stub.scope = scoped(&["ana"]);
    let mut a = Access::connect(Scopes::ALL, "principal-1", &mut stub).unwrap();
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
        let mut m = Models { embed: Some(&mut toy), chat: None, dim: 8, brain: false, floor: None };
        let b = body("memory_remember", json!({"text":text,"subject":subject}));
        handle(d, &e, Scopes::ALL, &b, &mut m);
    };
    put(&mut d, "ben drives a car", "ben");
    put(&mut d, "ben has a vehicle too", "ben");
    put(&mut d, "ana has an automobile", "ana");
    let mut m = Models { embed: Some(&mut toy), chat: None, dim: 8, brain: false, floor: None };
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
fn answer_never_sees_out_of_scope_or_refused_notes() {
    let (mut d, e) = (db(), env());
    let (ana, _) = two_people(&mut d, &e);
    let seen = Rc::new(RefCell::new(String::new()));
    let log = Rc::new(RefCell::new(Log::default()));
    // by scope
    let mut stub = Stub::new(&log);
    stub.scope = scoped(&["ana"]);
    let mut a = Access::connect(Scopes::ALL, "p", &mut stub).unwrap();
    let mut chat = Spy(seen.clone());
    let mut m = Models { embed: None, chat: Some(&mut chat), dim: 0, brain: true, floor: None };
    with(&mut d, &e, &mut a, "memory_answer", json!({"question":"what is the tea order"}), &mut m);
    let prompt = seen.borrow().clone();
    assert!(prompt.contains("one pot of tea"), "{prompt}");
    assert!(!prompt.contains("everyone") && !prompt.contains("again"), "{prompt}");
    // by the per-result hook: the authorizer hides ana's note
    seen.borrow_mut().clear();
    let log2 = Rc::new(RefCell::new(Log::default()));
    let mut stub = Stub::new(&log2);
    stub.hide = Some(ana.clone());
    let mut a = Access::connect(Scopes::ALL, "p", &mut stub).unwrap();
    let mut chat = Spy(seen.clone());
    let mut m = Models { embed: None, chat: Some(&mut chat), dim: 0, brain: true, floor: None };
    with(&mut d, &e, &mut a, "memory_answer", json!({"question":"what is the tea order"}), &mut m);
    let prompt = seen.borrow().clone();
    assert!(!prompt.contains("one pot of tea"), "a hidden note reached the model: {prompt}");
    assert!(prompt.contains("everyone"), "{prompt}");
    assert!(log2.borrow().asked_results.contains(&ana), "the hook was asked about each note");
    // export is not routed through the answer hook, but is still scoped
    assert_eq!(log2.borrow().settled.last().unwrap().1, Outcome::Effect);
}

#[test]
fn deny_blocks_the_write_and_is_not_settled() {
    let (mut d, e) = (db(), env());
    let log = Rc::new(RefCell::new(Log::default()));
    let mut stub = Stub::new(&log);
    stub.deny_kind = Some("secret");
    let mut a = Access::connect(Scopes::ALL, "p", &mut stub).unwrap();
    let mut m = Models::none();
    let r = with(&mut d, &e, &mut a, "memory_remember", json!({"text":"classified","kind":"secret"}), &mut m);
    assert!(failed(&r).contains("Not allowed: policy"));
    assert_eq!(ok(&plain(&mut d, &e, "memory_export", json!({})))["count"], 0, "nothing was written");
    assert!(log.borrow().settled.is_empty(), "a denied call was never charged, so nothing is settled");
    assert!(log.borrow().commits.is_empty());
    // a batch with one refused target writes none of its notes
    let r = with(&mut d, &e, &mut a, "memory_remember", json!({"notes":[{"text":"fine"},{"text":"classified too","kind":"secret"}]}), &mut m);
    assert!(failed(&r).contains("Not allowed"));
    assert_eq!(ok(&plain(&mut d, &e, "memory_export", json!({})))["count"], 0);
    // an allowed kind goes through, is checked with its kind and subject, and settles as an effect
    let r = with(&mut d, &e, &mut a, "memory_remember", json!({"text":"fine","subject":"ana"}), &mut m);
    let key = ok(&r)["key"].as_str().unwrap().to_string();
    let l = log.borrow();
    let c = l.checks.last().unwrap();
    assert_eq!((c.1.as_str(), c.2.as_str(), c.3.as_str(), c.4.as_str()), ("memory_remember", "note", "ana", ""));
    assert_eq!(l.settled.last().unwrap().1, Outcome::Effect);
    drop(l);
    // a read of a note is checked with that note's own kind and subject
    with(&mut d, &e, &mut a, "memory_item", json!({"key":key}), &mut m);
    let l = log.borrow();
    let c = l.checks.last().unwrap();
    assert_eq!((c.1.as_str(), c.2.as_str(), c.3.as_str(), c.4.as_str()), ("memory_item", "note", "ana", key.as_str()));
}

#[test]
fn deny_by_subject_blocks_update_and_forget() {
    let (mut d, e) = (db(), env());
    let (_, ben) = two_people(&mut d, &e);
    let log = Rc::new(RefCell::new(Log::default()));
    let mut stub = Stub::new(&log);
    stub.deny_subject = Some("ben");
    let mut a = Access::connect(Scopes::ALL, "p", &mut stub).unwrap();
    let mut m = Models::none();
    assert!(failed(&with(&mut d, &e, &mut a, "memory_update", json!({"key":ben,"text":"changed"}), &mut m)).contains("Not allowed"));
    assert!(failed(&with(&mut d, &e, &mut a, "memory_forget", json!({"key":ben}), &mut m)).contains("Not allowed"));
    assert_eq!(ok(&plain(&mut d, &e, "memory_item", json!({"key":ben})))["state"], "live");
}

#[test]
fn settle_is_no_effect_on_failure_and_a_failed_commit_undoes_the_write() {
    let (mut d, e) = (db(), env());
    let r = plain(&mut d, &e, "memory_remember", json!({"text":"to be forgotten"}));
    let key = ok(&r)["key"].as_str().unwrap().to_string();
    plain(&mut d, &e, "memory_forget", json!({"key":key}));
    let log = Rc::new(RefCell::new(Log::default()));
    let mut stub = Stub::new(&log);
    let mut a = Access::connect(Scopes::ALL, "p", &mut stub).unwrap();
    let mut m = Models::none();
    // checked and allowed, then the tool fails (a forgotten note cannot be updated): released
    let r = with(&mut d, &e, &mut a, "memory_update", json!({"key":key,"text":"again"}), &mut m);
    assert!(failed(&r).contains("Only a live note"));
    assert_eq!(log.borrow().settled.last().unwrap().1, Outcome::NoEffect);
    assert_eq!(log.borrow().commits.len(), 0, "no commit when the write failed");
    drop(a);
    // the charge failing inside the transaction undoes the note and the charge row, and releases
    let mut stub = Stub::new(&log);
    stub.fail_commit = true;
    let mut a = Access::connect(Scopes::ALL, "p", &mut stub).unwrap();
    let before = ok(&plain(&mut d, &e, "memory_export", json!({})))["count"].as_i64().unwrap();
    let r = with(&mut d, &e, &mut a, "memory_remember", json!({"text":"charged note"}), &mut m);
    assert!(failed(&r).contains("charge refused"));
    assert_eq!(ok(&plain(&mut d, &e, "memory_export", json!({})))["count"].as_i64().unwrap(), before, "the note was rolled back");
    let rows = d.query("SELECT count(*) FROM charge", &[]).unwrap();
    assert_eq!(rows[0][0].int(), Some(0), "the charge was rolled back with it");
    assert_eq!(log.borrow().settled.last().unwrap().1, Outcome::NoEffect);
    drop(a);
    // and when it passes, the note and the charge are committed together, once per request id
    let mut stub = Stub::new(&log);
    let mut a = Access::connect(Scopes::ALL, "p", &mut stub).unwrap();
    let r = with(&mut d, &e, &mut a, "memory_remember", json!({"text":"charged note"}), &mut m);
    ok(&r);
    let rows = d.query("SELECT count(*) FROM charge", &[]).unwrap();
    assert_eq!(rows[0][0].int(), Some(1));
    assert_eq!(log.borrow().settled.last().unwrap().1, Outcome::Effect);
    let (rid, _) = log.borrow().settled.last().unwrap().clone();
    assert_eq!(log.borrow().commits.last().unwrap(), &rid);
}

#[test]
fn a_refused_connection_and_a_plain_one() {
    struct Refuse;
    impl Authorizer for Refuse {
        fn scope(&mut self, _: &str) -> Result<Scope, String> { Err("unknown principal".into()) }
        fn check(&mut self, _: &str, _: &str, _: &Target) -> Decision { Decision::Allow }
        fn settle(&mut self, _: &str, _: Outcome) {}
        fn allow_result(&mut self, _: &str, _: &str, _: &Target) -> bool { true }
    }
    assert_eq!(Access::connect(Scopes::ALL, "p", &mut Refuse).err().as_deref(), Some("unknown principal"));
}

#[test]
fn without_an_authorizer_it_is_the_same_as_before() {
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

#[test]
fn plan_then_decided_runs_with_fetched_answers() {
    let (mut d, e) = (db(), env());
    let mut m = Models::none();
    let b = body("memory_remember", json!({"subject":"ana","notes":[{"text":"one"},{"text":"two","kind":"secret"}]}));
    let asked = smriti_mcp::authz::plan(&mut d, &e, None, Scopes::ALL, &b, &mut m);
    assert_eq!(asked, vec![
        Asked { action: "memory_remember".into(), kind: "note".into(), subject: "ana".into(), id: "".into() },
        Asked { action: "memory_remember".into(), kind: "secret".into(), subject: "ana".into(), id: "".into() },
    ]);
    assert_eq!(ok(&plain(&mut d, &e, "memory_export", json!({})))["count"], 0, "planning writes nothing");
    let answers = |second: Decision| -> Vec<Planned> {
        asked.iter().enumerate().map(|(i, a)| Planned { request_id: "ext-1".into(), action: a.action.clone(), kind: a.kind.clone(), subject: a.subject.clone(), id: a.id.clone(), decision: if i == 1 { second.clone() } else { Decision::Allow } }).collect()
    };
    // one target denied: nothing written, nothing to settle for the denied one, the allowed one is released
    let mut dec = Decided::new(answers(Decision::Deny("no".into())), None);
    let r = with(&mut d, &e, &mut Access { scopes: Scopes::ALL, scope: None, authorizer: Some(&mut dec) }, "memory_remember", json!({"subject":"ana","notes":[{"text":"one"},{"text":"two","kind":"secret"}]}), &mut m);
    assert!(failed(&r).contains("Not allowed"));
    assert_eq!(dec.settled, vec![("ext-1".to_string(), Outcome::NoEffect)]);
    assert_eq!(ok(&plain(&mut d, &e, "memory_export", json!({})))["count"], 0);
    // all allowed: written, settled as an effect
    let mut dec = Decided::new(answers(Decision::Allow), None);
    let r = with(&mut d, &e, &mut Access { scopes: Scopes::ALL, scope: None, authorizer: Some(&mut dec) }, "memory_remember", json!({"subject":"ana","notes":[{"text":"one"},{"text":"two","kind":"secret"}]}), &mut m);
    assert_eq!(ok(&r)["stored"], 2);
    assert_eq!(dec.settled, vec![("ext-1".to_string(), Outcome::Effect)]);
    // a call nobody fetched an answer for is refused (fail closed)
    let mut dec = Decided::new(Vec::new(), None);
    let r = with(&mut d, &e, &mut Access { scopes: Scopes::ALL, scope: None, authorizer: Some(&mut dec) }, "memory_search", json!({"query":"one"}), &mut m);
    assert!(failed(&r).contains("no decision was fetched"));
    // the per-result answers come as a set of keys; none given means none pass
    let mut dec = Decided::new(Vec::new(), Some(BTreeSet::new()));
    assert!(!dec.allow_result("r", "memory_answer", &Target { kind: "note", subject: "ana", id: "k" }));
    let mut dec = Decided::new(Vec::new(), Some(["k".to_string()].into()));
    assert!(dec.allow_result("r", "memory_answer", &Target { kind: "note", subject: "ana", id: "k" }));
}
