//! `smriti import` (smriti_mcp::import): a chat and an export file, repeated, and export -> erase -> import. Synthetic data.
use serde_json::{Value, json};
use smriti_mcp::import::{self, Report};
use smriti_mcp::{Env, Models, Scopes, handle};
use smriti_memory::native::Native;
use std::cell::Cell;

struct E(Cell<i64>);
impl Env for E {
    fn now_ms(&self) -> i64 { self.0.set(self.0.get() + 1000); self.0.get() }
    fn random(&self, out: &mut [u8]) { out.fill(7) }
}
fn call(db: &mut Native, tool: &str, args: Value) -> Value {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
    let (r, _) = handle(db, &E(Cell::new(1_700_000_000_000)), Scopes::ALL, &body, &mut Models::none());
    let v: Value = serde_json::from_str(&r.unwrap()).unwrap();
    assert_eq!(v["result"]["isError"], false, "{v}");
    v["result"]["structuredContent"].clone()
}
fn fresh() -> Native {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    db
}
const CHAT: &str = include_str!("../../../examples/whatsapp-sample.txt");
const NOTES: &str = include_str!("../../../examples/notes.jsonl");

fn texts(db: &mut Native) -> Vec<String> {
    let mut t: Vec<String> = call(db, "memory_export", json!({}))["notes"].as_array().unwrap().iter().map(|n| n["text"].as_str().unwrap().to_string()).collect();
    t.sort();
    t
}

#[test]
fn a_chat_export_is_added_once_and_a_repeat_adds_nothing() {
    let mut db = fresh();
    let r = import::import(&mut db, CHAT, "Ravi", None, true, 1_700_000_000_000).unwrap();
    assert_eq!((r.format, r.found, r.added, r.skipped), ("chat", 8, 8, 0), "{r:?}");
    let again = import::import(&mut db, CHAT, "Ravi", None, true, 1_700_000_999_000).unwrap();
    assert_eq!((again.added, again.skipped), (0, 8), "{again:?}");
    assert_eq!(texts(&mut db).len(), 8);
    // the same code path as the tool: the tool sees the file as already imported
    let via_tool = call(&mut db, "memory_import_chat", json!({"text": CHAT, "me": "Ravi"}));
    assert_eq!(via_tool["added"], 0, "{via_tool}");
    assert!(call(&mut db, "memory_search", json!({"query":"homestay"}))["count"].as_u64().unwrap() >= 1);
}

#[test]
fn an_export_file_is_added_once_and_keeps_its_keys_and_times() {
    let mut db = fresh();
    let r = import::import(&mut db, NOTES, "", None, true, 1_700_000_000_000).unwrap();
    assert_eq!(r, Report { format: "notes", found: 3, added: 3, skipped: 0, people: 0 });
    let again = import::import(&mut db, NOTES, "", None, true, 1_700_000_500_000).unwrap();
    assert_eq!((again.added, again.skipped), (0, 3));
    let item = call(&mut db, "memory_item", json!({"key":"n/example-2"}));
    assert_eq!(item["at_ms"], 1_773_386_400_000_i64);
}

#[test]
fn lines_without_a_key_get_one_from_their_content_and_a_bad_line_is_named() {
    let mut db = fresh();
    let plain = "{\"text\":\"The gas cylinder was changed on 3 June\"}\n{\"text\":\"The gas cylinder was changed on 3 June\",\"at_ms\":5}\n";
    let r = import::import(&mut db, plain, "", None, false, 1_700_000_000_000).unwrap();
    assert_eq!((r.found, r.added), (2, 2), "a given time makes a different note");
    let again = import::import(&mut db, plain, "", None, false, 1_700_000_900_000).unwrap();
    assert_eq!((again.added, again.skipped), (0, 2), "a note without a time repeats too");
}

#[test]
fn a_bad_line_is_refused_with_its_number() {
    let mut db = fresh();
    let e = import::import(&mut db, "{\"text\":\"fine\"}\n{\"nope\":1}\n", "", None, false, 1).unwrap_err();
    assert!(e.0.contains("line 2"), "{}", e.0);
}

#[test]
fn export_erase_import_gives_the_same_notes_back() {
    let mut db = fresh();
    import::import(&mut db, CHAT, "Ravi", None, true, 1_700_000_000_000).unwrap();
    import::import(&mut db, NOTES, "", None, true, 1_700_000_000_000).unwrap();
    call(&mut db, "memory_remember", json!({"text":"The gate code changed to the new one in March","at":"2026-03-20"}));
    let before = texts(&mut db);
    let lines: String = call(&mut db, "memory_export", json!({}))["notes"].as_array().unwrap().iter().map(|n| format!("{n}\n")).collect();
    call(&mut db, "memory_erase", json!({"confirm": smriti_mcp::ERASE_PHRASE}));
    let mut db = fresh();
    assert!(texts(&mut db).is_empty());
    let r = import::import(&mut db, &lines, "", None, true, 1_700_000_000_000).unwrap();
    assert_eq!((r.added, r.skipped), (before.len(), 0));
    assert_eq!(texts(&mut db), before);
    let t = |db: &mut Native| -> Vec<(String, i64)> {
        let mut v: Vec<_> = call(db, "memory_export", json!({}))["notes"].as_array().unwrap().iter().map(|n| (n["key"].as_str().unwrap().to_string(), n["at_ms"].as_i64().unwrap())).collect();
        v.sort();
        v
    };
    let a = t(&mut db);
    import::import(&mut db, &lines, "", None, true, 1_700_000_000_000).unwrap();
    assert_eq!(t(&mut db), a, "a repeat changes nothing");
}

#[test]
fn a_chat_that_cannot_tell_its_date_order_asks() {
    let mut db = fresh();
    let chat = "01/02/2026, 9:00 am - Meera: Dentist is booked.\n02/03/2026, 9:05 am - Ravi: Noted.\n";
    let e = import::import(&mut db, chat, "", None, false, 1).unwrap_err();
    assert!(e.0.contains("--day-first"), "{}", e.0);
    let r = import::import(&mut db, chat, "", Some(import::DateOrder::Dmy), false, 1).unwrap();
    assert_eq!(r.added, 2);
}
