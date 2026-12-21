# Changelog

## 0.5.0

- **Hooks.** Smriti keeps an ordered list of hooks that every operation passes through. A hook is one object with optional
  methods: `before` (allow, deny, or change the input and narrow the scope), `in_txn` (inside the write's own transaction; an
  error rolls the whole write back), `after` (remove notes or redact text; it can only narrow), `done` (react once the call is
  over) and `error`. The first deny stops the list and every hook that had allowed hears `done(NoEffect)`. Each hook says which
  operations it hears and whether a failure is fail-closed (the default) or fail-open. An empty list behaves exactly as before.
  See `docs/HOOKS.md`.
- **Authorizer port.** A subject on every note (`memory_remember` takes `subject`), a scope (`subjects`, `kinds`) applied inside
  the query before ranking and the result limit, and `scope`, `check`, `commit`, `settle` and a per-note filter for `memory_answer`.
  An authorizer is now a hook: `authorizer(a)` maps its calls onto `before`, `in_txn`, `after` and `done`, and `Access` with
  `handle_with` works as before. See `docs/AUTHORIZER.md`.
- **Example hooks:** `RedactWrites` (masks e-mail addresses and phone numbers before a note is stored), `NotifyOnRemember`
  (tells a webhook, after the call, that notes were remembered; never the text) and `AuditRows` (an audit row in the write's own
  transaction).
- **Cloudflare host:** `SMRITI_HOOKS`, a JSON list of remote hooks and authorizers (service binding or URL, `ops`, `failure`,
  `timeout_ms`, a token secret per entry). A remote hook gets POSTs to `/before`, `/after`, `/done` and `/error`; an entry with
  `"kind": "authorizer"` keeps `/scope`, `/check`, `/filter` and `/settle`. `SMRITI_AUTHORIZER` and `SMRITI_AUTHORIZER_URL`
  still work and mean a list of one. A remote hook cannot join the write's transaction (the wasm is synchronous and the
  transaction lives inside it); only a hook running in the same process can.
- **Local server:** `smriti serve` and `smriti stdio` take the same list with `--hooks FILE` or `SMRITI_HOOKS`: built-ins by name
  (`"redact"`, `"audit"`, `"notify:<url>"`) and remote hooks or authorizers by `url`, with the same JSON shapes as Cloudflare.
- **Examples and docs:** `examples/hooks/` has a logging hook (with a deny rule and e-mail masking), a small authorizer, a scenario
  script and `sample-run.md`, a real run on both hosts with its hook log. `docs/HOOKS.md` is the full reference, `docs/DESIGN.md`
  says where hooks sit in a call, and `docs/EXAMPLES.md` has runnable hook examples.
- The crates and the Worker package are version 0.5.0.
