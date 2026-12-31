#![no_std]
#![forbid(unsafe_code)]
//! A person's long-term memory on their own SQLite, one copy for every host.
//! The decision and its test results: docs/RESULTS.md.
//!
//! Two legs, fused:
//! - **keyword**: FTS5 with `porter unicode61` and the Devanagari-safe token categories, BM25 ordered on a
//!   score rounded to 9 decimals and then the row id, so two SQLite builds cannot reorder near-ties;
//! - **vectors**: int8 vectors in packed segments (one BLOB row per [`SEGMENT`] items), scanned brute force.
//!
//! and [reciprocal rank fusion](fuse::rrf). No reranker. The embedder is a port ([`Embedder`]); this crate has
//! no model code, and every entry point that needs a vector also takes one computed by the host, so a host
//! whose embedding call is async (the Durable Object) embeds first and passes the vector in.
//!
//! What the host owns: the SQL connection ([`Db`]), the clock (times are passed in), the embedder, and the
//! decision of which sections a reader may see ([`store::search`] takes the allowed sections; nothing else
//! is ever returned).
//!
//! Brute force holds while a query's scan stays small next to the turn. The scan itself is cheap (natively,
//! aarch64: 1.3 ms for 36,000 vectors at 1024d, 12 ms for 300,000). What runs out first is a Durable Object
//! bringing the segments in: on local workerd the vector leg took about 10 ms at 10,000 vectors and 41 ms at
//! 50,000, so about 50,000 per tenant is where an ANN index, a keyword prefilter or 512d comes in.
//! Figures: docs/BRAIN.md.
//!
//! Time and state: typed [`events`] written from connector metadata, [`loops`] (who is waiting on whom, a
//! thread-state machine, see THIRD_PARTY_NOTICES) and [`timeline`]s per person and topic. No model decides
//! anything in these modules; each leaves a port where one would.
//!
//! Feature gates: `notes` (default) is the store, FTS5, vectors, fusion and links; `time` events, loops and
//! timelines; `wa` the chat export parser; `brain` the brain; `check` the shared checks and the fake embedder, for
//! tests and a dev door, never a deployed build. Without `notes` only the ports ([`Db`], [`Embedder`]) and civil
//! dates ([`time`]) are built.
//!
//! Extensions: a build that adds a domain (its own tables, entity kinds, profile parts) implements [`domain::Domain`]
//! and installs it once with [`domain::install`]; with none installed every hook does nothing.
extern crate alloc;
/// Pages, claims, aliases and the enrichment cycle (docs/BRAIN.md).
#[cfg(feature = "brain")]
pub mod brain;
#[cfg(feature = "check")]
pub mod check;
#[cfg(feature = "notes")]
pub mod context;
/// The hooks a domain extension implements, and the registry that holds it.
#[cfg(feature = "brain")]
pub mod domain;
#[cfg(feature = "time")]
pub mod events;
#[cfg(feature = "check")]
pub mod fake;
#[cfg(feature = "notes")]
pub mod fuse;
// The JSON reader and writer.
#[cfg(any(feature = "notes", feature = "brain"))]
pub mod json;
#[cfg(feature = "notes")]
pub mod links;
#[cfg(feature = "time")]
pub mod loops;
#[cfg(feature = "native")]
pub mod native;
#[cfg(feature = "notes")]
pub mod query;
/// Recall plans: question type to search settings, and the reranker's reorder of fused candidates.
#[cfg(feature = "notes")]
pub mod recall;
#[cfg(feature = "notes")]
pub mod store;
pub mod time;
pub mod when;
#[cfg(feature = "time")]
pub mod timeline;
#[cfg(feature = "notes")]
pub mod vector;
#[cfg(feature = "wa")]
pub mod wa;

use alloc::string::String;
use alloc::vec::Vec;

/// An error from the store or a refusal, in words.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryError(pub String);
impl From<&str> for MemoryError {
    fn from(value: &str) -> Self {
        MemoryError(value.into())
    }
}
impl From<String> for MemoryError {
    fn from(value: String) -> Self {
        MemoryError(value)
    }
}
impl core::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}
pub type Result<T> = core::result::Result<T, MemoryError>;

// ---- the port -------------------------------------------------------------------------------------

/// One SQL value. A Durable Object's JS hands integers back as doubles and may hand a whole double back
/// as an integer, so readers take either ([`Sql::real`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Sql {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}
impl Sql {
    pub fn text(&self) -> Option<&str> {
        match self {
            Sql::Text(t) => Some(t),
            _ => None,
        }
    }
    pub fn int(&self) -> Option<i64> {
        match self {
            Sql::Int(n) => Some(*n),
            Sql::Real(x) if *x == (*x as i64) as f64 => Some(*x as i64),
            _ => None,
        }
    }
    pub fn real(&self) -> Option<f64> {
        match self {
            Sql::Int(n) => Some(*n as f64),
            Sql::Real(x) => Some(*x),
            _ => None,
        }
    }
    pub fn blob(&self) -> Option<&[u8]> {
        match self {
            Sql::Blob(b) => Some(b),
            _ => None,
        }
    }
}
impl From<&str> for Sql {
    fn from(value: &str) -> Self {
        Sql::Text(value.into())
    }
}
impl From<i64> for Sql {
    fn from(value: i64) -> Self {
        Sql::Int(value)
    }
}
impl From<Vec<u8>> for Sql {
    fn from(value: Vec<u8>) -> Self {
        Sql::Blob(value)
    }
}

/// A synchronous SQLite connection, which both hosts have: rusqlite natively, `ctx.storage.sql` in a
/// Durable Object. The same shape as a host database port, with floats and blobs.
pub trait Db {
    /// Runs one statement; returns how many rows it changed, where the host knows.
    fn exec(&mut self, sql: &str, params: &[Sql]) -> Result<u64>;
    fn query(&mut self, sql: &str, params: &[Sql]) -> Result<Vec<Vec<Sql>>>;
    /// The first column of the first row when it is a BLOB. A host whose rows cross a boundary as text
    /// (the Durable Object's JSON) overrides this to pass the bytes as they are: vector segments are large.
    fn blob(&mut self, sql: &str, params: &[Sql]) -> Result<Option<Vec<u8>>> {
        let rows = self.query(sql, params)?;
        Ok(rows
            .into_iter()
            .next()
            .and_then(|r| r.into_iter().next())
            .and_then(|c| match c {
                Sql::Blob(b) => Some(b),
                _ => None,
            }))
    }
    /// Runs `work` so that all of it commits, or none of it does when it returns `Err`.
    fn transaction(&mut self, work: &mut dyn FnMut(&mut dyn Db) -> Result<()>) -> Result<()>;
}

/// What a text is embedded as. Instruction-tuned embedders (Qwen3-Embedding) embed a query with an
/// instruction and a document without one; the adapter decides how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Query,
    Document,
}

/// The embedding port. A host adapter calls a model; tests use `fake::FakeEmbedder` (feature `check`).
pub trait Embedder {
    /// The model's name, stored with the vectors: vectors of another model are never compared with them.
    fn model(&self) -> &str;
    /// One vector, at least [`store::Config::dim`] long (longer is truncated: Matryoshka models).
    fn embed(&mut self, text: &str, kind: Kind) -> Result<Vec<f32>>;
    /// Many vectors in one request where the model's API takes a list (OpenAI-compatible `/embeddings`, Workers AI), in the order of
    /// `texts`; the default asks one at a time. The reply has one vector per text, or the whole call fails.
    fn embed_batch(&mut self, texts: &[&str], kind: Kind) -> Result<Vec<Vec<f32>>> {
        texts.iter().map(|t| self.embed(t, kind)).collect()
    }
}

/// Packed vectors per segment row. 1,024 at 1024d is 1 MiB, under a Durable Object's 2 MB row.
pub const SEGMENT: i64 = 1024;
