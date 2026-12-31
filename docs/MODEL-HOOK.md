# Model call hook

A host may rewrite what Smriti is about to send to a model, and rewrite the reply before Smriti reads it: to redact, to
replace words and put them back, to add a fixed preamble, to count. Smriti ships no hook. With none installed every call goes
out and comes back unchanged.

This is separate from [the tool hooks](HOOKS.md), which act on the calls made to Smriti; this one acts on the calls Smriti makes.

## The contract

| Role | Request given to the hook | Reply given back to the hook |
|---|---|---|
| `chat` (answers, and the brain reading notes into facts) | the OpenAI-style message list | the reply text |
| `embed` (notes, facts, questions) | a list of texts | none |
| `rerank` | `{query, texts}` | none |

- `before_model` returns the request to send and a context of its own; `after_model` gets the reply and that context. What Smriti
  stores and checks is what `after_model` returns, so a replacement must be undone there.
- The shape must stay: the same number of texts for `embed` and `rerank`.
- It fails closed: when `before_model` fails nothing is sent, and the call counts as a failed model call (search falls back to
  keywords, the brain tries again later).
- Vectors are made from what was sent. If the rewrite of a text changes, or a hook is added to a store that already has vectors,
  search compares unlike texts until they are embedded again (`smriti reembed`).

## Native

Implement `smriti_mcp::model_hook::ModelHook` and call `smriti_mcp::model_hook::install(&MY_HOOK)` once before any model call.
The model roles of `smriti-server` pass through the installed hook. A program that makes its own model calls (for example for
the messages `brain_asks` returns) sends them through `model_hook::chat`, `embed` and `rerank`:

```rust
let reply = model_hook::chat(model_hook::installed(), &messages, |m| my_model(m))?;
brain_answer(db, now_ms, model, Some(&reply))?;
```

## Cloudflare

Your own entry module installs the hook and re-exports the Worker; point `main` in `wrangler.toml` at it. See
[hosts/cloudflare/model-hook.mjs](../hosts/cloudflare/model-hook.mjs). `beforeModel` also gets `env` and the Durable Object's
`storage`, and both methods may be async.
