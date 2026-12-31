//! Move a whole store: every table's rows, so notes, facts, the history of corrections and the stored vectors arrive as they
//! left. The export is JSON lines read in bounded pages ([`export_page`]); [`import_page`] writes a page into an empty store in one
//! transaction. The keyword index is not copied: it is made again from the live notes. Vectors are kept, and the usual model check
//! ([`crate::reconcile`]) embeds again only if the new host's embedding model or width differs.
use serde_json::{Value, json};
use smriti_memory::{Db, MemoryError, Sql};

/// The first line of an export.
pub const FORMAT: &str = "smriti-move";
pub const VERSION: i64 = 1;
/// About how many bytes of lines one page carries (one row is never split, so a page may be larger by one row).
pub const PAGE_BYTES: usize = 1 << 20;

/// Where the next page starts: a table (by position in the sorted list) and the rows of it already read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub table: usize,
    pub offset: i64,
}

fn err(text: &str) -> MemoryError {
    MemoryError(text.into())
}

/// Tables that are not carried: SQLite's and the Durable Object's own, the keyword index (made again), and a host's queues.
fn skipped(name: &str) -> bool {
    name.starts_with("sqlite_") || name.starts_with("_cf_") || name.starts_with("smriti_mem_fts") || name == "smr_webhook_outbox" || name == "smriti_job"
}

fn plain(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn tables(db: &mut dyn Db) -> Result<Vec<String>, MemoryError> {
    Ok(db
        .query("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name", &[])?
        .iter()
        .filter_map(|r| r.first().and_then(Sql::text).map(String::from))
        .filter(|n| !skipped(n) && plain(n))
        .collect())
}

/// A table's columns and the ones that order it. A table with a row id keeps its row ids.
fn columns(db: &mut dyn Db, table: &str) -> Result<(Vec<String>, Vec<String>), MemoryError> {
    let info = db.query(&format!("PRAGMA table_info({table})"), &[])?;
    let mut cols = Vec::new();
    let mut key: Vec<(i64, String)> = Vec::new();
    for r in &info {
        let name = r.get(1).and_then(Sql::text).filter(|n| plain(n)).ok_or_else(|| err("Unreadable column"))?;
        cols.push(name.to_string());
        let pk = r.get(5).and_then(Sql::int).unwrap_or(0);
        if pk > 0 {
            key.push((pk, name.to_string()));
        }
    }
    key.sort();
    // With a single INTEGER PRIMARY KEY the row id is that column; otherwise a row id table also carries `rowid`.
    let integer_key = key.len() == 1 && info.iter().any(|r| r.get(5).and_then(Sql::int) == Some(1) && r.get(2).and_then(Sql::text).is_some_and(|t| t.eq_ignore_ascii_case("integer")));
    if !integer_key && db.query(&format!("SELECT rowid FROM {table} LIMIT 0"), &[]).is_ok() {
        cols.insert(0, "rowid".into());
        return Ok((cols, vec!["rowid".into()]));
    }
    let order = key.into_iter().map(|(_, n)| n).collect();
    Ok((cols, order))
}

fn hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    b.iter().flat_map(|x| [D[(x >> 4) as usize] as char, D[(x & 15) as usize] as char]).collect()
}
fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()).collect()
}

fn cell(v: &Sql) -> Value {
    match v {
        Sql::Null => Value::Null,
        Sql::Int(n) => json!(n),
        // The bits, so a real number arrives exactly.
        Sql::Real(x) => json!({"r": format!("{:016x}", x.to_bits())}),
        Sql::Text(t) => json!(t),
        Sql::Blob(b) => json!({"b": hex(b)}),
    }
}
fn value(v: &Value) -> Result<Sql, MemoryError> {
    Ok(match v {
        Value::Null => Sql::Null,
        Value::Number(n) => Sql::Int(n.as_i64().ok_or_else(|| err("A number out of range"))?),
        Value::String(t) => Sql::Text(t.clone()),
        Value::Object(o) => {
            if let Some(r) = o.get("r").and_then(Value::as_str).and_then(|r| u64::from_str_radix(r, 16).ok()) {
                Sql::Real(f64::from_bits(r))
            } else {
                Sql::Blob(o.get("b").and_then(Value::as_str).and_then(unhex).ok_or_else(|| err("An unreadable value"))?)
            }
        }
        _ => return Err(err("An unreadable value")),
    })
}

/// The next lines of an export from `at` (the first page begins with the header line), and where to go on (`None`: done).
/// A move is a copy of one moment: nothing may be written to the store while it is read.
pub fn export_page(db: &mut dyn Db, at: Cursor, max_bytes: usize) -> Result<(Vec<String>, Option<Cursor>), MemoryError> {
    let names = tables(db)?;
    let mut out = Vec::new();
    let mut size = 0;
    let mut at = at;
    if at == Cursor::default() {
        out.push(json!({"format": FORMAT, "version": VERSION}).to_string());
    }
    while let Some(table) = names.get(at.table) {
        let (cols, order) = columns(db, table)?;
        let by = if order.is_empty() { String::new() } else { format!(" ORDER BY {}", order.join(", ")) };
        // Vector rows are about a megabyte each: read one at a time.
        let step: i64 = if table.ends_with("_vec") { 1 } else { 100 };
        let rows = db.query(&format!("SELECT {} FROM {table}{by} LIMIT {step} OFFSET {}", cols.join(", "), at.offset), &[])?;
        let read = rows.len() as i64;
        for row in rows {
            let line = json!({"t": table, "c": cols, "v": row.iter().map(cell).collect::<Vec<_>>()}).to_string();
            size += line.len();
            out.push(line);
        }
        if read < step {
            at = Cursor { table: at.table + 1, offset: 0 };
        } else {
            at.offset += read;
        }
        if size >= max_bytes {
            break;
        }
    }
    let more = at.table < names.len();
    Ok((out, more.then_some(at)))
}

/// Whether the store holds nothing a move would mix with.
pub fn is_empty(db: &mut dyn Db) -> Result<bool, MemoryError> {
    for table in ["smriti_mem_item", "smr_fact", "smr_person", "smriti_mem_event"] {
        if !db.query(&format!("SELECT 1 FROM {table} LIMIT 1"), &[]).map(|r| r.is_empty()).or_else(|e| if e.0.contains("no such table") { Ok(true) } else { Err(e) })? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Writes one page of an export, all of it or none. The store's tables must exist (an add-on's too: make them first). The page
/// that begins with the header is refused unless the store is empty; a page sent again changes nothing. Returns the rows written.
pub fn import_page<S: AsRef<str>>(db: &mut dyn Db, lines: &[S]) -> Result<u64, MemoryError> {
    let mut parsed = Vec::with_capacity(lines.len());
    for l in lines {
        let l = l.as_ref().trim();
        if !l.is_empty() {
            parsed.push(serde_json::from_str::<Value>(l).map_err(|_| err("A line of the export is not JSON"))?);
        }
    }
    let header = parsed.first().is_some_and(|v| v.get("format").is_some());
    if header {
        if parsed[0]["format"] != FORMAT || parsed[0]["version"] != VERSION {
            return Err(err("This export has another format or version"));
        }
        if !is_empty(db)? {
            return Err(err("A store is moved into an empty store only; this one already holds notes or facts"));
        }
    }
    let have = tables(db)?;
    let mut written = 0;
    db.transaction(&mut |db| {
        written = 0;
        for v in parsed.iter().skip(header as usize) {
            written += row(db, &have, v)?;
        }
        Ok(())
    })?;
    Ok(written)
}

fn row(db: &mut dyn Db, have: &[String], v: &Value) -> Result<u64, MemoryError> {
    let table = v["t"].as_str().ok_or_else(|| err("A line names no table"))?;
    if !have.iter().any(|t| t == table) {
        return Err(MemoryError(format!("This build has no table {table}: import with the same or a newer version and its add-ons")));
    }
    let (known, _) = columns(db, table)?;
    let cols: Vec<&str> = v["c"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let values = v["v"].as_array().ok_or_else(|| err("A line has no values"))?;
    if cols.is_empty() || cols.len() != values.len() || cols.iter().any(|c| !known.iter().any(|k| k == c)) {
        return Err(MemoryError(format!("The columns of {table} do not fit this build")));
    }
    let params = values.iter().map(value).collect::<Result<Vec<_>, _>>()?;
    let note = table == "smriti_mem_item";
    let get = |name: &str| cols.iter().position(|c| *c == name).map(|i| params[i].clone());
    if note
        && let Some(id) = get("id")
        && !db.query("SELECT 1 FROM smriti_mem_item WHERE id = ?", &[id])?.is_empty()
    {
        return Ok(0); // a page sent again: the note and its keyword entry are there
    }
    let marks = vec!["?"; cols.len()].join(", ");
    db.exec(&format!("INSERT OR REPLACE INTO {table}({}) VALUES({marks})", cols.join(", ")), &params)?;
    if note && get("state").and_then(|s| s.int()) == Some(0) {
        db.exec(
            "INSERT INTO smriti_mem_fts(rowid, body, keys) VALUES(?, ?, ?)",
            &[get("id").unwrap_or(Sql::Null), get("body").unwrap_or(Sql::Null), get("keys").unwrap_or(Sql::Null)],
        )?;
    }
    Ok(1)
}
