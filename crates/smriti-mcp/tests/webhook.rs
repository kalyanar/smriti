//! The delete notification's core (docs/DELETE-WEBHOOK.md): which calls report which notes, the event body, batching, the outbox.
use smriti_memory::native::Native;
use serde_json::{Value, json};
use smriti_mcp::webhook::{self, BATCH, Event, OUTBOX_MAX};
use smriti_mcp::{After, Env, Models, NoteRef, Scopes, handle};
use std::cell::Cell;

struct E { t: Cell<i64>, r: Cell<u32>, wants: bool }
impl E {
    fn new(wants: bool) -> E { E { t: Cell::new(1_700_000_000_500), r: Cell::new(0), wants } }
}
impl Env for E {
    fn now_ms(&self) -> i64 { self.t.get() }
    fn random(&self, out: &mut [u8]) { self.r.set(self.r.get() + 1); let c = self.r.get().to_be_bytes(); for (i, b) in out.iter_mut().enumerate() { *b = c[i % 4] ^ (i as u8) } }
    fn wants_deleted(&self) -> bool { self.wants }
}
fn call(db: &mut Native, e: &E, tool: &str, args: Value) -> (Value, After) {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
    let (r, after) = handle(db, e, Scopes::ALL, &body, &mut Models::none());
    (serde_json::from_str(&r.unwrap()).unwrap(), after)
}
fn sc(v: &Value) -> &Value { assert_eq!(v["result"]["isError"], false, "{v}"); &v["result"]["structuredContent"] }
fn store() -> Native { let mut db = Native::in_memory().unwrap(); smriti_mcp::create(&mut db).unwrap(); db }
fn remember(db: &mut Native, e: &E, subject: &str, kind: &str, text: &str) -> String {
    let (r, _) = call(db, e, "memory_remember", json!({"text":text,"subject":subject,"kind":kind}));
    sc(&r)["key"].as_str().unwrap().to_string()
}

#[test]
fn a_host_that_does_not_ask_gets_nothing() {
    let (mut db, e) = (store(), E::new(false));
    let k = remember(&mut db, &e, "asha", "note", "green tea");
    let (r, after) = call(&mut db, &e, "memory_forget", json!({"key":k}));
    sc(&r);
    assert!(after.deleted.is_empty());
    let (_, after) = call(&mut db, &e, "memory_erase", json!({"confirm":"erase everything"}));
    assert!(after.deleted.is_empty());
}

#[test]
fn forget_names_the_note_as_search_does_and_the_body_is_exact() {
    let (mut db, e) = (store(), E::new(true));
    let k = remember(&mut db, &e, "asha", "preference", "Asha likes oolong tea");
    let (r, _) = call(&mut db, &e, "memory_search", json!({"query":"oolong"}));
    let hit = sc(&r)["hits"][0].clone();
    let (r, after) = call(&mut db, &e, "memory_forget", json!({"key":k}));
    assert_eq!(sc(&r)["forgotten"], 1);
    assert_eq!(after.deleted, vec![NoteRef { key: hit["key"].as_str().unwrap().into(), kind: hit["kind"].as_str().unwrap().into(), subject: hit["subject"].as_str().unwrap().into() }]);
    let ev = webhook::events(&after.deleted, &e);
    assert_eq!(ev.len(), 1);
    let want = format!("{{\"at\":1700000000,\"event\":\"note.deleted\",\"id\":\"{}\",\"notes\":[{{\"key\":\"{k}\",\"kind\":\"preference\",\"subject\":\"asha\"}}]}}", ev[0].id);
    assert_eq!(ev[0].body, format!("{{\"id\":\"{}\",\"at\":1700000000,\"event\":\"note.deleted\",\"notes\":[{{\"kind\":\"preference\",\"subject\":\"asha\",\"key\":\"{k}\"}}]}}", ev[0].id), "byte for byte, keys in the documented order");
    // The same JSON as the contract: id, at, event, notes of {kind, subject, key} (key order is not part of JSON).
    let got: Value = serde_json::from_str(&ev[0].body).unwrap();
    assert_eq!(got, serde_json::from_str::<Value>(&want).unwrap());
    assert_eq!(ev[0].id.len(), 32);
    assert_eq!(got.as_object().unwrap().len(), 4);
    assert_eq!(got["notes"][0].as_object().unwrap().len(), 3);
}

#[test]
fn a_note_with_no_subject_is_named_as_the_search_names_it() {
    let (mut db, e) = (store(), E::new(true));
    let (r, _) = call(&mut db, &e, "memory_remember", json!({"text":"a plain note"}));
    let k = sc(&r)["key"].as_str().unwrap().to_string();
    let (r, _) = call(&mut db, &e, "memory_item", json!({"key":k}));
    let shown = sc(&r)["subject"].as_str().unwrap().to_string();
    let (_, after) = call(&mut db, &e, "memory_forget", json!({"key":k}));
    assert_eq!(after.deleted[0].subject, shown);
}

#[test]
fn an_update_and_a_failed_forget_send_nothing() {
    let (mut db, e) = (store(), E::new(true));
    let k = remember(&mut db, &e, "asha", "note", "first");
    let (r, after) = call(&mut db, &e, "memory_update", json!({"key":k,"text":"second"}));
    sc(&r);
    assert!(after.deleted.is_empty(), "an edit is not a delete");
    let (r, after) = call(&mut db, &e, "memory_forget", json!({"key":"no-such-note"}));
    assert_eq!(r["result"]["isError"], true);
    assert!(after.deleted.is_empty());
}

#[test]
fn forgetting_a_note_with_history_names_each_version_once() {
    let (mut db, e) = (store(), E::new(true));
    let k = remember(&mut db, &e, "asha", "note", "first");
    let (r, _) = call(&mut db, &e, "memory_update", json!({"key":k,"text":"second"}));
    let k2 = sc(&r)["key"].as_str().unwrap().to_string();
    let (_, after) = call(&mut db, &e, "memory_forget", json!({"key":k2}));
    let keys: Vec<&str> = after.deleted.iter().map(|n| n.key.as_str()).collect();
    assert_eq!(keys.len(), 2);
    assert!(keys.contains(&k.as_str()) && keys.contains(&k2.as_str()));
    // forgetting again reports nothing
    let (_, again) = call(&mut db, &e, "memory_forget", json!({"key":k2}));
    assert!(again.deleted.is_empty());
}

#[test]
fn an_erase_lists_every_note_and_the_events_are_batched() {
    let (mut db, e) = (store(), E::new(true));
    for i in 0..250 { remember(&mut db, &e, "asha", "note", &format!("note number {i}")); }
    let (r, after) = call(&mut db, &e, "memory_erase", json!({"confirm":"erase everything"}));
    assert_eq!(sc(&r)["notes_destroyed"], 250);
    assert!(after.erased);
    assert_eq!(after.deleted.len(), 250);
    let ev = webhook::events(&after.deleted, &e);
    let sizes: Vec<usize> = ev.iter().map(|x| serde_json::from_str::<Value>(&x.body).unwrap()["notes"].as_array().unwrap().len()).collect();
    assert_eq!(sizes, vec![100, 100, 50]);
    assert_eq!(BATCH, 100);
    assert_eq!(ev.iter().map(|x| &x.id).collect::<std::collections::BTreeSet<_>>().len(), 3, "each event has its own id");
}

#[test]
fn a_refused_erase_lists_nothing() {
    let (mut db, e) = (store(), E::new(true));
    remember(&mut db, &e, "asha", "note", "keep me");
    let (r, after) = call(&mut db, &e, "memory_erase", json!({"confirm":"no"}));
    assert_eq!(r["result"]["isError"], true);
    assert!(after.deleted.is_empty());
}

fn ev(n: usize) -> Event { Event { id: format!("e{n:05}"), body: format!("{{\"n\":{n}}}") } }

#[test]
fn the_outbox_keeps_failed_events_and_hands_them_back_when_due() {
    let mut db = store();
    assert!(!webhook::waiting(&mut db).unwrap(), "no failure, no table, no row");
    assert!(webhook::due(&mut db, i64::MAX, 10).unwrap().is_empty());
    webhook::put(&mut db, &ev(1), 1_000).unwrap();
    assert!(webhook::due(&mut db, 1_000, 10).unwrap().is_empty(), "not due before its backoff");
    let due = webhook::due(&mut db, 100_000, 10).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].body, ev(1).body);
    webhook::failed(&mut db, &due[0], 100_000).unwrap();
    assert!(webhook::due(&mut db, 100_001, 10).unwrap().is_empty());
    let due = webhook::due(&mut db, 10_000_000, 10).unwrap();
    assert_eq!(due[0].tries, 1);
    webhook::sent(&mut db, &due[0]).unwrap();
    assert_eq!(webhook::status(&mut db).unwrap().waiting, 0);
    assert!(!webhook::waiting(&mut db).unwrap());
}

#[test]
fn the_outbox_is_bounded_and_drops_the_oldest_with_a_count() {
    let mut db = store();
    for n in 0..OUTBOX_MAX + 25 { webhook::put(&mut db, &ev(n), 1_000 + n as i64).unwrap(); }
    let s = webhook::status(&mut db).unwrap();
    assert_eq!((s.waiting, s.dropped), (OUTBOX_MAX, 25));
    let all = webhook::due(&mut db, i64::MAX, usize::MAX >> 1).unwrap();
    assert_eq!(all.len(), OUTBOX_MAX);
    assert_eq!(all[0].id, ev(25).id, "the 25 oldest are gone");
    assert_eq!(all.last().unwrap().id, ev(OUTBOX_MAX + 24).id);
}

#[test]
fn putting_the_same_event_twice_keeps_one_row() {
    let mut db = store();
    webhook::put(&mut db, &ev(1), 5).unwrap();
    webhook::put(&mut db, &ev(1), 5).unwrap();
    assert_eq!(webhook::status(&mut db).unwrap().waiting, 1);
}

#[test]
fn the_key_search_returns_for_a_note_with_history_is_in_the_event() {
    let (mut db, e) = (store(), E::new(true));
    let k = remember(&mut db, &e, "asha", "pref", "Asha likes oolong tea");
    call(&mut db, &e, "memory_update", json!({"key":k,"text":"Asha likes oolong tea, no sugar"}));
    let (r, _) = call(&mut db, &e, "memory_search", json!({"query":"oolong"}));
    let hit = sc(&r)["hits"][0].clone();
    let hit_key = hit["key"].as_str().unwrap();
    assert!(hit_key.ends_with(":v2"), "search shows the current version's key");
    let (_, after) = call(&mut db, &e, "memory_forget", json!({"key":hit_key}));
    let names: Vec<(&str, &str, &str)> = after.deleted.iter().map(|n| (n.kind.as_str(), n.subject.as_str(), n.key.as_str())).collect();
    assert!(names.contains(&("pref", "asha", hit_key)), "{names:?}");
    assert!(names.contains(&("pref", "asha", k.as_str())), "the earlier version is named too");
    assert_eq!(names.len(), 2);
}

#[test]
fn a_changed_text_names_the_note_once_and_nothing_else_does() {
    let (mut db, e) = (store(), E::new(true));
    let (r, after) = call(&mut db, &e, "memory_remember", json!({"text":"first","subject":"asha","kind":"note"}));
    let k = sc(&r)["key"].as_str().unwrap().to_string();
    assert!(after.updated.is_empty(), "a new key sends nothing");
    let (_, same) = call(&mut db, &e, "memory_update", json!({"key":k,"text":"first"}));
    assert!(same.updated.is_empty() && same.deleted.is_empty(), "identical text sends nothing");
    let k2 = format!("{}:v2", k);
    let (_, after) = call(&mut db, &e, "memory_update", json!({"key":k2,"text":"third"}));
    assert_eq!(after.updated.len(), 1);
    assert_eq!(after.updated[0].key, k2);
    assert_eq!((after.updated[0].kind.as_str(), after.updated[0].subject.as_str()), ("note", "asha"));
    assert!(after.deleted.is_empty());
    let ev = webhook::events_of(&after, &e);
    assert_eq!(ev.len(), 1);
    let got: Value = serde_json::from_str(&ev[0].body).unwrap();
    assert_eq!(got["event"], "note.updated");
    assert_eq!(got.as_object().unwrap().len(), 4);
    assert!(!ev[0].body.contains("third") && !ev[0].body.contains("first"), "never the text");
    // a failed update sends nothing; with no URL nothing is read
    let (_, failed) = call(&mut db, &e, "memory_update", json!({"key":"no-such-note","text":"x"}));
    assert!(failed.updated.is_empty());
    let quiet = E::new(false);
    let (_, off) = call(&mut db, &quiet, "memory_update", json!({"key":format!("{}:v3", k),"text":"fourth"}));
    assert!(off.updated.is_empty());
}
