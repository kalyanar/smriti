# Delete webhook

An optional notification: when notes are deleted, Smriti posts their names to a URL you configure, so another system (a search
index, a mirror, an audit log) can follow. With no URL configured nothing changes and nothing is read or written for it.

## Configuration

| | URL | Secret (optional) |
|---|---|---|
| Cloudflare Worker | variable `SMRITI_DELETE_WEBHOOK_URL` | secret `SMRITI_DELETE_WEBHOOK_SECRET` |
| Local server (`smriti serve`, `stdio`, `erase`) | environment `SMRITI_DELETE_WEBHOOK_URL` | environment `SMRITI_DELETE_WEBHOOK_SECRET` |

The unprefixed names `DELETE_WEBHOOK_URL` and `DELETE_WEBHOOK_SECRET` work too. The URL must start with `http://` or `https://`
(a Worker ignores any other value and logs it; the local server refuses to start). Without a secret the request is sent unsigned.
On the Worker: `npx wrangler secret put SMRITI_DELETE_WEBHOOK_SECRET`, and in `wrangler.toml` `[vars]` set the URL. Locally, export
the two variables before `smriti serve` (or put them in the service's environment file). They are read when the process starts.

Optional, Worker only: `SMRITI_DELETE_WEBHOOK_SERVICE` names a service binding in the Worker's environment. When it is set and the binding exists, the
request is delivered through that binding (same URL, body and signature) instead of the global fetch. Use it when the receiver is another
Worker on the same zone, which a plain fetch cannot reach. If the binding is missing, the normal fetch is used. The local server ignores it.

## What triggers it

Every call that deletes notes:

- `memory_forget` (one event; it names each stored version of the note that was forgotten, so a note with history lists each version),
- `memory_erase` (every note that was not already forgotten, at most 100,000, then the storage is destroyed),

A search or a read sends nothing, and neither does a remember (it always makes a new key, which nothing has read yet). A call that
fails, is refused, or is rolled back sends nothing. Smriti has no separate redact operation, so there is no `note.redacted` event.

### `note.updated`

`memory_update` with text that differs from the stored text sends one event, `"event": "note.updated"`, with the same body shape,
signature and delivery as `note.deleted` (one note, so one event per call). The note is named by the key that was replaced (the one
a reader had), and the body never holds the old or the new text. Saving identical text sends nothing. It is on whenever the URL is
set, and costs one extra row read (already made by the update) and no rows written on the success path; no table is added.

## The request

`POST <url>` with `content-type: application/json` and, when a secret is set, the header

```
X-Smriti-Signature: sha256=<hex HMAC-SHA256 of the raw body, key = the secret>
```

Body (at most 100 notes per event; a larger delete is several events, each with its own id):

```json
{ "id": "<unique event id>", "at": <unix seconds>, "event": "note.deleted", "notes": [{ "kind": "<kind>", "subject": "<subject>", "key": "<key>" }] }
```

`id` is 32 hex characters. `kind`, `subject` and `key` are exactly what `memory_search`, `memory_item` and `memory_export` show for
that note, and what a hook's `Target` (`kind`, `subject`, `id`) carries: `key` is the note's key, `subject` is the note's subject
(`me` when it was stored without one). The body holds no note text. Verify the signature over the raw bytes before parsing.

A 2xx reply means received. Anything else (or no reply within 10 seconds, or a redirect) is a failure.

## Delivery

At-least-once and best-effort. The delete never fails or waits because of the webhook, so a receiver must accept the same event
twice (a retry sends the same `id` and the same body) and may see events out of order.

- **Cloudflare Worker.** The send runs in `ctx.waitUntil` after the call has returned. An event gets one try and three retries
  (after 0.5 s, 2 s and 8 s). If it still fails, it is kept in the outbox and sent again on a later request; no alarm or timer is
  ever set for this, so an idle store costs nothing. The first request after the object wakes makes one read to learn whether
  anything is waiting; after that, requests do nothing unless an event is known to be waiting and its time has come (30 s after
  the failure, doubling to an hour). If one event uses up its tries, the rest of that batch goes straight to the outbox.
- **Local server.** One background thread does the same (the same tries, the same outbox in the SQLite file). It sleeps until there is
  something to send or the next retry is due, and it picks up an outbox left by an earlier run when the server starts. `smriti erase`
  and `smriti stdio` send what is queued before they exit.

### The outbox

Table `smr_webhook_outbox`, made on the first failed delivery; a store whose endpoint always answers never has it. It holds at most
1,000 events. When a new one does not fit, the oldest are deleted and counted: `status` returns `{waiting, dropped}` (the local
server prints it on exit, a Worker can read it with the `webhook_status` job). An erase destroys the store, outbox included,
and keeps only the events of that erase itself.

## Cost

| | rows written per event |
|---|---|
| endpoint answers (normal) | 0 |
| endpoint fails all four tries | 1 (the outbox row; plus the table, once, and the counter row when the bound is hit) |
| each later failed retry of that event | 1 (an update of its row) |
| the retry that finally succeeds | 1 (the row is deleted) |

Naming the notes costs reads only when a URL is set: one read per forgotten version, and for an erase one pass over the note keys. A failure keeps an event's size only (about 100 bytes per note). With no URL configured the code path is
a single flag check.

## Limits

- An erase reports at most 100,000 notes (1,000 full events, the outbox size); a larger store is erased all the same.
- An event waiting in the outbox names the subject of the deleted notes (never their text).
- At-least-once means duplicates are possible; ordering across events is not promised.
