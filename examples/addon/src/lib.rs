//! An add-on crate: two extra MCP tools, `journal_add` (a write) and `journal_list` (a read), kept in a table of their own.
//!
//! Both run through the hook chain exactly as the built-in tools do (`Chain::run_op`), so a hook can deny them, rewrite
//! what is written, redact what is listed, or add a row in the write's own transaction. See docs/HOOKS.md, "Add-on operations".
//!
//! Wiring it into a host:
//! ```ignore
//! let mut addon = Journal;
//! smriti_addon_example::install(&mut db)?;   // once: creates the table
//! handle_hooked_addon(&mut db, &env, &mut access, &mut chain, Some(&mut addon), body, &mut models);
//! ```
use serde_json::{Value, json};
use smriti_mcp::hooks::{Op, OpKind};
use smriti_mcp::{AddOn, AddOnTool};
use smriti_memory::{Db, MemoryError, Sql};

/// Creates the add-on's table. Safe to run on every start.
pub fn install(db: &mut dyn Db) -> Result<(), MemoryError> {
    db.exec("CREATE TABLE IF NOT EXISTS journal(id INTEGER PRIMARY KEY, subject TEXT NOT NULL, text TEXT NOT NULL)", &[])?;
    Ok(())
}

/// The add-on: hold no state of its own, so one value serves every connection.
pub struct Journal;

impl AddOn for Journal {
    fn tools(&self) -> Vec<AddOnTool> {
        vec![
            AddOnTool {
                name: "journal_add".into(),
                description: "Add a line to the journal.".into(),
                input_schema: json!({"type":"object","properties":{"text":{"type":"string","maxLength":2000},"subject":{"type":"string","maxLength":64}},"required":["text"]}),
                kind: OpKind::Write,
            },
            AddOnTool {
                name: "journal_list".into(),
                description: "List journal lines, newest first.".into(),
                input_schema: json!({"type":"object","properties":{"limit":{"type":"integer","minimum":1,"maximum":50}}}),
                kind: OpKind::Read,
            },
        ]
    }

    // `op.args` are the arguments after every hook's changes; a write runs inside one transaction with the hooks' `in_txn`.
    fn call(&mut self, name: &str, op: &Op, db: &mut dyn Db) -> Result<Value, MemoryError> {
        match name {
            "journal_add" => {
                let text = op.args["text"].as_str().filter(|t| !t.trim().is_empty()).ok_or_else(|| MemoryError("text is required".into()))?;
                let subject = op.args["subject"].as_str().unwrap_or("me");
                db.exec("INSERT INTO journal(subject, text) VALUES(?, ?)", &[subject.into(), text.into()])?;
                Ok(json!({"saved": true}))
            }
            "journal_list" => {
                let limit = op.args["limit"].as_i64().unwrap_or(10).clamp(1, 50);
                let rows = db.query("SELECT id, subject, text FROM journal ORDER BY id DESC LIMIT ?", &[Sql::Int(limit)])?;
                // A `notes` array of {key, kind, subject, text} is what an `after` hook may trim or redact.
                let notes: Vec<Value> = rows
                    .iter()
                    .map(|r| {
                        let id = if let Sql::Int(i) = &r[0] { *i } else { 0 };
                        let s = |c: &Sql| c.text().unwrap_or("").to_string();
                        json!({"key": format!("journal/{id}"), "kind": "journal", "subject": s(&r[1]), "text": s(&r[2])})
                    })
                    .collect();
                Ok(json!({"count": notes.len(), "notes": notes}))
            }
            other => Err(MemoryError(format!("unknown tool {other}"))),
        }
    }
}
