//! Recall plans: how a text search runs for a question of a known type, and how a cross-encoder's scores
//! reorder the fused candidates. The two models are host adapters (a question-type head and a reranker, both
//! behind a loopback HTTP server); this module only maps their outputs to search settings and to an order, so
//! every host ranks the same way. Facts stay in the store: nothing here holds or learns content.
//!
//! - **Which component decides.** The question type comes from a trained head (an encoder with a linear readout
//!   over [`QuestionType::ALL`], temperature-calibrated softmax). The type picks a [`Plan`] from [`TABLE`]:
//!   fusion weights and whether, and over how many fused notes, the reranker runs. The table is fixed; it was
//!   chosen by two-fold cross-fitting on LongMemEval-S (an offline script),
//!   so the numbers reported for it are held-out.
//! - **Fail open.** No head, a low-confidence type, or no reranker: the plan falls back to [`Plan::hybrid`]'s
//!   settings (today's ranking) or keeps its fusion without reranking. A reranker reply of the wrong length is
//!   ignored. Nothing here can make recall worse than the plain hybrid search when the models are absent.
//! - **Abstention is not a type.** Whether the store holds an answer at all cannot be read from the question
//!   alone; it is a property of the candidates (the reranker's best score), so it is left to the caller.
use crate::store::Config;
use alloc::vec::Vec;

/// LongMemEval's question types, the head's labels in its output order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QuestionType {
    /// A fact the person stated in one conversation.
    SingleSessionUser,
    /// Something the assistant said in one conversation.
    SingleSessionAssistant,
    /// A request whose good answer uses a remembered preference.
    SingleSessionPreference,
    /// Counting, totals or comparisons across conversations.
    MultiSession,
    /// Dates, durations and order of events.
    TemporalReasoning,
    /// The current value of a fact that changed.
    KnowledgeUpdate,
}

impl QuestionType {
    pub const ALL: [QuestionType; 6] = [
        QuestionType::SingleSessionUser,
        QuestionType::SingleSessionAssistant,
        QuestionType::SingleSessionPreference,
        QuestionType::MultiSession,
        QuestionType::TemporalReasoning,
        QuestionType::KnowledgeUpdate,
    ];
    pub fn name(self) -> &'static str {
        match self {
            QuestionType::SingleSessionUser => "single-session-user",
            QuestionType::SingleSessionAssistant => "single-session-assistant",
            QuestionType::SingleSessionPreference => "single-session-preference",
            QuestionType::MultiSession => "multi-session",
            QuestionType::TemporalReasoning => "temporal-reasoning",
            QuestionType::KnowledgeUpdate => "knowledge-update",
        }
    }
    pub fn parse(name: &str) -> Option<QuestionType> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }
    fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
}

/// How the reranker reorders the fused candidates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rerank {
    /// Fused notes the reranker scores (best first); the rest keep their fused order after them.
    pub pool: usize,
    /// `Some(w)`: order the pool by reciprocal rank fusion of the fused rank (weight 1) and the reranker's rank
    /// (weight `w`), constant [`RERANK_RRF_C`]. `None`: by the reranker's score alone.
    pub weight: Option<f64>,
}

/// A search plan: fusion weights and the reranker step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// The type this plan was picked for (`None`: the default plan).
    pub qtype: Option<QuestionType>,
    pub w_keyword: f64,
    pub w_vector: f64,
    pub rerank: Option<Rerank>,
}

/// RRF constant of the rerank blend (Smriti's fusion constant).
pub const RERANK_RRF_C: f64 = 10.0;
/// Below this head probability the question gets [`DEFAULT`], not its type's plan.
pub const MIN_CONFIDENCE: f64 = 0.5;
/// Characters of a note the reranker sees (the hub's embedder cut; about 512 tokens).
pub const RERANK_MAX_CHARS: usize = 2_000;

const HYBRID: Plan = Plan {
    qtype: None,
    w_keyword: 1.0,
    w_vector: 2.0,
    rerank: None,
};

/// The plan for an unclassified or low-confidence question, and the base of every row of [`TABLE`].
pub const DEFAULT: Plan = Plan {
    rerank: Some(Rerank {
        pool: 20,
        weight: Some(2.0),
    }),
    ..HYBRID
};

const fn rr(pool: usize, weight: Option<f64>) -> Option<Rerank> {
    Some(Rerank { pool, weight })
}

/// One plan per [`QuestionType::ALL`] entry: plan_cv.py's "+both" rule (per type, a fusion setting and a
/// reranker step; a type leaves [`DEFAULT`] only when that wins one more question of its type, or as many for
/// less work) refit on all 470 LongMemEval-S questions. Its cross-fitted score is the one reported (447 of 470
/// against 440 for the hybrid); the rows differed between the two folds, so only the reranker step itself and
/// skipping it for the two single-session types the hybrid already gets right are stable findings.
pub const TABLE: [Plan; 6] = [
    // single-session-user
    Plan {
        w_vector: 1.0,
        rerank: rr(30, None),
        ..DEFAULT
    },
    // single-session-assistant: no reranker (both folds)
    HYBRID,
    // single-session-preference: no reranker (both folds)
    HYBRID,
    // multi-session
    Plan {
        rerank: rr(10, None),
        ..DEFAULT
    },
    // temporal-reasoning
    Plan {
        rerank: rr(20, Some(1.0)),
        ..DEFAULT
    },
    // knowledge-update
    Plan {
        rerank: rr(30, Some(2.0)),
        ..DEFAULT
    },
];

impl Plan {
    /// Today's ranking: Smriti's default fusion, no reranker.
    pub const fn hybrid() -> Plan {
        HYBRID
    }
    /// `base` with this plan's fusion weights.
    pub fn config(&self, base: &Config) -> Config {
        let mut c = base.clone();
        c.w_keyword = self.w_keyword;
        c.w_vector = self.w_vector;
        c
    }
    /// How many fused notes to fetch for `k` results.
    pub fn fetch(&self, k: usize) -> usize {
        self.rerank.map_or(k, |r| r.pool.max(k))
    }
    /// This plan without its reranker step (the reranker is not reachable).
    pub fn without_rerank(mut self) -> Plan {
        self.rerank = None;
        self
    }
}

/// The plan for a question. `probs`: the head's probability per label (any order, unknown labels ignored);
/// `None` when there is no head or it failed. `rerank_ready`: a reranker is configured.
pub fn plan_for(probs: Option<&[(&str, f64)]>, rerank_ready: bool) -> Plan {
    plan_from(&TABLE, &DEFAULT, probs, rerank_ready)
}

/// [`plan_for`] over a caller's table (an experiment's cross-fitted table, a test's).
pub fn plan_from(
    table: &[Plan; 6],
    default: &Plan,
    probs: Option<&[(&str, f64)]>,
    rerank_ready: bool,
) -> Plan {
    let top = probs.and_then(|ps| {
        ps.iter()
            .filter_map(|(name, p)| QuestionType::parse(name).map(|t| (t, *p)))
            .filter(|(_, p)| p.is_finite())
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(core::cmp::Ordering::Equal))
    });
    let plan = match top {
        Some((t, p)) if p >= MIN_CONFIDENCE => Plan {
            qtype: Some(t),
            ..table[t.index()]
        },
        _ => *default,
    };
    if rerank_ready {
        plan
    } else {
        plan.without_rerank()
    }
}

/// The new order of a pool of `scores.len()` fused candidates (index 0 best fused), best first.
pub fn reorder(scores: &[f64], weight: Option<f64>) -> Vec<usize> {
    let n = scores.len();
    let mut by_score: Vec<usize> = (0..n).collect();
    // Higher score first; ties (and NaN) keep the fused order.
    by_score.sort_by(|&a, &b| {
        scores[b]
            .partial_cmp(&scores[a])
            .unwrap_or(core::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });
    let Some(w) = weight else {
        return by_score;
    };
    let mut rr_rank = alloc::vec![0usize; n];
    for (r, &i) in by_score.iter().enumerate() {
        rr_rank[i] = r + 1;
    }
    let blend = |i: usize| 1.0 / (RERANK_RRF_C + (i + 1) as f64) + w / (RERANK_RRF_C + rr_rank[i] as f64);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| {
        blend(b)
            .partial_cmp(&blend(a))
            .unwrap_or(core::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });
    order
}

/// `items` (fused order) with their first `scores.len()` reordered by the reranker; the rest follow unchanged.
/// A score list longer than `items` is a bad reply: `items` come back as they were.
pub fn apply<T>(items: Vec<T>, scores: &[f64], weight: Option<f64>) -> Vec<T> {
    if scores.len() > items.len() || scores.is_empty() {
        return items;
    }
    let order = reorder(scores, weight);
    let mut slots: Vec<Option<T>> = items.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(slots.len());
    for i in order {
        if let Some(x) = slots[i].take() {
            out.push(x);
        }
    }
    out.extend(slots.into_iter().flatten());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_head_or_low_confidence_gives_the_default_and_no_reranker_drops_the_step() {
        assert_eq!(plan_for(None, true), DEFAULT);
        let unsure = [("multi-session", 0.4), ("temporal-reasoning", 0.35)];
        assert_eq!(plan_for(Some(&unsure), true), DEFAULT);
        assert_eq!(plan_for(None, false).rerank, None);
        assert_eq!(plan_for(None, false).w_vector, DEFAULT.w_vector);
        let junk = [("no-such-type", 0.99)];
        assert_eq!(plan_for(Some(&junk), true), DEFAULT);
    }

    #[test]
    fn a_confident_type_picks_its_row() {
        let mut table = [Plan::hybrid(); 6];
        table[3] = Plan {
            w_vector: 4.0,
            ..Plan::hybrid()
        };
        let p = [("single-session-user", 0.1), ("multi-session", 0.8)];
        let plan = plan_from(&table, &DEFAULT, Some(&p), true);
        assert_eq!(plan.qtype, Some(QuestionType::MultiSession));
        assert_eq!(plan.w_vector, 4.0);
        assert_eq!(plan.rerank, None);
        assert_eq!(plan.config(&Config::default()).w_vector, 4.0);
        for t in QuestionType::ALL {
            assert_eq!(QuestionType::parse(t.name()), Some(t));
        }
        assert_eq!(TABLE.len(), QuestionType::ALL.len());
        // The shipped table: the two single-session types the hybrid already answers skip the reranker.
        let assistant = [("single-session-assistant", 0.9)];
        assert_eq!(plan_for(Some(&assistant), true).rerank, None);
        let multi = [("multi-session", 0.9)];
        assert_eq!(plan_for(Some(&multi), true).rerank.map(|r| r.pool), Some(10));
        assert_eq!(plan_for(Some(&multi), true).qtype, Some(QuestionType::MultiSession));
    }

    #[test]
    fn reranking_reorders_the_pool_only_and_a_bad_reply_changes_nothing() {
        let items = alloc::vec!["a", "b", "c", "d"];
        assert_eq!(apply(items.clone(), &[0.1, 0.9, 0.5], None), ["b", "c", "a", "d"]);
        // Blended with weight 1, the fused rank still counts: a strong first stays near the top.
        let blended = apply(items.clone(), &[0.5, 0.9, 0.1], Some(1.0));
        assert_eq!(blended[0], "a");
        assert_eq!(blended[3], "d");
        assert_eq!(apply(items.clone(), &[], None), items);
        assert_eq!(apply(items.clone(), &[1.0; 5], None), items);
        assert_eq!(apply(items.clone(), &[f64::NAN, 0.2], None).len(), 4);
        assert_eq!(DEFAULT.fetch(5), 20);
        assert_eq!(Plan::hybrid().fetch(5), 5);
    }
}
