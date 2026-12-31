//! Read-time context around chat hits, the exchange index unit, soft time windows and dated reading. Synthetic chats only.
use smriti_memory::native::Native;
use smriti_memory::{Db, Embedder, Kind, MemoryError};
use serde_json::{Value, json};
use smriti_mcp::access::{Access, Target};
use smriti_mcp::hooks::{Chain, Ctx, Hook, Output};
use smriti_mcp::cheap::ReadCfg;
use smriti_mcp::{Env, Models, Scopes, answer, handle, handle_hooked};
use std::cell::Cell;

struct E(Cell<i64>, Cell<u8>);
impl Env for E {
    fn now_ms(&self) -> i64 { self.0.set(self.0.get() + 1000); self.0.get() }
    fn random(&self, out: &mut [u8]) { for b in out { self.1.set(self.1.get().wrapping_add(7)); *b = self.1.get() } }
}
fn env() -> E { E(Cell::new(1_700_000_000_000), Cell::new(0)) }

/// Words hashed into 16 counts; remembers every text it was given.
#[derive(Default)]
struct Toy { seen: Vec<String> }
impl Embedder for Toy {
    fn model(&self) -> &str { "toy" }
    fn embed(&mut self, text: &str, _kind: Kind) -> Result<Vec<f32>, MemoryError> {
        self.seen.push(text.to_string());
        let mut v = vec![0.0f32; 16];
        for w in text.to_lowercase().split(|c: char| !c.is_alphabetic()).filter(|w| w.len() > 3) {
            v[w.bytes().map(usize::from).sum::<usize>() % 16] += 1.0;
        }
        v[0] += 0.01;
        Ok(v)
    }
}

fn body(tool: &str, args: Value) -> String { json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string() }
fn out(reply: Option<String>) -> Value {
    let v: Value = serde_json::from_str(&reply.unwrap()).unwrap();
    assert_eq!(v["result"]["isError"], false, "{v}");
    v["result"]["structuredContent"].clone()
}
fn call(db: &mut Native, e: &E, tool: &str, args: Value) -> Value {
    out(handle(db, e, Scopes::ALL, &body(tool, args), &mut Models::none()).0)
}

const CHAT: &str = "01/03/2023, 09:00 - Ana: the weather is grey\n01/03/2023, 09:01 - Ben: shall we go to the market\n01/03/2023, 09:02 - Ana: I bought a zebrafish tank\n01/03/2023, 09:03 - Ben: how big is it\n01/03/2023, 09:04 - Ana: forty litres\n01/03/2023, 09:05 - Ben: nice\n01/03/2023, 09:06 - Ana: bye for now\n05/10/2023, 18:00 - Ben: my marathon is on Sunday\n05/10/2023, 18:01 - Ana: good luck with the marathon\n";

fn store() -> (Native, E) {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = env();
    call(&mut db, &e, "memory_import_chat", json!({"text":CHAT,"date_order":"day_first","me":"Ana"}));
    (db, e)
}
fn texts(v: &Value) -> Vec<String> { v["hits"].as_array().unwrap().iter().map(|h| h["text"].as_str().unwrap().to_string()).collect() }

#[test]
fn a_hit_comes_with_its_neighbours_dated_once_and_merged() {
    let (mut db, e) = store();
    // Default: the note alone (neighbours cost reader tokens).
    let r = call(&mut db, &e, "memory_search", json!({"query":"zebrafish"}));
    assert_eq!(texts(&r), ["[2023-03-01] Ana: I bought a zebrafish tank"]);
    // One round each side.
    let r = call(&mut db, &e, "memory_search", json!({"query":"zebrafish","context":1}));
    assert_eq!(texts(&r), ["[2023-03-01] Ben: shall we go to the market\nAna: I bought a zebrafish tank\nBen: how big is it"]);
    assert_eq!(r["hits"][0]["context"].as_array().unwrap().len(), 2);
    assert!(r["hits"][0]["key"].as_str().unwrap().ends_with("/3"), "{r}");
    // Zero rounds: the note alone, as before.
    let r = call(&mut db, &e, "memory_search", json!({"query":"zebrafish","context":0}));
    assert_eq!(texts(&r), ["[2023-03-01] Ana: I bought a zebrafish tank"]);
    // Two hits whose windows overlap are one hit, no line twice.
    let r = call(&mut db, &e, "memory_search", json!({"query":"zebrafish forty litres","context":1}));
    assert_eq!(r["count"], 1, "{r}");
    assert_eq!(texts(&r)[0].matches("how big").count(), 1);
    // A window never crosses a silence: the October messages have nothing from March.
    let r = call(&mut db, &e, "memory_search", json!({"query":"marathon","context":3}));
    assert!(!texts(&r).concat().contains("bye"), "{r}");
}

#[test]
fn a_forgotten_neighbour_is_not_read() {
    let (mut db, e) = store();
    let r = call(&mut db, &e, "memory_search", json!({"query":"market","context":0}));
    let key = r["hits"][0]["key"].clone();
    call(&mut db, &e, "memory_forget", json!({"key":key}));
    let r = call(&mut db, &e, "memory_search", json!({"query":"zebrafish"}));
    assert!(!texts(&r).concat().contains("market"), "{r}");
}

struct Hide(String);
impl Hook for Hide {
    fn after(&mut self, _cx: &Ctx, out: &mut Output) { out.notes.retain(|n| n.key != self.0) }
}

#[test]
fn a_neighbour_a_hook_or_the_filter_refuses_is_not_read() {
    let (mut db, e) = store();
    let market = call(&mut db, &e, "memory_search", json!({"query":"market","context":0}))["hits"][0]["key"].as_str().unwrap().to_string();
    // Every neighbour is a note of its own to the hooks.
    let mut hide = Hide(market.clone());
    let mut chain = Chain::new("");
    chain.push(&mut hide);
    let r = out(handle_hooked(&mut db, &e, &mut Access::open(Scopes::ALL), &mut chain, &body("memory_search", json!({"query":"zebrafish","context":1})), &mut Models::none()).0);
    assert!(texts(&r).concat().contains("how big") && !texts(&r).concat().contains("market"), "{r}");
    // A hidden match takes its neighbours with it.
    let tank = call(&mut db, &e, "memory_search", json!({"query":"zebrafish","context":0}))["hits"][0]["key"].as_str().unwrap().to_string();
    let mut hide = Hide(tank);
    let mut chain = Chain::new("");
    chain.push(&mut hide);
    let r = out(handle_hooked(&mut db, &e, &mut Access::open(Scopes::ALL), &mut chain, &body("memory_search", json!({"query":"zebrafish","context":1})), &mut Models::none()).0);
    assert_eq!(r["count"], 0, "{r}");
    // In the answer's notes, the per-result filter sees each neighbour.
    let mut allow = |t: &Target| t.id != market;
    let mut models = Models::none();
    models.read.context_rounds = 1;
    let p = answer::prepare_with(&mut db, &mut models, "What did I buy, a zebrafish tank?", 1_700_000_000_000, None, Some(&mut allow)).unwrap();
    let all: String = p.notes.iter().map(|n| n.1.clone()).collect();
    assert!(all.contains("how big") && !all.contains("market"), "{all}");
}

#[test]
fn a_named_time_is_shown_and_prefers_that_time() {
    let (mut db, e) = store();
    let r = call(&mut db, &e, "memory_search", json!({"query":"what did Ben say in October","today":"2023-11-01","context":0,"limit":2}));
    assert_eq!(r["applied"], json!({"since":"2023-10-01","until":"2023-10-31","in_range":1,"relaxed":false}), "{r}");
    assert!(texts(&r).iter().any(|t| t.contains("marathon")), "{r}");
    // Nothing that day: the results stand, and it says so. The "(Today is ...)" aside gives the day and is not searched.
    let r = call(&mut db, &e, "memory_search", json!({"query":"zebrafish yesterday (Today is 2023-07-01)","context":0}));
    assert_eq!(r["applied"]["relaxed"], true, "{r}");
    assert!(texts(&r)[0].contains("zebrafish"), "{r}");
    assert!(call(&mut db, &e, "memory_search", json!({"query":"zebrafish"}))["applied"].is_null());
}

#[test]
fn the_exchange_unit_embeds_the_message_before_and_forgets_it_with_the_note() {
    let (mut db, e) = store();
    let read = ReadCfg { index_round: true, ..ReadCfg::default() };
    let mut toy = Toy::default();
    let mut models = Models { embed: Some(&mut toy), chat: None, dim: 16, brain: false, floor: None, rerank: None, read: read.clone() };
    while smriti_mcp::backfill(&mut db, &mut models, 100).unwrap().1 > 0 {}
    let tank = toy.seen.iter().find(|t| t.ends_with("zebrafish tank")).unwrap();
    assert!(tank.contains("market"), "{tank}");
    let how_big = toy.seen.iter().find(|t| t.ends_with("how big is it")).unwrap().clone();
    assert!(how_big.contains("zebrafish"), "{how_big}");
    assert!(!toy.seen.iter().find(|t| t.ends_with("marathon is on Sunday")).unwrap().contains("bye"), "not across sessions");
    // The next note's vector held the forgotten note's words: it goes and is made again without them.
    let key = call(&mut db, &e, "memory_search", json!({"query":"zebrafish","context":0}))["hits"][0]["key"].as_str().unwrap().to_string();
    let stale = smriti_mcp::missing_with(&mut db, 100, &read).unwrap();
    assert!(stale.is_empty());
    call(&mut db, &e, "memory_forget", json!({"key":key}));
    let next: i64 = db.query("SELECT id FROM smriti_mem_item WHERE instr(body, 'how big') > 0", &[]).unwrap()[0][0].int().unwrap();
    assert_eq!(db.query("SELECT vec FROM smriti_mem_item WHERE id = ?", &[next.into()]).unwrap()[0][0].int(), Some(-1));
    // A vector computed before the forget and stored after it is refused.
    assert!(smriti_mcp::store_vector(&mut db, 16, next, "toy", &[1.0; 16]).unwrap());
    assert_eq!(db.query("SELECT vec FROM smriti_mem_item WHERE id = ?", &[next.into()]).unwrap()[0][0].int(), Some(-1));
    let todo = smriti_mcp::missing_with(&mut db, 100, &read).unwrap();
    assert_eq!(todo.len(), 1);
    assert!(todo[0].1.contains("market") && !todo[0].1.contains("zebrafish"), "{}", todo[0].1);
    assert!(smriti_mcp::store_vector(&mut db, 16, next, "toy", &[1.0; 16]).unwrap());
    assert_eq!(db.query("SELECT vec FROM smriti_mem_item WHERE id = ?", &[next.into()]).unwrap()[0][0].int(), Some(1));
    // No row was added for the exchange unit: one note per message.
    assert_eq!(db.query("SELECT COUNT(*) FROM smriti_mem_item", &[]).unwrap()[0][0].int(), Some(9));
}

#[test]
fn neighbours_are_cut_short_and_share_a_budget() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = env();
    let long = "word ".repeat(200);
    let chat = format!("01/03/2023, 09:00 - Ben: {long}\n01/03/2023, 09:01 - Ana: I bought a zebrafish tank\n01/03/2023, 09:02 - Ben: {long}\n");
    call(&mut db, &e, "memory_import_chat", json!({"text":chat,"date_order":"day_first","me":"Ana"}));
    let ask = |db: &mut Native, read: ReadCfg| {
        let mut models = Models { read, ..Models::none() };
        out(handle(db, &e, Scopes::ALL, &body("memory_search", json!({"query":"zebrafish","context":1})), &mut models).0)
    };
    let r = ask(&mut db, ReadCfg::default());
    let t = &texts(&r)[0];
    assert!(t.contains("zebrafish") && t.len() < 600, "{t}");
    // No room in the budget: the hit is read alone.
    let r = ask(&mut db, ReadCfg { context_budget: 0, ..ReadCfg::default() });
    assert_eq!(texts(&r), ["[2023-03-01] Ana: I bought a zebrafish tank"]);
}

#[test]
fn dated_reading_keeps_the_system_message_the_same() {
    let (mut db, _) = store();
    let mut models = Models::none();
    models.read = ReadCfg { read_con: true, ..ReadCfg::default() };
    let a = answer::prepare(&mut db, &mut models, "What tank did I buy? zebrafish", 1_700_000_000_000).unwrap();
    let b = answer::prepare(&mut db, &mut models, "When is the marathon?", 1_800_000_000_000).unwrap();
    assert_eq!(a.messages[0]["content"], b.messages[0]["content"]);
    let user = a.messages[1]["content"].as_str().unwrap();
    assert!(user.contains(r#"{"date":"2023-03-01","note":1,"text":"#), "{user}");
}

#[test]
fn settings_are_read_and_bad_ones_warned() {
    let get = |k: &str| match k {
        "SMRITI_CONTEXT_ROUNDS" => Some("2".into()), "SMRITI_INDEX_UNIT" => Some("round".into()), "SMRITI_TIME_QUERY" => Some("off".into()),
        "SMRITI_DEDUPE" => Some("maybe".into()), "SMRITI_SESSION_MAX" => Some("4".into()), "SMRITI_READ_MODE" => Some("con".into()), _ => None,
    };
    let (c, warn) = ReadCfg::from_lookup(&get);
    assert_eq!((c.context_rounds, c.index_round, c.time_rules, c.dedupe, c.per_session, c.read_con), (2, true, false, true, 4, true));
    assert_eq!(warn.len(), 1, "{warn:?}");
}
