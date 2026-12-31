//! The cheap-read levers over the tool layer: snippets, default limit, the stable prompt prefix, answer cost. Synthetic notes only.
use smriti_memory::native::Native;
use smriti_memory::{Embedder, Kind, MemoryError};
use serde_json::{Value, json};
use smriti_mcp::cheap::{Mode, ReadCfg};
use smriti_mcp::{Chat, Env, Models, Scopes, handle};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

struct E(Cell<i64>, Cell<u8>);
impl Env for E {
    fn now_ms(&self) -> i64 { self.0.set(self.0.get() + 1000); self.0.get() }
    fn random(&self, out: &mut [u8]) { for b in out { self.1.set(self.1.get().wrapping_add(7)); *b = self.1.get() } }
}
fn setup() -> (Native, E) {
    let mut d = Native::in_memory().unwrap();
    smriti_mcp::create(&mut d).unwrap();
    (d, E(Cell::new(1_700_000_000_000), Cell::new(0)))
}
fn ok(v: &Value) -> &Value { assert_eq!(v["result"]["isError"], false, "{v}"); &v["result"]["structuredContent"] }
fn run(d: &mut Native, e: &E, tool: &str, args: Value, m: &mut Models) -> Value {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
    serde_json::from_str(&handle(d, e, Scopes::ALL, &body, m).0.unwrap()).unwrap()
}
fn long_note(fact: &str) -> String {
    format!("{} {fact} {}", "Filler sentence that says very little. ".repeat(20), "More filler that goes on and on. ".repeat(20))
}

#[test]
fn snippets_are_small_and_default_mode_is_unchanged() {
    let (mut d, e) = setup();
    run(&mut d, &e, "memory_remember", json!({"text":long_note("Maya's passport number ends in 4417.")}), &mut Models::none());
    let notes = run(&mut d, &e, "memory_search", json!({"query":"passport"}), &mut Models::none());
    assert!(ok(&notes).get("cost").is_none(), "notes mode adds nothing to the reply");
    assert!(ok(&notes)["hits"][0].get("snippet").is_none());
    let full = ok(&notes)["hits"][0]["text"].as_str().unwrap().chars().count();
    let snip = run(&mut d, &e, "memory_search", json!({"query":"passport","mode":"snippets"}), &mut Models::none());
    let hit = &ok(&snip)["hits"][0];
    assert!(hit["text"].as_str().unwrap().contains("4417"), "{hit}");
    assert_eq!(hit["snippet"], true);
    assert!(hit["day"].as_str().unwrap().starts_with("2023-"), "{hit}");
    assert_eq!(hit["key"], ok(&notes)["hits"][0]["key"]);
    let got = hit["text"].as_str().unwrap().chars().count();
    assert!(got <= 400 && got < full / 3, "{got} of {full}");
    let c = &ok(&snip)["cost"];
    assert_eq!((c["chars"].as_u64().unwrap() as usize, c["chars_full"].as_u64().unwrap() as usize), (got, full));
    assert_eq!(c["chars_saved"].as_u64().unwrap() as usize, full - got);
    // the host default and a per-call override, and a bad mode
    let mut m = Models::none();
    m.read = ReadCfg { search_mode: Mode::Snippets, snippet_chars: 120, ..Default::default() };
    let r = run(&mut d, &e, "memory_search", json!({"query":"passport"}), &mut m);
    assert!(ok(&r)["hits"][0]["text"].as_str().unwrap().chars().count() <= 120);
    let r = run(&mut d, &e, "memory_search", json!({"query":"passport","mode":"notes"}), &mut m);
    assert!(ok(&r)["hits"][0].get("snippet").is_none(), "the call overrides the default");
    let r = run(&mut d, &e, "memory_search", json!({"query":"passport","mode":"bogus"}), &mut Models::none());
    assert_eq!(r["result"]["isError"], true);
}

#[test]
fn the_default_limit_is_configurable_and_a_call_still_wins() {
    let (mut d, e) = setup();
    for i in 0..8 { run(&mut d, &e, "memory_remember", json!({"text":format!("tea note number {i}")}), &mut Models::none()) ; }
    let n = |d: &mut Native, args: Value, m: &mut Models| ok(&run(d, &e, "memory_search", args, m))["count"].as_u64().unwrap();
    assert_eq!(n(&mut d, json!({"query":"tea"}), &mut Models::none()), 5, "today's default");
    let mut m = Models::none();
    m.read.default_limit = 2;
    assert_eq!(n(&mut d, json!({"query":"tea"}), &mut m), 2);
    assert_eq!(n(&mut d, json!({"query":"tea","limit":4}), &mut m), 4);
}

struct Spy(Rc<RefCell<Vec<Value>>>);
impl Chat for Spy {
    fn model(&self) -> &str { "spy" }
    fn complete(&mut self, m: &Value) -> Result<String, MemoryError> {
        self.0.borrow_mut().push(m.clone());
        Ok(r#"{"working":"w","answer":"4417","cites":[1]}"#.into())
    }
}

#[test]
fn answer_snippets_shrink_the_prompt_and_a_stable_prefix_is_identical() {
    let (mut d, e) = setup();
    run(&mut d, &e, "memory_remember", json!({"text":long_note("Maya's passport number ends in 4417.")}), &mut Models::none());
    run(&mut d, &e, "memory_remember", json!({"text":long_note("Maya's visa expires in March 2027.")}), &mut Models::none());
    let seen = Rc::new(RefCell::new(Vec::new()));
    let ask = |d: &mut Native, q: &str, mode: Option<&str>, stable: bool| -> Value {
        let mut chat = Spy(seen.clone());
        let mut m = Models { read: ReadCfg { stable_prompt: stable, ..Default::default() }, embed: None, chat: Some(&mut chat), dim: 0, brain: false, floor: None, rerank: None };
        let mut args = json!({"question":q});
        if let Some(mode) = mode { args["mode"] = mode.into() }
        run(d, &e, "memory_answer", args, &mut m)
    };
    let whole = ask(&mut d, "what does the passport number end in", None, false);
    let snip = ask(&mut d, "what does the passport number end in", Some("snippets"), false);
    let (cw, cs) = (&ok(&whole)["cost"], &ok(&snip)["cost"]);
    assert_eq!((cw["mode"].as_str(), cs["mode"].as_str()), (Some("notes"), Some("snippets")));
    assert!(cs["prompt_chars"].as_u64() < cw["prompt_chars"].as_u64(), "{cw} {cs}");
    assert!(cs["notes_chars_saved"].as_u64().unwrap() > 0 && cw["notes_chars_saved"] == 0, "{cw} {cs}");
    assert_eq!(ok(&snip)["recorded"], true, "the check still passes on a snippet");
    // legacy layout: the date is in the system message, so two days give two different prefixes
    seen.borrow_mut().clear();
    ask(&mut d, "what does the passport number end in (Today is 2026-01-01.)", None, false);
    ask(&mut d, "what does the passport number end in (Today is 2026-02-02.)", None, false);
    let sys = |i: usize| seen.borrow()[i][0]["content"].as_str().unwrap().to_string();
    assert_ne!(sys(0), sys(1));
    // stable layout: byte-identical system message for different dates, notes and question kinds (a counting question too)
    seen.borrow_mut().clear();
    ask(&mut d, "what does the passport number end in (Today is 2026-01-01.)", None, true);
    ask(&mut d, "when does the visa expire (Today is 2026-02-02.)", Some("snippets"), true);
    ask(&mut d, "how many documents does Maya have in total", None, true);
    assert_eq!(sys(0), sys(1));
    assert_eq!(sys(0), sys(2));
    let user = seen.borrow()[0][1]["content"].as_str().unwrap().to_string();
    assert!(user.contains("2026-01-01") && user.starts_with("Notes:"), "{user}");
    assert!(!sys(0).contains("2026-01-01"));
    let last = ask(&mut d, "what does the passport number end in", None, true);
    let c = &ok(&last)["cost"];
    assert_eq!(c["prompt_stable"], true);
    assert_eq!(c["prefix_chars"].as_u64().unwrap() as usize, sys(0).chars().count());
}

/// Counts embedding calls; the same toy vector for every text.
struct Counting(Rc<Cell<u32>>);
impl Embedder for Counting {
    fn model(&self) -> &str { "toy" }
    fn embed(&mut self, _t: &str, _k: Kind) -> Result<Vec<f32>, MemoryError> { self.0.set(self.0.get() + 1); Ok(vec![1.0, 0.0, 0.0, 0.0]) }
}

#[test]
fn vectors_are_recorded_at_their_width_and_never_mixed() {
    let (mut d, e) = setup();
    let calls = Rc::new(Cell::new(0));
    let mut toy = Counting(calls.clone());
    let mut m = Models { read: Default::default(), embed: Some(&mut toy), chat: None, dim: 4, brain: false, floor: None, rerank: None };
    run(&mut d, &e, "memory_remember", json!({"text":"a note stored with a vector"}), &mut m);
    // another width is a different store tag: the stored vectors are dropped and every note is queued again, never compared
    assert!(smriti_mcp::reconcile(&mut d, "toy", 2).unwrap());
    assert!(smriti_mcp::has_missing(&mut d).unwrap());
    // and a vector of the old width is refused for the new one rather than stored beside it
    let id = smriti_mcp::missing(&mut d, 5).unwrap()[0].0;
    assert!(smriti_mcp::store_vector(&mut d, 2, id, "toy", &[1.0, 0.0]).unwrap());
    assert!(!smriti_mcp::store_vector(&mut d, 4, id, "toy", &[1.0, 0.0, 0.0, 0.0]).unwrap(), "another width than the stored one resets instead of mixing");
    let _ = calls;
}
