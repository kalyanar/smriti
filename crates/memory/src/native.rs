//! The port on rusqlite (bundled SQLite, the same crate version as the hub). Native hosts only.
extern crate std;
use crate::{Db, MemoryError, Result, Sql};
use alloc::string::ToString;
use alloc::vec::Vec;
use rusqlite::types::Value;

pub struct Native(pub rusqlite::Connection);
impl Native {
    pub fn in_memory() -> Result<Self> {
        rusqlite::Connection::open_in_memory()
            .map(Native)
            .map_err(err)
    }
}
fn err(e: rusqlite::Error) -> MemoryError {
    MemoryError(e.to_string())
}
fn param(value: &Sql) -> Value {
    match value {
        Sql::Null => Value::Null,
        Sql::Int(n) => Value::Integer(*n),
        Sql::Real(x) => Value::Real(*x),
        Sql::Text(t) => Value::Text(t.clone()),
        Sql::Blob(b) => Value::Blob(b.clone()),
    }
}
impl Db for Native {
    fn exec(&mut self, sql: &str, params: &[Sql]) -> Result<u64> {
        let values: Vec<_> = params.iter().map(param).collect();
        let mut statement = self.0.prepare(sql).map_err(err)?;
        // A statement may return rows (an FTS5 command does not, but stay general): step through them.
        let mut rows = statement
            .query(rusqlite::params_from_iter(values))
            .map_err(err)?;
        while rows.next().map_err(err)?.is_some() {}
        drop(rows);
        Ok(self.0.changes())
    }
    fn query(&mut self, sql: &str, params: &[Sql]) -> Result<Vec<Vec<Sql>>> {
        let values: Vec<_> = params.iter().map(param).collect();
        let mut statement = self.0.prepare(sql).map_err(err)?;
        let columns = statement.column_count();
        let rows = statement
            .query_map(rusqlite::params_from_iter(values), |row| {
                (0..columns)
                    .map(|at| {
                        Ok(match row.get::<_, Value>(at)? {
                            Value::Integer(n) => Sql::Int(n),
                            Value::Real(x) => Sql::Real(x),
                            Value::Text(t) => Sql::Text(t),
                            Value::Blob(b) => Sql::Blob(b),
                            Value::Null => Sql::Null,
                        })
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(err)
    }
    fn transaction(&mut self, work: &mut dyn FnMut(&mut dyn Db) -> Result<()>) -> Result<()> {
        self.0.execute_batch("SAVEPOINT smriti_mem").map_err(err)?;
        match work(self) {
            Ok(()) => self.0.execute_batch("RELEASE smriti_mem").map_err(err),
            Err(e) => {
                self.0
                    .execute_batch("ROLLBACK TO smriti_mem; RELEASE smriti_mem")
                    .map_err(err)?;
                Err(e)
            }
        }
    }
}
