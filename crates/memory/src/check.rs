//! The retrieval checks every host runs on its own SQLite: natively on rusqlite (`tests/native.rs`) and in a
//! Durable Object on its SQL (`scripts/test-cloud-host.py`, scenario `memory`). Synthetic people only.
//!
//! [`run`] returns how many checks passed, which failed, and the ranked keys and scores of a fixed set of
//! queries: two hosts agree when those lines are identical.
use crate::fake::FakeEmbedder;
use crate::links::{self, End, Link, Reach, Status as LinkStatus};
use crate::query::Mode;
use crate::store::{self, Config, Found, Note, State, VectorLeg};
use crate::{Db, Embedder, Kind, Sql};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub struct Report {
    pub passed: u32,
    pub failed: Vec<String>,
    /// `query|key:bm25:score key:...`, one line per fixed query.
    pub ranked: Vec<String>,
}

/// How many checks [`run`] makes.
pub const CHECKS: u32 = 38;

const T0: i64 = 1_762_000_000_000;
const NOTES: &[(&str, &str, &str)] = &[
    (
        "n1",
        "personal",
        "Asha's physician is Dr Rao at the Lakeside clinic, Tuesdays after work.",
    ),
    (
        "n2",
        "personal",
        "Asha prefers green tea in the morning, never coffee.",
    ),
    (
        "n3",
        "records",
        "Asha has a penicillin allergy, recorded at the Lakeside clinic.",
    ),
    (
        "n4",
        "personal",
        "The family car is a blue hatchback, serviced every March.",
    ),
    (
        "n5",
        "personal",
        "Ravi's birthday is on the ninth of June; he wants a kite.",
    ),
    ("n6", "personal", "मीरा की बेटी का स्कूल सुबह आठ बजे शुरू होता है"),
    (
        "n7",
        "personal",
        "Meera's college bus leaves at seven forty from the corner.",
    ),
    (
        "n8",
        "personal",
        "Asha's mother lives in Pune and calls on Sundays.",
    ),
    (
        "n9",
        "personal",
        "The spare key is under the blue flowerpot.",
    ),
    (
        "n10",
        "personal",
        "The spare key is under the blue flowerpot.",
    ),
    (
        "n11",
        "meera-private",
        "Meera is scared of thunder and likes a night light.",
    ),
];
const FILLER: &[&str] = &[
    "Synthetic note about watering the garden on Saturdays.",
    "Synthetic note: the weather in Pune was humid this week.",
    "Synthetic note about a library book due back on Friday.",
    "Synthetic note: the plumber comes after lunch on Thursday.",
    "Synthetic note about the Lakeside park and its morning walkers.",
    "Synthetic note: buy bread, rice and lentils before the weekend.",
];
const RANKED: &[(&str, &[&str])] = &[
    ("Who is my doctor?", &["personal"]),
    ("Who is my doctor?", &["personal", "records"]),
    ("allergy clinic penicillin", &["personal"]),
    ("allergy clinic penicillin", &["personal", "records"]),
    ("When does Meera's college start?", &["personal"]),
    ("बेटी स्कूल", &["personal"]),
    ("where is the spare key", &["personal"]),
    ("what does Asha drink in the morning", &["personal"]),
    ("Pune mother Sundays", &["personal", "meera-private"]),
];

/// The settings the checks use: the default, at 64 dimensions with the fake embedder's scale.
pub fn config() -> Config {
    Config {
        dim: 64,
        scale: 127.0,
        ..Config::default()
    }
}

fn keys(found: &Found) -> Vec<&str> {
    found.hits.iter().map(|h| h.key.as_str()).collect()
}
fn line(query: &str, found: &Found) -> String {
    let mut out = String::from(query);
    out.push('|');
    out.push_str(found.vector.name());
    for h in &found.hits {
        out.push_str(&format!(
            " {}:{}:{}",
            h.key,
            h.bm25.map_or("-".to_string(), |b| b.to_string()),
            h.score
        ));
    }
    out
}

/// Runs every check on `db`, which must be empty.
pub fn run(db: &mut dyn Db) -> Report {
    let mut report = Report {
        passed: 0,
        failed: Vec::new(),
        ranked: Vec::new(),
    };
    let mut ok = |name: &str, good: bool| {
        if good {
            report.passed += 1;
        } else {
            report.failed.push(name.to_string());
        }
    };
    let cfg = config();
    let mut emb = FakeEmbedder::new(cfg.dim);
    ok(
        "schema creates twice",
        store::create(db).is_ok() && store::create(db).is_ok(),
    );
    let mut all_new = true;
    for (i, (key, section, body)) in NOTES.iter().enumerate() {
        let note = Note {
            subject: "",
            key,
            section,
            kind: "note",
            body,
            at_ms: T0 + i as i64,
        };
        all_new &= store::write_embedded(db, &cfg, note, Some(&mut emb)).is_ok_and(|w| w.new);
    }
    for (i, body) in FILLER.iter().enumerate() {
        let key = format!("f{i}");
        let note = Note {
            subject: "",
            key: &key,
            section: "personal",
            kind: "note",
            body,
            at_ms: T0 + 100 + i as i64,
        };
        all_new &= store::write_embedded(db, &cfg, note, Some(&mut emb)).is_ok_and(|w| w.new);
    }
    ok("every note is written once", all_new);
    let again = Note {
        subject: "",
        key: "n1",
        section: "personal",
        kind: "note",
        body: NOTES[0].2,
        at_ms: T0 + 50,
    };
    let first = store::get(db, "n1").ok().flatten().map(|i| i.id);
    ok(
        "the same key and note again is the same write",
        store::write_embedded(db, &cfg, again, Some(&mut emb))
            .is_ok_and(|w| !w.new && Some(w.id) == first),
    );
    let other = Note {
        body: "Something else entirely.",
        ..again
    };
    ok(
        "a key holding another note is refused",
        store::write(db, &cfg, other, None).is_err(),
    );
    ok("a note outside the size limit is refused", {
        let small = Config {
            max_body: 8,
            ..cfg.clone()
        };
        store::write(
            db,
            &small,
            Note {
                subject: "",
                key: "big",
                body: "nine chars",
                ..again
            },
            None,
        )
        .is_err()
    });

    let search = |db: &mut dyn Db, emb: &mut FakeEmbedder, cfg: &Config, q: &str, s: &[&str]| {
        store::search_embedded(db, cfg, q, Some(emb as &mut dyn Embedder), s, 5)
    };
    // The paraphrase: "doctor" is not in the note, "physician" is; only the vector leg can bridge it.
    let keyword_only = Config {
        vectors: false,
        ..cfg.clone()
    };
    let kw = search(
        db,
        &mut emb,
        &keyword_only,
        "Who is my doctor?",
        &["personal"],
    );
    let hy = search(db, &mut emb, &cfg, "Who is my doctor?", &["personal"]);
    ok(
        "vectors bring the paraphrased note first; keyword alone does not",
        matches!((&kw, &hy), (Ok(k), Ok(h)) if keys(h).first() == Some(&"n1") && keys(k).first() != Some(&"n1")
            && h.vector == VectorLeg::Used && k.vector == VectorLeg::Off),
    );
    let personal = search(
        db,
        &mut emb,
        &cfg,
        "allergy clinic penicillin",
        &["personal"],
    );
    let both = search(
        db,
        &mut emb,
        &cfg,
        "allergy clinic penicillin",
        &["personal", "records"],
    );
    ok(
        "a section not allowed never appears, from either leg",
        personal.as_ref().is_ok_and(|f| {
            f.hits.iter().all(|h| h.section == "personal") && !keys(f).contains(&"n3")
        }),
    );
    ok(
        "the same note is found when its section is allowed",
        both.is_ok_and(|f| keys(&f).first() == Some(&"n3")),
    );
    ok(
        "an unknown section returns nothing",
        search(db, &mut emb, &cfg, "Asha", &["nobody"]).is_ok_and(|f| f.hits.is_empty()),
    );
    let deva = search(db, &mut emb, &keyword_only, "बेटी", &["personal"]);
    let consonant = search(db, &mut emb, &keyword_only, "ब", &["personal"]);
    ok(
        "a Devanagari word is found whole",
        deva.is_ok_and(|f| keys(&f) == ["n6"]),
    );
    ok(
        "a lone Devanagari consonant matches nothing (the tokenizer keeps vowel signs in words)",
        consonant.is_ok_and(|f| f.hits.is_empty()),
    );
    let ties = search(
        db,
        &mut emb,
        &keyword_only,
        "spare key flowerpot",
        &["personal"],
    );
    ok(
        "equal BM25 orders by id",
        ties.is_ok_and(|f| {
            keys(&f).starts_with(&["n9", "n10"])
                && f.hits[0].bm25 == f.hits[1].bm25
                && f.hits[0].bm25.is_some()
        }),
    );
    let and_or = Config {
        mode: Mode::AndThenOr,
        vectors: false,
        ..cfg.clone()
    };
    ok(
        "AND then OR puts the note holding every term first",
        search(db, &mut emb, &and_or, "blue hatchback March", &["personal"])
            .is_ok_and(|f| keys(&f).first() == Some(&"n4") && f.hits.len() > 1),
    );

    // Fixed queries whose order and scores two hosts must agree on, before anything changes.
    for (q, sections) in RANKED {
        match search(db, &mut emb, &cfg, q, sections) {
            Ok(found) => report.ranked.push(line(q, &found)),
            Err(e) => report.ranked.push(format!("{q}|error {e}")),
        }
    }

    // Supersession: the old note leaves both indexes and stays as history.
    let newer = Note {
        subject: "",
        key: "n2b",
        section: "personal",
        kind: "note",
        body: "Asha now drinks coffee with oat milk in the morning.",
        at_ms: T0 + 200,
    };
    let v = emb.embed(newer.body, Kind::Document).unwrap_or_default();
    let replaced = store::supersede(db, &cfg, "n2", newer, Some((emb.model(), &v)), T0 + 200);
    let after = search(db, &mut emb, &cfg, "green tea morning", &["personal"]);
    let old = store::get(db, "n2").ok().flatten();
    ok(
        "a superseded note is not returned; its replacement is",
        replaced.is_ok()
            && after.is_ok_and(|f| !keys(&f).contains(&"n2") && keys(&f).contains(&"n2b")),
    );
    ok(
        "a superseded note keeps its body and names its replacement",
        old.is_some_and(|o| {
            o.state == State::Superseded
                && o.body == NOTES[1].2
                && o.superseded_by.as_deref() == Some("n2b")
                && o.valid_to_ms == Some(T0 + 200)
        }),
    );

    // Forgetting: out of both indexes, body gone, vector bytes zeroed, key a tombstone.
    let id4 = store::get(db, "n4").ok().flatten().map_or(0, |i| i.id);
    let forgot = store::forget(db, "n4", T0 + 300);
    let car = search(
        db,
        &mut emb,
        &cfg,
        "family car blue hatchback",
        &["personal"],
    );
    ok(
        "a forgotten note is not returned",
        forgot == Ok(true) && car.is_ok_and(|f| !keys(&f).contains(&"n4")),
    );
    let gone = store::get(db, "n4").ok().flatten();
    ok(
        "a forgotten note keeps no body and no vector",
        gone.is_some_and(|g| g.state == State::Forgotten && g.body.is_empty() && !g.has_vector),
    );
    let slot = db.query(
        "SELECT dim, tags, vecs FROM smriti_mem_vec WHERE seg = ?",
        &[(id4 / crate::SEGMENT).into()],
    );
    ok(
        "a forgotten note's vector bytes are zero",
        slot.is_ok_and(|rows| {
            rows.first().is_some_and(|r| {
                let dim = r.first().and_then(Sql::int).unwrap_or(0) as usize;
                let at = (id4 % crate::SEGMENT) as usize;
                let tags = r.get(1).and_then(Sql::blob).unwrap_or(&[]);
                let vecs = r.get(2).and_then(Sql::blob).unwrap_or(&[]);
                dim > 0
                    && tags.get(at) == Some(&0)
                    && vecs
                        .get(at * dim..(at + 1) * dim)
                        .is_some_and(|b| b.iter().all(|x| *x == 0))
            })
        }),
    );
    let revive = Note {
        subject: "",
        key: "n4",
        section: "personal",
        kind: "note",
        body: NOTES[3].2,
        at_ms: T0 + 301,
    };
    ok(
        "a forgotten key is not written again; forgetting twice does nothing",
        store::write(db, &cfg, revive, None).is_err()
            && store::forget(db, "n4", T0 + 302) == Ok(false),
    );
    ok(
        "the keyword index agrees with its notes (FTS5 integrity-check)",
        db.exec(
            "INSERT INTO smriti_mem_fts(smriti_mem_fts, rank) VALUES('integrity-check', 0)",
            &[],
        )
        .is_ok(),
    );

    // The embedder down: notes are still written and found by keyword, and say so.
    let mut broken = FakeEmbedder {
        dim: cfg.dim,
        broken: true,
    };
    let late = Note {
        subject: "",
        key: "n12",
        section: "personal",
        kind: "note",
        body: "Ravi's kite is red and green.",
        at_ms: T0 + 400,
    };
    let written = store::write_embedded(db, &cfg, late, Some(&mut broken));
    let down = store::search_embedded(
        db,
        &cfg,
        "Ravi kite",
        Some(&mut broken as &mut dyn Embedder),
        &["personal"],
        5,
    );
    ok(
        "with the embedder down a search is keyword-only and says so",
        written.is_ok()
            && down.is_ok_and(|f| f.vector == VectorLeg::Failed && keys(&f).contains(&"n12")),
    );
    let missing = store::missing_vectors(db, 10);
    let filled = missing
        .as_ref()
        .ok()
        .and_then(|m| m.first().cloned())
        .map(|(id, body)| {
            let v = emb.embed(&body, Kind::Document).unwrap_or_default();
            store::put_vector(db, &cfg, id, emb.model(), &v)
        });
    ok(
        "a note written without a vector is listed, then takes one",
        missing.is_ok_and(|m| m.len() == 1)
            && filled == Some(Ok(()))
            && store::missing_vectors(db, 10).is_ok_and(|m| m.is_empty()),
    );
    ok(
        "another model's query vector is not compared with the stored ones",
        store::search(
            db,
            &cfg,
            "Ravi kite",
            Some(("other-model", &[1.0; 64])),
            &["personal"],
            5,
        )
        .is_ok_and(|f| f.vector == VectorLeg::Failed && keys(&f).contains(&"n12")),
    );
    ok(
        "another model's vector is refused at write",
        store::put_vector(db, &cfg, 1, "other-model", &[1.0; 64]).is_err(),
    );
    ok(
        "counts: live notes, vectors and one segment",
        store::counts(db).is_ok_and(|(live, vecs, segs)| live == 17 && vecs == 17 && segs == 1),
    );

    // Index keys: facts or aliases are searched, the stored note is unchanged.
    let keyed = store::add_keys(db, &cfg, "n7", "Meera commute: college transport by bus");
    let commute = search(db, &mut emb, &keyword_only, "commute", &["personal"]);
    ok(
        "index keys find a note by words it does not contain; the note is unchanged",
        keyed.is_ok() && commute.is_ok_and(|f| keys(&f) == ["n7"] && f.hits[0].body == NOTES[6].2),
    );
    ok(
        "a forgotten note takes no index keys",
        store::add_keys(db, &cfg, "n4", "anything").is_err(),
    );

    // Links: relationship memory, walked one or two hops either way, access asked at every hop.
    let mk = |src, kind, dst, status| Link {
        src,
        kind,
        dst,
        status,
        source: "turn-1",
        valid_from_ms: T0 + 500,
        valid_until_ms: None,
    };
    let made = [
        links::link(
            db,
            mk(
                End::Note("n1"),
                "same_clinic",
                End::Note("n3"),
                LinkStatus::Confirmed,
            ),
        ),
        links::link(
            db,
            mk(
                End::Note("n3"),
                "about",
                End::Note("n11"),
                LinkStatus::Confirmed,
            ),
        ),
        links::link(
            db,
            mk(
                End::Note("n7"),
                "about",
                End::Note("n11"),
                LinkStatus::Confirmed,
            ),
        ),
        links::link(
            db,
            mk(
                End::Note("n12"),
                "about",
                End::Note("n5"),
                LinkStatus::Confirmed,
            ),
        ),
        links::link(
            db,
            mk(
                End::Person("ravi"),
                "about",
                End::Note("n5"),
                LinkStatus::Proposed,
            ),
        ),
    ];
    ok(
        "links are made once; a forgotten end and a free-text person are refused",
        made.iter().all(|m| m.as_ref().is_ok_and(|x| x.1))
            && links::link(
                db,
                mk(
                    End::Note("n1"),
                    "same_clinic",
                    End::Note("n3"),
                    LinkStatus::Confirmed,
                ),
            )
            .is_ok_and(|x| !x.1)
            && links::link(
                db,
                mk(
                    End::Note("n4"),
                    "about",
                    End::Note("n1"),
                    LinkStatus::Confirmed,
                ),
            )
            .is_err()
            && links::link(
                db,
                mk(
                    End::Person("Ravi Verma"),
                    "about",
                    End::Note("n1"),
                    LinkStatus::Confirmed,
                ),
            )
            .is_err(),
    );
    let walked_at =
        |db: &mut dyn Db, from: End, depth: u32, s: &[&str], proposed: bool, at: i64| {
            let mut allow = |r: &Reach| match r {
                Reach::Person(_) | Reach::Topic(_) => true,
                Reach::Note(i) => s.contains(&i.section.as_str()),
                Reach::Record(x) => s.contains(&x.section.as_str()),
            };
            links::walk(db, from, depth, at, proposed, &mut allow, 10).map(|v| {
                v.iter()
                    .map(|r| match &r.reach {
                        Reach::Person(p) => format!("person:{p}@{}", r.depth),
                        Reach::Note(i) => format!("{}@{}", i.key, r.depth),
                        Reach::Topic(t) => format!("topic:{t}@{}", r.depth),
                        Reach::Record(x) => format!("record:{}@{}", x.key, r.depth),
                    })
                    .collect::<Vec<_>>()
            })
        };
    let walked = |db: &mut dyn Db, from: End, depth: u32, s: &[&str], proposed: bool| {
        walked_at(db, from, depth, s, proposed, T0 + 600)
    };
    let all = ["personal", "records", "meera-private"];
    let v = |items: &[&str]| -> Vec<String> { items.iter().map(|s| s.to_string()).collect() };
    ok(
        "a walk follows links both ways to its depth",
        walked(db, End::Note("n1"), 1, &all, false) == Ok(v(&["n3@1"]))
            && walked(db, End::Note("n1"), 2, &all, false) == Ok(v(&["n3@1", "n11@2"]))
            && walked(db, End::Note("n11"), 1, &all, false) == Ok(v(&["n3@1", "n7@1"])),
    );
    ok(
        "a walk does not go through what access refuses, so nothing behind it is reached",
        walked(db, End::Note("n1"), 2, &["personal", "meera-private"], false) == Ok(v(&[]))
            && walked(db, End::Note("n7"), 2, &["personal", "meera-private"], false)
                == Ok(v(&["n11@1"])),
    );
    let proposed_id = made[4].as_ref().map_or(0, |x| x.0);
    let before = walked(db, End::Person("ravi"), 1, &all, false);
    let with_proposed = walked(db, End::Person("ravi"), 1, &all, true);
    let confirmed = links::confirm(db, proposed_id);
    ok(
        "a proposed link is walked only when asked for, or once confirmed",
        before == Ok(v(&[]))
            && with_proposed == Ok(v(&["n5@1"]))
            && confirmed.is_ok()
            && walked(db, End::Person("ravi"), 1, &all, false) == Ok(v(&["n5@1"]))
            && links::confirm(db, proposed_id).is_err(),
    );
    let old = made[2].as_ref().map_or(0, |x| x.0);
    let replaced = links::supersede(
        db,
        old,
        Link {
            dst: End::Note("n8"),
            valid_from_ms: T0 + 550,
            ..mk(
                End::Note("n7"),
                "about",
                End::Note("n8"),
                LinkStatus::Confirmed,
            )
        },
    );
    let later = links::link(
        db,
        Link {
            valid_from_ms: T0 + 700,
            ..mk(
                End::Note("n9"),
                "about",
                End::Note("n11"),
                LinkStatus::Confirmed,
            )
        },
    );
    let ended = db.query(
        "SELECT valid_until_ms, superseded_by FROM smriti_mem_link WHERE id = ?",
        &[old.into()],
    );
    ok(
        "a superseded link ends and names its successor; a link not yet valid is not walked",
        replaced.is_ok()
            && later.is_ok()
            && walked(db, End::Note("n11"), 1, &all, false) == Ok(v(&["n3@1"]))
            && walked(db, End::Note("n7"), 1, &all, false) == Ok(v(&["n8@1"]))
            && ended.is_ok_and(|r| {
                r.first().is_some_and(|r| {
                    r.first().and_then(Sql::int) == Some(T0 + 550)
                        && r.get(1).and_then(Sql::int) == replaced.clone().ok()
                })
            }),
    );

    // Links move on supersede: n3 (linked to n1 and n11) is superseded by n3b at T0 + 650.
    let n3b = Note {
        subject: "",
        key: "n3b",
        section: "records",
        kind: "note",
        body: "Asha's penicillin allergy was confirmed by a skin test at the Lakeside clinic.",
        at_ms: T0 + 650,
    };
    let v3 = emb.embed(n3b.body, Kind::Document).unwrap_or_default();
    let moved = store::supersede(db, &cfg, "n3", n3b, Some((emb.model(), &v3)), T0 + 650);
    let open_rows = |db: &mut dyn Db, end: &str| {
        db.query(
            "SELECT id, src, type, dst, valid_from_ms, valid_until_ms, superseded_by FROM smriti_mem_link WHERE (src = ?1 OR dst = ?1) ORDER BY id",
            &[end.into()],
        )
    };
    let old_rows = open_rows(db, "note:n3");
    let new_rows = open_rows(db, "note:n3b");
    ok(
        "a superseded note's links move to its replacement: old rows end then and name the new ones",
        moved.is_ok()
            && matches!((&old_rows, &new_rows), (Ok(o), Ok(n)) if o.len() == 2 && n.len() == 2
            && o.iter().zip(n).all(|(o, n)| {
                o.get(5).and_then(Sql::int) == Some(T0 + 650)
                    && o.get(6).and_then(Sql::int) == n.first().and_then(Sql::int)
                    && n.get(4).and_then(Sql::int) == Some(T0 + 650)
                    && n.get(5) == Some(&Sql::Null)
                    && n.get(6) == Some(&Sql::Null)
                    && o.get(2) == n.get(2)
            })),
    );
    ok(
        "a walk from the replacement finds the old note's relations; one through it reaches the replacement",
        walked_at(db, End::Note("n3b"), 1, &all, false, T0 + 800) == Ok(v(&["n1@1", "n11@1"]))
            && walked_at(db, End::Note("n1"), 2, &all, false, T0 + 800)
                == Ok(v(&["n3b@1", "n11@2"]))
            && walked_at(db, End::Note("n3"), 1, &all, false, T0 + 800) == Ok(v(&[])),
    );
    ok(
        "a walk as of before the supersede still sees the old note, and not the new one",
        walked_at(db, End::Note("n1"), 2, &all, false, T0 + 600) == Ok(v(&["n3@1", "n11@2"]))
            && walked_at(db, End::Note("n3"), 1, &all, false, T0 + 600)
                == Ok(v(&["n1@1", "n11@1"]))
            && walked_at(db, End::Note("n3b"), 1, &all, false, T0 + 600) == Ok(v(&[])),
    );
    let unlinked = store::forget(db, "n12", T0 + 600);
    let rows = db.query(
        "SELECT COUNT(*) FROM smriti_mem_link WHERE src = 'note:n12' OR dst = 'note:n12'",
        &[],
    );
    ok(
        "forgetting a note drops its links",
        unlinked == Ok(true)
            && rows.is_ok_and(|r| r.first().and_then(|r| r.first()).and_then(Sql::int) == Some(0)),
    );

    // A batch: one segment write for many vectors, idempotent as single writes are.
    let batch: Vec<(Note, Option<Vec<f32>>)> = [
        "Kiran's violin lesson is on Wednesday.",
        "Kiran's cricket bat is in the hall cupboard.",
        "Kiran's dentist is near the station.",
    ]
    .iter()
    .enumerate()
    .map(|(i, body)| {
        let key: &'static str = ["b1", "b2", "b3"][i];
        (
            Note {
                subject: "",
                key,
                section: "personal",
                kind: "note",
                body,
                at_ms: T0 + 700,
            },
            emb.embed(body, Kind::Document).ok(),
        )
    })
    .collect();
    let first = store::write_many(db, &cfg, &batch, emb.model());
    let again = store::write_many(db, &cfg, &batch, emb.model());
    ok(
        "a batch writes once, with vectors, in the same segment",
        first == Ok(3)
            && again == Ok(0)
            && store::counts(db)
                .is_ok_and(|(live, vecs, segs)| live == 19 && vecs == 19 && segs == 1),
    );
    ok(
        "a batch's vectors are searched like any others",
        search(db, &mut emb, &cfg, "Kiran physician teeth", &["personal"])
            .is_ok_and(|f| f.vector == VectorLeg::Used && keys(&f).contains(&"b3")),
    );
    report
}
