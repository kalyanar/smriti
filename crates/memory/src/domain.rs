//! Extension hooks (feature `brain`). The brain is generic: notes, events, people, facts, takes, contradictions, pages. A
//! build that adds a domain on top (its own tables, entity kinds, cite kinds, profile parts, proposals to confirm) implements
//! [`Domain`] and installs it once at start-up with [`install`]. Every method has a default that does nothing, so with no
//! extension installed the brain behaves as the generic brain: the hooks add, they never replace.
//!
//! The registry is one pointer set once, read everywhere; nothing here has a clock, IO or a lock.
use crate::brain::enrich::Names;
use crate::brain::page::ClaimIn;
use crate::brain::profile::{Ent, Waiting};
use crate::{Db, Result};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use once_cell::race::OnceBox;

/// A cited row as the claim checks read it: `(text, sender title, at_ms, holder)`.
pub type CiteText = (String, String, Option<i64>, String);

/// A name the extension wants the alias book to know: `text` stands for `target` (`person:..`, `skill:..`, ...).
pub struct AliasSeed {
    pub text: String,
    pub target: String,
    /// One of the `brain::alias::FROM_*` sources, or the extension's own word.
    pub source: &'static str,
    /// Also write the transliterated reading of the name (people and phrases, not single words).
    pub both: bool,
}

/// A name found in a message by a person: `sender` (`person:<id>`) named `target` in the message `cite`.
pub struct Mention {
    pub sender: String,
    pub target: String,
    pub cite: String,
    pub at_ms: i64,
    pub section: String,
}

/// What an extension adds to the brain. All methods default to nothing.
#[allow(unused_variables)]
pub trait Domain: Sync {
    /// The entity kind (and page slug) of the store's own subject; `subject` unless the extension keeps another word.
    fn subject_kind(&self) -> &'static str {
        "subject"
    }
    /// The model prompt for a unit (`facts`, `takes`, `judge`) of a store that is not the owner's own; `None` keeps the core's.
    fn prompt(&self, unit: &str, subject: &str) -> Option<&'static str> {
        None
    }
    /// Who confirms a proposal in this store's words (`you` for a person's own store).
    fn confirmer(&self, subject: &str) -> &'static str {
        "you"
    }
    /// Extra `CREATE TABLE` / `CREATE INDEX` statements run by `brain::create`.
    fn schema(&self) -> &'static [&'static str] {
        &[]
    }
    /// Derived tables the erase census must know besides the brain's own.
    fn census(&self) -> &'static [crate::brain::census::Entry] {
        &[]
    }
    /// Columns added to the extension's tables after older stores had them (idempotent; run by `brain::migrate`).
    fn migrate(&self, db: &mut dyn Db) -> Result<()> {
        Ok(())
    }
    /// Entity kinds, besides `person`, that stand for a person (their titles are names the checks accept).
    fn person_kinds(&self) -> &'static [&'static str] {
        &[]
    }
    /// Whether a cite of a kind the brain does not know still resolves; `None` when the kind is not the extension's.
    fn cite_resolves(&self, db: &mut dyn Db, kind: &str, key: &str) -> Result<Option<bool>> {
        Ok(None)
    }
    /// The words and source text of a cite of a kind the brain does not know: `(text, sender title, at_ms, holder)`.
    fn cite_text(&self, db: &mut dyn Db, kind: &str, key: &str) -> Result<Option<CiteText>> {
        Ok(None)
    }
    /// Names to put in the alias book on every cycle's first step.
    fn alias_seeds(&self, db: &mut dyn Db, subject: &str, now_ms: i64) -> Result<Vec<AliasSeed>> {
        Ok(Vec::new())
    }
    /// The entity kind of a person node (`None`: the generic `person`).
    fn person_kind(&self, db: &mut dyn Db, subject: &str, node: &str) -> Option<&'static str> {
        None
    }
    /// The role the extension records for a person node (`speech_therapist`, `teacher`, ...): shown on the pages.
    fn person_role(&self, db: &mut dyn Db, subject: &str, node: &str) -> Option<String> {
        None
    }
    /// `(slug, kind, title)` of a target that is not a person (`skill:..`), or `None` when it is not an entity.
    fn entity_for(&self, target: &str) -> Option<(String, String, String)> {
        None
    }
    /// Names that people used for targets, once per entities step (for proposals the extension makes).
    fn mentions(&self, db: &mut dyn Db, subject: &str, found: &[Mention], now_ms: i64) -> Result<()> {
        Ok(())
    }
    /// The triage is read again from the first message.
    fn retriage(&self, db: &mut dyn Db, subject: &str) -> Result<()> {
        Ok(())
    }
    /// A node id was rewritten (`person:old` to `person:new`) by an upgrade.
    fn renamed(&self, db: &mut dyn Db, from: &str, to: &str) -> Result<()> {
        Ok(())
    }
    /// What the extension's graph phase reads, as text, appended to the generic fingerprint.
    fn graph_fingerprint(&self, db: &mut dyn Db, subject: &str) -> Result<String> {
        Ok(String::new())
    }
    /// The extension's part of the graph phase (runs beside the typed contradiction pass).
    fn graph_step(&self, db: &mut dyn Db, names: &Names, now_ms: i64) -> Result<()> {
        Ok(())
    }
    /// Entity kinds the extension builds profiles for, besides `person` and the subject's own.
    fn profile_kinds(&self) -> &'static [&'static str] {
        &[]
    }
    /// What a profile of this kind reads, as text, appended to the generic fingerprint.
    fn profile_fingerprint(&self, db: &mut dyn Db, subject: &str, kind: &str, target: &str) -> Result<String> {
        Ok(String::new())
    }
    /// The claims of a profile of one of [`Domain::profile_kinds`] (`None`: not the extension's kind).
    fn profile_claims(&self, db: &mut dyn Db, names: &Names, e: &Ent) -> Result<Option<Vec<ClaimIn>>> {
        Ok(None)
    }
    /// Claims added to the subject's own profile after the generic ones.
    fn subject_claims(&self, db: &mut dyn Db, names: &Names, e: &Ent) -> Result<Vec<ClaimIn>> {
        Ok(Vec::new())
    }
    /// Sections whose unconfirmed facts a profile does not list (they wait for the owner's yes first).
    fn sensitive_sections(&self) -> &'static [&'static str] {
        &[]
    }
    /// Nouns that name a scheduled occasion (`session`, `class`, ...) for the typed reader, besides the core's.
    fn session_words(&self) -> &'static [&'static str] {
        &[]
    }
    /// Page section of a profile of an extension kind.
    fn profile_section(&self, kind: &str) -> Option<&'static str> {
        None
    }
    /// Things waiting for the owner's yes or no that the extension proposes (at most `limit`).
    fn waiting(&self, db: &mut dyn Db, names: &Names, limit: i64) -> Result<Vec<Waiting>> {
        Ok(Vec::new())
    }
    /// A decision on a waiting item that is the extension's (`None`: not its id).
    fn decide(&self, db: &mut dyn Db, subject: &str, id: &str, accept: bool, by: &str, now_ms: i64) -> Result<Option<bool>> {
        Ok(None)
    }
    /// Words the name check treats as common words, not names, besides the core's.
    fn stop_words(&self) -> &'static [&'static str] {
        &[]
    }
    /// Whether the whole message refers the reader to someone qualified (so a refusal that names a figure is the answer, not advice).
    fn refers(&self, text: &str) -> bool {
        false
    }
    /// A wording rule over one sentence of a plain message: `(code, message)` of the rule it breaks. `cited` are the names the
    /// turn's results carry under a `medicine` key.
    fn wording(&self, text: &str, cited: &[String], refers: bool) -> Option<(&'static str, &'static str)> {
        None
    }
}

struct Nothing;
impl Domain for Nothing {}
static NOTHING: Nothing = Nothing;

static SLOT: OnceBox<&'static dyn Domain> = OnceBox::new();

/// Installs the extension. Call once at start-up; later calls are ignored (the same extension, in practice).
pub fn install(d: &'static dyn Domain) {
    let _ = SLOT.set(Box::new(d));
}

/// The installed extension, or one that does nothing.
pub fn get() -> &'static dyn Domain {
    SLOT.get().copied().unwrap_or(&NOTHING)
}

/// `'person'` and the extension's person kinds, quoted, for an `IN (...)` list.
pub fn person_kinds_sql() -> String {
    let mut out = String::from("'person'");
    for k in get().person_kinds() {
        out.push_str(", '");
        out.push_str(k);
        out.push('\'');
    }
    out
}

/// The entity kind of the store's own subject.
pub fn subject_kind() -> &'static str {
    get().subject_kind()
}
