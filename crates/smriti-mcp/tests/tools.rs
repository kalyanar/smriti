//! The tool layer over rusqlite, synthetic notes only.
use smriti_memory::Db as _;
use smriti_memory::native::Native;
use serde_json::{Value, json};
use smriti_mcp::{After, Env, Models, Scopes, handle};
use std::cell::Cell;

struct E(Cell<i64>, Cell<u8>);
impl Env for E {
    fn now_ms(&self) -> i64 { self.0.set(self.0.get() + 1000); self.0.get() }
    fn random(&self, out: &mut [u8]) { for b in out { self.1.set(self.1.get().wrapping_add(7)); *b = self.1.get() } }
}
fn call(db: &mut Native, e: &E, sc: Scopes, tool: &str, args: Value) -> (Value, After) {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
    let (r, after) = handle(db, e, sc, &body, &mut Models::none());
    (serde_json::from_str(&r.unwrap()).unwrap(), after)
}
fn ok(v: &Value) -> &Value { assert_eq!(v["result"]["isError"], false, "{v}"); &v["result"]["structuredContent"] }

#[test]
fn round_trip() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(1_700_000_000_000), Cell::new(0));
    let sc = Scopes::ALL;
    let (r, _) = call(&mut db, &e, sc, "memory_remember", json!({"text":"Asha prefers green tea over coffee"}));
    let key = ok(&r)["key"].as_str().unwrap().to_string();
    let (r, _) = call(&mut db, &e, sc, "memory_search", json!({"query":"tea"}));
    assert_eq!(ok(&r)["hits"][0]["key"], key.as_str());
    let (r, _) = call(&mut db, &e, sc, "memory_update", json!({"key":key,"text":"Asha prefers oolong tea"}));
    let k2 = ok(&r)["key"].as_str().unwrap().to_string();
    assert!(k2.ends_with(":v2"));
    let (r, _) = call(&mut db, &e, sc, "memory_search", json!({"query":"green"}));
    assert_eq!(ok(&r)["count"], 0, "the old text is out of the index");
    let (r, _) = call(&mut db, &e, sc, "memory_item", json!({"key":key}));
    assert_eq!(ok(&r)["state"], "replaced");
    let (r, _) = call(&mut db, &e, sc, "memory_export", json!({}));
    assert_eq!(ok(&r)["count"], 2);
    // forgetting the latest also destroys the history
    let (r, _) = call(&mut db, &e, sc, "memory_forget", json!({"key":k2}));
    assert_eq!(ok(&r)["forgotten"], 2);
    let (r, _) = call(&mut db, &e, sc, "memory_item", json!({"key":key}));
    assert_eq!(ok(&r)["text"], "");
    let (r, _) = call(&mut db, &e, sc, "memory_export", json!({}));
    assert_eq!(ok(&r)["count"], 0);
    // erase needs the phrase and the admin scope
    let (r, _) = call(&mut db, &e, sc, "memory_erase", json!({"confirm":"yes"}));
    assert_eq!(r["result"]["isError"], true);
    let (r, _) = call(&mut db, &e, Scopes::READ_WRITE, "memory_erase", json!({"confirm":"erase everything"}));
    assert_eq!(r["result"]["isError"], true);
    let (r, after) = call(&mut db, &e, sc, "memory_erase", json!({"confirm":"erase everything"}));
    assert!(after.erased); ok(&r);
    let n = smriti_memory::Db::query(&mut db, "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'smriti_mem%'", &[]).unwrap();
    assert_eq!(n[0][0].int(), Some(0));
}

#[test]
fn protocol() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(0), Cell::new(0));
    let (r, _) = handle(&mut db, &e, Scopes { read: true, ..Default::default() }, r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#, &mut Models::none());
    let v: Value = serde_json::from_str(&r.unwrap()).unwrap();
    let names: Vec<&str> = v["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["memory_search", "memory_item", "memory_export", "memory_answer", "memory_pages", "memory_people", "memory_facts"]);
    assert!(handle(&mut db, &e, Scopes::ALL, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, &mut Models::none()).0.is_none());
    let (r, _) = handle(&mut db, &e, Scopes::ALL, "{nope", &mut Models::none());
    assert!(r.unwrap().contains("-32700"));
    let (r, _) = handle(&mut db, &e, Scopes::ALL, r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#, &mut Models::none());
    assert!(r.unwrap().contains("2025-11-25"));
}

/// A toy embedder with synonym groups, so a query with no shared word still lands near its note.
struct Toy;
impl smriti_memory::Embedder for Toy {
    fn model(&self) -> &str { "toy" }
    fn embed(&mut self, text: &str, _k: smriti_memory::Kind) -> Result<Vec<f32>, smriti_memory::MemoryError> {
        let groups: [&[&str]; 3] = [&["car", "automobile", "vehicle"], &["tea", "chai"], &["garden", "plants"]];
        let mut v = vec![0.0f32; 8];
        for w in text.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
            for (i, g) in groups.iter().enumerate() { if g.contains(&w) { v[i] += 1.0 } }
        }
        Ok(v)
    }
}

#[test]
fn vectors_and_reembed() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(0), Cell::new(0));
    let mut toy = Toy;
    let q = |db: &mut Native, tool: &str, args: Value, toy: &mut Toy, dim: usize| -> Value {
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
        let mut m = Models { read: Default::default(), embed: Some(toy), chat: None, dim, brain: false, floor: None, rerank: None };
        serde_json::from_str(&handle(db, &e, Scopes::ALL, &body, &mut m).0.unwrap()).unwrap()
    };
    // a note written before any model, then one with
    let r = call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"text":"I drive a car to work"})).0;
    assert_eq!(ok(&r)["vector"], false);
    let r = q(&mut db, "memory_remember", json!({"text":"My plants need water in the garden"}), &mut toy, 8);
    assert_eq!(ok(&r)["vector"], true);
    // no shared word, found by meaning (the note with a vector); the unembedded one is found after the backfill
    let r = q(&mut db, "memory_search", json!({"query":"gardens"}), &mut toy, 8);
    assert_eq!(ok(&r)["vector"], "used");
    let mut m = Models { read: Default::default(), embed: Some(&mut toy), chat: None, dim: 8, brain: false, floor: None, rerank: None };
    assert!(smriti_mcp::has_missing(&mut db).unwrap());
    let (done, _) = smriti_mcp::backfill(&mut db, &mut m, 10).unwrap();
    assert_eq!(done, 1);
    assert!(!smriti_mcp::has_missing(&mut db).unwrap());
    let r = q(&mut db, "memory_search", json!({"query":"automobile"}), &mut toy, 8);
    assert_eq!(ok(&r)["hits"][0]["text"], "I drive a car to work", "found by meaning, no shared word");
    let r = q(&mut db, "memory_search", json!({"query":"zebra"}), &mut toy, 8);
    assert_eq!(ok(&r)["count"], 0, "an unrelated query returns no vector hit (the similarity floor)");
    // a different model resets and re-embeds
    assert_eq!(smriti_mcp::reembed_reset(&mut db).unwrap(), 2);
    assert!(smriti_mcp::has_missing(&mut db).unwrap());
    // keyword search still works with no model
    let r = call(&mut db, &e, Scopes::ALL, "memory_search", json!({"query":"garden"})).0;
    assert_eq!(ok(&r)["count"], 1);
}

struct Canned(String);
impl smriti_mcp::Chat for Canned {
    fn model(&self) -> &str { "canned" }
    fn complete(&mut self, _m: &Value) -> Result<String, smriti_memory::MemoryError> { Ok(self.0.clone()) }
}
#[test]
fn answers_rest_on_cited_notes() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(0), Cell::new(0));
    call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"text":"The club trip budget is 4500 rupees per member."}));
    let ask = |db: &mut Native, reply: &str, q: &str| -> Value {
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_answer","arguments":{"question":q}}}).to_string();
        let mut chat = Canned(reply.into());
        let mut m = Models { read: Default::default(), embed: None, chat: Some(&mut chat), dim: 0, brain: false, floor: None, rerank: None };
        serde_json::from_str(&handle(db, &e, Scopes::ALL, &body, &mut m).0.unwrap()).unwrap()
    };
    let good = ask(&mut db, r#"{"answer":"4500 rupees per member","cites":[1]}"#, "club trip budget");
    assert_eq!(ok(&good)["recorded"], true);
    assert_eq!(ok(&good)["cites"].as_array().unwrap().len(), 1);
    let invented = ask(&mut db, r#"{"answer":"5000 rupees","cites":[1]}"#, "club trip budget");
    assert_eq!(ok(&invented)["recorded"], false, "a number the note lacks is refused");
    let uncited = ask(&mut db, r#"{"answer":"4500","cites":[]}"#, "club trip budget");
    assert_eq!(ok(&uncited)["recorded"], false);
    let none = ask(&mut db, r#"{"answer":null,"cites":[]}"#, "club trip budget");
    assert_eq!(ok(&none)["recorded"], false);
    let nomatch = ask(&mut db, r#"{"answer":"x","cites":[1]}"#, "zzzz unrelated");
    assert_eq!(ok(&nomatch)["recorded"], false, "no matching note: no model call is needed");
    let r = call(&mut db, &e, Scopes::ALL, "memory_answer", json!({"question":"club trip budget"})).0;
    assert_eq!(r["result"]["isError"], true, "no chat model set");
}

#[test]
fn an_open_contradiction_is_support_for_saying_the_notes_disagree() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(0), Cell::new(0));
    let mut keys = Vec::new();
    for t in ["Meera's violin lesson is on Thursday.", "Meera's violin lesson is on Saturday."] {
        keys.push(ok(&call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"text":t})).0)["key"].as_str().unwrap().to_string());
    }
    for (i, (claim, k)) in [("Meera has a violin lesson on Thursday.", &keys[0]), ("Meera has a violin lesson on Saturday.", &keys[1])].iter().enumerate() {
        db.exec("INSERT INTO smr_fact(subject, section, claim, kind, entity, attributed_to, attribute, valid_from_ms, source, span, extractor, value_hash, status, recorded_ms) VALUES('me','notes',?,'fact','person:me','','session_day',?,?,'x','t',?,'proposed',1)",
            &[(*claim).into(), (i as i64).into(), format!("note:{k}").as_str().into(), format!("h{i}").as_str().into()]).unwrap();
    }
    db.exec("INSERT INTO smr_contradiction(subject, section, a, b, entity, attribute, severity, kind, pair_hash, status, recorded_ms) VALUES('me','notes','fact:1','fact:2','person:me','session_day','medium','typed','p','open',1)", &[]).unwrap();
    let ask = |db: &mut Native, reply: &str| -> Value {
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_answer","arguments":{"question":"When is Meera's violin lesson?"}}}).to_string();
        let mut chat = Canned(reply.into());
        let mut m = Models { read: Default::default(), embed: None, chat: Some(&mut chat), dim: 0, brain: true, floor: None, rerank: None };
        serde_json::from_str(&handle(db, &e, Scopes::ALL, &body, &mut m).0.unwrap()).unwrap()
    };
    // The notes are numbered with the open contradiction first; an answer quoting both values and the notes' keys is supported by it.
    let reply = format!(r#"{{"answer":"Thursday per note {}, Saturday per note {}; not settled yet","cites":[1]}}"#, keys[0], keys[1]);
    let r = ask(&mut db, &reply);
    assert_eq!(ok(&r)["recorded"], true, "{r}");
    assert!(ok(&r)["cites"][0]["key"].as_str().unwrap().starts_with("contradiction:"));
    // Once settled it is no longer offered.
    db.exec("UPDATE smr_contradiction SET status = 'resolved'", &[]).unwrap();
    let r2 = ask(&mut db, &reply);
    assert_eq!(ok(&r2)["recorded"], false, "{r2}");
}

#[test]
fn notes_can_be_dated_and_stored_many_at_once() {
    use smriti_mcp::parse_at;
    assert_eq!(parse_at("1970-01-02").unwrap(), 86_400_000);
    assert_eq!(parse_at("1970-01-01T01:00:00Z").unwrap(), 3_600_000);
    assert_eq!(parse_at("1970-01-01 05:30:00+05:30").unwrap(), 0);
    assert_eq!(parse_at("1970-01-01T00:00:00-01:00").unwrap(), 3_600_000);
    assert!(parse_at("last tuesday").is_err() && parse_at("2026-02-30").is_err() && parse_at("2026-13-01").is_err());
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(0), Cell::new(0));
    let one = call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"text":"Dated note about a garden.","at":"2024-11-05T09:30:00Z"})).0;
    let key = ok(&one)["key"].as_str().unwrap().to_string();
    let item = call(&mut db, &e, Scopes::ALL, "memory_item", json!({"key":key})).0;
    assert_eq!(ok(&item)["at_ms"], 1_730_799_000_000i64);
    let bad = call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"text":"x","at":"someday"})).0;
    assert_eq!(bad["result"]["isError"], true);
    // Many at once: one embedding request for all of them.
    struct Counting(std::rc::Rc<Cell<(u32, u32)>>);
    impl smriti_memory::Embedder for Counting {
        fn model(&self) -> &str { "count" }
        fn embed(&mut self, _t: &str, _k: smriti_memory::Kind) -> Result<Vec<f32>, smriti_memory::MemoryError> { let c = self.0.get(); self.0.set((c.0 + 1, c.1)); Ok(vec![1.0, 0.0, 0.0, 0.0]) }
        fn embed_batch(&mut self, t: &[&str], _k: smriti_memory::Kind) -> Result<Vec<Vec<f32>>, smriti_memory::MemoryError> { let c = self.0.get(); self.0.set((c.0, c.1 + 1)); Ok(t.iter().map(|_| vec![0.0, 1.0, 0.0, 0.0]).collect()) }
    }
    let calls = std::rc::Rc::new(Cell::new((0, 0)));
    let mut emb = Counting(calls.clone());
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_remember","arguments":{"notes":[{"text":"one"},{"text":"two","at":"2025-01-02"},{"text":"three","kind":"decision"}]}}}).to_string();
    let mut m = Models { read: Default::default(), embed: Some(&mut emb), chat: None, dim: 4, brain: false, floor: None, rerank: None };
    let r: Value = serde_json::from_str(&handle(&mut db, &e, Scopes::ALL, &body, &mut m).0.unwrap()).unwrap();
    assert_eq!(ok(&r)["stored"], 3);
    assert_eq!(ok(&r)["vectors"], 3);
    assert_eq!(calls.get(), (0, 1), "one batched request, no single ones");
    let none = call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"notes":[]})).0;
    assert_eq!(none["result"]["isError"], true);
}

#[test]
fn a_chat_message_over_the_note_limit_is_cut_not_refused() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(0), Cell::new(0));
    let long = "The long plan goes on. ".repeat(500);
    let chat = format!("16/03/2026, 9:00 am - Kavya: {long}\n16/03/2026, 9:05 am - Joseph: Short one after it.");
    let r = call(&mut db, &e, Scopes::ALL, "memory_import_chat", json!({"text":chat})).0;
    let v = ok(&r);
    assert_eq!(v["added"], 2, "{v}");
    assert_eq!(v["truncated"], 1);
    assert!(v["note"].as_str().unwrap().contains("[cut]"));
}

#[test]
fn the_answer_prompt_carries_twelve_dated_notes_and_today() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(0), Cell::new(0));
    for i in 0..14 {
        let body = format!("Refinery process {i}: the Lake Charles plant runs unit number {i}. {}", "Detail about the plant. ".repeat(40));
        call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"text":body,"at":format!("2025-03-{:02}", i + 1)}));
    }
    let mut m = Models::none();
    let p = smriti_mcp::answer::prepare(&mut db, &mut m, "Which refinery processes does the Lake Charles plant run?", 1_773_000_000_000).unwrap();
    assert!(p.notes.len() >= 10 && p.notes.len() <= 12, "{} notes", p.notes.len());
    assert!(p.notes.iter().all(|(_, t)| t.starts_with("(2025-03-") && t.len() > 700), "each note keeps its date and its full text");
    let prompt = p.messages.to_string();
    assert!(prompt.contains("Today is 2026-03-08"), "{prompt}");
}

/// The reply shape that was refused on the live host: the model puts citation markers inside the answer ("[1, 4]"), and those are note
/// numbers, not claims. Numbers that the cited sources hold (a date written without its zero) pass; one that no source holds is refused.
#[test]
fn citation_markers_in_an_answer_are_not_numbers_to_check() {
    use smriti_mcp::answer::{Prepared, finish};
    let p = Prepared {
        stats: Default::default(),
        question: "When is Meera's violin lesson?".into(),
        notes: vec![
            ("contradiction:1".into(), "Open contradiction, not settled yet: the notes disagree. \"Meera has a violin lesson on Thursday\" (note wa/aaa/1) and \"Meera has a violin lesson on Saturday\" (note wa/aaa/2).".into()),
            ("wa/aaa/1".into(), "(2026-03-20) Meera has a violin lesson on Thursday.".into()),
            ("wa/aaa/2".into(), "(2026-03-21) Meera has a violin lesson on Saturday.".into()),
            ("page:profile-person-meera".into(), "# Meera: profile\n- Meera has a violin lesson on Thursday. From 2026-03-20.".into()),
        ],
        messages: serde_json::json!([]),
        today: "2026-03-22".into(),
    };
    let reply = |a: &str, c: &str| format!(r#"{{"answer":"{a}","cites":{c}}}"#);
    // The refused shape: markers with note numbers (4, 3) that appear nowhere in the cited notes' text.
    let r = finish(&p, &reply("Meera's violin lesson is either on Thursday [1, 4] or on Saturday [1, 2, 3].", "[1, 2, 3, 4]"));
    assert_eq!(r["recorded"], true, "{r}");
    assert_eq!(finish(&p, &reply("Either Thursday [2-3] or Saturday [1]", "[1, 2, 3]"))["recorded"], true);
    // A date the sources hold, written without its zero or in words, is the same number.
    assert_eq!(finish(&p, &reply("Thursday 20 March [2], or Saturday 21 March [3]", "[2, 3]"))["recorded"], true);
    assert_eq!(finish(&p, &reply("The lesson is on 3 March [2]", "[2]"))["recorded"], true, "03 in the date is 3");
    // A number no source holds is still refused, with or without markers around it.
    let bad = finish(&p, &reply("Meera's lesson is on Thursday at 5 [1, 2]", "[1, 2]"));
    assert_eq!(bad["recorded"], false, "{bad}");
    assert!(bad["reason"].as_str().unwrap().contains("number"));
    assert_eq!(finish(&p, &reply("It is on Thursday 25 March [2]", "[2]"))["recorded"], false);
    // A bracket that holds a number as a claim is not a marker when it has words in it.
    assert_eq!(finish(&p, &reply("It is on Thursday [at 7] [2]", "[2]"))["recorded"], false);
}

/// A worked-out number (a total, a count, the days between two dates) is accepted only when the reply lists how it was worked out and the
/// code recomputes it from numbers, items and dates that the cited notes hold. A number no source holds and no checked sum explains is still refused.
#[test]
fn a_worked_out_number_is_accepted_only_when_it_recomputes_from_the_cited_notes() {
    fn p_clone(p: &smriti_mcp::answer::Prepared) -> smriti_mcp::answer::Prepared {
        smriti_mcp::answer::Prepared { stats: Default::default(), question: p.question.clone(), notes: p.notes.clone(), messages: p.messages.clone(), today: p.today.clone() }
    }
    use smriti_mcp::answer::{Prepared, finish, split_today};
    let p = Prepared {
        stats: Default::default(),
        question: "What did the vet and the flea medicine cost?".into(),
        notes: vec![
            ("a".into(), "(2023-04-10) I paid $50 for Lola's vet visit.".into()),
            ("b".into(), "(2023-04-12) The flea medication for Lola was $25. I harvested my first herbs from the herb kit.".into()),
            ("c".into(), "(2023-04-15) I bought a jade bracelet and an emerald necklace, and then a silver ring.".into()),
        ],
        messages: serde_json::json!([]),
        today: "2023-04-18".into(),
    };
    let r = |answer: &str, cites: &str, derived: &str| finish(&p, &format!(r#"{{"answer":"{answer}","cites":{cites},"derived":{derived}}}"#));
    // Without a derived entry the total is a number no note holds.
    assert_eq!(r("$75 in total", "[1, 2]", "[]")["recorded"], false);
    assert_eq!(r("$75 in total", "[1, 2]", r#"[{"value":75,"op":"sum","from":[50,25]}]"#)["recorded"], true);
    assert_eq!(r("$75 in total", "[1, 2]", r#"[{"value":75,"op":"sum","from":["$50","$25"]}]"#)["recorded"], true, "operands written with a dollar sign");
    // A sum that does not add up, or rests on a number the cited notes lack, earns nothing.
    assert_eq!(r("$80 in total", "[1, 2]", r#"[{"value":80,"op":"sum","from":[50,25]}]"#)["recorded"], false);
    assert_eq!(r("$80 in total", "[1, 2]", r#"[{"value":80,"op":"sum","from":[50,30]}]"#)["recorded"], false);
    // A derived value earns only its own number, not others.
    assert_eq!(r("$75 in total, $9 in tax", "[1, 2]", r#"[{"value":75,"op":"sum","from":[50,25]}]"#)["recorded"], false);
    // Days and weeks between two dates the notes (or today) give.
    assert_eq!(r("3 days ago", "[3]", r#"[{"value":3,"op":"days","from":["2023-04-15","2023-04-18"]}]"#)["recorded"], true, "the second date is today");
    assert_eq!(r("6 days ago", "[3]", r#"[{"value":6,"op":"days","from":["2023-04-15","2023-04-18"]}]"#)["recorded"], false);
    assert_eq!(r("2 days between", "[1, 2]", r#"[{"value":2,"op":"days","from":["2023-04-10","2023-04-12"]}]"#)["recorded"], true);
    assert_eq!(r("2 weeks", "[1, 2]", r#"[{"value":2,"op":"weeks","from":["2023-04-01","2023-04-15"]}]"#)["recorded"], false, "2023-04-01 is in no note");
    // A count of items the notes name.
    assert_eq!(r("3 pieces of jewelry", "[3]", r#"[{"value":3,"op":"count","from":["jade bracelet","emerald necklace","silver ring"]}]"#)["recorded"], true);
    assert_eq!(r("7 pieces of jewelry", "[3]", r#"[{"value":7,"op":"count","from":["jade bracelet","emerald necklace","silver ring","gold chain"]}]"#)["recorded"], false);
    assert_eq!(r("3 pieces of jewelry", "[3]", r#"[{"value":3,"op":"count","from":["jade bracelet","jade bracelet","silver ring"]}]"#)["recorded"], false, "an item twice is not two");
    // Thousands separators do not change a number.
    assert_eq!(r("$75", "[1, 2]", r#"[{"value":"75.00","op":"sum","from":["50","25"]}]"#)["recorded"], true);
    // A single entry (not a list), a percentage, and dates the notes write as words.
    assert_eq!(r("3 days ago", "[3]", r#"{"value":3,"op":"days","from":["2023-04-15","2023-04-18"]}"#)["recorded"], true);
    assert_eq!(r("$7.5", "[1, 3]", r#"[{"value":7.5,"op":"percent","from":[15,50]}]"#)["recorded"], true, "15 percent of 50");
    assert_eq!(r("$8", "[1, 3]", r#"[{"value":8,"op":"percent","from":[15,50]}]"#)["recorded"], false, "wrong product");
    assert_eq!(r("$9", "[1, 3]", r#"[{"value":9,"op":"percent","from":[18,50]}]"#)["recorded"], false, "18 is in no note");
    assert_eq!(r("$7.5", "[1, 3]", r#"[{"value":7.5,"op":"product","from":[50,0.15]}]"#)["recorded"], true, "15 percent written 0.15 (15 is in a note)");
    assert_eq!(r("$8.5", "[1, 3]", r#"[{"value":8.5,"op":"product","from":[50,0.17]}]"#)["recorded"], false, "17 is in no note");
    let q = Prepared { stats: Default::default(), notes: vec![("a".into(), "(2023-02-20) The Sunday mass was on January 2nd. The Ash Wednesday service was on 1 February.".into())], ..p_clone(&p) };
    assert_eq!(finish(&q, r#"{"answer":"30 days","cites":[1],"derived":{"value":30,"op":"difference","from":["2023-01-02","2023-02-01"]}}"#)["recorded"], true, "two dates under difference are the days between");
    assert_eq!(finish(&q, r#"{"answer":"30 days","cites":[1],"derived":{"value":30,"op":"days","from":["2023-01-03","2023-02-02"]}}"#)["recorded"], false, "3 January is in no note");
    // The caller's day: the aside leaves the question, and the date is the day of the question.
    assert_eq!(split_today("How long ago? (Today is 2023/05/22 (Mon) 08:36.)"), ("How long ago?", Some("2023-05-22".into())), "a weekday and a time after the date are fine");
    assert_eq!(split_today("How long ago? (Today is 2023/05/22.)"), ("How long ago?", Some("2023-05-22".into())));
    assert_eq!(split_today("How long ago? (Today is 2023-05-22)"), ("How long ago?", Some("2023-05-22".into())));
    assert_eq!(split_today("What is (Today is a good day)?").1, None);
    assert_eq!(split_today("How long ago? (Today is 2023-13-22.)").1, None);
}

/// Live: "My dentist appointment was on 3 March 2026." asked on 2026-03-20 came back refused ("the answer states a number that the cited
/// notes do not contain") because the cloud model's reply did not list the span the way the checker read it. Whatever the shape of the
/// reply (no `derived`, the operation under another name, dates written in words), 17 days is checked and passes; 18, or a span of dates the notes
/// do not hold, is still refused.
#[test]
fn how_many_days_ago_passes_in_every_shape_the_model_may_reply_in() {
    use smriti_mcp::answer::{Prepared, finish};
    let p = Prepared {
        stats: Default::default(),
        question: "How many days ago was my dentist appointment?".into(),
        notes: vec![("a".into(), "(2026-03-01) My dentist appointment was on 3 March 2026.".into())],
        messages: serde_json::json!([]),
        today: "2026-03-20".into(),
    };
    let r = |reply: &str| finish(&p, reply)["recorded"].clone();
    let t = serde_json::Value::Bool(true);
    let f = serde_json::Value::Bool(false);
    assert_eq!(r(r#"{"answer":"17 days ago","cites":[1],"derived":[{"value":17,"op":"days","from":["2026-03-03","2026-03-20"]}]}"#), t);
    assert_eq!(r(r#"{"answer":"17 days ago","cites":[1]}"#), t, "no derived list: the span is still checked against the note's date and today");
    assert_eq!(r(r#"{"answer":"17","cites":[1],"derived":{"value":17,"op":"days_between","from":["3 March 2026","today"]}}"#), t);
    assert_eq!(r(r#"{"answer":"17","cites":[1],"derived":[{"value":"17 days","op":"date_difference","from":["March 3, 2026","2026-03-20"]}]}"#), t);
    assert_eq!(r(r#"{"answer":"17","cites":[1],"derived":[{"value":17,"op":"subtract","from":["2026/03/20","2026/03/03"]}]}"#), t);
    // Refused: a span the dates do not make, or a date the notes do not hold.
    assert_eq!(r(r#"{"answer":"18 days ago","cites":[1]}"#), f);
    assert_eq!(r(r#"{"answer":"18 days ago","cites":[1],"derived":[{"value":18,"op":"days","from":["2026-03-03","2026-03-20"]}]}"#), f);
    assert_eq!(r(r#"{"answer":"25 days ago","cites":[1],"derived":[{"value":25,"op":"days","from":["2026-02-23","2026-03-20"]}]}"#), f);
    assert_eq!(r(r#"{"answer":"1700 days ago","cites":[1]}"#), f);
}

/// Live: every date-gap question was refused on the cloud because the Worker handed the wasm the question without its "(Today is ...)" aside, so the
/// prompt said the host's day (2026-12-20, 292 days after the note) while the check used the caller's. The prompt must carry the caller's day, and
/// the question the model reads is the one searched.
#[test]
fn the_callers_day_reaches_the_prompt_and_the_question_is_what_was_searched() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(0), Cell::new(0));
    call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"text":"My dentist appointment was on 3 March 2026.","at":"2026-03-01"}));
    let mut m = Models::none();
    let p = smriti_mcp::answer::prepare(&mut db, &mut m, "How many days ago was my dentist appointment? (Today is 2026-03-20.)", 1_797_000_000_000).unwrap();
    assert_eq!(p.today, "2026-03-20");
    let prompt = p.messages.to_string();
    assert!(prompt.contains("Today is 2026-03-20."), "{prompt}");
    assert!(!prompt.contains("Today is 2026-12"), "the host's day must not be offered: {prompt}");
    assert_eq!(p.question, "How many days ago was my dentist appointment?");
    assert!(!p.messages[1]["content"].as_str().unwrap().contains("(Today is"));
}

/// Numbers written as words are claims like any other: "seventeen days" is checked as 17, and a note that says "seventeen" supports 17.
#[test]
fn numbers_written_as_words_are_checked_like_digits() {
    use smriti_mcp::answer::{Prepared, finish};
    let p = Prepared {
        stats: Default::default(),
        question: "How long?".into(),
        notes: vec![("a".into(), "(2026-03-01) The trip took twenty-one days and cost four hundred and fifty dollars. I have one dog.".into())],
        messages: serde_json::json!([]),
        today: "2026-03-20".into(),
    };
    let r = |a: &str| finish(&p, &format!(r#"{{"answer":"{a}","cites":[1]}}"#))["recorded"].clone();
    let (t, f) = (serde_json::Value::Bool(true), serde_json::Value::Bool(false));
    assert_eq!(r("21 days"), t, "a note's words support digits");
    assert_eq!(r("twenty-one days"), t);
    assert_eq!(r("It cost $450"), t);
    assert_eq!(r("It cost four hundred fifty dollars"), t);
    assert_eq!(r("seventeen days"), f, "words that no source holds are refused");
    assert_eq!(r("It took twenty days"), f);
    assert_eq!(r("It cost four hundred dollars"), f);
    assert_eq!(r("three thousand dollars"), f);
    assert_eq!(r("You have one dog"), t, "a lone one is not a claim");
    assert_eq!(r("17days"), f, "a unit stuck to the digits is still a number");
    // Worked out and listed: the words earn what the derived entry earns.
    let q = Prepared { stats: Default::default(), notes: vec![("a".into(), "(2026-03-03) My dentist appointment was on 3 March 2026.".into())], today: "2026-03-20".into(), question: String::new(), messages: serde_json::json!([]) };
    let d = |a: &str| finish(&q, &format!(r#"{{"answer":"{a}","cites":[1],"derived":[{{"value":17,"op":"days","from":["2026-03-03","2026-03-20"]}}]}}"#))["recorded"].clone();
    assert_eq!(d("seventeen days ago"), t);
    assert_eq!(d("eighteen days ago"), f);
}

/// LongMemEval-style time-aware expansion by rules: the window of days a relative time names, and which questions count across notes.
#[test]
fn a_question_that_names_a_time_gets_its_window_and_counting_questions_are_recognised() {
    use smriti_mcp::answer::{is_aggregation, time_window};
    let today = smriti_memory::time::days_from_civil(2023, 5, 5);
    let d = |y, m, dd| smriti_memory::time::days_from_civil(y, m, dd);
    let (lo, hi) = time_window("What gardening-related activity did I do two weeks ago?", today).unwrap();
    assert!(lo <= d(2023, 4, 21) && d(2023, 4, 21) < hi && hi - lo <= 8, "two weeks before 5 May is 21 April");
    let (lo, hi) = time_window("What kitchen appliance did I buy 10 days ago?", today).unwrap();
    assert!(lo <= d(2023, 4, 25) && d(2023, 4, 25) < hi && hi - lo <= 3);
    assert_eq!(time_window("What did I do yesterday?", today), Some((today - 1, today)));
    let (lo, hi) = time_window("How much cashback did I earn last Thursday?", today).unwrap();
    assert!(lo <= d(2023, 5, 4) && d(2023, 5, 4) < hi, "5 May 2023 is a Friday, so last Thursday is the 4th");
    assert_eq!(time_window("What is my favourite colour?", today), None);
    assert_eq!(time_window("How long ago was it?", today), None);
    assert!(is_aggregation("How many pieces of jewelry did I acquire in the last two months?"));
    assert!(is_aggregation("What is the total amount I spent on workshops?"));
    assert!(!is_aggregation("Where do I keep my old sneakers?"));
}

/// Seen on the 500-question run: a total over amounts the notes write as words ("two weeks", "Three rides"), and a share written part over whole.
#[test]
fn a_sum_over_amounts_written_as_words_and_a_share_of_a_whole_recompute() {
    use smriti_mcp::answer::{Prepared, finish};
    let p = Prepared {
        stats: Default::default(),
        question: "q".into(),
        notes: vec![("a".into(), "(2023-07-02) Three rides on Mako. I packed 5 pairs of shoes and wore 2. The Marvel films took two weeks.".into())],
        messages: serde_json::json!([]),
        today: "2023-08-01".into(),
    };
    let r = |a: &str, d: &str| finish(&p, &format!(r#"{{"answer":"{a}","cites":[1],"derived":[{d}]}}"#))["recorded"].clone();
    let (t, f) = (serde_json::Value::Bool(true), serde_json::Value::Bool(false));
    assert_eq!(r("5 weeks", r#"{"value":5,"op":"sum","from":[3,2]}"#), t, "three and two, from the words");
    assert_eq!(r("6 weeks", r#"{"value":6,"op":"sum","from":[3,3]}"#), t, "3 is in the notes (Three)");
    assert_eq!(r("40%", r#"{"value":40,"op":"percent","from":[2,5]}"#), t, "2 of 5 is 40 percent");
    assert_eq!(r("50%", r#"{"value":50,"op":"percent","from":[2,5]}"#), f);
    assert_eq!(r("11 weeks", r#"{"value":11,"op":"sum","from":[9,2]}"#), f, "9 is in no note");
}

/// Live: in a WhatsApp import a family member's message was cited as "[assistant]" and the prompt said never to treat it as a fact about the person.
/// A message from a person carries that person's name and is a source; only a sender that is an AI assistant is "[assistant]", and only its
/// replies are cut short in a counting question.
#[test]
fn a_family_message_is_a_source_and_only_an_assistant_is_marked_assistant() {
    use smriti_mcp::answer::prepare;
    let role = smriti_memory::brain::own::is_assistant_role;
    assert!(role("Assistant") && role("assistant ") && !role("Meera"));
    assert!(!["Claude", "Gemini", "Alexa", "ChatGPT", "Teaching Assistant"].iter().any(|n| role(n)), "a name alone makes no one an assistant");
    let e = E(Cell::new(0), Cell::new(0));
    let notes_for = |chat: String, q: &str, me: &str| -> Vec<String> {
        let mut db = Native::in_memory().unwrap();
        smriti_mcp::create(&mut db).unwrap();
        let r = call(&mut db, &e, Scopes::ALL, "memory_import_chat", json!({"text":chat,"me":me})).0;
        assert!(ok(&r)["added"].as_u64().unwrap() >= 2, "{r}");
        let mut m = Models::none();
        let p = prepare(&mut db, &mut m, q, 1_773_000_000_000).unwrap();
        p.notes.into_iter().map(|(_, t)| t).collect()
    };
    // A WhatsApp-style chat between the person and family.
    let wa = "16/03/2026, 9:00 am - Meera: Meera's violin lesson is on Saturday.\n16/03/2026, 9:05 am - Asha: Please pick up the violin on Friday.";
    let notes = notes_for(wa.into(), "When is the violin lesson?", "Asha");
    let lesson = notes.iter().find(|t| t.contains("lesson is on Saturday")).expect("the family message is offered");
    assert!(lesson.contains("[Meera] "), "{lesson}");
    assert!(!notes.iter().any(|t| t.contains("[assistant]")), "{notes:?}");
    assert!(notes.iter().any(|t| t.contains("[you] ") && t.contains("Asha: Please pick up")), "{notes:?}");
    // An assistant-chat export: the assistant's reply is "[assistant]" and is cut short in a counting question.
    let long = "A long suggestion about violins and lessons. ".repeat(60);
    let ai = format!("16/03/2026, 9:00 am - User: I bought two violins this month.\n16/03/2026, 9:05 am - Assistant: {long}");
    let notes = notes_for(ai, "How many violins did I buy this month?", "User");
    assert!(notes.iter().any(|t| t.contains("[you] ") && t.contains("User: I bought two violins")), "{notes:?}");
    let reply = notes.iter().find(|t| t.contains("[assistant] ")).expect("the assistant's reply is marked");
    assert!(reply.len() < 900, "an assistant reply is cut short in a counting question: {}", reply.len());
}

struct Script { replies: Vec<String>, calls: std::rc::Rc<Cell<usize>>, seen: std::rc::Rc<std::cell::RefCell<Vec<String>>> }
impl smriti_mcp::Chat for Script {
    fn model(&self) -> &str { "script" }
    fn complete(&mut self, m: &Value) -> Result<String, smriti_memory::MemoryError> {
        self.seen.borrow_mut().push(m.to_string());
        let i = self.calls.get(); self.calls.set(i + 1);
        Ok(self.replies[i.min(self.replies.len() - 1)].clone())
    }
}

/// A reply refused over a number stands after one call (no second try); `include_unverified`
/// returns what the model said without changing the refusal.
#[test]
fn a_refusal_over_a_number_stands_after_one_call_and_unverified_is_only_for_measuring() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(0), Cell::new(0));
    call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"text":"I paid $50 for the vet visit."}));
    call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"text":"The flea medicine was $25 for the vet visit."}));
    let ask = |db: &mut Native, replies: &[&str], unverified: bool| -> (Value, usize, Vec<String>) {
        let calls = std::rc::Rc::new(Cell::new(0));
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut chat = Script { replies: replies.iter().map(|s| s.to_string()).collect(), calls: calls.clone(), seen: seen.clone() };
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_answer","arguments":{"question":"What did the vet visit cost in total?","include_unverified":unverified}}}).to_string();
        let mut m = Models { read: Default::default(), embed: None, chat: Some(&mut chat), dim: 0, brain: false, floor: None, rerank: None };
        let v: Value = serde_json::from_str(&handle(db, &e, Scopes::ALL, &body, &mut m).0.unwrap()).unwrap();
        let s = seen.borrow().clone();
        (ok(&v).clone(), calls.get(), s)
    };
    let bad = r#"{"answer":"$75 in total","cites":[1,2]}"#;
    let fixed = r#"{"answer":"$75 in total","cites":[1,2],"derived":[{"value":75,"op":"sum","from":[50,25]}]}"#;
    // One call each: a refusal over a number is not asked again (the second call saved only 5 of 126 in the 500-question run).
    let (r, n, _) = ask(&mut db, &[fixed], false);
    assert_eq!((r["recorded"].clone(), n), (json!(true), 1), "{r}");
    let (r, n, _) = ask(&mut db, &[bad, fixed], false);
    assert_eq!((r["recorded"].clone(), n), (json!(false), 1), "{r}");
    assert!(r.get("retried").is_none() && r.get("unverified").is_none(), "off unless asked for");
    let (r, _, _) = ask(&mut db, &[bad], true);
    assert_eq!(r["recorded"], false);
    assert_eq!(r["unverified"]["answer"], "$75 in total", "{r}");
    assert_eq!(r["unverified"]["numbers"], json!(["75"]));
}

/// A model asked for a count often writes the number itself or a list; that is an answer (and is checked like one), not "the notes do not say".
/// Only null or nothing is no answer. (500-question run: most answers lost to "the notes do not say" were "how many" questions.)
#[test]
fn a_number_or_a_list_as_the_answer_is_an_answer_not_an_abstention() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(0), Cell::new(0));
    call(&mut db, &e, Scopes::ALL, "memory_remember", json!({"text":"I visited Paris in May and Rome in June, 17 museums in all."}));
    let ask = |db: &mut Native, reply: &str| -> Value {
        let calls = std::rc::Rc::new(Cell::new(0));
        let mut chat = Script { replies: vec![reply.to_string()], calls, seen: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())) };
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_answer","arguments":{"question":"How many museums did I visit?"}}}).to_string();
        let mut m = Models { read: Default::default(), embed: None, chat: Some(&mut chat), dim: 0, brain: false, floor: None, rerank: None };
        let v: Value = serde_json::from_str(&handle(db, &e, Scopes::ALL, &body, &mut m).0.unwrap()).unwrap();
        ok(&v).clone()
    };
    let r = ask(&mut db, r#"{"working":"x","answer":17,"cites":[1]}"#);
    assert_eq!((r["recorded"].clone(), r["answer"].clone()), (json!(true), json!("17")), "{r}");
    let r = ask(&mut db, r#"{"answer":["Paris","Rome"],"cites":[1]}"#);
    assert_eq!((r["recorded"].clone(), r["answer"].clone()), (json!(true), json!("Paris, Rome")), "{r}");
    // The number rule is the same for a bare number: 18 is not in the note.
    let r = ask(&mut db, r#"{"answer":18,"cites":[1]}"#);
    assert_eq!(r["recorded"], false, "{r}");
    assert!(r["reason"].as_str().unwrap().contains("number"), "{r}");
    // No answer is still none.
    for none in [r#"{"answer":null,"cites":[]}"#, r#"{"answer":"","cites":[]}"#, r#"{"answer":[],"cites":[]}"#] {
        let r = ask(&mut db, none);
        assert_eq!((r["recorded"].clone(), r["reason"].clone()), (json!(false), json!("the notes do not say")), "{r}");
    }
}

/// Every argument a tool's handler reads is in that tool's input schema, so an agent that only reads the schema can pass it.
#[test]
fn every_accepted_argument_is_in_the_schema() {
    let accepted: &[(&str, &[&str])] = &[
        ("memory_search", &["query", "limit", "mode", "context", "read", "today", "scope", "since", "until", "time_of_day"]),
        ("memory_item", &["key", "scope"]),
        ("memory_export", &["after", "limit", "scope", "since", "until", "time_of_day"]),
        ("memory_answer", &["question", "mode", "context", "read", "read_mode", "include_unverified", "scope"]),
        ("memory_pages", &["slug", "scope"]),
        ("memory_people", &["scope"]),
        ("memory_facts", &["limit", "scope"]),
        ("memory_import_chat", &["text", "me", "assistants", "date_order", "from_line", "unit", "window", "overlap"]),
        ("memory_resolve", &["id", "side"]),
        ("memory_person", &["action", "person", "into"]),
        ("memory_remember", &["text", "kind", "at", "subject", "notes", "facts", "take_lens", "author", "label", "origin"]),
        ("memory_update", &["key", "text", "label"]),
        ("memory_forget", &["key"]),
        ("memory_erase", &["confirm"]),
        ("memory_hint", &["kind", "take_lens", "instruction", "only"]),
    ];
    let list = smriti_mcp::tools_list(Scopes::ALL);
    let tools = list["tools"].as_array().unwrap();
    assert_eq!(tools.len(), accepted.len());
    for (name, args) in accepted {
        let t = tools.iter().find(|t| t["name"] == *name).unwrap_or_else(|| panic!("no tool {name}"));
        let props = t["inputSchema"]["properties"].as_object().unwrap();
        for a in *args {
            assert!(props.contains_key(*a), "{name}: argument `{a}` is accepted but missing from its schema");
        }
        for k in props.keys() {
            assert!(args.contains(&k.as_str()), "{name}: schema lists `{k}` that the table above does not know");
        }
    }
    // Per note of `notes`.
    let item = tools.iter().find(|t| t["name"] == "memory_remember").unwrap()["inputSchema"]["properties"]["notes"]["items"]["properties"].clone();
    for a in ["text", "kind", "subject", "at", "author", "label", "origin"] {
        assert!(item.get(a).is_some(), "notes[].{a} missing from the schema");
    }
    // Nothing in the handler's source reads an argument name the table does not list (a new argument must be added to both).
    let src = include_str!("../src/lib.rs");
    let known: std::collections::HashSet<&str> = accepted.iter().flat_map(|(_, a)| a.iter().copied()).chain(["scope"]).collect();
    let mut seen = std::collections::HashSet::new();
    for pat in ["args[\"", "text_arg(args, \"", "text_arg(v, \""] {
        for part in src.split(pat).skip(1) {
            if let Some(n) = part.split('"').next() { seen.insert(n.to_string()); }
        }
    }
    for n in &seen {
        assert!(known.contains(n.as_str()), "the handler reads `{n}` but no schema above lists it");
    }
}

#[test]
fn search_and_export_take_a_period_and_a_time_of_day() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(1_700_000_000_000), Cell::new(0));
    let sc = Scopes::ALL;
    for (text, at) in [("Walk after lunch, afternoon was calm", "2026-09-10T15:30:00Z"), ("Walk in the afternoon was restless", "2026-10-20T16:00:00Z"),
        ("Walk at dawn, afternoon skipped", "2026-10-21T06:00:00Z"), ("Walk afternoon dated by day only", "2026-11-02")] {
        ok(&call(&mut db, &e, sc, "memory_remember", json!({"text":text,"at":at})).0);
    }
    let texts = |v: &Value| -> Vec<String> { let mut t: Vec<String> = ok(v)["hits"].as_array().unwrap().iter().map(|h| h["text"].as_str().unwrap().to_string()).collect(); t.sort(); t };
    let q = |extra: Value| { let mut a = json!({"query":"afternoon walk","limit":10}); for (k, v) in extra.as_object().unwrap() { a[k] = v.clone() } a };
    let (r, _) = call(&mut db, &e, sc, "memory_search", q(json!({})));
    assert_eq!(texts(&r).len(), 4);
    let (r, _) = call(&mut db, &e, sc, "memory_search", q(json!({"since":"2026-10-01"})));
    assert_eq!(texts(&r).len(), 3, "since is inclusive and drops September");
    let (r, _) = call(&mut db, &e, sc, "memory_search", q(json!({"since":"2026-10-01","until":"2026-11-02"})));
    assert_eq!(texts(&r).len(), 2, "until is exclusive: the note at midnight of 2 November is out");
    let (r, _) = call(&mut db, &e, sc, "memory_search", q(json!({"since":"2026-10-20T16:00:00Z","until":"2026-10-20T16:00:01Z"})));
    assert_eq!(texts(&r), vec!["Walk in the afternoon was restless".to_string()]);
    let (r, _) = call(&mut db, &e, sc, "memory_search", q(json!({"time_of_day":"15:00-17:00"})));
    assert_eq!(texts(&r).len(), 2);
    let (r, _) = call(&mut db, &e, sc, "memory_search", q(json!({"since":"2026-10-01","time_of_day":"15:00-17:00"})));
    assert_eq!(texts(&r), vec!["Walk in the afternoon was restless".to_string()]);
    let (r, _) = call(&mut db, &e, sc, "memory_search", q(json!({"time_of_day":"22:00-07:00"})));
    assert_eq!(texts(&r).len(), 2, "a window may wrap past midnight (06:00 and the day-only 00:00)");
    // the same limits on export
    let (r, _) = call(&mut db, &e, sc, "memory_export", json!({"since":"2026-10-01","until":"2026-10-21"}));
    assert_eq!(ok(&r)["count"], 1);
    // a call's own scope still narrows, and the time limit stacks on it
    let (r, _) = call(&mut db, &e, sc, "memory_export", json!({"since":"2026-10-01","scope":{"subjects":["nobody"]}}));
    assert_eq!(ok(&r)["count"], 0);
    // bad values are refused, not ignored
    for bad in [json!({"since":"last week"}), json!({"since":"2026-11-01","until":"2026-10-01"}), json!({"time_of_day":"afternoon"}), json!({"since":5})] {
        let (r, _) = call(&mut db, &e, sc, "memory_search", q(bad));
        assert_eq!(r["result"]["isError"], true);
    }
    // the schema tells a model about them
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string();
    let (r, _) = handle(&mut db, &e, sc, &body, &mut Models::none());
    let r: Value = serde_json::from_str(&r.unwrap()).unwrap();
    for name in ["memory_search", "memory_export"] {
        let t = r["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap();
        for p in ["since", "until", "time_of_day"] { assert!(t["inputSchema"]["properties"][p].is_object(), "{name} {p}") }
    }
}

#[test]
fn import_chat_takes_a_unit_and_reports_notes() {
    let e = E(Cell::new(0), Cell::new(0));
    let chat = "15/03/2026, 9:00 am - Asha: Pottery class today.\n15/03/2026, 9:01 am - Ravi: Fun?\n15/03/2026, 9:02 am - Asha: Yes.\n17/03/2026, 6:00 pm - Ravi: Kiln?";
    let run = |args: Value| { let mut db = Native::in_memory().unwrap(); smriti_mcp::create(&mut db).unwrap(); let r = call(&mut db, &e, Scopes::ALL, "memory_import_chat", args).0; (ok(&r).clone(), db) };
    let (v, _) = run(json!({"text":chat}));
    assert_eq!((v["added"].as_u64(), v["notes"].as_u64(), v["unit"].as_str()), (Some(4), Some(4), Some("message")), "{v}");
    let (v, mut db) = run(json!({"text":chat,"unit":"window","window":2}));
    assert_eq!((v["messages"].as_u64(), v["added"].as_u64(), v["unit"].as_str()), (Some(4), Some(3), Some("window")), "{v}");
    let s = call(&mut db, &e, Scopes::ALL, "memory_search", json!({"query":"What did Ravi ask about Pottery?"})).0;
    assert!(ok(&s)["hits"][0]["text"].as_str().unwrap().starts_with("[2026-03-15] Asha: Pottery class today.\nRavi: Fun?"), "{s}");
    let (v, _) = run(json!({"text":chat,"unit":"session"}));
    assert_eq!(v["added"], 2, "{v}");
    let bad = { let mut db = Native::in_memory().unwrap(); smriti_mcp::create(&mut db).unwrap(); call(&mut db, &e, Scopes::ALL, "memory_import_chat", json!({"text":chat,"unit":"bogus"})).0 };
    assert_eq!(bad["result"]["isError"], true);
}

#[test]
fn import_defaults_and_fusion_come_from_the_read_config() {
    use smriti_mcp::cheap::ReadCfg;
    let get = |pairs: &'static [(&'static str, &'static str)]| ReadCfg::from_lookup(&move |k| pairs.iter().find(|p| p.0 == k).map(|p| p.1.to_string()));
    let (c, w) = get(&[]);
    assert!(w.is_empty());
    assert_eq!((c.import.unit, c.import.window, c.import.overlap), (smriti_memory::brain::own::Unit::Message, 5, 0));
    assert_eq!(c.fusion, Default::default());
    let (c, w) = get(&[("SMRITI_IMPORT_UNIT", "window"), ("SMRITI_IMPORT_WINDOW", "3"), ("SMRITI_FUSION_KEYWORD", "2.5"), ("SMRITI_FUSION_RRF_C", "60"), ("SMRITI_KEYWORD_MODE", "or"), ("SMRITI_KEYWORD_STOP", "small")]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!((c.import.unit, c.import.window), (smriti_memory::brain::own::Unit::Window, 3));
    let mut cfg = smriti_memory::store::Config::default();
    c.fusion.apply(&mut cfg);
    assert_eq!((cfg.w_keyword, cfg.w_vector, cfg.rrf_c, cfg.mode, cfg.stop), (2.5, 2.0, 60.0, smriti_memory::query::Mode::Or, smriti_memory::query::Stop::Small));
    let (c, w) = get(&[("SMRITI_IMPORT_UNIT", "x"), ("SMRITI_FUSION_VECTOR", "-1"), ("SMRITI_KEYWORD_MODE", "x")]);
    assert_eq!(w.len(), 3);
    assert_eq!(c, ReadCfg::default());
}

/// A correction: `memory_update` adds the new dated note and keeps the old one, read back key by key.
#[test]
fn a_correction_is_found_first_and_its_history_is_read_key_by_key() {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    let e = E(Cell::new(1_700_000_000_000), Cell::new(0));
    let sc = Scopes::ALL;
    let first = ok(&call(&mut db, &e, sc, "memory_remember", json!({"text":"Bedtime is eight","at":"2023-10-01"})).0)["key"].as_str().unwrap().to_string();
    let second = ok(&call(&mut db, &e, sc, "memory_update", json!({"key":first,"text":"Bedtime is half past eight"})).0)["key"].as_str().unwrap().to_string();
    assert_eq!(second, format!("{first}:v2"));
    let (r, _) = call(&mut db, &e, sc, "memory_search", json!({"query":"bedtime"}));
    let hits = ok(&r)["hits"].as_array().unwrap().clone();
    assert_eq!(hits.len(), 1, "a search returns the current note only");
    assert_eq!(hits[0]["key"], second.as_str());
    let (r, _) = call(&mut db, &e, sc, "memory_item", json!({"key":first}));
    let old = ok(&r);
    assert_eq!((old["state"].as_str(), old["replaced_by"].as_str()), (Some("replaced"), Some(second.as_str())));
    assert!(old["at_ms"].as_i64() < old["replaced_at_ms"].as_i64(), "both dates are there for the host to say \"since ...\"");
}
