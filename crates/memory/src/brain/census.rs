//! The derived-data census (the brain notes 6): every table the brain derives, the column that names whose it is, and how
//! the subject's erase clears it. Design: a derived table cannot be added
//! without saying how it is erased, and a test (`tests/brain.rs`) fails when [`super::SCHEMA`] has a table that is not
//! here. An extension's erase walks [`TABLES`] and adds its own tables.

/// One derived table: its name, the column holding the subject's node, and how an erase clears it.
pub struct Entry {
    pub table: &'static str,
    pub subject: &'static str,
    pub erase: &'static str,
}

/// Every derived table of the brain, today.
pub const TABLES: [Entry; 18] = [
    Entry { table: "smr_lens", subject: "subject", erase: "rows of the subject deleted" },
    Entry { table: "smr_page", subject: "subject", erase: "rows of the subject deleted" },
    Entry { table: "smr_claim", subject: "subject", erase: "rows of the subject deleted" },
    Entry { table: "smr_alias", subject: "subject", erase: "rows of the subject deleted" },
    Entry { table: "smr_triage", subject: "subject", erase: "rows of the subject deleted" },
    Entry { table: "smr_entity", subject: "subject", erase: "rows of the subject deleted" },
    Entry { table: "smr_cycle", subject: "subject", erase: "rows of the subject deleted" },
    Entry { table: "smr_enrich_job", subject: "subject", erase: "rows of the subject deleted" },
    Entry { table: "smr_xlit", subject: "subject", erase: "rows of the subject deleted, and markers of names no alias still has (`xlit::prune`)" },
    Entry { table: "smr_fact", subject: "subject", erase: "rows of the subject deleted, and facts attributed to the erased person elsewhere" },
    Entry { table: "smr_fact_vec", subject: "subject", erase: "rows of the subject deleted (a fact deleted alone has its slot zeroed)" },
    Entry { table: "smr_fact_name", subject: "subject", erase: "rows of the subject deleted (a fact deleted alone has its rows deleted)" },
    Entry { table: "smr_take", subject: "subject", erase: "rows of the subject deleted, and takes held by the erased person elsewhere" },
    Entry { table: "smr_contradiction", subject: "subject", erase: "rows of the subject deleted" },
    Entry { table: "smr_merge", subject: "subject", erase: "rows of the subject deleted, and rows whose person or subject matter is the erased person elsewhere" },
    Entry { table: "smr_withdrawn", subject: "subject", erase: "rows of the subject deleted (hashes only, never text)" },
    Entry { table: "smr_judge_cache", subject: "subject", erase: "rows of the subject deleted" },
    Entry { table: "smr_judge_family", subject: "subject", erase: "rows of the subject deleted (a claim with its numbers blanked, never more)" },
];

/// Every derived table registered: the brain's own, then the extension's.
pub fn all() -> alloc::vec::Vec<&'static Entry> {
    TABLES.iter().chain(crate::domain::get().census().iter()).collect()
}

/// Whether `table` is registered.
pub fn has(table: &str) -> bool {
    all().iter().any(|e| e.table == table)
}
