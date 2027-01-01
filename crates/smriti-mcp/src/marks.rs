//! What a host says about a note (author, label, origin: see [`Marks`]) as the tools return it, and what follows for what is
//! derived from notes: it carries the strictest label of its sources and all their authors and origins, and is shown only to a
//! scope that may see every source.
use serde_json::{Value, json};
use smriti_memory::store::{self, Marks, Scope};
use smriti_memory::{Db, MemoryError, Sql};

/// The label order when the host gives none.
pub const DEFAULT_LABEL_ORDER: [&str; 1] = ["private"];


/// The order a setting such as `SMRITI_LABEL_ORDER=private,health` names (strictest first), else the default.
pub fn label_order(setting: Option<&str>) -> Vec<String> {
    let named: Vec<String> = setting.unwrap_or("").split(',').map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
    if named.is_empty() { DEFAULT_LABEL_ORDER.iter().map(|l| l.to_string()).collect() } else { named }
}

/// Adds the marks a note has to its JSON; a note with none gains no field.
pub(crate) fn put(v: &mut Value, marks: &Marks) {
    for (name, mark) in [("author", &marks.author), ("label", &marks.label), ("origin", &marks.origin)] {
        if let Some(m) = mark {
            v[name] = m.as_str().into();
        }
    }
}

/// How strict a label is (lower is stricter): none, then the host's order, then any other by name.
fn rank<'a>(label: Option<&'a str>, order: &[String]) -> (usize, &'a str) {
    match label {
        None => (0, ""),
        Some(l) => order.iter().position(|o| o == l).map_or((order.len() + 1, l), |n| (n + 1, "")),
    }
}

/// What something derived from several notes carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Derived {
    /// The strictest of the sources' labels; `None` when a source has none.
    pub label: Option<String>,
    pub authors: Vec<String>,
    pub origins: Vec<String>,
}

/// The marks of something derived from notes with these marks. `order` lists labels strictest first.
pub fn derived(sources: &[Marks], order: &[String]) -> Derived {
    let label = sources.iter().map(|m| m.label.as_deref()).min_by_key(|l| rank(*l, order)).flatten().map(str::to_string);
    let union = |get: fn(&Marks) -> &Option<String>| {
        let mut all: Vec<String> = sources.iter().filter_map(|m| get(m).clone()).collect();
        all.sort();
        all.dedup();
        all
    };
    Derived { label, authors: union(|m| &m.author), origins: union(|m| &m.origin) }
}

fn write(v: &mut Value, d: Derived) {
    if let Some(o) = v.as_object_mut() {
        for name in ["author", "label", "origin", "authors", "origins"] {
            o.remove(name);
        }
    }
    if let Some(l) = d.label {
        v["label"] = l.into();
    }
    if !d.authors.is_empty() {
        v["authors"] = json!(d.authors);
    }
    if !d.origins.is_empty() {
        v["origins"] = json!(d.origins);
    }
}

/// Adds to `v` what is derived from the notes the `note:` and `event:` references rest on.
pub(crate) fn add(db: &mut dyn Db, v: &mut Value, references: &[String], order: &[String]) -> Result<(), MemoryError> {
    let mut sources = Vec::new();
    for r in references {
        let sql = format!("SELECT i.author, i.label, i.origin FROM smriti_mem_item i WHERE i.key = {}", store::note_of_sql("?1"));
        let rows = db.query(&sql, &[r.as_str().into()])?;
        let mark = |n: usize| rows.first().and_then(|r| r.get(n)).and_then(Sql::text).map(str::to_string);
        sources.push(Marks { author: mark(0), label: mark(1), origin: mark(2) });
    }
    if sources.iter().any(|m| !m.is_empty()) {
        write(v, derived(&sources, order));
    }
    Ok(())
}

/// A hit made of several notes' lines carries what is derived from them all.
pub(crate) fn combine(hit: &mut Value, lines: &[&Value], order: &[String]) {
    let sources: Vec<Marks> = lines
        .iter()
        .map(|l| {
            let mark = |n: &str| l[n].as_str().map(str::to_string);
            Marks { author: mark("author"), label: mark("label"), origin: mark("origin") }
        })
        .collect();
    if sources.iter().any(|m| !m.is_empty()) {
        write(hit, derived(&sources, order));
    }
}

/// Whether any live note of the store is outside `scope`.
pub fn hides_any(db: &mut dyn Db, scope: &Scope) -> Result<bool, MemoryError> {
    let (clause, params) = scope.clause();
    Ok(!db.query(&format!("SELECT 1 FROM smriti_mem_item i WHERE i.state = 0 AND NOT (1{clause}) LIMIT 1"), &params)?.is_empty())
}

/// Whether a person's name was read from notes, every one of them inside `scope`.
pub(crate) fn person_visible(db: &mut dyn Db, id: &str, scope: &Scope) -> Result<bool, MemoryError> {
    let seen = db.query("SELECT COUNT(*) FROM smr_person_seen WHERE person = ?", &[id.into()])?.first().and_then(|r| r.first()).and_then(Sql::int).unwrap_or(0);
    let (visible, mut params) = store::visible_sql("s.cite", scope);
    params.insert(0, id.into());
    let shown = db.query(&format!("SELECT COUNT(*) FROM smr_person_seen s WHERE s.person = ? AND {visible}"), &params)?.first().and_then(|r| r.first()).and_then(Sql::int).unwrap_or(0);
    Ok(seen > 0 && seen == shown)
}
