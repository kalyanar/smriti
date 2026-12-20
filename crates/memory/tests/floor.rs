//! The vector similarity floor (`Config::min_cosine`): off by default, so every candidate joins as before.
use smriti_memory::native::Native;
use smriti_memory::store::{self, Config, Note};

fn note<'a>(key: &'a str, body: &'a str) -> Note<'a> {
    Note { key, subject: "", section: "notes", kind: "note", body, at_ms: 1 }
}

#[test]
fn a_vector_hit_below_the_floor_does_not_join() {
    let mut db = Native::in_memory().unwrap();
    store::create(&mut db).unwrap();
    let cfg = Config { dim: 4, scale: 100.0, ..Config::default() };
    store::write(&mut db, &cfg, note("a", "alpha"), Some(("m", &[1.0, 0.0, 0.0, 0.0]))).unwrap();
    store::write(&mut db, &cfg, note("b", "beta"), Some(("m", &[0.0, 1.0, 0.0, 0.0]))).unwrap();
    let q = [1.0f32, 0.25, 0.0, 0.0]; // cosine 0.97 to a, 0.24 to b; the words match neither note
    let keys = |cfg: &Config, db: &mut Native| -> Vec<String> {
        store::search(db, cfg, "zzzz", Some(("m", &q)), &["notes"], 5).unwrap().hits.into_iter().map(|h| h.key).collect()
    };
    assert_eq!(keys(&cfg, &mut db), ["a", "b"], "no floor: every candidate, as before");
    let floored = Config { min_cosine: Some(0.3), ..cfg.clone() };
    assert_eq!(keys(&floored, &mut db), ["a"], "the unrelated note is out");
    let strict = Config { min_cosine: Some(0.99), ..cfg };
    assert!(keys(&strict, &mut db).is_empty(), "nothing is close enough");
}
