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
