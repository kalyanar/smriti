//! A whole store moved, and the daily cap on extraction calls. Synthetic notes only.
use serde_json::{Value, json};
use smriti_mcp::transfer::{Cursor, export_page, import_page};
use smriti_mcp::{Chat, Env, Models, Precomputed, Scopes, handle};
use smriti_memory::native::Native;
use smriti_memory::{Db, Sql};
use std::cell::Cell;

struct E(Cell<i64>, Cell<u8>);
impl Env for E {
    fn now_ms(&self) -> i64 { self.0.set(self.0.get() + 1000); self.0.get() }
    fn random(&self, out: &mut [u8]) { for b in out { self.1.set(self.1.get().wrapping_add(7)); *b = self.1.get() } }
}
fn env() -> E { E(Cell::new(1_700_000_000_000), Cell::new(0)) }

fn call(db: &mut dyn Db, e: &E, tool: &str, args: Value) -> Value {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
    let mut embed = Precomputed { model: "toy".into(), vector: vec![0.5; 64], batch: Vec::new() };
    let mut models = Models { embed: Some(&mut embed), chat: None, dim: 64, brain: true, floor: None, rerank: None, read: Default::default() };
    let (r, _) = handle(db, e, Scopes::ALL, &body, &mut models);
    let v: Value = serde_json::from_str(&r.unwrap()).unwrap();
    assert_eq!(v["result"]["isError"], false, "{v}");
    v["result"]["structuredContent"].clone()
}

/// Every message of a facts unit becomes one claim in other words than the message.
struct Claims;
impl Chat for Claims {
    fn model(&self) -> &str { "stub" }
    fn complete(&mut self, messages: &Value) -> Result<String, smriti_memory::MemoryError> {
        let system = messages[0]["content"].as_str().unwrap_or("");
        let facts: Vec<Value> = messages[1]["content"].as_str().unwrap_or("").split("Message ").filter_map(|block| {
            let (head, text) = block.split_once('\n')?;
            let n: usize = head.split(' ').next()?.parse().ok()?;
            Some(json!({"msg":n,"claim":format!("On record: {}", text.trim()),"kind":"fact","about":"me","quote":text.trim()}))
        }).collect();
        Ok(if system.contains("\"facts\"") { json!({"facts":facts}) } else { json!({"verdicts":[]}) }.to_string())
    }
}

/// Runs the cycle at `now` until nothing is due; returns the model calls made and when the next step is due.
fn drain(db: &mut dyn Db, mut now: i64, cap: Option<u32>) -> (usize, Option<i64>) {
    let mut calls = 0;
    for _ in 0..200 {
        now += 1000;
        let asks = smriti_mcp::brain_asks_capped(db, now, "stub", 4, cap).unwrap();
        if !asks.is_empty() {
            for ask in asks {
                calls += 1;
                let reply = Claims.complete(&ask).unwrap();
                smriti_mcp::brain_answer(db, now, "stub", Some(&reply)).unwrap();
            }
            continue;
        }
        match smriti_mcp::brain_step_capped(db, now, Some("stub"), cap).unwrap() {
            None => return (calls, None),
            Some(t) if t > now => return (calls, Some(t)),
            Some(_) => {}
        }
    }
    panic!("the cycle neither finished nor waited");
}

fn embed(db: &mut dyn Db) {
    loop {
        let todo = smriti_mcp::missing(db, 50).unwrap();
        if todo.is_empty() { return }
        for (id, _) in todo {
            assert!(smriti_mcp::store_vector(db, 64, id, "toy", &[0.5; 64]).unwrap());
        }
    }
}

fn store() -> Native {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    db
}

fn everything(db: &mut dyn Db) -> Vec<String> {
    let mut at = Some(Cursor::default());
    let mut lines = Vec::new();
    while let Some(c) = at {
        // Tiny pages, so paging is used.
        let (page, next) = export_page(db, c, 200).unwrap();
        lines.extend(page);
        at = next;
    }
    lines
}

fn count(db: &mut dyn Db, sql: &str) -> i64 { db.query(sql, &[]).unwrap()[0][0].int().unwrap() }

#[test]
fn a_moved_store_has_the_same_rows_facts_history_and_vectors_and_searches_alike() {
    let (mut a, e) = (store(), env());
    let first = call(&mut a, &e, "memory_remember", json!({"text":"Robin swims on Monday.","at":"2026-01-02"}))["key"].as_str().unwrap().to_string();
    call(&mut a, &e, "memory_remember", json!({"text":"The garden hose is in the shed.","at":"2026-01-03"}));
    let gone = call(&mut a, &e, "memory_remember", json!({"text":"The spare word is qzxvorpal."}))["key"].as_str().unwrap().to_string();
    drain(&mut a, 1_800_000_000_000, None);
    call(&mut a, &e, "memory_update", json!({"key":first,"text":"Robin swims on Friday."}));
    call(&mut a, &e, "memory_forget", json!({"key":gone}));
    drain(&mut a, 1_800_000_100_000, None);
    embed(&mut a);
    // A value only an exact copy keeps.
    a.exec("CREATE TABLE IF NOT EXISTS reals(x REAL)", &[]).unwrap();
    a.exec("INSERT INTO reals(x) VALUES(?)", &[Sql::Real(0.1 + 0.2)]).unwrap();

    let lines = everything(&mut a);
    let mut b = store();
    assert!(import_page(&mut b, &lines).unwrap_err().0.contains("no table reals"), "a table this build lacks is refused, nothing written");
    assert_eq!(count(&mut b, "SELECT COUNT(*) FROM smriti_mem_item"), 0);
    b.exec("CREATE TABLE IF NOT EXISTS reals(x REAL)", &[]).unwrap();
    import_page(&mut b, &lines).unwrap();
    assert_eq!(everything(&mut b), lines, "every row, value and row id");
    assert!(count(&mut b, "SELECT COUNT(*) FROM smr_fact") >= 2);
    assert!(count(&mut b, "SELECT COUNT(*) FROM smriti_mem_item WHERE superseded_by IS NOT NULL") >= 1, "the correction's history");

    for q in ["when does Robin swim", "where is the hose", "qzxvorpal"] {
        for read in ["notes", "facts"] {
            let ask = json!({"query":q,"read":read});
            assert_eq!(call(&mut a, &env(), "memory_search", ask.clone()), call(&mut b, &env(), "memory_search", ask), "{q} {read}");
        }
    }
    // The same model keeps the vectors; another one embeds again.
    assert!(!smriti_mcp::reconcile(&mut b, "toy", 64).unwrap());
    assert!(smriti_mcp::missing(&mut b, 10).unwrap().is_empty());
    assert!(smriti_mcp::reconcile(&mut b, "other", 64).unwrap());
    assert!(!smriti_mcp::missing(&mut b, 10).unwrap().is_empty());

    assert!(import_page(&mut b, &lines).unwrap_err().0.contains("empty store"));
    // A later page sent again (a retry) changes nothing in the keyword index.
    import_page(&mut b, &lines[1..]).unwrap();
    b.exec("INSERT INTO smriti_mem_fts(smriti_mem_fts) VALUES('integrity-check')", &[]).unwrap();
}

#[test]
fn over_the_daily_cap_notes_are_stored_and_found_and_extraction_waits_for_the_next_day() {
    let (mut db, e) = (store(), env());
    const DAY: i64 = 86_400_000;
    let day = 1_800_000_000_000 / DAY;
    let now = day * DAY + 1000;
    call(&mut db, &e, "memory_remember", json!({"text":"The library card is blue."}));
    assert_eq!(drain(&mut db, now, Some(0)), (0, Some((day + 1) * DAY)), "no call, and the cycle is due tomorrow");
    let state = smriti_mcp::brain_state_capped(&mut db, now + 5000, Some(0)).unwrap();
    assert_eq!(state["deferred"], true, "{state}");
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_fact"), 0);
    let found = call(&mut db, &e, "memory_search", json!({"query":"library card"}));
    assert!(found["hits"][0]["text"].as_str().unwrap().contains("blue"), "{found}");
    // The next day, with room in the cap, the note is extracted; the calls of the day are counted.
    let (calls, _) = drain(&mut db, (day + 1) * DAY, Some(1));
    assert_eq!(calls, 1);
    assert_eq!(smriti_mcp::extractions_today(&mut db, (day + 1) * DAY + 9000).unwrap(), 1);
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_fact"), 1);
    // Without a cap nothing is counted.
    let mut free = store();
    call(&mut free, &e, "memory_remember", json!({"text":"The library card is blue."}));
    assert!(drain(&mut free, now, None).0 >= 1);
    assert_eq!(smriti_mcp::extractions_today(&mut free, now).unwrap(), 0);
}
