//! Forgetting destroys a note's text everywhere it was copied, and an import with another grouping is another import.
//! Synthetic notes only.
use smriti_memory::native::Native;
use smriti_memory::{Db, Sql};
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
    serde_json::from_str(&r.unwrap()).unwrap()
}
fn ok(v: Value) -> Value { assert_eq!(v["result"]["isError"], false, "{v}"); v["result"]["structuredContent"].clone() }

/// A model that turns each message of a facts unit into a fact quoting it and a take of its sender (a person's own store reads
/// both in one call), and each message of a takes unit into a take.
struct Quoting;
impl Chat for Quoting {
    fn model(&self) -> &str { "stub" }
    fn complete(&mut self, messages: &Value) -> Result<String, smriti_memory::MemoryError> {
        let system = messages[0]["content"].as_str().unwrap_or("");
        let user = messages[1]["content"].as_str().unwrap_or("");
        // Each block is "Message N (from who, day):" and then the text, which may run over several lines.
        let said: Vec<(usize, String)> = user.split("Message ").filter_map(|block| {
            let (head, text) = block.split_once('\n')?;
            let n: usize = head.split(' ').next()?.parse().ok()?;
            Some((n, text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect()))
        }).collect();
        let list: Vec<Value> = said.iter().map(|(n, t)| json!({"msg":n,"claim":t,"kind":"event","about":"Nirmala","quote":t,"when":"","value":"","unit":"","attribute":"","holder":"sender"})).collect();
        let takes = list.iter().map(|v| { let mut t = v.clone(); t["kind"] = json!("take"); t });
        let facts: Vec<Value> = list.iter().cloned().chain(takes).collect();
        Ok(if system.contains("\"facts\"") { json!({"facts":facts}) } else if system.contains("\"takes\"") { json!({"takes":list}) } else { json!({"verdicts":[]}) }.to_string())
    }
}

/// Runs the brain to the end, with the quoting model.
fn brain(db: &mut dyn Db) {
    let mut now = 1_800_000_000_000;
    for _ in 0..200 {
        now += 1000;
        if let Some(ask) = smriti_mcp::brain_ask(db, now, "stub").unwrap() {
            let reply = Quoting.complete(&ask).unwrap();
            smriti_mcp::brain_answer(db, now, "stub", Some(&reply)).unwrap();
            continue;
        }
        if smriti_mcp::brain_step(db, now, Some("stub")).unwrap().is_none() {
            return;
        }
    }
    panic!("the brain did not finish");
}

/// Every place (table.column) that still holds `token`, in any table, the keyword index's own included.
fn holds(db: &mut dyn Db, token: &str) -> Vec<String> {
    let needle = token.to_lowercase();
    let mut found = Vec::new();
    let tables: Vec<String> = db.query("SELECT name FROM sqlite_master WHERE type = 'table'", &[]).unwrap().iter().filter_map(|r| r[0].text().map(String::from)).collect();
    for table in tables {
        let cols: Vec<String> = db.query(&format!("SELECT name FROM pragma_table_info('{table}')"), &[]).unwrap().iter().filter_map(|r| r[0].text().map(String::from)).collect();
        for col in cols {
            for r in db.query(&format!("SELECT \"{col}\" FROM \"{table}\""), &[]).unwrap() {
                let hit = match &r[0] {
                    Sql::Text(t) => t.to_lowercase().contains(&needle),
                    Sql::Blob(b) => String::from_utf8_lossy(b).to_lowercase().contains(&needle),
                    _ => false,
                };
                if hit {
                    found.push(format!("{table}.{col}"));
                }
            }
        }
    }
    found.dedup();
    found
}

/// Every read path a client has, as one text.
fn reads(db: &mut dyn Db, e: &E, token: &str, keys: &[String]) -> String {
    let mut out = String::new();
    let mut add = |v: Value| out.push_str(&v.to_string().to_lowercase());
    let search = ok(call(db, e, "memory_search", json!({"query":token})));
    add(search["hits"].clone());
    for k in keys {
        add(ok(call(db, e, "memory_item", json!({"key":k}))));
    }
    add(ok(call(db, e, "memory_export", json!({}))));
    let answer = call(db, e, "memory_answer", json!({"question":"What did Nirmala bring?"}));
    add(answer);
    add(ok(call(db, e, "memory_facts", json!({"limit":200}))));
    add(ok(call(db, e, "memory_people", json!({}))));
    let pages = ok(call(db, e, "memory_pages", json!({})));
    for p in pages["pages"].as_array().unwrap() {
        add(ok(call(db, e, "memory_pages", json!({"slug":p["slug"]}))));
    }
    add(pages);
    out
}

fn store() -> Native {
    let mut db = Native::in_memory().unwrap();
    smriti_mcp::create(&mut db).unwrap();
    db
}

const TOKEN: &str = "qzxvorpal7781";

#[test]
fn a_forgotten_note_is_nowhere() {
    let (mut db, e) = (store(), env());
    let key = |v: Value| ok(v)["key"].as_str().unwrap().to_string();
    let k = key(call(&mut db, &e, "memory_remember", json!({"text":format!("Lunch with Nirmala, she brought the {TOKEN} folder.")})));
    let k2 = key(call(&mut db, &e, "memory_update", json!({"key":k,"text":format!("Lunch with Nirmala, she brought the {TOKEN} folder and mangoes.")})));
    // A name only the forgotten note has.
    let only = key(call(&mut db, &e, "memory_remember", json!({"text":"Met Zebulonix at the bank. Zebulonix is kind."})));
    ok(call(&mut db, &e, "memory_remember", json!({"text":"Met Zebulonix again with Nirmala."})));
    let stays = key(call(&mut db, &e, "memory_remember", json!({"text":"A walk with Nirmala on Sunday."})));
    brain(&mut db);
    let before = holds(&mut db, TOKEN);
    for place in ["smriti_mem_event.quote", "smr_fact.claim", "smr_fact.span", "smriti_mem_item.keys", "smriti_mem_fts_data.block"] {
        assert!(before.iter().any(|p| p == place), "the setup reaches {place}: {before:?}");
    }
    assert!(reads(&mut db, &e, TOKEN, std::slice::from_ref(&k2)).contains(TOKEN));

    let r = ok(call(&mut db, &e, "memory_forget", json!({"key":k2})));
    assert_eq!(r["forgotten"], 2);
    assert_eq!(holds(&mut db, TOKEN), Vec::<String>::new());
    assert!(!reads(&mut db, &e, TOKEN, &[k.clone(), k2.clone()]).contains(TOKEN));
    brain(&mut db); // what is built again does not have it either
    assert_eq!(holds(&mut db, TOKEN), Vec::<String>::new());
    let left = reads(&mut db, &e, TOKEN, std::slice::from_ref(&stays));
    assert!(!left.contains(TOKEN) && left.contains("walk with nirmala"), "{left}");

    // Both notes that name Zebulonix go: so does the person, everywhere.
    ok(call(&mut db, &e, "memory_forget", json!({"key":only})));
    let second = db.query("SELECT key FROM smriti_mem_item WHERE body LIKE '%Zebulonix again%'", &[]).unwrap()[0][0].text().unwrap().to_string();
    ok(call(&mut db, &e, "memory_forget", json!({"key":second})));
    assert_eq!(holds(&mut db, "zebulonix"), Vec::<String>::new());
    brain(&mut db);
    assert_eq!(holds(&mut db, "zebulonix"), Vec::<String>::new());
    assert!(!reads(&mut db, &e, "zebulonix", &[]).contains("zebulonix"));
    // The notes that were kept still have their facts.
    assert!(!holds(&mut db, "walk with Nirmala").is_empty());
}

/// Rows the quoting model does not produce (a judged pair, a contradiction), seeded by hand on a forgotten
/// note's fact and cite.
#[test]
fn rows_that_point_at_a_forgotten_note_go_too() {
    let (mut db, e) = (store(), env());
    let k = ok(call(&mut db, &e, "memory_remember", json!({"text":format!("The {TOKEN} dose is 5 mg.")})))["key"].as_str().unwrap().to_string();
    brain(&mut db);
    let row = db.query("SELECT id, value_hash FROM smr_fact", &[]).unwrap();
    let (fact, hash) = (row[0][0].int().unwrap(), row[0][1].text().unwrap().to_string());
    for (sql, params) in [
        ("INSERT INTO smr_contradiction(subject, section, a, b, entity, severity, kind, pair_hash, status, resolution, recorded_ms) VALUES('me', 'notes', ?, 'fact:999', 'person:me', 'low', 'judged', 'p', 'open', ?, 1)", vec![Sql::Text(format!("fact:{fact}")), Sql::Text(TOKEN.into())]),
        ("INSERT INTO smr_judge_family(subject, fam, n) VALUES('me', ?, 1)", vec![Sql::Text(format!("the {} dose is # mg", TOKEN.replace("7781", "#")))]),
        ("INSERT INTO smr_judge_cache(subject, hash_a, hash_b, model, prompt_version, truncation, verdict, at_ms) VALUES('me', ?, 'x', 'm', 'v', 0, 'no', 1)", vec![Sql::Text(hash)]),
    ] {
        db.exec(sql, &params).unwrap();
    }
    ok(call(&mut db, &e, "memory_forget", json!({"key":k})));
    assert_eq!(holds(&mut db, TOKEN), Vec::<String>::new());
    for table in ["smr_contradiction", "smr_judge_cache", "smr_judge_family", "smr_fact", "smr_triage", "smriti_mem_event"] {
        assert_eq!(db.query(&format!("SELECT COUNT(*) FROM {table}"), &[]).unwrap()[0][0].int(), Some(0), "{table}");
    }
}

#[test]
fn a_fact_another_note_states_moves_to_that_note() {
    let (mut db, e) = (store(), env());
    let text = "The spare key is under the blue pot.";
    let a = ok(call(&mut db, &e, "memory_remember", json!({"text":text,"at":"2026-01-02"})))["key"].as_str().unwrap().to_string();
    let b = ok(call(&mut db, &e, "memory_remember", json!({"text":text,"at":"2026-01-02"})))["key"].as_str().unwrap().to_string();
    brain(&mut db);
    ok(call(&mut db, &e, "memory_forget", json!({"key":a})));
    let facts = ok(call(&mut db, &e, "memory_facts", json!({})));
    let list = facts["facts"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{facts}");
    assert_eq!(list[0]["source"], format!("note:{b}"), "{facts}");
    assert!(holds(&mut db, &a).iter().all(|p| p.starts_with("smriti_mem_item.") || p.starts_with("smr_webhook")), "{:?}", holds(&mut db, &a));
}

#[test]
fn a_forget_in_an_older_store_is_completed_on_the_next_start() {
    let (mut db, e) = (store(), env());
    let k = ok(call(&mut db, &e, "memory_remember", json!({"text":format!("The {TOKEN} code is for the shed.")})))["key"].as_str().unwrap().to_string();
    brain(&mut db);
    // What an older build did: the note emptied, nothing else.
    smriti_memory::store::forget(&mut db, &k, 1_800_000_500_000).unwrap();
    assert!(holds(&mut db, TOKEN).iter().any(|p| p == "smriti_mem_event.quote"));
    db.exec("UPDATE smr_meta SET v = '3' WHERE k = 'schema'", &[]).unwrap();
    smriti_mcp::create(&mut db).unwrap();
    assert_eq!(holds(&mut db, TOKEN), Vec::<String>::new());
}

const CHAT: &str = "01/02/2026, 09:00 - Asha: morning all\n01/02/2026, 09:01 - Ravi: the qzxvorpal7781 code opens the shed\n01/02/2026, 09:02 - Asha: thanks Ravi\n01/02/2026, 09:03 - Ravi: see you at noon today\n01/02/2026, 09:04 - Asha: yes see you there\n14/02/2026, 10:00 - Asha: the plumber comes on Friday\n";

fn import(db: &mut dyn Db, e: &E, window: u32) -> Value {
    ok(call(db, e, "memory_import_chat", json!({"text":CHAT,"date_order":"day_first","unit":"window","window":window,"me":"Asha"})))
}
fn note_with(db: &mut dyn Db, word: &str) -> Vec<String> {
    db.query("SELECT key FROM smriti_mem_item WHERE state = 0 AND instr(body, ?) > 0 ORDER BY id", &[word.into()]).unwrap().iter().map(|r| r[0].text().unwrap().to_string()).collect()
}

#[test]
fn a_forgotten_chat_note_is_nowhere_and_does_not_come_back() {
    let (mut db, e) = (store(), env());
    import(&mut db, &e, 3);
    brain(&mut db);
    assert!(holds(&mut db, TOKEN).iter().any(|p| p == "smriti_mem_event.quote"));
    assert!(holds(&mut db, TOKEN).iter().any(|p| p == "smr_take.claim"), "{:?}", holds(&mut db, TOKEN));
    let keys = note_with(&mut db, TOKEN);
    assert_eq!(keys.len(), 1);
    ok(call(&mut db, &e, "memory_forget", json!({"key":keys[0]})));
    assert_eq!(holds(&mut db, TOKEN), Vec::<String>::new());
    brain(&mut db);
    let r = import(&mut db, &e, 3);
    assert_eq!(r["added"], 0, "{r}");
    brain(&mut db);
    assert_eq!(holds(&mut db, TOKEN), Vec::<String>::new());
    assert!(!reads(&mut db, &e, TOKEN, &keys).contains(TOKEN));
}

#[test]
fn another_window_size_is_another_import() {
    let (mut db, e) = (store(), env());
    let first = import(&mut db, &e, 3)["added"].as_u64().unwrap();
    assert_eq!(import(&mut db, &e, 3)["added"], 0);
    let second = import(&mut db, &e, 2)["added"].as_u64().unwrap();
    assert!(first > 0 && second > 0);
    assert_eq!(import(&mut db, &e, 2)["added"], 0);
    assert_eq!(import(&mut db, &e, 3)["added"], 0);
}

#[test]
fn a_note_stored_under_an_older_key_is_the_same_import() {
    let (mut db, e) = (store(), env());
    import(&mut db, &e, 3);
    // Older builds keyed a window by its first line alone.
    db.exec("UPDATE smriti_mem_item SET key = replace(key, '/w3.0.120/', '/w')", &[]).unwrap();
    let r = import(&mut db, &e, 3);
    assert_eq!(r["added"], 0, "{r}");
}

/// The bytes of the file and its write-ahead log, set up as the local server sets its own.
#[test]
fn the_file_holds_no_copy_after_a_forget() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("forget-bytes");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("store.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA secure_delete=ON;").unwrap();
    let mut db = Native(conn);
    smriti_mcp::create(&mut db).unwrap();
    let e = env();
    for i in 0..40 {
        ok(call(&mut db, &e, "memory_remember", json!({"text":format!("Filler note {i} about the garden.")})));
    }
    let k = ok(call(&mut db, &e, "memory_remember", json!({"text":format!("The {TOKEN} code opens the shed.")})))["key"].as_str().unwrap().to_string();
    brain(&mut db);
    let bytes = |db: &mut Native| {
        db.0.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        let mut all = std::fs::read(&path).unwrap();
        all.extend(std::fs::read(path.with_extension("db-wal")).unwrap_or_default());
        all.windows(TOKEN.len()).filter(|w| w.eq_ignore_ascii_case(TOKEN.as_bytes())).count()
    };
    assert!(bytes(&mut db) > 0);
    ok(call(&mut db, &e, "memory_forget", json!({"key":k})));
    assert_eq!(bytes(&mut db), 0);
}

/// Rows changed by one forget, as SQLite counts them (index entries are not counted).
#[test]
fn rows_written_by_a_forget() {
    let changes = |db: &mut Native| db.query("SELECT total_changes()", &[]).unwrap()[0][0].int().unwrap();
    for (label, run_brain) in [("no brain run", false), ("after the brain built pages and facts", true)] {
        let (mut db, e) = (store(), env());
        let k = ok(call(&mut db, &e, "memory_remember", json!({"text":format!("Lunch with Nirmala about the {TOKEN} folder.")})))["key"].as_str().unwrap().to_string();
        ok(call(&mut db, &e, "memory_remember", json!({"text":"A walk with Nirmala on Sunday."})));
        if run_brain {
            brain(&mut db);
        }
        let before = changes(&mut db);
        ok(call(&mut db, &e, "memory_forget", json!({"key":k})));
        let first = changes(&mut db) - before;
        ok(call(&mut db, &e, "memory_forget", json!({"key":k})));
        let again = changes(&mut db) - before - first;
        println!("rows changed per forget, {label}: {first}; forgetting again: {again}");
        assert!(first < 80, "{first}");
    }
}

/// The keyword index's own check of its pages.
fn index_ok(db: &mut dyn Db) -> bool {
    db.exec("INSERT INTO smriti_mem_fts(smriti_mem_fts) VALUES('integrity-check')", &[]).is_ok()
}
fn found(db: &mut dyn Db, word: &str) -> i64 {
    db.query("SELECT COUNT(*) FROM smriti_mem_fts WHERE smriti_mem_fts MATCH ?", &[format!("\"{word}\"").as_str().into()]).unwrap()[0][0].int().unwrap()
}

/// The bundled SQLite is one that needs no rebuild: the store's `heal_index` does nothing from 3.53 on, so the test below
/// then holds by SQLite itself. A downgrade fails here.
#[test]
fn the_bundled_sqlite_is_past_the_fts5_secure_delete_bug() {
    let mut db = store();
    let rows = db.query("SELECT sqlite_version()", &[]).unwrap();
    let version = rows[0][0].text().unwrap().to_string();
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap());
    let found = (parts.next().unwrap(), parts.next().unwrap());
    assert!(found >= (3, 53), "bundled SQLite {version}");
}

/// SQLite before 3.53 can leave a malformed page when a delete empties it; the store rebuilds the index when it does.
#[test]
fn the_keyword_index_stays_sound_through_updates_and_forgets() {
    let (mut db, e) = (store(), env());
    let key = |v: Value| ok(v)["key"].as_str().unwrap().to_string();
    let notes: Vec<String> = ["pottery kiln", "harbour walk", "comet night", "tea tin"].iter().map(|t| key(call(&mut db, &e, "memory_remember", json!({"text":format!("The {t} {TOKEN}.")})))).collect();
    let changed = key(call(&mut db, &e, "memory_update", json!({"key":notes[0],"text":"The pottery kiln moved."})));
    assert!(index_ok(&mut db), "after an update");
    for k in [&notes[1], &changed, &notes[2]] {
        ok(call(&mut db, &e, "memory_forget", json!({"key":k})));
        assert!(index_ok(&mut db), "after forgetting {k}");
    }
    assert_eq!((found(&mut db, "harbour"), found(&mut db, "pottery"), found(&mut db, "tea")), (0, 0, 1));
    ok(call(&mut db, &e, "memory_forget", json!({"key":notes[3]})));
    assert!(index_ok(&mut db), "with no note left");
    assert_eq!(found(&mut db, TOKEN), 0);
    assert_eq!(holds(&mut db, TOKEN), Vec::<String>::new());
    key(call(&mut db, &e, "memory_remember", json!({"text":"A new comet."})));
    assert!(index_ok(&mut db) && found(&mut db, "comet") == 1);
}
