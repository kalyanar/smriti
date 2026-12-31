# LoCoMo: Smriti and Mem0, 1,540 questions

Our own run, not an official leaderboard. The table and its caveats are in the [main README](../../README.md#results-locomo-1540-questions).

**The runs date from 25 to 30 December 2026, on builds before 0.7.0 and development builds of it. 0.7.x adds features after these runs and was
not re-benchmarked.** The main README quotes the two `690` rows against `mem0-top10`; the other rows give both systems a larger read.

## Data

[LoCoMo](https://github.com/snap-research/locomo) (Maharana et al., 2024), `locomo10.json`, licence **CC BY-NC 4.0** (non-commercial use, with
attribution). It is not in this repository: `download.py` fetches it at a pinned commit and checks its SHA-256. The result files hold question
positions, verdicts and sizes only, no dataset text.

Questions: categories 1 (multi-hop), 2 (temporal), 3 (open-domain), 4 (single-hop); category 5 (adversarial) is left out. `(conv, i)` in the
results is the conversation's `sample_id` and the position among those questions.

## Models and settings

| Role | Smriti | Mem0 |
|---|---|---|
| Fact extraction | `claude-haiku-5-5`, the brain | `claude-haiku-5-5`, `mem0ai` 2.2.1 |
| Embeddings | `@cf/qwen/qwen3-embedding-0.6b` on Workers AI | `Qwen/Qwen3-Embedding-0.6B`, local CPU (`embed_server.py`) |
| Reader and judge | `claude-haiku-5-5`, prompts in `common.py` | the same |
| Ingest | `memory_import_chat` (dated chat export, `me` = first speaker), `SMRITI_INDEX_UNIT=round` | one `add` per session; both speakers as `user` with a name prefix; a prompt giving the session's date |
| Retrieval | `memory_search`, `read=auto`, `limit` 5, `today` = day after the last session | `search`, `top_k` |

No sampling settings are sent (the model refuses them) and thinking is off.

| Arm (result file) | Command | All |
|---|---|---|
| `smriti-auto` | `smriti_arm.py run smriti-auto SMRITI_LIST_SHARE=0` | 74.4 |
| `smriti-diverse` | `smriti_arm.py run smriti-diverse SMRITI_ALIKE_COSINE=90 SMRITI_ALIKE_WORDS=60` | 75.5 |
| `mem0-top18` | `mem0_arm.py run mem0-top18 18` | 74.2 |
| `mem0-top10` | `mem0_arm.py run mem0-top10 10` | 72.5 (a `claude-sonnet-5-5` judge on the same answers: 75.1) |
| `smriti-690-a` | stage C build (25 Dec), smaller fact budget (about 690 reader tokens) | 73.2 |
| `smriti-690-b` | stage E build (25 Dec), smaller fact budget (about 690 reader tokens) | 71.8 |
| not published | `smriti_arm.py run smriti-default` (the shipped defaults) | no full run |

## Step by step

You need Rust, Python 3.10+, an Anthropic API key, and a Cloudflare account id and API token with Workers AI (for Smriti's embeddings).
Budget a few US dollars of model calls for one Smriti arm and one Mem0 arm (not measured for 0.7.1). Mem0's local embedder downloads about 1.2 GB and runs on the CPU.

```sh
cargo build --release -p smriti-server                 # in the repository root
cd eval/locomo
python3 -m venv .venv && . .venv/bin/activate
pip install -r requirements.txt && python -m spacy download en_core_web_sm
python download.py

export ANTHROPIC_API_KEY=... CF_ACCOUNT_ID=... CF_API_TOKEN=...
python proxy.py --stop 3 &                             # meters every model call into out/spend.jsonl; stops at US$3

python smriti_arm.py build                             # 10 stores, facts extracted
python smriti_arm.py run smriti-auto SMRITI_LIST_SHARE=0

kill %1; python embed_server.py 18994 &                # Mem0 embeds locally
EMBEDDINGS=http://127.0.0.1:18994 python proxy.py --stop 3 &
python mem0_arm.py build
python mem0_arm.py run mem0-top18 18
python mem0_arm.py run mem0-top10 10                   # the Mem0 column of the main README

python report.py --own smriti-auto mem0-top18          # your run
python report.py                                       # the published one, from results/
```

Runs resume where they stopped. Delete `out/<arm>/` to run an arm again.

## Reproducing the headline comparison

The Mem0 column of the main README is `mem0_arm.py run mem0-top10 10`. The Smriti column came from two builds before 0.7.0 that read a
1,450-character fact budget. The closest run with this release is `python smriti_arm.py run smriti-690 SMRITI_FACT_BUDGET=1450`
(with the Smriti proxy and stores from the steps above). It has not been run on the full set.

## Cost and tokens

`results/cost.json` has calls, tokens and US$ per part. Each result line has `reader_prompt_tokens` (as the API counted them; not in the two `690` files), `memory_chars`
(what was retrieved) and `memories`.

## What was checked, and what was not

- The two `690` rows cannot be re-run from this repository: they are development builds. Their verdicts are published as measured.
- The published Smriti stores were built by an earlier development build. Retrieval with this release on those same stores returns the
  identical memories for all 1,540 questions, for both full Smriti rows. The stores themselves are not published.
- Extraction with this release has not been re-run on the full set, so freshly built stores will hold somewhat different facts.
- These scripts are a cleaned-up copy of the ones used (same prompts, same settings). They were run end to end against a stand-in for the
  model services, not again against the paid ones.
