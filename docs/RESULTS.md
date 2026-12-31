# Results

LoCoMo (facts first, 1,540 questions, against Mem0) is in [eval/locomo/](../eval/locomo/README.md). Below: LongMemEval, measured on version 0.4.

Measured numbers only, each with how it was measured. Nothing here is an estimate, and none of it is a claim about your data.
Question ids and scores are published; the LongMemEval data itself is not included.

## Setup (all runs below)

- Benchmark: LongMemEval-S (500 questions, 7 question types).
- Reader: `gpt-4o-mini-2024-07-18`. Judge: `gpt-4o-2024-08-06` with the benchmark's official judge prompt.
- Embeddings: `text-embedding-3-small` at 1024 dimensions. Brain off.
- Each question gets its own fresh store: the question's chat history is loaded, then the question is asked.
- Two ways of answering are measured:
  - **Search plus reader (B):** `memory_search` returns the top notes and the reader model answers from them.
  - **Cited answers (A-refuse):** `memory_answer`, Smriti's own answer tool. It must cite notes and refuses a number no note
    contains, so some questions come back as "not recorded" instead of a guess.

## LongMemEval-S, all 500 questions

Mean over runs of the percentage correct, ± the standard deviation across runs. Overall rows count a question a run did not
finish as wrong (denominator 500). Per-type rows use the questions that finished in every run (498 for B, 499 for A-refuse),
so they can differ from the overall row by a tenth of a point.

| Question type | n | B: search plus reader (3 runs) | A-refuse: `memory_answer` (2 runs) |
|---|---|---|---|
| single-session-user | 63-64 | 95.2 ± 0.0 | 91.4 ± 1.1 |
| single-session-assistant | 55-56 | 97.6 ± 1.0 | 87.3 ± 0.0 |
| single-session-preference | 30 | 46.7 ± 3.3 | 31.7 ± 7.1 |
| knowledge-update | 72 | 84.3 ± 0.8 | 80.6 ± 2.0 |
| temporal-reasoning | 127 | 61.9 ± 2.5 | 60.6 ± 0.0 |
| multi-session | 121 | 57.3 ± 1.7 | 39.3 ± 1.8 |
| abstention | 29-30 | 82.8 ± 6.0 | 73.3 ± 4.7 |
| **Overall** | 500 | **72.5 ± 0.6** (73.1, 72.9, 71.8 on the questions each run finished) | **64.2 ± 0.3** (64.4, 64.0) |

Notes:

- A-refuse had a third run that stopped early (355 of 500 questions); it is left out.
- On the questions it answers, A-refuse is checked: 22 to 28 percent of questions come back "not recorded" in a run. The same
  answers scored without the refusal rule (raw) are 66.4 percent; the refusal costs accuracy in exchange for never stating an
  unverified number.
- Latency per question, search plus reader: p50 1.5 s, p95 18 s. `memory_answer`: p50 2.0 s, p95 19 s (includes the model call
  and the reader's retries).

## 50-question pilot against Mem0 OSS

A stratified 50-question subset of LongMemEval-S (the same questions, conversations, reader and judge for every system). This is
a pilot, not the 500. With 50 questions, expect about ±5 points run to run.

| | Smriti (brain off) | Mem0 OSS |
|---|---|---|
| Accuracy, search plus reader | 80% | 66% (Mem0's own search plus the same reader) |
| Accuracy, `memory_answer` | 60% | n/a |
| Cost per question, ingest and answer, judge excluded | US$0.0029 | US$0.092 |
| Cost per question, judge included | US$0.0041 | US$0.093 |
| Time to load one conversation history, median | 32 s | 472 s |
| Store size per conversation history, median | 7.9 MB | 10.8 MB |

Size of what you run (decimal units, 21 Dec 2026): the release `smriti` binary is 3,821,392 bytes (3.8 MB); the Cloudflare upload from
`wrangler deploy --dry-run` is 1,017,308 bytes (smriti.wasm 717,004 and worker.js 300,304), 348,206 bytes (348 KB) with each file gzipped at level 9.

Mem0 calls a model on every note it adds, which is where its cost comes from. Smriti with the brain off calls a model only to
embed notes and to answer.

## Household medicine test (synthetic, live Workers AI)

A synthetic chat of 40 messages (medicine facts, advice, stories and small talk, two planted contradictions and one dated dose
update) loaded with the brain on and Workers AI models, then queried. Synthetic data only; no real person's messages.

| Check | Result |
|---|---|
| Facts extracted | 28 |
| Fact precision / recall against the planted facts | 1.0 / 1.0 |
| Facts taken from advice, story or small talk | 0 |
| Contradictions found, of 2 planted | 2 of 2 (precision 1.0, 0 false alarms) |
| Old dose ended and new dose current after an update | yes, yes |
| Questions answered correctly | 6 of 6 |
| Wrong doses stated | 0 |
| Time for the brain to settle after the import | 57 s |

## Idle

An idle store makes 0 model calls, 0 wake-ups and uses no CPU: there is no timer and no Durable Object alarm unless work is
queued. `proofs/parity.sh` runs a 12-second idle check on both hosts.

## Cost per answer

With the brain off: about US$0.003 per question measured across ingest, retrieval and the reader on the pilot (above),
excluding the judge, which is only needed to score a benchmark.

## How to reproduce

1. Get LongMemEval-S (`longmemeval_s_cleaned.json`) from its authors; it is not in this repository.
2. Start a store with the embedding and chat models set (`SMRITI_EMBED_*`, `SMRITI_CHAT_*`, `SMRITI_BRAIN=off`), one store per
   question.
3. Load each question's sessions with `memory_import_chat` or `memory_remember`, wait for indexing, then ask the question
   with `memory_search` plus your reader prompt (B) and with `memory_answer` (A-refuse).
4. Score the answers with the official LongMemEval judge prompt and `gpt-4o-2024-08-06`.
5. Repeat for at least three runs and report the mean and standard deviation per type, as above.

The harness we used is not part of this repository yet; the tools it calls are the public MCP tools listed in the README, and
`proofs/answer_bench.py`, `proofs/ingest_bench.py` and `proofs/answer_latency.py` show the calling pattern.
