//! Author, label and origin on notes, and `any_of` scopes: what is hidden is never read, ranked or derived from. Synthetic
//! notes only, no model but the stubs here.
use serde_json::{Value, json};
use smriti_mcp::access::{Access, Scope, parse_scope};
use smriti_mcp::{Chat, Env, Models, Scopes, handle_with, transfer};
use smriti_memory::native::Native;
use smriti_memory::{Db, Embedder, Kind, MemoryError};
use std::cell::Cell;

struct E(Cell<i64>, Cell<u8>);
impl Env for E {
    fn now_ms(&self) -> i64 { self.0.set(self.0.get() + 1000); self.0.get() }
    fn random(&self, out: &mut [u8]) { for b in out { self.1.set(self.1.get().wrapping_add(7)); *b = self.1.get() } }
}
fn env() -> E { E(Cell::new(1_700_000_000_000), Cell::new(0)) }
fn store() -> (Native, E) {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    (db, env())
}

/// Texts with "secret" sit next to the question "where is the key": the vector leg would put them first.
struct Toy;
impl Embedder for Toy {
    fn model(&self) -> &str { "toy" }
    fn embed(&mut self, text: &str, kind: Kind) -> Result<Vec<f32>, MemoryError> {
        let near = text.contains("secret") || matches!(kind, Kind::Query);
        Ok((0..64).map(|n| if near || n % 2 == 0 { 0.125 } else { -0.125 }).collect())
    }
}
/// Reads every message into one claim; says each judged pair contradicts; answers by citing note 1. Keeps what it was sent.
#[derive(Default)]
struct Stub(Vec<String>);
impl Chat for Stub {
    fn model(&self) -> &str { "stub" }
    fn complete(&mut self, messages: &Value) -> Result<String, MemoryError> {
        let system = messages[0]["content"].as_str().unwrap_or("");
        let user = messages[1]["content"].as_str().unwrap_or("");
        self.0.push(user.to_string());
        let facts: Vec<Value> = user.split("Message ").filter_map(|block| {
            let (head, text) = block.split_once('\n')?;
            let n: usize = head.split(' ').next()?.parse().ok()?;
            let said = text.split("\n\n").next()?.trim();
            Some(json!({"msg":n,"claim":format!("On record: {said}"),"kind":"fact","about":"me","quote":said}))
        }).collect();
        Ok(if system.contains("\"facts\"") {
            json!({"facts":facts})
        } else if system.contains("\"verdicts\"") {
            json!({"verdicts":(1..=8).map(|p| json!({"pair":p,"contradicts":true,"severity":"high","confidence":0.9})).collect::<Vec<_>>()})
        } else {
            json!({"answer":"noted","cites":[1]})
        }.to_string())
    }
}

fn send(db: &mut dyn Db, e: &E, scope: Option<&Scope>, tool: &str, args: Value, chat: &mut Stub, vectors: bool) -> Value {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
    let mut toy = Toy;
    let mut models = Models { embed: vectors.then_some(&mut toy as &mut dyn Embedder), chat: Some(chat), dim: 64, brain: true, floor: None, rerank: None, read: Default::default() };
    let mut access = Access { scopes: Scopes::ALL, scope: scope.cloned() };
    serde_json::from_str(&handle_with(db, e, &mut access, &body, &mut models).0.unwrap()).unwrap()
}
fn call(db: &mut dyn Db, e: &E, scope: Option<&Scope>, tool: &str, args: Value) -> Value {
    let v = send(db, e, scope, tool, args, &mut Stub::default(), true);
    assert_eq!(v["result"]["isError"], false, "{v}");
    v["result"]["structuredContent"].clone()
}
fn refused(db: &mut dyn Db, e: &E, scope: Option<&Scope>, tool: &str, args: Value) -> String {
    let v = send(db, e, scope, tool, args, &mut Stub::default(), false);
    assert_eq!(v["result"]["isError"], true, "{v}");
    v["result"]["content"][0]["text"].as_str().unwrap().to_string()
}
fn remember(db: &mut dyn Db, e: &E, mut args: Value, text: &str) -> String {
    args["text"] = text.into();
    call(db, e, None, "memory_remember", args)["key"].as_str().unwrap().to_string()
}
fn scope(rules: Value) -> Scope { parse_scope(&json!({"any_of":rules})).unwrap().unwrap() }
fn exported(db: &mut dyn Db, e: &E, s: Option<&Scope>) -> Vec<String> {
    let mut out: Vec<String> = call(db, e, s, "memory_export", json!({}))["notes"].as_array().unwrap().iter().map(|n| n["text"].as_str().unwrap().to_string()).collect();
    out.sort();
    out
}
fn drain(db: &mut dyn Db, chat: &mut Stub) {
    let mut now = 1_800_000_000_000;
    for _ in 0..200 {
        now += 1000;
        if let Some(ask) = smriti_mcp::brain_ask(db, now, "stub").unwrap() {
            let reply = chat.complete(&ask).unwrap();
            smriti_mcp::brain_answer(db, now, "stub", Some(&reply)).unwrap();
            continue;
        }
        if smriti_mcp::brain_step(db, now, Some("stub")).unwrap().is_none() {
            return;
        }
    }
    panic!("the brain did not finish");
}

#[test]
fn marks_are_returned_and_each_kind_of_rule_filters() {
    let (mut db, e) = store();
    let plain = remember(&mut db, &e, json!({}), "plain note");
    let a = remember(&mut db, &e, json!({"author":"ana","label":"daily","origin":"clinic"}), "ana daily");
    remember(&mut db, &e, json!({"author":"ben","label":"private","subject":"kid"}), "ben private");
    let many = call(&mut db, &e, None, "memory_remember", json!({"author":"cal","notes":[{"text":"cal unlabelled"},{"text":"cal health","label":"health"}]}));
    assert_eq!(many["stored"], 2);

    let item = call(&mut db, &e, None, "memory_item", json!({"key":a}));
    assert_eq!((&item["author"], &item["label"], &item["origin"]), (&json!("ana"), &json!("daily"), &json!("clinic")), "{item}");
    let item = call(&mut db, &e, None, "memory_item", json!({"key":plain}));
    assert!(item.get("author").is_none() && item.get("label").is_none() && item.get("origin").is_none(), "{item}");
    let hit = call(&mut db, &e, None, "memory_search", json!({"query":"daily","read":"notes"}))["hits"][0].clone();
    assert_eq!((&hit["label"], &hit["author"]), (&json!("daily"), &json!("ana")), "{hit}");
    let all = call(&mut db, &e, None, "memory_export", json!({}));
    assert!(all["notes"].as_array().unwrap().iter().any(|n| n["origin"] == "clinic"), "{all}");

    let only = |db: &mut Native, rules: Value| exported(db, &e, Some(&scope(rules)));
    // A note with no label is hidden unless a rule says so.
    assert_eq!(only(&mut db, json!([{"authors":["ana","cal"]}])), ["ana daily", "cal health"]);
    assert_eq!(only(&mut db, json!([{"authors":["cal"],"unlabelled":true}])), ["cal health", "cal unlabelled"]);
    assert_eq!(only(&mut db, json!([{"labels":["private"]}])), ["ben private"]);
    assert_eq!(only(&mut db, json!([{"labels":[null]}])), ["cal unlabelled", "plain note"]);
    // A list holds the note's value: a note with no author matches an author list only through null.
    assert_eq!(only(&mut db, json!([{"authors":["ana"],"unlabelled":true}])), ["ana daily"]);
    assert_eq!(only(&mut db, json!([{"authors":[null],"unlabelled":true}])), ["plain note"]);
    assert_eq!(only(&mut db, json!([{"origins":["clinic"]}])), ["ana daily"]);
    assert_eq!(only(&mut db, json!([{"subjects":["kid"]}])), ["ben private"]);
    assert_eq!(only(&mut db, json!([{"keys":[plain],"unlabelled":true}])), ["plain note"]);
    assert!(only(&mut db, json!([{"keys":[plain]}])).is_empty(), "a key alone does not admit an unlabelled note");
    // Rules are alternatives; a rule that names nothing admits nothing, and so does no rule.
    assert_eq!(only(&mut db, json!([{"authors":["ana"]},{"labels":["private"]}])), ["ana daily", "ben private"]);
    assert!(only(&mut db, json!([{}, {"unlabelled":true}])).is_empty());
    assert!(only(&mut db, json!([])).is_empty());
    // Text that is awkward in SQL or JSON is only a value.
    assert!(only(&mut db, json!([{"authors":["a\"n\\a') OR 1=1 --\n"]}])).is_empty());

    // A call's own scope narrows the connection's: one rule of each.
    let s = scope(json!([{"authors":["ana","ben"]}]));
    let narrowed = call(&mut db, &e, Some(&s), "memory_export", json!({"scope":{"any_of":[{"labels":["daily"]},{"labels":["health"]}]}}));
    assert_eq!(narrowed["count"], 1, "{narrowed}");
    let both = parse_scope(&json!({"any_of":[{"authors":["ana","ben"]}],"and_any_of":[[{"labels":["private"]}]]})).unwrap().unwrap();
    assert_eq!(exported(&mut db, &e, Some(&both)), ["ben private"]);
    for bad in [json!({"any_of":[{"author":["a"]}]}), json!({"any_of":{}}), json!({"any_of":[{"keys":[null]}]}), json!({"any_of":[{"unlabelled":1}]})] {
        assert!(parse_scope(&bad).is_err(), "{bad}");
    }
}

#[test]
fn hidden_notes_take_no_place_in_the_keyword_or_vector_search() {
    let (mut db, e) = store();
    for n in 0..12 {
        remember(&mut db, &e, json!({"label":"private"}), &format!("secret {n}: where is the key, the key is under the mat"));
    }
    remember(&mut db, &e, json!({"label":"daily"}), "the spare key hangs in the hall");
    let s = scope(json!([{"labels":["daily"]}]));
    for vectors in [false, true] {
        let v = send(&mut db, &e, Some(&s), "memory_search", json!({"query":"where is the key","limit":1,"read":"notes"}), &mut Stub::default(), vectors);
        let hits = v["result"]["structuredContent"]["hits"].as_array().unwrap().clone();
        assert_eq!(hits.len(), 1, "{v}");
        assert_eq!(hits[0]["text"], "the spare key hangs in the hall");
        assert_eq!(v["result"]["structuredContent"]["vector"], if vectors { "used" } else { "off" });
    }
}

#[test]
fn updates_keep_the_marks_and_a_label_alone_moves_the_note() {
    let (mut db, e) = store();
    let k = remember(&mut db, &e, json!({"author":"ana","label":"daily","origin":"clinic"}), "first words");
    let new = call(&mut db, &e, None, "memory_update", json!({"key":k,"text":"second words"}))["key"].as_str().unwrap().to_string();
    let item = call(&mut db, &e, None, "memory_item", json!({"key":new}));
    assert_eq!((&item["author"], &item["label"], &item["origin"]), (&json!("ana"), &json!("daily"), &json!("clinic")), "{item}");

    let daily = scope(json!([{"labels":["daily"]}]));
    assert_eq!(exported(&mut db, &e, Some(&daily)), ["first words", "second words"]);
    let moved = call(&mut db, &e, None, "memory_update", json!({"key":new,"label":"private"}));
    assert_eq!((&moved["key"], &moved["label"]), (&json!(new), &json!("private")));
    // The history moves with it.
    assert!(exported(&mut db, &e, Some(&daily)).is_empty());
    assert_eq!(exported(&mut db, &e, Some(&scope(json!([{"labels":["private"]}])))), ["first words", "second words"]);
    for (tool, args) in [("memory_item", json!({"key":new})), ("memory_item", json!({"key":k})), ("memory_update", json!({"key":new,"label":"daily"})), ("memory_update", json!({"key":new,"text":"x"})), ("memory_forget", json!({"key":new}))] {
        assert!(refused(&mut db, &e, Some(&daily), tool, args.clone()).contains("No note with that key"), "{tool} {args}");
    }
    // A scope limits what may be written too.
    assert!(refused(&mut db, &e, Some(&daily), "memory_remember", json!({"text":"x","label":"private"})).contains("Not allowed"));
    assert!(refused(&mut db, &e, Some(&daily), "memory_remember", json!({"text":"x"})).contains("Not allowed"));
    call(&mut db, &e, Some(&daily), "memory_remember", json!({"text":"x","label":"daily"}));
    assert!(refused(&mut db, &e, None, "memory_update", json!({"key":new})).contains("text is required"));
}

const DAILY: &str = "The ward keeps a red kite in the garage.";
const HIDDEN: &str = "The ward keeps a blue ledger under the stairs.";

/// Two notes read into facts: `DAILY` labelled daily, `HIDDEN` with `label`.
fn brain(label: &str) -> (Native, E, Stub) {
    let (mut db, e) = store();
    let mut chat = Stub::default();
    remember(&mut db, &e, json!({"label":"daily","author":"ana"}), DAILY);
    remember(&mut db, &e, json!({"label":label,"author":"ben"}), HIDDEN);
    drain(&mut db, &mut chat);
    (db, e, chat)
}
fn claims(v: &Value) -> Vec<String> { v["facts"].as_array().unwrap().iter().map(|f| f["claim"].as_str().unwrap().to_string()).collect() }

#[test]
fn one_model_call_never_reads_notes_marked_differently() {
    let (mut db, e, mut chat) = brain("private");
    // A later note of the same group is shown that group's facts and messages, not the other's.
    remember(&mut db, &e, json!({"label":"daily","author":"ana"}), "The ward flies the red kite on the hill with the ledger keeper.");
    drain(&mut db, &mut chat);
    assert!(chat.0.iter().any(|p| p.contains("red kite")) && chat.0.iter().any(|p| p.contains("blue ledger")));
    let mixed: Vec<&String> = chat.0.iter().filter(|p| p.contains("blue ledger") && p.contains("red kite")).collect();
    assert!(mixed.is_empty(), "{mixed:?}");
}

#[test]
fn a_fact_from_a_hidden_note_is_hidden_everywhere() {
    let (mut db, e, _) = brain("private");
    let all = call(&mut db, &e, None, "memory_facts", json!({}));
    assert_eq!(all["count"], 2, "{all}");
    assert!(all["facts"].as_array().unwrap().iter().any(|f| f["label"] == "private" && f["authors"] == json!(["ben"])), "{all}");

    let s = scope(json!([{"labels":["daily"]}]));
    let seen = call(&mut db, &e, Some(&s), "memory_facts", json!({}));
    assert_eq!(claims(&seen), [format!("On record: {DAILY}")], "{seen}");
    assert!(!seen.to_string().contains("ledger"), "{seen}");
    // The limit counts only what may be seen.
    assert_eq!(claims(&call(&mut db, &e, Some(&s), "memory_facts", json!({"limit":1}))).len(), 1);
    assert_eq!(claims(&call(&mut db, &e, None, "memory_facts", json!({"scope":{"any_of":[{"labels":["private"]}]}}))), [format!("On record: {HIDDEN}")]);
    for read in ["facts", "auto"] {
        let found = call(&mut db, &e, Some(&s), "memory_search", json!({"query":"what does the ward keep under the stairs","read":read}));
        assert!(found.to_string().contains("red kite") && !found.to_string().contains("ledger"), "{found}");
    }
    let mut chat = Stub::default();
    let answer = send(&mut db, &e, Some(&s), "memory_answer", json!({"question":"what does the ward keep under the stairs"}), &mut chat, true);
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    assert_eq!(chat.0.len(), 1);
    assert!(chat.0[0].contains("red kite") && !chat.0[0].contains("ledger"), "{}", chat.0[0]);
    // A page sums up the whole store: none for a scope that hides a note.
    assert_eq!(call(&mut db, &e, Some(&s), "memory_pages", json!({}))["count"], 0);
    assert!(call(&mut db, &e, None, "memory_pages", json!({}))["count"].as_i64().unwrap() > 0);
    let everything = scope(json!([{"labels":["daily","private"]}]));
    let pages = call(&mut db, &e, Some(&everything), "memory_pages", json!({}));
    assert!(pages["count"].as_i64().unwrap() > 0, "{pages}");
    let slug = pages["pages"][0]["slug"].clone();
    assert!(refused(&mut db, &e, Some(&s), "memory_pages", json!({"slug":slug})).contains("No page"));
    // Subjects and kinds alone refuse these tools, as before.
    let old = Scope { subjects: Some(vec!["me".into()]), ..Scope::default() };
    for tool in ["memory_facts", "memory_pages", "memory_people"] {
        assert!(refused(&mut db, &e, Some(&old), tool, json!({})).contains("not available"), "{tool}");
    }
    call(&mut db, &e, Some(&s), "memory_people", json!({}));
}

#[test]
fn what_rests_on_two_notes_follows_the_strictest_of_them() {
    // Read while both were daily (so the two facts were judged together), then one is moved.
    let (mut db, e, _) = brain("daily");
    let both = call(&mut db, &e, None, "memory_facts", json!({}));
    assert_eq!(both["contradictions"].as_array().unwrap().len(), 0, "authors differ, so no call judged them together: {both}");
    let (mut db, e) = store();
    let mut chat = Stub::default();
    remember(&mut db, &e, json!({"label":"daily"}), DAILY);
    let second = remember(&mut db, &e, json!({"label":"daily"}), HIDDEN);
    drain(&mut db, &mut chat);
    let daily = scope(json!([{"labels":["daily"]}]));
    let seen = call(&mut db, &e, Some(&daily), "memory_facts", json!({}));
    assert_eq!(seen["contradictions"].as_array().unwrap().len(), 1, "{seen}");
    assert_eq!(seen["contradictions"][0]["label"], "daily");
    call(&mut db, &e, None, "memory_update", json!({"key":second,"label":"private"}));
    let seen = call(&mut db, &e, Some(&daily), "memory_facts", json!({}));
    assert_eq!((seen["contradictions"].as_array().unwrap().len(), seen["count"].as_i64()), (0, Some(1)), "{seen}");
    assert!(!seen.to_string().contains("ledger"), "{seen}");
    let all = call(&mut db, &e, None, "memory_facts", json!({}));
    assert_eq!(all["contradictions"][0]["label"], "private", "{all}");
}

#[test]
fn the_label_order_decides_what_is_strictest() {
    use smriti_mcp::marks::{derived, label_order};
    use smriti_mcp::access::Marks;
    let m = |label: &str, author: &str| Marks { author: Some(author.into()), label: (!label.is_empty()).then(|| label.into()), origin: None };
    let d = derived(&[m("daily", "ben"), m("private", "ana"), m("health", "ben")], &label_order(None));
    assert_eq!((d.label.as_deref(), d.authors), (Some("private"), vec!["ana".to_string(), "ben".into()]));
    let order = label_order(Some("health, private"));
    assert_eq!(derived(&[m("private", "a"), m("health", "a")], &order).label.as_deref(), Some("health"));
    assert_eq!(derived(&[m("private", "a"), m("zebra", "a")], &order).label.as_deref(), Some("private"));
    assert_eq!(derived(&[m("private", "a"), m("", "a")], &order).label, None, "no label is the strictest");
}

#[test]
fn an_older_store_gains_the_columns_and_a_move_carries_them() {
    let mut old = Native::in_memory().unwrap();
    old.exec("CREATE TABLE smriti_mem_item(id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, subject TEXT NOT NULL DEFAULT '', section INTEGER NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL, keys TEXT NOT NULL DEFAULT '', valid_from_ms INTEGER NOT NULL, valid_to_ms INTEGER, superseded_by TEXT, state INTEGER NOT NULL DEFAULT 0, vec INTEGER NOT NULL DEFAULT 0)", &[]).unwrap();
    old.exec("CREATE TABLE smriti_mem_section(code INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE)", &[]).unwrap();
    old.exec("INSERT INTO smriti_mem_section(code, name) VALUES(1, 'notes')", &[]).unwrap();
    old.exec("INSERT INTO smriti_mem_item(key, section, kind, body, valid_from_ms) VALUES('n/old', 1, 'note', 'an old note', 1)", &[]).unwrap();
    smriti_mcp::create(&mut old).unwrap();
    smriti_mcp::create(&mut old).unwrap();
    let e = env();
    let item = call(&mut old, &e, None, "memory_item", json!({"key":"n/old"}));
    assert_eq!(item["text"], "an old note");
    assert!(item.get("label").is_none(), "{item}");
    assert!(exported(&mut old, &e, Some(&scope(json!([{"subjects":["me"]}])))).is_empty());
    assert_eq!(exported(&mut old, &e, Some(&scope(json!([{"subjects":["me"],"unlabelled":true}])))), ["an old note"]);
    call(&mut old, &e, None, "memory_update", json!({"key":"n/old","label":"daily"}));

    remember(&mut old, &e, json!({"author":"ana","label":"private","origin":"clinic"}), "a marked note");
    let (mut new, _) = store();
    let mut at = Some(transfer::Cursor::default());
    while let Some(c) = at {
        let (lines, next) = transfer::export_page(&mut old, c, 200).unwrap();
        transfer::import_page(&mut new, &lines).unwrap();
        at = next;
    }
    assert_eq!(call(&mut old, &e, None, "memory_export", json!({})), call(&mut new, &e, None, "memory_export", json!({})));
    assert_eq!(exported(&mut new, &e, Some(&scope(json!([{"origins":["clinic"]}])))), ["a marked note"]);
}

#[test]
fn a_chat_message_is_not_embedded_with_one_marked_otherwise() {
    let (mut db, e) = store();
    call(&mut db, &e, None, "memory_import_chat", json!({"text":"[1/2/26, 10:00:00] Ana: the safe code is blue\n[1/2/26, 10:01:00] Ben: lunch at noon\n","me":"Ben","date_order":"day_first"}));
    let keys: Vec<String> = call(&mut db, &e, None, "memory_export", json!({}))["notes"].as_array().unwrap().iter().map(|n| n["key"].as_str().unwrap().to_string()).collect();
    let round = |db: &mut Native| smriti_memory::store::missing_round(db, 10, 3_600_000).unwrap().into_iter().map(|x| x.1).collect::<Vec<_>>();
    assert!(round(&mut db)[1].contains("safe code"));
    call(&mut db, &e, None, "memory_update", json!({"key":keys[0],"label":"private"}));
    assert!(!round(&mut db)[1].contains("safe code"));
}
