//! Facts read first: the lines a read is given, their vectors, and what forgetting leaves. Synthetic notes only.
use smriti_memory::native::Native;
use smriti_memory::Db;
use serde_json::{Value, json};
use smriti_mcp::{Chat, Env, Models, Precomputed, Scopes, handle};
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
        let user = messages[1]["content"].as_str().unwrap_or("");
        let facts: Vec<Value> = user.split("Message ").filter_map(|block| {
            let (head, text) = block.split_once('\n')?;
            let n: usize = head.split(' ').next()?.parse().ok()?;
            let said = text.trim();
            Some(json!({"msg":n,"claim":format!("On record: {said}"),"kind":"fact","about":"me","quote":said}))
        }).collect();
        Ok(if system.contains("\"facts\"") { json!({"facts":facts}) } else { json!({"verdicts":[]}) }.to_string())
    }
}

fn drain(db: &mut dyn Db) {
    let mut now = 1_800_000_000_000;
    for _ in 0..200 {
        now += 1000;
        if let Some(ask) = smriti_mcp::brain_ask(db, now, "stub").unwrap() {
            let reply = Claims.complete(&ask).unwrap();
            smriti_mcp::brain_answer(db, now, "stub", Some(&reply)).unwrap();
            continue;
        }
        if smriti_mcp::brain_step(db, now, Some("stub")).unwrap().is_none() {
            return;
        }
    }
    panic!("the brain did not finish");
}

/// The host's backfill: whatever has no vector yet. Returns how many of them were facts.
fn embed(db: &mut dyn Db, model: &str) -> usize {
    let mut facts = 0;
    loop {
        let todo = smriti_mcp::missing(db, 50).unwrap();
        if todo.is_empty() {
            return facts;
        }
        for (id, _) in todo {
            facts += usize::from(id < 0);
            assert!(smriti_mcp::store_vector(db, 64, id, model, &[0.5; 64]).unwrap());
        }
    }
}

fn store() -> (Native, E) {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    (db, env())
}
fn count(db: &mut dyn Db, sql: &str) -> i64 { db.query(sql, &[]).unwrap()[0][0].int().unwrap() }
fn search(db: &mut dyn Db, e: &E, query: &str, read: &str) -> Vec<Value> {
    call(db, e, "memory_search", json!({"query":query,"read":read}))["hits"].as_array().unwrap().clone()
}
fn live_vectors(db: &mut dyn Db) -> usize {
    db.query("SELECT tags FROM smr_fact_vec", &[]).unwrap().iter().filter_map(|r| r[0].blob().map(|b| b.iter().filter(|t| **t != 0).count())).sum()
}

#[test]
fn a_facts_read_gives_dated_claims_and_forgetting_the_note_takes_the_claim_and_its_vector() {
    let (mut db, e) = store();
    let mut keys = Vec::new();
    for t in ["The kiln qzxvorpal7781 is booked for pottery.", "The garden hose is in the shed.", "Swimming starts at seven.", "The library card is blue."] {
        keys.push(call(&mut db, &e, "memory_remember", json!({"text":t,"at":"2026-01-02"}))["key"].as_str().unwrap().to_string());
    }
    drain(&mut db);
    assert_eq!(embed(&mut db, "toy"), 4, "one vector per fact");
    assert_eq!(live_vectors(&mut db), 4);
    let hits = search(&mut db, &e, "when is the pottery kiln booked", "facts");
    let first = &hits[0];
    assert!(first["fact"] == true && first["key"] == keys[0].as_str(), "{hits:?}");
    assert!(first["text"].as_str().unwrap().starts_with("[said 2026-01-02] On record: The kiln"), "{first}");
    assert!(search(&mut db, &e, "pottery kiln", "notes").iter().all(|h| h.get("fact").is_none()), "a notes read has no facts");

    call(&mut db, &e, "memory_forget", json!({"key":keys[0]}));
    assert_eq!(live_vectors(&mut db), 3, "the forgotten fact's vector is gone");
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_fact"), 3);
    assert!(search(&mut db, &e, "when is the pottery kiln booked", "facts").iter().all(|h| !h["text"].as_str().unwrap().contains("qzxvorpal")));
}

#[test]
fn what_is_not_yet_read_into_facts_is_given_as_it_was_written_and_a_new_model_embeds_facts_again() {
    let (mut db, e) = store();
    call(&mut db, &e, "memory_remember", json!({"text":"The garden hose is in the shed."}));
    let hits = search(&mut db, &e, "where is the hose", "facts");
    assert!(hits.len() == 1 && hits[0]["fact"] == false && hits[0]["text"].as_str().unwrap().contains("shed"), "{hits:?}");
    drain(&mut db);
    assert_eq!(embed(&mut db, "toy"), 1);
    assert!(smriti_mcp::reconcile(&mut db, "other", 64).unwrap());
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_fact WHERE vec != 0"), 0);
    assert_eq!(embed(&mut db, "other"), 1);
    let tag = db.query("SELECT v FROM smriti_mem_meta WHERE k = 'fact_vectors'", &[]).unwrap()[0][0].text().unwrap().to_string();
    assert!(tag.starts_with("other|64|"), "tagged with the model: {tag}");
}

/// Says a take of every message under `lens`, plus one general take; remembers what it was asked.
struct Lensed { lens: &'static str, asked: Vec<String> }
impl Lensed {
    fn drain(&mut self, db: &mut dyn Db, now: &mut i64) {
        for _ in 0..200 {
            *now += 1000;
            if let Some(ask) = smriti_mcp::brain_ask(db, *now, "stub").unwrap() {
                let user = ask[1]["content"].as_str().unwrap().to_string();
                let facts: Vec<Value> = user.split("Message ").filter_map(|block| {
                    let (head, text) = block.split_once('\n')?;
                    let n: usize = head.split(' ').next()?.parse().ok()?;
                    let said = text.trim();
                    Some([
                        json!({"msg":n,"claim":format!("Progress seen: {said}"),"kind":"take","about":"me","holder":"me","quote":said,"lens":self.lens}),
                        json!({"msg":n,"claim":format!("General view: {said}"),"kind":"take","about":"me","holder":"me","quote":said}),
                    ])
                }).flatten().collect();
                let system = ask[0]["content"].as_str().unwrap();
                let reply = if system.contains("\"facts\"") { self.asked.push(format!("{system}\n{user}")); json!({"facts":facts}) } else { json!({"verdicts":[]}) };
                smriti_mcp::brain_answer(db, *now, "stub", Some(&reply.to_string())).unwrap();
                continue;
            }
            if smriti_mcp::brain_step(db, *now, Some("stub")).unwrap().is_none() {
                return;
            }
        }
        panic!("the brain did not finish");
    }
}
fn takes(db: &mut dyn Db) -> Vec<(String, String)> {
    db.query("SELECT claim, lens FROM smr_take ORDER BY id", &[]).unwrap().iter().map(|r| (r[0].text().unwrap().to_string(), r[1].text().unwrap().to_string())).collect()
}

#[test]
fn a_callers_facts_are_read_first_not_read_again_and_forgotten_with_the_note() {
    let (mut db, e) = store();
    let text = "Buttoning practice went well at the table today.";
    let key = call(&mut db, &e, "memory_remember", json!({"text":text,"at":"2026-01-02","facts":[{"claim":format!("On record: {text}")},{"claim":"Robin will practise zips yesterday","about":"Robin"}]}))["key"].as_str().unwrap().to_string();
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_fact WHERE extractor = 'caller'"), 2);
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_fact WHERE claim LIKE '%yesterday%'"), 0, "a relative word is written as its date");
    drain(&mut db);
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_fact"), 2, "what the caller stated is not written a second time");
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_fact WHERE entity = 'person:me' AND claim LIKE 'Robin%'"), 0);
    assert_eq!(embed(&mut db, "toy"), 2);
    assert!(search(&mut db, &e, "buttoning practice", "facts").iter().any(|h| h["fact"] == true));
    call(&mut db, &e, "memory_forget", json!({"key":key}));
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_fact"), 0);
}

#[test]
fn takes_carry_the_lens_asked_for_and_a_kinds_hint_reaches_only_that_kind() {
    let (mut db, e) = store();
    call(&mut db, &e, "memory_hint", json!({"kind":"lesson","take_lens":["skill learning"],"instruction":"Exercises are facts."}));
    let key = call(&mut db, &e, "memory_remember", json!({"text":"Chord changes went well at the piano today.","kind":"lesson"}))["key"].as_str().unwrap().to_string();
    let mut model = Lensed { lens: "skill learning", asked: Vec::new() };
    let mut now = 1_800_000_000_000;
    model.drain(&mut db, &mut now);
    assert!(model.asked[0].contains("also look for takes: skill learning; rule 1") && model.asked[0].contains("Messages marked rule 1: Exercises are facts."), "{}", model.asked[0]);
    let got = takes(&mut db);
    assert!(got.iter().any(|t| t.0.starts_with("Progress") && t.1 == "skill learning") && got.iter().any(|t| t.0.starts_with("General") && t.1.is_empty()), "{got:?}");

    // Another kind is asked as before, and a lens it did not ask for is not kept as one.
    let seen = model.asked.len();
    call(&mut db, &e, "memory_remember", json!({"text":"The hose is in the garden shed now."}));
    model.drain(&mut db, &mut now);
    assert!(!model.asked[seen].contains("takes:") && !model.asked[seen].contains("rule 1"), "{}", model.asked[seen]);
    assert!(takes(&mut db).iter().filter(|t| t.0.contains("hose")).all(|t| t.1.is_empty()));

    // A record's own lens, and a store that keeps only what it asked for.
    call(&mut db, &e, "memory_hint", json!({"kind":"lesson","take_lens":["readiness"],"only":true}));
    call(&mut db, &e, "memory_remember", json!({"text":"Zips were tried for the first time.","kind":"lesson"}));
    Lensed { lens: "readiness", asked: Vec::new() }.drain(&mut db, &mut now);
    let zips: Vec<_> = takes(&mut db).into_iter().filter(|t| t.0.contains("Zips")).collect();
    assert_eq!(zips.len(), 1, "{zips:?}");
    assert_eq!(zips[0].1, "readiness");

    call(&mut db, &e, "memory_forget", json!({"key":key}));
    assert!(takes(&mut db).iter().all(|t| !t.0.contains("Chord")));
}

#[test]
fn facts_and_lenses_go_with_the_owners_own_notes_only() {
    let (mut db, e) = store();
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_remember","arguments":{"text":"Ben likes trains.","subject":"ben","facts":[{"claim":"Ben likes trains"}]}}}).to_string();
    let mut models = Models { embed: None, chat: None, dim: 64, brain: true, floor: None, rerank: None, read: Default::default() };
    let (r, _) = handle(&mut db, &e, Scopes::ALL, &body, &mut models);
    assert_eq!(serde_json::from_str::<Value>(&r.unwrap()).unwrap()["result"]["isError"], true);
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smriti_mem_item"), 0, "nothing is written");
}

/// One claim per message, naming the people it writes and one it does not.
struct Named;
impl Chat for Named {
    fn model(&self) -> &str { "stub" }
    fn complete(&mut self, messages: &Value) -> Result<String, smriti_memory::MemoryError> {
        let user = messages[1]["content"].as_str().unwrap_or("");
        let facts: Vec<Value> = user.split("Message ").filter_map(|block| {
            let (head, text) = block.split_once('\n')?;
            let n: usize = head.split(' ').next()?.parse().ok()?;
            let said = text.trim();
            Some(json!({"msg":n,"claim":format!("On record: {said}"),"kind":"fact","about":"me","quote":said,"names":["Maya","Lake View","Alex's school"]}))
        }).collect();
        Ok(if messages[0]["content"].as_str().unwrap_or("").contains("\"facts\"") { json!({"facts":facts}) } else { json!({"verdicts":[]}) }.to_string())
    }
}

#[test]
fn a_claims_names_are_linked_only_when_it_writes_them_and_go_with_the_note() {
    let (mut db, e) = store();
    let key = call(&mut db, &e, "memory_remember", json!({"text":"Maya booked Lake View for the weekend.","at":"2026-01-02"}))["key"].as_str().unwrap().to_string();
    call(&mut db, &e, "memory_remember", json!({"text":"Maya's bicycle is red.","at":"2026-01-03"}));
    let mut now = 1_800_000_000_000;
    for _ in 0..200 {
        now += 1000;
        if let Some(ask) = smriti_mcp::brain_ask(&mut db, now, "stub").unwrap() {
            let reply = Named.complete(&ask).unwrap();
            smriti_mcp::brain_answer(&mut db, now, "stub", Some(&reply)).unwrap();
        } else if smriti_mcp::brain_step(&mut db, now, Some("stub")).unwrap().is_none() {
            break;
        }
    }
    let links = |db: &mut dyn Db| -> Vec<String> { db.query("SELECT norm FROM smr_fact_name ORDER BY norm, fact", &[]).unwrap().iter().map(|r| r[0].text().unwrap().to_string()).collect() };
    assert_eq!(links(&mut db), ["lake viev", "maya", "maya"]);
    call(&mut db, &e, "memory_forget", json!({"key":key}));
    assert_eq!(links(&mut db), ["maya"]);
}

/// Claims the message as it is, linking the name the message starts with.
struct First;
impl Chat for First {
    fn model(&self) -> &str { "stub" }
    fn complete(&mut self, messages: &Value) -> Result<String, smriti_memory::MemoryError> {
        let user = messages[1]["content"].as_str().unwrap_or("");
        let facts: Vec<Value> = user.split("Message ").filter_map(|block| {
            let (head, text) = block.split_once('\n')?;
            let n: usize = head.split(' ').next()?.parse().ok()?;
            let said = text.trim();
            let name = said.split([' ', '\'']).next()?;
            Some(json!({"msg":n,"claim":said,"kind":"fact","about":"me","quote":said,"names":[name]}))
        }).collect();
        Ok(if messages[0]["content"].as_str().unwrap_or("").contains("\"facts\"") { json!({"facts":facts}) } else { json!({"verdicts":[]}) }.to_string())
    }
}

#[test]
fn a_name_the_question_writes_in_another_spelling_raises_its_facts_and_a_contraction_is_no_person() {
    let (mut db, e) = store();
    for (i, t) in ["Sam mended the gate.", "Raam mended the gate.", "Here's how the gate opens."].iter().enumerate() {
        call(&mut db, &e, "memory_remember", json!({"text":t,"at":format!("2026-01-0{}", i + 1)}));
    }
    let mut now = 1_800_000_000_000;
    for _ in 0..200 {
        now += 1000;
        if let Some(ask) = smriti_mcp::brain_ask(&mut db, now, "stub").unwrap() {
            let reply = First.complete(&ask).unwrap();
            smriti_mcp::brain_answer(&mut db, now, "stub", Some(&reply)).unwrap();
        } else if smriti_mcp::brain_step(&mut db, now, Some("stub")).unwrap().is_none() {
            break;
        }
    }
    embed(&mut db, "toy");
    let notes: Vec<String> = Vec::new();
    let first = |db: &mut dyn Db, question: &str| smriti_memory::brain::factread::select(db, question, &notes, None, None).unwrap().first().map(|f| f.claim.clone());
    assert_eq!(first(&mut db, "what did Ram do").as_deref(), Some("Raam mended the gate."), "with no vector and no note hit, the linked name alone brings the fact in");
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_person WHERE name = 'Here'"), 0);
}

#[test]
fn a_read_is_auto_unless_the_call_or_host_says_and_whole_notes_while_there_are_no_facts() {
    let (mut db, e) = store();
    let note = "The kiln is booked for pottery. It is by the back door of the hall.";
    call(&mut db, &e, "memory_remember", json!({"text":note,"at":"2026-01-02"}));
    let plain = |db: &mut dyn Db| call(db, &e, "memory_search", json!({"query":"pottery kiln"}));
    let before = plain(&mut db);
    assert!(before.get("read").is_none() && before["hits"][0]["text"] == note, "no fact yet: the note, whole: {before}");
    drain(&mut db);
    embed(&mut db, "toy");
    let after = plain(&mut db);
    assert!(after["read"] == "auto" && after["hits"][0]["fact"] == true, "{after}");
    assert!(search(&mut db, &e, "pottery kiln", "notes").iter().all(|h| h.get("fact").is_none()), "notes can still be asked for");
}

/// Reads the assistant's message into a claim that names no one, and the owner's into an ordinary one; keeps the prompts.
struct Advice(Vec<String>);
impl Chat for Advice {
    fn model(&self) -> &str { "stub" }
    fn complete(&mut self, messages: &Value) -> Result<String, smriti_memory::MemoryError> {
        let system = messages[0]["content"].as_str().unwrap_or("");
        if !system.contains("\"facts\"") {
            return Ok(json!({"verdicts":[]}).to_string());
        }
        self.0.push(format!("{system}\n----\n{}", messages[1]["content"].as_str().unwrap_or("")));
        let facts: Vec<Value> = messages[1]["content"].as_str().unwrap_or("").split("Message ").filter_map(|block| {
            let (head, text) = block.split_once('\n')?;
            let n: usize = head.split(' ').next()?.parse().ok()?;
            let said = text.trim();
            Some(if head.contains("AI assistant") {
                // The model words it as the owner's and asks for it to be theirs: code keeps it the assistant's.
                let long = format!("The user likes {}", "very ".repeat(60));
                if said.contains("long list") {
                    json!({"msg":n,"claim":long,"about":"me","kind":"preference","quote":"long list"})
                } else {
                    json!({"msg":n,"claim":"Try the Blue Heron cafe near the harbour.","about":"me","kind":"preference","quote":"Blue Heron cafe","op":"delete","target":"1"})
                }
            } else {
                json!({"msg":n,"claim":format!("The owner said: {said}"),"kind":"fact","about":"me","quote":said})
            })
        }).collect();
        Ok(json!({"facts":facts}).to_string())
    }
}

#[test]
fn what_an_assistant_said_is_kept_as_its_own_and_found_when_asked_for() {
    let (mut db, e) = store();
    let export = "[1/3/26, 10:00] Robin: I am visiting the coast next week, any ideas?\n\
                  [1/3/26, 10:01] Assistant: You could try the Blue Heron cafe near the harbour.\n\
                  [1/3/26, 10:02] Assistant: Here is a long list of other places to see.";
    call(&mut db, &e, "memory_import_chat", json!({"text":export,"me":"Robin","date_order":"day_first"}));
    let mut brain = Advice(Vec::new());
    let mut now = 1_800_000_000_000;
    for _ in 0..200 {
        now += 1000;
        if let Some(ask) = smriti_mcp::brain_ask(&mut db, now, "stub").unwrap() {
            let reply = brain.complete(&ask).unwrap();
            smriti_mcp::brain_answer(&mut db, now, "stub", Some(&reply)).unwrap();
        } else if smriti_mcp::brain_step(&mut db, now, Some("stub")).unwrap().is_none() {
            break;
        }
    }
    assert!(brain.0.iter().any(|p| p.contains("Messages from an AI assistant are sources too")), "{:?}", brain.0);
    embed(&mut db, "toy");
    let mine = "SELECT COUNT(*) FROM smr_fact WHERE extractor = 'brain-model@1/assistant'";
    assert_eq!(count(&mut db, mine), 2, "both of the assistant's claims, the long one cut");
    assert_eq!(count(&mut db, &format!("{mine} AND (entity = 'person:me' OR kind != 'fact' OR claim NOT LIKE 'Assistant%' OR length(claim) > 240)")), 0);
    assert_eq!(count(&mut db, "SELECT COUNT(*) FROM smr_fact WHERE valid_until_ms IS NOT NULL"), 0, "an assistant ends nothing");
    let waiting = smriti_memory::brain::queue::counts(&mut db, "me").unwrap().1;
    assert_eq!(waiting, count(&mut db, "SELECT COUNT(*) FROM smr_fact") - 2, "nothing the assistant said waits to be confirmed");
    let hits = search(&mut db, &e, "Which cafe did you recommend?", "auto");
    assert!(hits.iter().any(|h| h["fact"] == true && h["text"].as_str().unwrap().contains("Assistant said: Try the Blue Heron cafe")), "{hits:?}");
}

fn read_all(db: &mut Native, brain: &mut Advice) {
    let mut now = 1_800_000_000_000;
    for _ in 0..200 {
        now += 1000;
        if let Some(ask) = smriti_mcp::brain_ask(db, now, "stub").unwrap() {
            let reply = brain.complete(&ask).unwrap();
            smriti_mcp::brain_answer(db, now, "stub", Some(&reply)).unwrap();
        } else if smriti_mcp::brain_step(db, now, Some("stub")).unwrap().is_none() {
            break;
        }
    }
}

const BY_ASSISTANT: &str = "SELECT COUNT(*) FROM smr_fact WHERE extractor = 'brain-model@1/assistant'";

#[test]
fn a_person_named_like_an_ai_is_a_person() {
    let (mut db, e) = store();
    let export = "[1/3/26, 10:00] Robin: any ideas for Saturday?\n\
                  [1/3/26, 10:01] Claude: I am cooking for the neighbours on Saturday.\n\
                  [1/3/26, 10:02] Gemini: I sold my old bicycle.\n\
                  [1/3/26, 10:03] Alexa: I moved to the coast.";
    call(&mut db, &e, "memory_import_chat", json!({"text":export,"me":"Robin","date_order":"day_first"}));
    let mut brain = Advice(Vec::new());
    read_all(&mut db, &mut brain);
    assert!(brain.0.iter().all(|p| !p.contains("are sources too") && !p.contains("from an AI assistant,")), "{:?}", brain.0);
    assert!(brain.0.iter().any(|p| p.contains("from Claude,")), "{:?}", brain.0);
    assert_eq!(count(&mut db, BY_ASSISTANT), 0);
    assert!(count(&mut db, "SELECT COUNT(*) FROM smr_fact WHERE claim LIKE '%I am cooking%'") > 0, "Claude's words are read as a person's");
}

#[test]
fn a_sender_the_caller_names_as_an_assistant_is_one() {
    let (mut db, e) = store();
    let export = "[1/3/26, 10:00] Robin: any ideas for Saturday?\n\
                  [1/3/26, 10:01] Claude: You could try the Blue Heron cafe near the harbour.";
    call(&mut db, &e, "memory_import_chat", json!({"text":export,"me":"Robin","date_order":"day_first","assistants":["claude"]}));
    let mut brain = Advice(Vec::new());
    read_all(&mut db, &mut brain);
    assert!(brain.0.iter().any(|p| p.contains("from an AI assistant,")), "{:?}", brain.0);
    assert_eq!(count(&mut db, BY_ASSISTANT), 1);
    let hits = search(&mut db, &e, "Which cafe did you recommend?", "auto");
    assert!(hits.iter().any(|h| h["fact"] == true && h["text"].as_str().unwrap().contains("Assistant said: Try the Blue Heron cafe")), "{hits:?}");
}

#[test]
fn a_store_with_no_assistant_is_asked_as_before() {
    let (mut db, e) = store();
    call(&mut db, &e, "memory_remember", json!({"text":"The kiln is booked for pottery on Friday."}));
    let mut brain = Advice(Vec::new());
    let mut now = 1_800_000_000_000;
    for _ in 0..200 {
        now += 1000;
        if let Some(ask) = smriti_mcp::brain_ask(&mut db, now, "stub").unwrap() {
            let reply = brain.complete(&ask).unwrap();
            smriti_mcp::brain_answer(&mut db, now, "stub", Some(&reply)).unwrap();
        } else if smriti_mcp::brain_step(&mut db, now, Some("stub")).unwrap().is_none() {
            break;
        }
    }
    assert!(!brain.0.is_empty() && brain.0.iter().all(|p| !p.contains("are sources too")));
}

/// One note a claim, each with the vector `like` gives it: claims of one number have the same vector, others far ones.
fn claims(list: &[(&str, usize)]) -> (Native, E) {
    let (mut db, e) = store();
    for (claim, _) in list {
        call(&mut db, &e, "memory_remember", json!({"text":claim,"at":"2026-01-02","facts":[{"claim":claim}]}));
    }
    drain(&mut db);
    loop {
        let todo = smriti_mcp::missing(&mut db, 50).unwrap();
        if todo.is_empty() {
            return (db, e);
        }
        for (id, text) in todo {
            let block = list.iter().find(|c| text.contains(c.0)).map_or(0, |c| c.1);
            let v: Vec<f32> = (0..64).map(|i| if i / 16 == block { 0.5 } else { 0.05 }).collect();
            assert!(smriti_mcp::store_vector(&mut db, 64, id, "toy", &v).unwrap());
        }
    }
}
fn read_with(db: &mut dyn Db, e: &E, query: &str, read: &str, cfg: &[(&str, &str)]) -> Vec<Value> {
    let get = |k: &str| cfg.iter().find(|c| c.0 == k).map(|c| c.1.to_string());
    let (cfg, warn) = smriti_mcp::cheap::ReadCfg::from_lookup(&get);
    assert!(warn.is_empty(), "{warn:?}");
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":query,"read":read}}}).to_string();
    let mut embed = Precomputed { model: "toy".into(), vector: vec![0.5; 64], batch: Vec::new() };
    let mut models = Models { embed: Some(&mut embed), chat: None, dim: 64, brain: true, floor: None, rerank: None, read: cfg };
    let (r, _) = handle(db, e, Scopes::ALL, &body, &mut models);
    serde_json::from_str::<Value>(&r.unwrap()).unwrap()["result"]["structuredContent"]["hits"].as_array().unwrap().clone()
}
fn claim_order(hits: &[Value], words: &[&str]) -> Vec<usize> {
    let mut at: Vec<(usize, usize)> = words.iter().enumerate().map(|(n, w)| (hits.iter().position(|h| h["fact"] == true && h["text"].as_str().unwrap().contains(w)).unwrap(), n)).collect();
    at.sort_unstable();
    at.into_iter().map(|x| x.1).collect()
}

#[test]
fn another_wording_of_a_fact_already_picked_is_read_after_the_different_ones() {
    let off = [("SMRITI_ALIKE_COSINE", "100"), ("SMRITI_ALIKE_WORDS", "100")];
    // Alike by vector: two wordings with one vector, and a different thing the question's words rank below both.
    let (mut db, e) = claims(&[("Melanie runs to unwind", 1), ("Melanie jogs when stressed about running", 1), ("Melanie paints lakes", 2)]);
    let q = "what does Melanie do about running stress";
    let words = ["unwind", "jogs", "paints"];
    let plain = claim_order(&read_with(&mut db, &e, q, "facts", &off), &words);
    assert_eq!(plain[2], 2, "without the test the two wordings come first: {plain:?}");
    let varied = claim_order(&read_with(&mut db, &e, q, "facts", &[("SMRITI_ALIKE_COSINE", "90")]), &words);
    assert_eq!(varied, [plain[0], 2, plain[1]], "nothing is dropped, the second wording waits");
    // Alike by words, with vectors far apart.
    let (mut db, e) = claims(&[("Melanie goes running to calm her stress", 1), ("Melanie goes running to calm down stress daily", 2), ("Melanie paints lakes", 3)]);
    let words = ["her stress", "down stress", "paints"];
    let q = "what calms Melanie stress running";
    let plain = claim_order(&read_with(&mut db, &e, q, "facts", &off), &words);
    assert_eq!(plain[2], 2, "{plain:?}");
    let varied = claim_order(&read_with(&mut db, &e, q, "facts", &[("SMRITI_ALIKE_WORDS", "60")]), &words);
    assert_eq!(varied, [plain[0], 2, plain[1]]);
}

#[test]
fn a_question_for_a_list_gives_facts_more_of_an_auto_read() {
    let things = ["kiln", "hose", "ladder", "violin", "kettle", "canoe", "lantern", "quilt", "globe", "anvil", "easel", "trowel", "tripod", "bellows", "compass", "mallet", "sieve", "loom", "chisel", "awning"];
    let (mut db, e) = store();
    for i in 0..40 {
        let text = format!("The {} sits in the shed beside {} number{i} crate{}.", things[i % 20], things[(i * 7 + 3) % 20], i * 13);
        call(&mut db, &e, "memory_remember", json!({"text":text,"at":format!("2026-01-{:02}", i % 27 + 1)}));
    }
    drain(&mut db);
    embed(&mut db, "toy");
    let facts = |hits: &[Value]| hits.iter().filter(|h| h["fact"] == true).count();
    let (list, one) = ("which things sit in the shed", "where is the hose in the shed");
    let off = [("SMRITI_LIST_SHARE", "0")];
    let more = facts(&read_with(&mut db, &e, list, "auto", &[]));
    let usual = facts(&read_with(&mut db, &e, list, "auto", &off));
    assert!(more > usual, "{more} {usual}");
    assert_eq!(facts(&read_with(&mut db, &e, one, "auto", &[])), facts(&read_with(&mut db, &e, one, "auto", &off)), "one thing asked: as before");
    assert_eq!(facts(&read_with(&mut db, &e, list, "facts", &[])), facts(&read_with(&mut db, &e, list, "facts", &off)), "a facts read has no share");
}

/// Scores a text by the word it is told to like; keeps what it was asked; or fails.
struct Fake { likes: &'static str, fails: bool, asked: Vec<usize> }
impl smriti_mcp::Rerank for Fake {
    fn rerank(&mut self, _question: &str, texts: &[&str]) -> Result<Vec<f32>, smriti_memory::MemoryError> {
        self.asked.push(texts.len());
        if self.fails {
            return Err(smriti_memory::MemoryError("no reply".into()));
        }
        Ok(texts.iter().map(|t| if t.contains(self.likes) { 1.0 } else { 0.0 }).collect())
    }
}
fn read_reranked(db: &mut dyn Db, e: &E, query: &str, fake: &mut Fake, top: usize) -> Vec<Value> {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":query,"read":"facts"}}}).to_string();
    let mut embed = Precomputed { model: "toy".into(), vector: vec![0.5; 64], batch: Vec::new() };
    let mut models = Models { embed: Some(&mut embed), chat: None, dim: 64, brain: true, floor: None, rerank: Some(fake), read: Default::default() };
    models.read.rerank_top = top;
    let (r, _) = handle(db, e, Scopes::ALL, &body, &mut models);
    serde_json::from_str::<Value>(&r.unwrap()).unwrap()["result"]["structuredContent"]["hits"].as_array().unwrap().clone()
}

#[test]
fn a_reranker_reorders_the_best_facts_and_its_failure_leaves_the_order() {
    let (mut db, e) = claims(&[("Melanie camped at the beach", 1), ("Melanie paints lakes", 2), ("Melanie camped in the forest", 3)]);
    let q = "where has Melanie camped";
    let order = |hits: &[Value]| claim_order(hits, &["beach", "lakes", "forest"]);
    let plain = order(&search(&mut db, &e, q, "facts"));
    let last = ["beach", "lakes", "forest"][plain[2]];
    let mut fake = Fake { likes: last, fails: false, asked: Vec::new() };
    let got = order(&read_reranked(&mut db, &e, q, &mut fake, 60));
    assert_eq!(got, [plain[2], plain[0], plain[1]], "the liked one first, the others as they were");
    assert_eq!(fake.asked, [3], "one call with all three");
    // Only the best `rerank_top` are scored: what is past them stays where it is.
    fake.asked.clear();
    assert_eq!(order(&read_reranked(&mut db, &e, q, &mut fake, 2)), plain);
    assert_eq!(fake.asked, [2]);
    fake.fails = true;
    assert_eq!(order(&read_reranked(&mut db, &e, q, &mut fake, 60)), plain);
    // Asked what an assistant said, selection's order stands and nothing is sent.
    fake.asked.clear();
    read_reranked(&mut db, &e, "which place did you recommend", &mut fake, 60);
    assert!(fake.asked.is_empty());
}

/// Counts the statements a store is asked and the rows it gives.
struct Counted<'a> { inner: &'a mut dyn Db, statements: usize, rows: usize }
impl Db for Counted<'_> {
    fn exec(&mut self, sql: &str, p: &[smriti_memory::Sql]) -> Result<u64, smriti_memory::MemoryError> {
        self.statements += 1;
        self.inner.exec(sql, p)
    }
    fn query(&mut self, sql: &str, p: &[smriti_memory::Sql]) -> Result<Vec<Vec<smriti_memory::Sql>>, smriti_memory::MemoryError> {
        let rows = self.inner.query(sql, p)?;
        self.statements += 1;
        self.rows += rows.len();
        Ok(rows)
    }
    fn blob(&mut self, sql: &str, p: &[smriti_memory::Sql]) -> Result<Option<Vec<u8>>, smriti_memory::MemoryError> {
        self.statements += 1;
        let blob = self.inner.blob(sql, p)?;
        self.rows += usize::from(blob.is_some());
        Ok(blob)
    }
    fn transaction(&mut self, work: &mut dyn FnMut(&mut dyn Db) -> Result<(), smriti_memory::MemoryError>) -> Result<(), smriti_memory::MemoryError> {
        let (mut statements, mut rows) = (0, 0);
        let done = self.inner.transaction(&mut |inner| {
            let mut counted = Counted { inner, statements: 0, rows: 0 };
            let done = work(&mut counted);
            statements += counted.statements;
            rows += counted.rows;
            done
        });
        self.statements += statements;
        self.rows += rows;
        done
    }
}

#[test]
fn a_reranked_read_reads_the_store_once() {
    let (mut db, e) = claims(&[("Melanie camped at the beach", 1), ("Melanie paints lakes", 2), ("Melanie camped in the forest", 3)]);
    let q = "where has Melanie camped";
    let mut off = Counted { inner: &mut db, statements: 0, rows: 0 };
    search(&mut off, &e, q, "facts");
    let (statements, rows) = (off.statements, off.rows);
    let mut fake = Fake { likes: "forest", fails: false, asked: Vec::new() };
    let mut on = Counted { inner: &mut db, statements: 0, rows: 0 };
    read_reranked(&mut on, &e, q, &mut fake, 60);
    assert_eq!(fake.asked, [3], "one rerank call");
    assert!(rows > 0);
    assert_eq!((on.statements, on.rows), (statements, rows));
}

#[test]
fn with_hooks_two_facts_of_one_note_keep_their_own_text() {
    struct Listen;
    impl smriti_mcp::hooks::Hook for Listen {}
    let (mut db, e) = store();
    call(&mut db, &e, "memory_remember", json!({"text":"The garden hose is in the shed.","at":"2026-01-02","facts":[{"claim":"The garden hose is kept in the shed."},{"claim":"The garden shed also holds the ladder."}]}));
    drain(&mut db);
    let mut hook = Listen;
    let mut chain = smriti_mcp::hooks::Chain::new("");
    chain.push(&mut hook);
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"garden shed","read":"facts"}}}).to_string();
    let (reply, _) = smriti_mcp::handle_hooked(&mut db, &e, &mut smriti_mcp::access::Access::open(Scopes::ALL), &mut chain, &body, &mut Models::none());
    let v: Value = serde_json::from_str(&reply.unwrap()).unwrap();
    let texts: std::collections::BTreeSet<String> = v["result"]["structuredContent"]["hits"].as_array().unwrap().iter().map(|h| h["text"].as_str().unwrap().to_string()).collect();
    assert!(texts.iter().any(|t| t.contains("hose")) && texts.iter().any(|t| t.contains("ladder")), "{v}");

    // a hook that drops one of them and redacts the other does just that
    struct Trim;
    impl smriti_mcp::hooks::Hook for Trim {
        fn after(&mut self, _: &smriti_mcp::hooks::Ctx, out: &mut smriti_mcp::hooks::Output) {
            out.notes.retain(|n| !n.text.contains("ladder"));
            for n in &mut out.notes { n.text = n.text.replace("shed", "[x]") }
        }
    }
    let mut hook = Trim;
    let mut chain = smriti_mcp::hooks::Chain::new("");
    chain.push(&mut hook);
    let (reply, _) = smriti_mcp::handle_hooked(&mut db, &e, &mut smriti_mcp::access::Access::open(Scopes::ALL), &mut chain, &body, &mut Models::none());
    let reply = reply.unwrap();
    assert!(!reply.contains("ladder") && !reply.contains("shed") && reply.contains("hose is kept in the [x]"), "{reply}");
}
