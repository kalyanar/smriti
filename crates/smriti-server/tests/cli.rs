//! The `smriti` program's own commands on a file store: import, export, erase, import again. Synthetic data.
use std::path::{Path, PathBuf};
use std::process::Command;

fn smriti(db: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_smriti")).args(args).arg("--db").arg(db).env_remove("SMRITI_EMBED_URL").env_remove("SMRITI_CHAT_URL").output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
}
fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(name)
}
fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("smriti-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn import_is_idempotent_and_export_erase_import_gives_the_same_notes_back() {
    let d = dir("roundtrip");
    let db = d.join("a.db");
    let chat = example("whatsapp-sample.txt");
    let notes = example("notes.jsonl");
    let (ok, out) = smriti(&db, &["import", chat.to_str().unwrap(), "--chat", "Ravi"]);
    assert!(ok && out.contains("8 found, 8 added, 0 skipped"), "{out}");
    let (ok, out) = smriti(&db, &["import", chat.to_str().unwrap(), "--chat", "Ravi"]);
    assert!(ok && out.contains("0 added, 8 skipped"), "{out}");
    let (ok, out) = smriti(&db, &["import", notes.to_str().unwrap()]);
    assert!(ok && out.contains("3 found, 3 added"), "{out}");
    let (_, before) = smriti(&db, &["export"]);
    assert_eq!(before.lines().count(), 11, "{before}");
    let backup = d.join("notes.jsonl");
    std::fs::write(&backup, &before).unwrap();
    assert!(smriti(&db, &["erase", "--yes"]).0);
    let db2 = d.join("b.db");
    let (ok, out) = smriti(&db2, &["import", backup.to_str().unwrap()]);
    assert!(ok && out.contains("11 found, 11 added"), "{out}");
    let (_, after) = smriti(&db2, &["export"]);
    let norm = |s: &str| {
        let mut v: Vec<(String, String, i64)> = s.lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()).map(|n| (n["key"].as_str().unwrap().into(), n["text"].as_str().unwrap().into(), n["at_ms"].as_i64().unwrap())).collect();
        v.sort();
        v
    };
    assert_eq!(norm(&after), norm(&before));
    let (ok, out) = smriti(&db2, &["import", backup.to_str().unwrap()]);
    assert!(ok && out.contains("0 added, 11 skipped"), "{out}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn import_needs_a_readable_file_and_help_lists_it() {
    let d = dir("errors");
    let db = d.join("a.db");
    let (ok, out) = smriti(&db, &["import"]);
    assert!(!ok && out.contains("needs a file"), "{out}");
    let (ok, out) = smriti(&db, &["import", "/nonexistent/chat.txt"]);
    assert!(!ok && out.contains("cannot read"), "{out}");
    let (_, help) = smriti(&db, &["help"]);
    assert!(help.contains("smriti import FILE"), "{help}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_store_moves_out_and_into_an_empty_one_and_named_stores_are_apart() {
    let d = dir("move");
    let db = d.join("a.db");
    let notes = example("notes.jsonl");
    assert!(smriti(&db, &["import", notes.to_str().unwrap()]).0);
    let file = d.join("move.jsonl");
    let (ok, out) = smriti(&db, &["move-out", file.to_str().unwrap()]);
    assert!(ok && out.contains("moved out"), "{out}");
    // A named store beside the default one holds nothing of it, and takes the move.
    let (_, empty) = smriti(&db, &["export", "--store", "robin"]);
    assert_eq!(empty.lines().filter(|l| l.starts_with('{')).count(), 0, "{empty}");
    let (ok, out) = smriti(&db, &["move-in", file.to_str().unwrap(), "--store", "robin"]);
    assert!(ok && out.contains("moved in"), "{out}");
    let (_, a) = smriti(&db, &["export"]);
    let (_, b) = smriti(&db, &["export", "--store", "robin"]);
    let notes_of = |s: &str| s.lines().filter(|l| l.starts_with('{')).map(str::to_string).collect::<Vec<_>>();
    assert_eq!(notes_of(&a), notes_of(&b));
    let (ok, out) = smriti(&db, &["move-in", file.to_str().unwrap()]);
    assert!(!ok && out.contains("empty store"), "{out}");
    let (ok, out) = smriti(&db, &["export", "--store", "../x"]);
    assert!(!ok && out.contains("x-smriti-store"), "{out}");
    let _ = std::fs::remove_dir_all(&d);
}

/// One MCP call to a running server, for `store` (none: the default one).
fn post(addr: &str, store: Option<&str>, tool: &str, args: serde_json::Value) -> String {
    use std::io::{Read, Write};
    let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
    let header = store.map_or(String::new(), |s| format!("x-smriti-store: {s}\r\n"));
    let mut c = std::net::TcpStream::connect(addr).unwrap();
    write!(c, "POST /mcp HTTP/1.1\r\nhost: x\r\nauthorization: Bearer test-token\r\n{header}content-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn serve_opens_the_store_the_header_names() {
    let d = dir("stores");
    let db = d.join("a.db");
    let addr = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().to_string()
    };
    let mut server = Command::new(env!("CARGO_BIN_EXE_smriti")).args(["serve", "--addr", &addr, "--db"]).arg(&db).env("SMRITI_TOKEN", "test-token").env_remove("SMRITI_EMBED_URL").env_remove("SMRITI_CHAT_URL").spawn().unwrap();
    let up = (0..200).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(25));
        std::net::TcpStream::connect(&addr).is_ok()
    });
    let results = up.then(|| {
        post(&addr, Some("robin"), "memory_remember", serde_json::json!({"text":"Robin keeps a kite in the loft."}));
        let ask = serde_json::json!({"query":"kite"});
        (post(&addr, Some("robin"), "memory_search", ask.clone()), post(&addr, Some("maya"), "memory_search", ask.clone()), post(&addr, None, "memory_search", ask.clone()), post(&addr, Some("../x"), "memory_search", ask))
    });
    let _ = server.kill();
    let _ = server.wait();
    let (robin, maya, own, bad) = results.expect("the server did not start");
    assert!(robin.contains("loft"), "{robin}");
    assert!(maya.contains("200 OK") && !maya.contains("loft"), "{maya}");
    assert!(own.contains("200 OK") && !own.contains("loft"), "{own}");
    assert!(bad.starts_with("HTTP/1.1 400"), "{bad}");
    assert!(d.join("a.db.stores/robin.db").exists());
    let _ = std::fs::remove_dir_all(&d);
}
