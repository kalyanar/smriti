//! Store time of a vector search at N notes (docs/SPEC-DEPLOY.md 6): brute-force scan of 1024-d int8 vectors, no model
//! call. `cargo run --release --example scan_bench -- <file.db> 10000 50000`. Synthetic random vectors only.
use smriti_memory::native::Native;
use smriti_memory::store::{self, Config, Note};
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("a db path");
    let sizes: Vec<usize> = args.map(|a| a.parse().unwrap()).collect();
    let _ = std::fs::remove_file(&path);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=OFF;").unwrap();
    let mut db = Native(conn);
    store::create(&mut db).unwrap();
    let dim = 1024;
    let cfg = Config { dim, scale: smriti_mcp::scale_for(dim), min_cosine: None, ..Config::default() };
    let mut seed = 0x9E3779B97F4A7C15u64;
    let mut rnd = move || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; ((seed >> 11) as f64 / (1u64 << 53) as f64) as f32 - 0.5 };
    let mut have = 0;
    for &n in &sizes {
        smriti_memory::Db::transaction(&mut db, &mut |_| Ok(())).unwrap();
        while have < n {
            let v: Vec<f32> = (0..dim).map(|_| rnd()).collect();
            let key = format!("n/{have}");
            let body = format!("synthetic note {have}");
            store::write(&mut db, &cfg, Note { key: &key, subject: "", section: "notes", kind: "note", body: &body, at_ms: 1 }, Some(("bench", &v))).unwrap();
            have += 1;
        }
        let mut ms = Vec::new();
        for _ in 0..40 {
            let q: Vec<f32> = (0..dim).map(|_| rnd()).collect();
            let t = Instant::now();
            let f = store::search(&mut db, &cfg, "zzzz", Some(("bench", &q)), &["notes"], 10).unwrap();
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
            assert!(matches!(f.vector, store::VectorLeg::Used));
        }
        ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("{n} notes: vector search store time p50={:.1} ms p95={:.1} ms max={:.1} ms (native, 1024d, brute force)", ms[ms.len() / 2], ms[ms.len() * 95 / 100], ms[ms.len() - 1]);
    }
}
