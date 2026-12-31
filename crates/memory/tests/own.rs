//! The brain for one person's own store (brain::own): notes become events, people are found by name, the deterministic
//! cycle builds pages that cite the notes, and nothing needs an extension. Synthetic data.
use smriti_memory::brain::{enrich, own, page};
use smriti_memory::native::Native;
use smriti_memory::{Db, store};

#[test]
fn notes_become_pages() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    let texts = [
        "Met Asha at the cafe today. Asha prefers green tea.",
        "Then Ravi called about the passport. Asha will bring the forms.",
        "Lunch with Ravi on Friday, Asha joins us.",
    ];
    for n in ["Asha", "Ravi"] {
        own::add_person(&mut db, n, "name").unwrap();
    }
    for (i, t) in texts.iter().enumerate() {
        let key = format!("n/{i}");
        store::write(&mut db, &cfg, store::Note { key: &key, subject: "", section: "notes", kind: "note", body: t, at_ms: 1_000 + i as i64 }, None).unwrap();
        assert!(own::ingest(&mut db, &key, t, 1_000 + i as i64, "notes", own::ME, "me", 5_000).unwrap());
        assert!(!own::ingest(&mut db, &key, t, 1_000 + i as i64, "notes", own::ME, "me", 5_000).unwrap(), "idempotent");
    }
    let mut steps = 0;
    loop {
        let v = own::step(&mut db, "Me", 6_000 + steps, None).unwrap();
        steps += 1;
        if v.text("state") != "queued" || steps > 40 {
            println!("{}", v.write());
            break;
        }
    }
    let pages = page::list(&mut db, None, Some(own::ME), 50).unwrap();
    for p in &pages {
        println!("{} | {} | {} | {}", p.slug, p.kind, p.title, p.compiled.replace('\n', " / "));
    }
    assert!(pages.iter().any(|p| p.title == "Asha"), "a page for Asha: {:?}", pages.iter().map(|p| &p.slug).collect::<Vec<_>>());
    assert!(pages.iter().any(|p| p.title == "Ravi"));
    let _ = enrich::MODEL;
}

#[test]
fn the_model_phases_run_and_propose_a_name() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    for (i, text) in ["Lunch with Nirmala at the market. Nirmala likes mangoes.", "A walk with Nirmala on Sunday."].iter().enumerate() {
        let key = format!("n/{i}");
        store::write(&mut db, &cfg, store::Note { key: &key, subject: "", section: "notes", kind: "note", body: text, at_ms: 1_000 + i as i64 }, None).unwrap();
        own::ingest(&mut db, &key, text, 1_000 + i as i64, "notes", own::ME, "me", 5_000).unwrap();
    }
    let model = "stub";
    let mut asked = 0;
    for i in 0..60 {
        let now = 6_000 + i;
        if let Some(a) = own::next_ask(&mut db, "Me", now, model).unwrap() {
            assert!(a.system.contains("about the people"), "a self-store is asked about a person: {}", a.system);
            asked += 1;
            assert_ne!(a.phase, "takes", "a person's own store reads takes in the facts call");
            let reply = if a.phase == "facts" {
                r#"{"facts":[{"msg":1,"claim":"Lunch with Nirmala at the market","kind":"event","about":"Nirmala","quote":"Lunch with Nirmala at the market","when":"","value":"","unit":"","attribute":""},{"msg":2,"claim":"A walk with Nirmala on Sunday","kind":"event","about":"Nirmala","quote":"A walk with Nirmala on Sunday","when":"","value":"","unit":"","attribute":""}]}"#
            } else if a.phase == "takes" { r#"{"takes":[]}"# } else { r#"{"verdicts":[]}"# };
            own::apply_next(&mut db, "Me", now, model, Some(reply)).unwrap();
            continue;
        }
        let v = own::step(&mut db, "Me", now, Some(model)).unwrap();
        if v.text("state") == "done" { break; }
    }
    assert!(asked >= 1, "facts were asked: {asked}");
    let ppl = own::people(&mut db).unwrap();
    assert!(ppl.iter().any(|(_, n)| n == "Nirmala"), "the name the model read is a person on record: {ppl:?}");
}

#[test]
fn a_tamil_name_is_a_person_and_its_notes_import() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    let id = own::add_person(&mut db, "அசோக்", "name").unwrap();
    assert!(smriti_memory::links::valid_node(&id), "a node id is ASCII: {id}");
    assert_eq!(own::add_person(&mut db, "அசோக்", "name").unwrap(), id, "the same name, the same person");
    let chat = "15/03/2026, 9:16 pm - அசோக்: The tickets cost 1200 rupees.\n16/03/2026, 8:00 am - Kavya: Thanks.";
    let r = own::import_chat(&mut db, &cfg, chat, "", None, 0, "notes", 5_000).unwrap();
    assert_eq!((r.messages, r.added), (2, 2));
    let again = own::import_chat(&mut db, &cfg, chat, "", None, 0, "notes", 5_000).unwrap();
    assert_eq!(again.added, 0, "a second import adds nothing");
}

#[test]
fn a_persons_page_holds_their_current_facts_and_the_change() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    // Nobody is on record: the model leaves `about` empty, and "Meera's" in two notes makes her a person.
    let notes = [("n/1", "Meera's violin lesson is on Thursday.", 1_000_000_000i64), ("n/2", "Meera's violin lesson is on Saturday.", 1_000_000_000 + 86_400_000)];
    for (k, t, at) in notes {
        store::write(&mut db, &cfg, store::Note { key: k, subject: "", section: "notes", kind: "note", body: t, at_ms: at }, None).unwrap();
        own::ingest(&mut db, k, t, at, "notes", own::ME, "me", 5_000).unwrap();
    }
    let model = "stub";
    for i in 0..200 {
        let now = 6_000 + i;
        if let Some(a) = own::next_ask(&mut db, "Me", now, model).unwrap() {
            println!("ASK {} :: {}", a.phase, a.user.replace('\n', " / "));
            let reply = match a.phase {
                "facts" => r#"{"facts":[{"msg":1,"claim":"Meera's violin lesson is on Thursday","kind":"commitment","about":"","quote":"Meera's violin lesson is on Thursday","when":"","value":"Thursday","unit":"","attribute":"lesson_day"},{"msg":2,"claim":"Meera's violin lesson is on Saturday","kind":"commitment","about":"","quote":"Meera's violin lesson is on Saturday","when":"","value":"Saturday","unit":"","attribute":"lesson_day"}]}"#,
                "takes" => r#"{"takes":[]}"#,
                _ => r#"{"verdicts":[]}"#,
            };
            own::apply_next(&mut db, "Me", now, model, Some(reply)).unwrap();
            continue;
        }
        let v = own::step(&mut db, "Me", now, Some(model)).unwrap();
        if v.text("state") == "done" { break; }
    }
    for p in page::list(&mut db, None, Some(own::ME), 50).unwrap() {
        println!("PAGE {} | {} | {} | {}", p.slug, p.kind, p.title, p.compiled.replace('\n', " / "));
    }
    let facts = db.query("SELECT id, claim, valid_from_ms, valid_until_ms, status FROM smr_fact", &[]).unwrap();
    for r in facts { println!("FACT {r:?}"); }
    let cs = db.query("SELECT id, a, b, entity, status FROM smr_contradiction", &[]).unwrap();
    for r in cs { println!("CONTRA {r:?}"); }
    let page_text = |db: &mut Native| page::get(db, "profile-person-meera").unwrap().unwrap().compiled;
    let before = page_text(&mut db);
    assert!(before.contains("The notes disagree"), "{before}");
    // The owner picks Saturday (side b): the library's own resolve; the page follows on the next cycle.
    assert!(smriti_memory::brain::contra::resolve(&mut db, own::ME, 1, Some("b"), "owner via mcp", 7_000).unwrap());
    smriti_memory::brain::enrich::queue(&mut db, own::ME, 7_001).unwrap();
    for i in 0..60 {
        let v = own::step(&mut db, "Me", 8_000 + i, Some(model)).unwrap();
        if v.text("state") == "done" { break; }
    }
    let after = page_text(&mut db);
    println!("AFTER {}", after.replace('\n', " / "));
    assert!(!after.contains("The notes disagree"), "{after}");
    assert!(after.contains("violin lesson is on Saturday") && after.contains("No longer current: Meera's violin lesson is on Thursday"), "{after}");
}

#[test]
fn a_moved_lesson_closes_the_earlier_value() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    own::add_person(&mut db, "Meera", "name").unwrap();
    let notes = [("n/1", "Meera's violin lesson is on Thursday.", 1_000_000_000i64), ("n/2", "Meera's violin lesson is moved to Saturday from 28 March 2026.", 1_000_000_000 + 86_400_000)];
    for (k, t, at) in notes {
        store::write(&mut db, &cfg, store::Note { key: k, subject: "", section: "notes", kind: "note", body: t, at_ms: at }, None).unwrap();
        own::ingest(&mut db, k, t, at, "notes", own::ME, "me", 5_000).unwrap();
    }
    let model = "stub";
    for i in 0..200 {
        let now = 6_000 + i;
        if let Some(a) = own::next_ask(&mut db, "Me", now, model).unwrap() {
            println!("ASK {} :: {}", a.phase, a.user.replace('\n', " / "));
            let reply = match a.phase {
                "facts" => r#"{"facts":[{"msg":1,"claim":"Meera's violin lesson is on Thursday","kind":"commitment","about":"Meera","quote":"Meera's violin lesson is on Thursday","when":"","value":"Thursday","unit":"","attribute":"lesson_day"},{"msg":2,"claim":"Meera's violin lesson is moved to Saturday","kind":"change","about":"Meera","quote":"Meera's violin lesson is moved to Saturday from 28 March 2026","when":"28 March 2026","value":"Saturday","unit":"","attribute":"lesson_day"}]}"#,
                "takes" => r#"{"takes":[]}"#,
                _ => r#"{"verdicts":[]}"#,
            };
            own::apply_next(&mut db, "Me", now, model, Some(reply)).unwrap();
            continue;
        }
        let v = own::step(&mut db, "Me", now, Some(model)).unwrap();
        if v.text("state") == "done" { break; }
    }
    for p in page::list(&mut db, None, Some(own::ME), 50).unwrap() {
        println!("PAGE {} | {} | {} | {}", p.slug, p.kind, p.title, p.compiled.replace('\n', " / "));
    }
    let facts = db.query("SELECT id, claim, valid_from_ms, valid_until_ms, status FROM smr_fact", &[]).unwrap();
    for r in facts { println!("FACT {r:?}"); }
    let cs = db.query("SELECT id, a, b, entity, status FROM smr_contradiction", &[]).unwrap();
    for r in cs { println!("CONTRA {r:?}"); }
}

#[test]
fn an_imported_chat_gets_pages_for_its_people() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    let mut chat = String::new();
    for i in 0..60 {
        let who = ["Kavya", "Joseph", "அசோக்"][i % 3];
        chat.push_str(&format!("{:02}/03/2026, {}:{:02} pm - {who}: Message number {i} about the plan.\n", 13 + i / 30, 1 + i % 11, i % 60));
    }
    let r = own::import_chat(&mut db, &cfg, &chat, "", None, 0, "notes", 5_000).unwrap();
    assert_eq!(r.added, 60);
    for i in 0..400 {
        let v = own::step(&mut db, "Me", 6_000 + i, None).unwrap();
        if v.text("state") == "done" { println!("done after {i} steps"); break; }
    }
    let pages = page::list(&mut db, None, Some(own::ME), 50).unwrap();
    println!("PAGES {:?}", pages.iter().map(|p| (p.slug.clone(), p.kind.clone())).collect::<Vec<_>>());
    assert!(pages.iter().any(|p| p.title == "Kavya"), "a page for a sender of the import");
}

#[test]
fn a_name_in_two_scripts_is_one_person() {
    let mut db = Native::in_memory().unwrap();
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    let tamil = own::add_person(&mut db, "அசோக்", "export").unwrap();
    assert_eq!(own::add_person(&mut db, "Ashok", "export").unwrap(), tamil, "the Latin form of a Tamil sender is that person");
    let latin = own::add_person(&mut db, "Meera", "export").unwrap();
    assert_eq!(own::add_person(&mut db, "மீரா", "export").unwrap(), latin, "the Tamil form of a Latin name is that person");
    assert_eq!(own::people(&mut db).unwrap().len(), 2);
}

#[test]
fn a_proposed_name_waits_until_it_is_seen_twice_or_confirmed() {
    let mut db = Native::in_memory().unwrap();
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    let prop = |db: &mut Native, name: &str, cite: &str, text: &str, who: &str| own::propose(db, "me", name, cite, text, who, 9_000).unwrap();
    prop(&mut db, "Lunch", "note:1", "Lunch at the market was lovely.", "me");
    prop(&mut db, "Lunch", "note:2", "Lunch with the team.", "me");
    assert!(own::people(&mut db).unwrap().is_empty(), "a word that only starts sentences is not a person");
    prop(&mut db, "Nirmala", "note:3", "Lunch with Nirmala at the market.", "me");
    assert!(own::people(&mut db).unwrap().is_empty(), "seen once: still to confirm");
    assert!(own::people_all(&mut db).unwrap().iter().any(|(_, n, s)| n == "Nirmala" && s == "proposed"));
    prop(&mut db, "Nirmala", "note:4", "A walk with Nirmala.", "me");
    assert_eq!(own::people(&mut db).unwrap().len(), 1, "seen in two notes: a person");
    // The owner confirms one, removes another.
    prop(&mut db, "Devan", "note:5", "Called Devan today.", "me");
    let id = own::people_all(&mut db).unwrap().into_iter().find(|(_, n, _)| n == "Devan").unwrap().0;
    assert!(own::confirm(&mut db, &id, 9_100).unwrap());
    assert_eq!(own::people(&mut db).unwrap().len(), 2);
    assert!(own::remove(&mut db, &id, 9_200).unwrap());
    assert_eq!(own::people(&mut db).unwrap().len(), 1);
    prop(&mut db, "Devan", "note:6", "Called Devan again.", "me");
    prop(&mut db, "Devan", "note:7", "Met Devan again.", "me");
    assert_eq!(own::people(&mut db).unwrap().len(), 1, "a removed name is not proposed again");
}

#[test]
fn relative_dates_look_ahead_from_the_messages_own_day() {
    use smriti_memory::brain::ask::resolve_when;
    use smriti_memory::time::{days_from_civil, DAY_MS};
    let sent = days_from_civil(2026, 3, 22) * DAY_MS + 9 * 3_600_000; // a Sunday
    let day = |y, m, d| Some(days_from_civil(y, m, d) * DAY_MS);
    assert_eq!(resolve_when("tomorrow", sent), day(2026, 3, 23));
    assert_eq!(resolve_when("next week", sent), day(2026, 3, 23), "the Monday of next week");
    assert_eq!(resolve_when("from next week", sent), day(2026, 3, 23));
    assert_eq!(resolve_when("from Monday", sent), day(2026, 3, 23));
    assert_eq!(resolve_when("next Friday", sent), day(2026, 3, 27));
    assert_eq!(resolve_when("next month", sent), day(2026, 4, 1));
    assert_eq!(resolve_when("from Sunday", sent), day(2026, 3, 29), "the same weekday means a week on");
    assert_eq!(resolve_when("Thursday", sent), None, "a bare weekday says what day, not since when");
    assert_eq!(resolve_when("since Monday", sent), None);
}

#[test]
fn a_claim_keeps_the_day_it_means_not_the_relative_word() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    // Monday 8 May 2023.
    let sent = 1_683_540_000_000i64;
    let text = "Maya: I went to the reading group yesterday and joined a course last week.";
    store::write(&mut db, &cfg, store::Note { key: "n/1", subject: "", section: "notes", kind: "note", body: text, at_ms: sent }, None).unwrap();
    own::ingest(&mut db, "n/1", text, sent, "notes", own::ME, "me", 5_000).unwrap();
    for i in 0..40 {
        let now = 6_000 + i;
        if let Some(a) = own::next_ask(&mut db, "Me", now, "stub").unwrap() {
            let reply = match a.phase {
                "facts" => r#"{"facts":[{"msg":1,"claim":"Maya went to the reading group yesterday.","kind":"event","about":"me","quote":"went to the reading group","when":"yesterday","when_en":"yesterday"},{"msg":1,"claim":"Maya joined a course.","kind":"event","about":"me","quote":"joined a course","when":"last week","when_en":"last week"}]}"#,
                "takes" => r#"{"takes":[]}"#,
                _ => r#"{"verdicts":[]}"#,
            };
            own::apply_next(&mut db, "Me", now, "stub", Some(reply)).unwrap();
            continue;
        }
        if own::step(&mut db, "Me", now, Some("stub")).unwrap().text("state") == "done" { break; }
    }
    let claims: Vec<String> = db.query("SELECT claim FROM smr_fact ORDER BY id", &[]).unwrap().iter().filter_map(|r| r[0].text().map(str::to_string)).collect();
    assert_eq!(claims, ["Maya went to the reading group on 2023-05-07.", "Maya joined a course (in the week of 2023-05-01)."]);
}

#[test]
fn moved_from_next_week_is_a_change() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    own::add_person(&mut db, "Meera", "name").unwrap();
    let day = smriti_memory::time::days_from_civil(2026, 3, 20) * smriti_memory::time::DAY_MS;
    let notes = [("n/1", "Meera's violin lesson is on Thursday.", day), ("n/2", "Meera's violin lesson is moved to Saturday from next week.", day + 86_400_000)];
    for (k, t, at) in notes {
        store::write(&mut db, &cfg, store::Note { key: k, subject: "", section: "notes", kind: "note", body: t, at_ms: at }, None).unwrap();
        own::ingest(&mut db, k, t, at, "notes", own::ME, "me", 5_000).unwrap();
    }
    let model = "stub";
    for i in 0..200 {
        let now = 6_000 + i;
        if let Some(a) = own::next_ask(&mut db, "Me", now, model).unwrap() {
            let reply = match a.phase {
                "facts" => r#"{"facts":[{"msg":1,"claim":"Meera's violin lesson is on Thursday","kind":"commitment","about":"Meera","quote":"Meera's violin lesson is on Thursday","when":"","value":"Thursday","unit":"","attribute":""},{"msg":2,"claim":"Meera's violin lesson is moved to Saturday","kind":"change","about":"Meera","quote":"Meera's violin lesson is moved to Saturday from next week","when":"next week","value":"Saturday","unit":"","attribute":""}]}"#,
                "takes" => r#"{"takes":[]}"#,
                _ => r#"{"verdicts":[]}"#,
            };
            own::apply_next(&mut db, "Me", now, model, Some(reply)).unwrap();
            continue;
        }
        if own::step(&mut db, "Me", now, Some(model)).unwrap().text("state") == "done" { break; }
    }
    let text = page::get(&mut db, "profile-person-meera").unwrap().unwrap().compiled;
    println!("{text}");
    assert!(text.contains("No longer current: Meera's violin lesson is on Thursday") && !text.contains("disagree"), "{text}");
}

#[test]
fn consecutive_units_can_be_asked_together_and_applied_in_order() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    for i in 0..45 {
        let k = format!("n/{i}");
        let t = format!("Note number {i} says the garden needs watering every Sunday morning.");
        store::write(&mut db, &cfg, store::Note { key: &k, subject: "", section: "notes", kind: "note", body: &t, at_ms: 1_000 + i }, None).unwrap();
        own::ingest(&mut db, &k, &t, 1_000 + i, "notes", own::ME, "me", 5_000).unwrap();
    }
    for i in 0..60 { if own::step(&mut db, "Me", 6_000 + i, None).unwrap().text("state") == "done" { break; } }
    let model = "stub";
    let asks = own::next_asks(&mut db, "Me", 7_000, model, 6).unwrap();
    assert_eq!(asks.len(), 3, "45 messages are three batches of twenty at most");
    assert!(asks.iter().all(|a| a.phase == "facts") && asks[0].upto < asks[1].upto && asks[1].upto < asks[2].upto);
    assert_ne!(asks[0].user, asks[1].user);
    // Nothing moved by only looking.
    let again = own::next_asks(&mut db, "Me", 7_000, model, 6).unwrap();
    assert!(again.len() == 3 && again.iter().zip(&asks).all(|(a, b)| a.user == b.user && a.upto == b.upto));
    // Applied one at a time, in order, each is the unit next at that point; then no message unit is left.
    for a in &asks {
        own::apply_next(&mut db, "Me", 7_000, model, Some(r#"{"facts":[]}"#)).unwrap();
        let _ = a;
    }
    let next = own::next_ask(&mut db, "Me", 7_000, model).unwrap();
    assert!(next.is_none_or(|a| a.phase != "facts" && a.phase != "takes"), "all the facts batches were applied");
}

#[test]
fn an_empty_object_reply_means_none_and_does_not_wait() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    for i in 0..25 {
        let (k, t) = (format!("n/{i}"), format!("Note number {i} says the garden needs watering every Sunday morning."));
        store::write(&mut db, &cfg, store::Note { key: &k, subject: "", section: "notes", kind: "note", body: &t, at_ms: 1_000 + i }, None).unwrap();
        own::ingest(&mut db, &k, &t, 1_000 + i, "notes", own::ME, "me", 5_000).unwrap();
    }
    for i in 0..40 { if own::step(&mut db, "Me", 6_000 + i, None).unwrap().text("state") == "done" { break; } }
    let model = "stub";
    let a = own::next_ask(&mut db, "Me", 7_000, model).unwrap().unwrap();
    assert_eq!(a.phase, "facts");
    own::apply_next(&mut db, "Me", 7_000, model, Some("{}")).unwrap();
    let b = own::next_ask(&mut db, "Me", 7_001, model).unwrap().expect("the next unit is asked at once, not after a retry wait");
    assert!(b.phase == "facts" && b.upto > a.upto);
}

/// A store an older build made holds `p-<the name's own letters>` ids. The next start rewrites them to the ASCII form, with the
/// notes, events, pages, aliases and facts that name them intact; a second start changes nothing.
#[test]
fn an_old_person_id_is_rewritten_once_with_everything_intact() {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    let chat = "15/03/2026, 9:16 pm - அசோக்: The tickets cost 1200 rupees.\n16/03/2026, 8:00 am - அசோக்: Ashok will bring them.\n16/03/2026, 8:05 am - Kavya: Thanks.";
    own::import_chat(&mut db, &cfg, chat, "", None, 0, "notes", 5_000).unwrap();
    for i in 0..60 {
        let _ = own::step(&mut db, "Me", 6_000 + i, None).unwrap();
    }
    let snapshot = |db: &mut Native| -> Vec<String> {
        let mut out = Vec::new();
        for q in [
            "SELECT id || '|' || name || '|' || source FROM smr_person ORDER BY id",
            "SELECT target || '|' || text FROM smr_alias ORDER BY target, text",
            "SELECT slug || '|' || target FROM smr_entity ORDER BY slug",
            "SELECT slug || '|' || title FROM smr_page ORDER BY slug",
            "SELECT claim || '|' || entity || '|' || attributed_to FROM smr_fact ORDER BY id",
            "SELECT key || '|' || subject || '|' || at_ms FROM smriti_mem_event ORDER BY key",
            "SELECT key || '|' || body FROM smriti_mem_item ORDER BY key",
        ] {
            out.extend(db.query(q, &[]).unwrap().iter().filter_map(|r| r.first().and_then(smriti_memory::Sql::text).map(str::to_string)));
        }
        out
    };
    let new_form = snapshot(&mut db);
    let new_id = own::people(&mut db).unwrap().into_iter().find(|(_, n)| n == "அசோக்").unwrap().0;
    assert!(new_id.starts_with("p-u") && new_form.len() > 8);
    // Back to what the older build left: the person's own letters in every id, and no schema version.
    let old_id = "p-அசோக்";
    for (t, c) in [("smr_person", "id"), ("smr_person_seen", "person"), ("smr_person_seen", "sender"), ("smr_alias", "target"), ("smr_fact", "entity"), ("smr_fact", "attributed_to"),
        ("smr_take", "holder"), ("smr_take", "entity"), ("smr_take", "reported_by"), ("smr_entity", "target"), ("smr_contradiction", "entity"), ("smr_merge", "entity"), ("smr_merge", "who")] {
        db.exec(&format!("UPDATE {t} SET {c} = REPLACE({c}, ?1, ?2) WHERE instr({c}, ?1) > 0"), &[new_id.as_str().into(), old_id.into()]).unwrap();
    }
    db.exec("DELETE FROM smr_meta", &[]).unwrap();
    let old_form = snapshot(&mut db);
    assert_ne!(old_form, new_form, "the seeded store really holds the old id");
    assert!(!smriti_memory::links::valid_node(old_id));
    // The next start (create runs on every start) migrates; running it again changes nothing.
    own::create(&mut db).unwrap();
    assert_eq!(snapshot(&mut db), new_form);
    own::create(&mut db).unwrap();
    assert_eq!(snapshot(&mut db), new_form);
    // The same sender imported again is the same person and adds nothing.
    let again = own::import_chat(&mut db, &cfg, chat, "", None, 0, "notes", 9_000).unwrap();
    assert_eq!((again.added, again.people), (0, 0));
    assert_eq!(own::people(&mut db).unwrap().iter().filter(|(_, n)| n == "அசோக்").count(), 1);
}

fn settled_store() -> Native {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    let t = "A first note so the cycle has a job.";
    store::write(&mut db, &cfg, store::Note { key: "n/0", subject: "", section: "notes", kind: "note", body: t, at_ms: 1_000 }, None).unwrap();
    own::ingest(&mut db, "n/0", t, 1_000, "notes", own::ME, "me", 5_000).unwrap();
    for i in 0..30 {
        let _ = own::step(&mut db, "Me", 6_000 + i, None).unwrap();
    }
    db
}
fn add_fact(db: &mut Native, i: i64, claim: &str) {
    db.exec(
        "INSERT INTO smr_fact(subject, section, claim, kind, entity, attributed_to, valid_from_ms, source, span, extractor, value_hash, status, recorded_ms) VALUES('me', 'notes', ?1, 'fact', 'person:me', 'me', ?2, 'note:n/0', 'x', 't', ?3, 'confirmed', 1)",
        &[claim.into(), (1_000 + i).into(), format!("h{i}").as_str().into()],
    )
    .unwrap();
}
/// Asks every judge unit the cycle offers, answering each with no verdicts; returns how many were asked.
fn judge_units(db: &mut Native, mut now: i64) -> (i64, i64) {
    let (mut units, mut looks) = (0, 0);
    loop {
        looks += 1;
        assert!(looks < 3_000, "the judge does not stop");
        now += 1;
        match own::next_ask(db, "Me", now, "stub").unwrap() {
            Some(a) => {
                let reply = match a.phase { "facts" => r#"{"facts":[]}"#, "takes" => r#"{"takes":[]}"#, _ => r#"{"verdicts":[]}"#, };
                own::apply_next(db, "Me", now, "stub", Some(reply)).unwrap();
                if a.phase == "judge" { units += 1; }
            }
            // No unit this time: pairs that need no model were set aside; the cycle looks again while pairs remain.
            None if smriti_memory::brain::ask::due(db, now, "stub").unwrap() => {}
            None => break,
        }
    }
    (units, now)
}

/// 500 notes that are one sentence with other numbers (a log) are not 125,000 pairs: the judge is given a few pairs of that sentence.
#[test]
fn five_hundred_near_identical_statements_cost_a_bounded_number_of_judge_units() {
    let mut db = settled_store();
    for i in 0..500 {
        add_fact(&mut db, i, &format!("Plan {i}: the garden needs watering on day {i} of the month."));
    }
    let (units, _) = judge_units(&mut db, 20_000);
    assert!(units <= 2, "a repeated sentence is judged for its first few pairs only, not for each repeat: {units} units");
    let judged = db.query("SELECT COUNT(*) FROM smr_judge_cache WHERE verdict NOT IN ('unrelated', 'repeat', 'capped')", &[]).unwrap()[0][0].int().unwrap();
    assert!(judged <= 4, "{judged} pairs judged");
    // Nothing is left to ask, so the cycle can finish (no alarm waits on pairs that will never be judged).
    assert!(!smriti_memory::brain::ask::due(&mut db, 99_000, "stub").unwrap());
}

/// Distinct claims are still compared, within a budget that renews: 25 judge units a cycle and 400 a UTC day. Pairs over a limit are
/// deferred (not cached as left out), the store makes no call and holds no alarm but the one for the next day, and the next day judges them.
#[test]
fn judge_units_have_a_per_cycle_limit_and_a_daily_budget_that_renews() {
    use smriti_memory::brain::ask::{JUDGE_UNITS_PER_CYCLE, JUDGE_UNITS_PER_DAY, due, retry_at};
    const DAY: i64 = 86_400_000;
    let mut db = settled_store();
    let word = |mut i: i64| -> String { let mut w = String::new(); for _ in 0..4 { w.push((b'a' + (i % 26) as u8) as char); i /= 26; } w };
    for i in 0..600 {
        add_fact(&mut db, i, &format!("Garden bed {} grows the {} variety of plant.", word(i), word(i * 7 + 3)));
    }
    // Day 1 (the clock starts at 20 s, inside day 0 of the fake clock): one cycle stops at its limit.
    let (units, mut now) = judge_units(&mut db, 20_000);
    assert_eq!(units, JUDGE_UNITS_PER_CYCLE, "one cycle stops at its limit");
    assert!(!due(&mut db, now, "stub").unwrap(), "and the cycle can finish: pairs over the cycle's limit wait for the next cycle");
    assert_eq!(retry_at(&mut db, now, "stub").unwrap(), None, "no alarm for them");
    let capped_before = db.query("SELECT COUNT(*) FROM smr_judge_cache WHERE verdict = 'capped'", &[]).unwrap()[0][0].int().unwrap();
    // More cycles the same day, up to the day's budget.
    let mut total = units;
    for _ in 0..40 {
        now += 1_000;
        db.exec("UPDATE smr_enrich_job SET queued_ms = ?", &[now.into()]).unwrap();
        let (u, n2) = judge_units(&mut db, now);
        now = n2;
        total += u;
        if u == 0 { break; }
    }
    assert_eq!(total, JUDGE_UNITS_PER_DAY, "day 1 stops at its budget");
    // Over budget: no model call, no unit due, and the one alarm the store holds is the next day's start.
    assert!(own::next_ask(&mut db, "Me", now, "stub").unwrap().is_none());
    assert!(!due(&mut db, now, "stub").unwrap());
    assert_eq!(retry_at(&mut db, now, "stub").unwrap(), Some(DAY), "one alarm, at the start of the next UTC day");
    // The cycle's own step agrees: the job waits (queued) with its next time at the next day's start, and does not finish or spin.
    let mut job = own::step(&mut db, "Me", now, Some("stub")).unwrap();
    for i in 1..30 {
        job = own::step(&mut db, "Me", now + i, Some("stub")).unwrap();
    }
    assert_eq!((job.text("state"), match job.get("next_ms") { Some(smriti_memory::json::Value::Num(x)) => x.parse::<i64>().ok(), _ => None }), ("queued", Some(DAY)), "{}", job.write());
    let capped_after = db.query("SELECT COUNT(*) FROM smr_judge_cache WHERE verdict = 'capped'", &[]).unwrap()[0][0].int().unwrap();
    assert!(capped_after >= capped_before, "the rule-based left-out pairs only");
    // Day 2: the pairs that waited are judged (a cycle at a time, as writes arrive) until none is left.
    let mut day2 = 0;
    let mut t = DAY + 1_000;
    for _ in 0..40 {
        t += 1_000;
        db.exec("UPDATE smr_enrich_job SET queued_ms = ?", &[t.into()]).unwrap();
        let (u, n2) = judge_units(&mut db, t);
        t = n2;
        day2 += u;
        if u == 0 { break; }
    }
    assert!(day2 > 0 && day2 <= JUDGE_UNITS_PER_DAY, "day 2 judged the pairs that waited: {day2}");
    assert!(!due(&mut db, t, "stub").unwrap());
    assert_eq!(retry_at(&mut db, t, "stub").unwrap(), None, "nothing left, so no alarm at all");
    // The job reaches done, and a settled store asks nothing and holds no alarm.
    for i in 0..40 {
        if own::step(&mut db, "Me", t + i, None).unwrap().text("state") == "done" { break; }
    }
    assert_eq!(own::step(&mut db, "Me", t + 100, None).unwrap().text("state"), "done");
    assert!(own::next_ask(&mut db, "Me", t + 200, "stub").unwrap().is_none());
}

/// The cap does not hide a real contradiction: two statements that differ in their words (not only their numbers) are judged.
#[test]
fn a_real_pair_is_still_judged() {
    let mut db = settled_store();
    for i in 0..30 {
        add_fact(&mut db, i, &format!("Plan {i}: the garden needs watering on day {i} of the month."));
    }
    add_fact(&mut db, 40, "Meera's violin lesson is on Thursday.");
    add_fact(&mut db, 41, "Meera's violin lesson is on Saturday.");
    let mut saw = false;
    let mut now = 20_000;
    while let Some(a) = own::next_ask(&mut db, "Me", now, "stub").unwrap() {
        saw |= a.phase == "judge" && a.user.contains("Thursday") && a.user.contains("Saturday");
        let reply = match a.phase { "facts" => r#"{"facts":[]}"#, "takes" => r#"{"takes":[]}"#, _ => r#"{"verdicts":[]}"#, };
        own::apply_next(&mut db, "Me", now, "stub", Some(reply)).unwrap();
        now += 1;
    }
    assert!(saw, "the Thursday and Saturday pair reaches the judge");
}

// ---- chat import: speaker names, dates, windows, sessions ------------------------------------------------------------

fn bodies(db: &mut smriti_memory::native::Native) -> Vec<(String, i64, String)> {
    
    let rows = db.query("SELECT key, valid_from_ms, body FROM smriti_mem_item WHERE state = 0 ORDER BY id", &[]).unwrap();
    rows.iter().map(|r| (r[0].text().unwrap().to_string(), r[1].int().unwrap(), r[2].text().unwrap().to_string())).collect()
}
const TWO_SESSIONS: &str = "\
15/03/2026, 9:00 am - Asha: I joined a pottery class.\n\
15/03/2026, 9:01 am - Ravi: Nice, how was it?\n\
15/03/2026, 9:02 am - Asha: Messy but fun.\n\
15/03/2026, 9:03 am - Ravi: Send a photo.\n\
15/03/2026, 9:04 am - Asha: Later.\n\
15/03/2026, 9:05 am - Ravi: OK.\n\
17/03/2026, 6:00 pm - Ravi: Did the kiln work?\n\
17/03/2026, 6:01 pm - Asha: Yes, two mugs.";
fn fresh() -> (smriti_memory::native::Native, store::Config) {
    let mut db = Native::in_memory().unwrap();
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    (db, cfg)
}
fn import(db: &mut smriti_memory::native::Native, cfg: &store::Config, opts: &own::ImportOpts) -> own::Imported {
    own::import_chat_with(db, cfg, TWO_SESSIONS, "Asha", None, 0, "notes", 5_000, opts).unwrap()
}

#[test]
fn a_message_note_carries_the_speaker_and_the_date_and_its_time() {
    let (mut db, cfg) = fresh();
    let r = import(&mut db, &cfg, &own::ImportOpts::default());
    assert_eq!((r.messages, r.added), (8, 8));
    let b = bodies(&mut db);
    assert_eq!(b.len(), 8);
    assert_eq!(b[0].2, "[2026-03-15] Asha: I joined a pottery class.");
    assert_eq!(b[1].2, "[2026-03-15] Ravi: Nice, how was it?");
    assert_eq!(b[7].2, "[2026-03-17] Asha: Yes, two mugs.");
    assert!(b[0].1 < b[7].1, "at is the message's own time");
    assert_eq!(import(&mut db, &cfg, &own::ImportOpts::default()).added, 0, "the same file again adds nothing");
}

#[test]
fn the_speaker_of_each_message_is_kept_on_its_event() {
    let (mut db, cfg) = fresh();
    import(&mut db, &cfg, &own::ImportOpts { unit: own::Unit::Window, window: 3, ..Default::default() });
    let n: i64 = db.query("SELECT count(*) FROM smriti_mem_event WHERE note LIKE 'wa/%'", &[]).unwrap()[0][0].int().unwrap();
    assert_eq!(n, 8, "one event per message, whatever the note holds");
    let who = db.query("SELECT count(DISTINCT from_addr) FROM smriti_mem_event", &[]).unwrap()[0][0].int().unwrap();
    assert_eq!(who, 2, "Asha (the owner) and Ravi");
}

#[test]
fn windows_group_consecutive_messages_and_never_cross_a_session() {
    let (mut db, cfg) = fresh();
    let r = import(&mut db, &cfg, &own::ImportOpts { unit: own::Unit::Window, window: 4, ..Default::default() });
    assert_eq!((r.messages, r.added), (8, 3), "4 + 2 in the first session, 2 in the second");
    let b = bodies(&mut db);
    assert_eq!(b[0].2, "[2026-03-15] Asha: I joined a pottery class.\nRavi: Nice, how was it?\nAsha: Messy but fun.\nRavi: Send a photo.");
    assert_eq!(b[1].2, "[2026-03-15] Asha: Later.\nRavi: OK.");
    assert_eq!(b[2].2, "[2026-03-17] Ravi: Did the kiln work?\nAsha: Yes, two mugs.");
    assert!(!b[1].2.contains("kiln") && !b[2].2.contains("OK."), "no window holds two sessions");
    assert_eq!(import(&mut db, &cfg, &own::ImportOpts { unit: own::Unit::Window, window: 4, ..Default::default() }).added, 0);
}

#[test]
fn overlapping_windows_share_messages_but_count_each_once() {
    let (mut db, cfg) = fresh();
    let r = import(&mut db, &cfg, &own::ImportOpts { unit: own::Unit::Window, window: 3, overlap: 1, ..Default::default() });
    assert_eq!(r.messages, 8);
    let b = bodies(&mut db);
    assert!(b[0].2.ends_with("Asha: Messy but fun.") && b[1].2.contains("Asha: Messy but fun."), "{b:?}");
}

#[test]
fn a_session_note_holds_the_whole_session() {
    let (mut db, cfg) = fresh();
    let r = import(&mut db, &cfg, &own::ImportOpts { unit: own::Unit::Session, ..Default::default() });
    assert_eq!(r.added, 2);
    let b = bodies(&mut db);
    assert_eq!(b[0].2.lines().count(), 6);
    assert_eq!(b[1].2.lines().count(), 2);
}

#[test]
fn a_session_over_the_note_limit_is_cut_between_messages() {
    let (mut db, _) = fresh();
    let cfg = store::Config { vectors: false, max_body: 200, ..store::Config::default() };
    let r = import(&mut db, &cfg, &own::ImportOpts { unit: own::Unit::Session, ..Default::default() });
    assert!(r.added >= 2);
    assert!(bodies(&mut db).iter().all(|b| b.2.len() <= 200));
}

#[test]
fn a_batch_ends_on_a_note_boundary_so_the_next_call_makes_the_same_notes() {
    let (mut db, cfg) = fresh();
    let mut chat = String::new();
    for i in 0..(own::IMPORT_BATCH + 40) {
        chat.push_str(&format!("15/03/2026, 9:{:02}:{:02} am - {}: m{i}\n", (i / 60) % 60, i % 60, if i % 2 == 0 { "Asha" } else { "Ravi" }));
    }
    let o = own::ImportOpts { unit: own::Unit::Window, window: 7, ..Default::default() };
    let mut from = 0;
    let mut added = 0;
    loop {
        let r = own::import_chat_with(&mut db, &cfg, &chat, "", None, from, "notes", 1, &o).unwrap();
        added += r.added;
        match r.next_line { Some(n) => from = n, None => break }
    }
    assert_eq!(added, (own::IMPORT_BATCH + 40).div_ceil(7));
}

/// Twelve long messages in one session, about 3 KiB each: any five are over the 8 KiB note limit.
fn long_chat() -> String {
    (0..12).map(|i| format!("15/03/2026, 9:{i:02} am - {}: m{i:02} {}\n", if i % 2 == 0 { "Asha" } else { "Ravi" }, "word ".repeat(600))).collect()
}

fn long_import(unit: own::Unit, overlap: usize) {
    let (mut db, _) = fresh();
    let cfg = store::Config { vectors: false, max_body: 8192, ..store::Config::default() };
    let o = own::ImportOpts { unit, overlap, ..Default::default() };
    let chat = long_chat();
    let r = own::import_chat_with(&mut db, &cfg, &chat, "", None, 0, "notes", 5_000, &o).unwrap();
    assert_eq!((r.messages, r.truncated), (12, 0));
    assert_eq!(r.added, r.units, "every part has its own key");
    let b = bodies(&mut db);
    assert!(b.len() >= 6, "{}", b.len());
    assert!(b.iter().all(|n| n.2.len() <= 8192 && n.2.starts_with("[2026-03-15] ") && !n.2.contains("[cut]")));
    // No message is split: every line of every note is one whole message.
    assert!(b.iter().all(|n| n.2[13..].lines().all(|l| l.ends_with("word") && l.matches("word").count() == 600)));
    for i in 0..12 {
        assert!(b.iter().any(|n| n.2.contains(&format!(": m{i:02} "))), "message {i}");
    }
    let again = own::import_chat_with(&mut db, &cfg, &chat, "", None, 0, "notes", 6_000, &o).unwrap();
    assert_eq!((again.added, again.units), (0, r.units));
    assert_eq!(bodies(&mut db).len(), b.len());
}

#[test]
fn a_window_of_long_messages_is_cut_between_messages() {
    long_import(own::Unit::Window, 0);
    long_import(own::Unit::Window, 3);
}

#[test]
fn a_session_of_long_messages_is_cut_between_messages() {
    long_import(own::Unit::Session, 0);
}

#[test]
fn a_cut_window_is_never_split_across_batches() {
    let (mut db, _) = fresh();
    let cfg = store::Config { vectors: false, max_body: 100, ..store::Config::default() };
    let chat: String = (0..own::IMPORT_BATCH + 40).map(|i| format!("15/03/2026, 9:{:02}:{:02} am - Asha: message number {i:04}\n", (i / 60) % 60, i % 60)).collect();
    let o = own::ImportOpts { unit: own::Unit::Window, window: 7, overlap: 4, ..Default::default() };
    let whole = {
        let (mut from, mut calls) = (0, 0);
        loop {
            let r = own::import_chat_with(&mut db, &cfg, &chat, "", None, from, "notes", 1, &o).unwrap();
            calls += 1;
            match r.next_line { Some(n) => from = n, None => break calls }
        }
    };
    assert!(whole >= 2);
    let b = bodies(&mut db);
    for i in 0..own::IMPORT_BATCH + 40 {
        assert!(b.iter().any(|n| n.2.contains(&format!("number {i:04}"))), "message {i}");
    }
}

#[test]
fn an_older_stores_event_takes_its_notes_subject_once() {
    let (mut db, cfg) = fresh();
    store::write(&mut db, &cfg, store::Note { key: "n/1", subject: "ben", section: "notes", kind: "note", body: "Ben takes tea", at_ms: 1 }, None).unwrap();
    own::ingest(&mut db, "n/1", "Ben takes tea", 1, "notes", own::ME, "me", 2).unwrap();
    db.exec("UPDATE smr_meta SET v = '2' WHERE k = 'schema'", &[]).unwrap();
    own::migrate(&mut db).unwrap();
    let r = db.query("SELECT subject FROM smriti_mem_event WHERE key = 'ev:n/1'", &[]).unwrap();
    assert_eq!(r[0][0].text(), Some("ben"));
}

#[test]
fn a_note_cannot_be_superseded_for_another_subject() {
    let (mut db, cfg) = fresh();
    let note = |key, subject, body| store::Note { key, subject, section: "notes", kind: "note", body, at_ms: 1 };
    store::write(&mut db, &cfg, note("n/1", "ana", "Ana takes tea"), None).unwrap();
    for other in ["ben", "", "me"] {
        assert!(store::supersede(&mut db, &cfg, "n/1", note("n/1:v2", other, "changed"), None, 2).is_err(), "{other}");
        assert!(store::write(&mut db, &cfg, note("n/1", other, "Ana takes tea"), None).is_err(), "{other}");
    }
    assert_eq!(store::get(&mut db, "n/1").unwrap().unwrap().body, "Ana takes tea");
}

/// One note written, ingested and read by the model: `reply` is given the unit's own user text, so it can name a known fact.
fn one_fact_unit(db: &mut Native, key: &str, subject: &str, text: &str, at: i64, reply: impl Fn(&str) -> String) -> Option<String> {
    let cfg = store::Config { vectors: false, ..store::Config::default() };
    store::write(db, &cfg, store::Note { key, subject: "", section: "notes", kind: "note", body: text, at_ms: at }, None).unwrap();
    own::ingest(db, key, text, at, "notes", subject, "me", at).unwrap();
    let mut shown = None;
    for i in 0..60 {
        let now = at + 10 + i;
        if let Some(a) = own::next_ask(db, "Me", now, "stub").unwrap() {
            let answer = if a.phase == "facts" {
                assert!(shown.is_none(), "one facts unit per note");
                shown = Some(a.user.clone());
                reply(&a.user)
            } else {
                r#"{"verdicts":[]}"#.to_string()
            };
            own::apply_next(db, "Me", now, "stub", Some(&answer)).unwrap();
            continue;
        }
        if own::step(db, "Me", now, Some("stub")).unwrap().text("state") == "done" { break; }
    }
    shown
}

/// `K12` of the known fact whose line holds `words`.
fn known_id(user: &str, words: &str) -> String {
    user.lines().find(|l| l.starts_with('K') && l.contains(words)).and_then(|l| l.split(':').next()).unwrap_or_else(|| panic!("no known fact with {words}: {user}")).to_string()
}

fn lesson(claim: &str, quote: &str, op: &str, target: &str) -> String {
    format!(r#"{{"facts":[{{"msg":1,"claim":"{claim}","kind":"fact","about":"me","quote":"{quote}","op":"{op}","target":"{target}"}}]}}"#)
}

fn facts_of(db: &mut Native) -> Vec<(String, bool)> {
    db.query("SELECT claim, valid_until_ms IS NULL FROM smr_fact ORDER BY id", &[]).unwrap().iter().map(|r| (r[0].text().unwrap().to_string(), r[1].int() == Some(1))).collect()
}

#[test]
fn a_model_adds_updates_keeps_and_ends_facts_and_forgetting_the_message_brings_one_back() {
    let day = 86_400_000_i64;
    let start = 1_683_540_000_000_i64;
    let mut db = Native::in_memory().unwrap();
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    one_fact_unit(&mut db, "n/1", own::ME, "My violin lesson is on Thursday.", start, |_| lesson("The owner has a violin lesson on Thursday", "violin lesson is on Thursday", "add", "")).unwrap();
    one_fact_unit(&mut db, "n/2", own::ME, "The violin lesson moved to Saturday.", start + day, |u| {
        lesson("The owner has a violin lesson on Saturday", "violin lesson moved to Saturday", "update", &known_id(u, "Thursday"))
    })
    .unwrap();
    assert_eq!(facts_of(&mut db), [("The owner has a violin lesson on Thursday".to_string(), false), ("The owner has a violin lesson on Saturday".to_string(), true)]);
    one_fact_unit(&mut db, "n/3", own::ME, "Violin lesson on Saturday as usual.", start + 2 * day, |u| {
        lesson("The owner has a violin lesson on Saturday", "Violin lesson on Saturday", "none", &known_id(u, "Saturday"))
    })
    .unwrap();
    assert_eq!(facts_of(&mut db).len(), 2, "a fact said again is no new row");
    assert_eq!(db.query("SELECT source FROM smr_merge WHERE kind = 'same'", &[]).unwrap()[0][0].text(), Some("note:n/3"));
    one_fact_unit(&mut db, "n/4", own::ME, "I stopped the violin lesson.", start + 3 * day, |u| {
        lesson("The owner stopped the violin lesson", "stopped the violin lesson", "delete", &known_id(u, "Saturday"))
    })
    .unwrap();
    assert_eq!(facts_of(&mut db).iter().map(|f| f.1).collect::<Vec<_>>(), [false, false], "ended, and no row deleted");
    assert!(store::forget(&mut db, "n/4", start + 4 * day).unwrap());
    assert!(smriti_memory::brain::forget::scrub(&mut db, &["n/4".to_string()], start + 4 * day).unwrap());
    assert_eq!(facts_of(&mut db).iter().map(|f| f.1).collect::<Vec<_>>(), [false, true], "the message that ended it is gone, so it holds again");
}

#[test]
fn another_subjects_note_gives_no_fact_and_another_persons_fact_is_not_the_owners() {
    let at = 1_683_540_000_000_i64;
    let mut db = Native::in_memory().unwrap();
    store::create(&mut db).unwrap();
    own::create(&mut db).unwrap();
    own::ingest_about(&mut db, "p-robin", "n/1", "Robin plays the cello.", at, "notes", at).unwrap();
    for i in 0..60 {
        assert!(own::next_ask(&mut db, "Me", at + i, "stub").unwrap().is_none(), "nothing is derived from another subject's note");
        if own::step(&mut db, "Me", at + i, Some("stub")).unwrap().text("state") == "done" { break; }
    }
    assert!(facts_of(&mut db).is_empty());
    one_fact_unit(&mut db, "n/2", own::ME, "Maya started swimming classes.", at + 1_000, |_| {
        r#"{"facts":[{"msg":1,"claim":"Maya started swimming classes","kind":"event","about":"Maya","quote":"Maya started swimming classes"}]}"#.to_string()
    })
    .unwrap();
    let entity = db.query("SELECT entity FROM smr_fact", &[]).unwrap()[0][0].text().unwrap().to_string();
    assert!(entity != own::ME && !entity.is_empty(), "a fact about someone else is never filed as the owner's: {entity}");
}
