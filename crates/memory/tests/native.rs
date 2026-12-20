//! The shared retrieval checks (`smriti_memory::check`) on native SQLite. The Durable Object runs the same
//! function on its own SQL (`scripts/test-cloud-host.py`, scenario `memory`) and must print the same ranked lines.
use smriti_memory::{check, native::Native};

#[test]
fn the_memory_checks_hold_on_native_sqlite() {
    let mut db = Native::in_memory().unwrap();
    let report = check::run(&mut db);
    assert!(
        report.failed.is_empty(),
        "failed: {:?}\nranked: {:#?}",
        report.failed,
        report.ranked
    );
    assert_eq!(report.passed, check::CHECKS);
    assert_eq!(report.ranked.len(), 9);
}
