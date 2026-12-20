# The brain

The brain is the part of Smriti that reads your notes and builds a derived view of them: facts, profiles, contradictions
and pages. It is optional. With it off (`SMRITI_BRAIN=off`, or `./deploy.sh --no-brain`) you still have search and cited
answers; nothing derived is built.

## What it builds

- **Facts.** A model reads a note and lists what it states ("Asha moved to Pune in March"). Each fact keeps a cite to
  the note it came from and the date it became true, when the note says one.
- **Profiles and pages.** One page per person (and topic) found in your notes: a short compiled summary above the line,
  a dated timeline below it. Every sentence on a page cites its notes. Pages are regenerated from facts; they are a
  view, never the source.
- **Contradictions.** When two notes disagree ("lives in Pune" and "lives in Delhi"), the brain records an open
  contradiction instead of choosing silently. `memory_facts` lists them; `memory_resolve` lets you say which side stands.
- **"No longer current".** When a fact has ended (a later dated change, or the losing side of a resolved contradiction),
  `memory_answer` marks the note `(no longer current)` so an answer does not offer old state as the present.

## What runs without a model

Triage, people-by-name, entity counts and the pages' skeleton are rules and templates, so the same notes give the same
bytes on the laptop and in the cloud. Only facts, takes and contradictions call a model, and only after a write.

## Cost and idle behaviour

The cycle runs in the background after a write: a thread locally, a Durable Object alarm in the cloud, set only while work
is queued. An idle store makes no model calls and sets no timer. The brain can use a different (cheaper) model than the
answer role: `SMRITI_BRAIN_URL` / `_MODEL` / `_KEY`; unset means it uses the chat role.

## Honest answers

`memory_answer` calls the chat model over the best notes, then checks the result: it must name the notes it rests on, and
it may not state a number that no note contains. A reply that fails the check is refused (`recorded:false`), not guessed.

## Erase

Every derived table is listed in one census (`crates/memory/src/brain/census.rs`), and a test fails if a table is added
without saying how it is erased. `memory_forget` removes a note and its history; `memory_erase` removes the whole store.
