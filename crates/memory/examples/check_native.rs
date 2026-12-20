//! Prints the shared checks' report on native SQLite as one JSON line, for comparison with the object's
//! (`scripts/test-cloud-host.py`, scenario `memory`). No dependencies beyond the crate: the JSON is by hand.
use smriti_memory::{check, native::Native};

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn main() {
    let mut db = Native::in_memory().expect("in-memory SQLite");
    let report = check::run(&mut db);
    let list = |v: &[String]| v.iter().map(|s| quote(s)).collect::<Vec<_>>().join(",");
    println!(
        "{{\"passed\":{},\"checks\":{},\"failed\":[{}],\"ranked\":[{}]}}",
        report.passed,
        check::CHECKS,
        list(&report.failed),
        list(&report.ranked)
    );
}
