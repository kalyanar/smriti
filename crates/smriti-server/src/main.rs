//! `smriti`: Smriti as one local program (docs/SPEC-DEPLOY.md 1). The tools are `smriti-mcp`'s, the same code the
//! Cloudflare object runs; this file is the SQLite file, the two transports and the sign-in.
use smriti_server::hookcfg;
mod models;
mod webhook;
use models::{HttpChat, HttpEmbed, Role};
use smriti_memory::native::Native;
use sha2::{Digest, Sha256};
use smriti_mcp::access::Access;
use smriti_mcp::hooks::Chain;
use smriti_mcp::{Env, Models, Scopes, handle, handle_hooked};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const MAX_BODY: u64 = 256 * 1024;
const USAGE: &str = "smriti: your own memory store, one local program\n\n\
usage:\n  smriti serve  [--db FILE] [--addr 127.0.0.1:8787] [--allow-remote] [--ollama] [--hooks FILE] [--principal NAME] [--client-header NAME]   MCP over HTTP at /mcp (bearer token); --ollama: models from a local Ollama\n  \
smriti stdio  [--db FILE] [--hooks FILE] [--principal NAME]                          MCP over stdin/stdout (no token)\n  \
smriti export [--db FILE]                                            every note as JSON lines on stdout\n  \
smriti import FILE [--db FILE] [--chat NAME] [--day-first|--month-first]   add a WhatsApp .txt export or a `smriti export` .jsonl file; repeating it adds nothing\n  \
smriti erase  [--db FILE] --yes                                      destroy the whole store\n  \
smriti reembed [--db FILE]                                          embed every note again (after changing the embedding model)\n  \
smriti token  [--db FILE]                                            print the token file's path\n\n\
delete notification: SMRITI_DELETE_WEBHOOK_URL (and optionally SMRITI_DELETE_WEBHOOK_SECRET) posts the notes a delete or erase removed (docs/DELETE-WEBHOOK.md)\n\n\
hooks: a JSON list of built-ins (redact, audit, notify:URL) and remote hooks, from --hooks FILE or $SMRITI_HOOKS (docs/HOOKS.md)\n\n\
The file defaults to $SMRITI_DB, else ~/.smriti/smriti.db. The token is $SMRITI_TOKEN, else the file <db>.token.\n\n\
named stores: a `x-smriti-store: NAME` header (a-z, 0-9, _ or -) on a call to `serve` opens a separate store beside the default one
(<db>.stores/NAME.db), for a front that holds the token; --store NAME does the same for the commands.
\
move: smriti move-out FILE (the whole store: notes, facts, history, vectors) and smriti move-in FILE (into an empty store).
\
SMRITI_DAILY_EXTRACTIONS=N: at most N brain model calls per store per UTC day; past it notes are stored and extracted later (default off).

\
models (environment; each role is an OpenAI-compatible endpoint, URL `ollama` for a local Ollama):\n  \
SMRITI_EMBED_URL / _MODEL / _KEY   search vectors; unset: keyword search only\n  \
SMRITI_CHAT_URL / _MODEL / _KEY    cited answers, and the brain when it has no model of its own; unset: no answers\n  \
SMRITI_BRAIN_URL / _MODEL / _KEY   the brain (facts, takes, contradictions, pages); what is unset is the chat role's, so a cheap model can\n  \
                                   read notes while a better one answers, or the reverse; its own URL brings its own key\n  \
SMRITI_BRAIN=off                   no brain: search and cited answers still work; default on\n  \
SMRITI_EMBED_FLOOR=0.3             the least similarity a vector hit needs (default off)\n  \
SMRITI_EMBED_DIMS=512              vector width kept (16 to 1024, default 1024; changing it re-embeds every note)\n  \
SMRITI_EMBED_BATCH=32              texts per embeddings request (1 to 100); SMRITI_EMBED_URL=workers-ai uses Cloudflare Workers AI (SMRITI_EMBED_ACCOUNT)\n  \
SMRITI_QUERY_CACHE=256             recent query embeddings kept (0 = off)\n  \
SMRITI_SEARCH_MODE / _ANSWER_MODE  notes (default) or snippets: what a search result, or the answer's reader, is given per note\n  \
SMRITI_SNIPPET_CHARS=400           the most characters of a note in snippets mode; SMRITI_SEARCH_LIMIT=5 default hits; SMRITI_PROMPT_STABLE=1 same system prompt each call\n  \
SMRITI_IMPORT_UNIT / _WINDOW / _OVERLAP / _GAP_MIN   chat import: message (default), window or session; window size, shared messages, minutes of silence that end a session\n  \
SMRITI_FUSION_KEYWORD / _VECTOR / _RRF_C, SMRITI_KEYWORD_MODE / _STOP   hybrid ranking weights (1 / 2 / 10) and keyword expression (or_bigram / large)\n  \
SMRITI_FACT_OPS=all                all, or add: facts are only added, none updated or ended\n  \
SMRITI_READ=auto                   notes, facts or auto: what a read is answered from\n  \
SMRITI_FACT_BUDGET=1958            most characters a facts or auto read returns (SMRITI_FACT_SHARE=65)\n  \
SMRITI_LIST_SHARE=85               the facts' part when a list or a count is asked (SMRITI_ALIKE_COSINE=100, _WORDS=100: off)\n  \
SMRITI_RERANK=off                  workers-ai (SMRITI_RERANK_ACCOUNT, _KEY, _MODEL) or a URL: reorders the best SMRITI_RERANK_TOP=60 facts\n  \
SMRITI_CONTEXT_ROUNDS=0            chat messages read on each side of a match (0 to 3)\n  \
SMRITI_CONTEXT_CHARS=200           most characters of one neighbouring message\n  \
SMRITI_CONTEXT_BUDGET=1200         most characters of all neighbouring messages of one read\n  \
SMRITI_INDEX_UNIT=message          round: a chat message's vector also covers the one before it (run reembed after changing it)\n  \
SMRITI_TIME_QUERY=rules, SMRITI_DEDUPE=on, SMRITI_SESSION_MAX=0, SMRITI_READ_MODE=plain   a named time first; same-day repeats dropped; hits per session; con: the reader notes each dated note first";

/// The embedding role and the width its vectors are stored at, found by asking the model once at start.
struct Setup {
    embed: Option<Role>,
    chat: Option<Role>,
    /// The role the brain's cycle reads notes with: SMRITI_BRAIN_URL / _MODEL / _KEY, else the chat role.
    brain_role: Option<Role>,
    /// SMRITI_RERANK: the cross-encoder that reorders the best facts of a read (default none).
    rerank: Option<models::Reranker>,
    dim: std::sync::atomic::AtomicUsize,
    floor: Option<f32>,
    /// SMRITI_BRAIN=off turns the brain off (default on).
    brain: bool,
    /// The recent query embeddings (LRU, SMRITI_QUERY_CACHE entries, default 256, 0 = off): a repeated question costs no model call.
    cache: models::Cache,
    /// The widest vector kept (SMRITI_EMBED_DIMS, 16 to 1024, default 1024): longer vectors are cut and renormalised (Matryoshka models).
    dims_cap: usize,
    /// Read defaults: SMRITI_SEARCH_MODE, SMRITI_ANSWER_MODE, SMRITI_SNIPPET_CHARS, SMRITI_SEARCH_LIMIT, SMRITI_PROMPT_STABLE.
    read: smriti_mcp::cheap::ReadCfg,
    /// SMRITI_DAILY_EXTRACTIONS: the most brain model calls a store makes per UTC day (`None`: no cap).
    cap: Option<u32>,
    /// What the embedding model is doing, for /health: off, probing, ready, or unreachable (with the reason).
    embed_state: Mutex<String>,
}
impl Setup {
    /// Reads the settings and probes the embedding model before returning (the commands that need its width at once).
    fn from_env() -> Setup {
        let s = Setup::quick();
        s.probe();
        s
    }
    /// Reads the settings only: the server listens first and probes in the background (`probe`), so a slow model never delays start.
    fn quick() -> Setup {
        let mut embed = Role::from_env("EMBED");
        let dims_cap = match std::env::var("SMRITI_EMBED_DIMS").ok().filter(|v| !v.trim().is_empty()) {
            None => 1024,
            Some(v) => match v.trim().parse::<usize>() {
                Ok(n) if (16..=1024).contains(&n) => n,
                _ => {
                    eprintln!("smriti: SMRITI_EMBED_DIMS={v} is not 16 to 1024; kept 1024");
                    1024
                }
            },
        };
        if let Some(r) = embed.as_mut() && dims_cap < 1024 && std::env::var("SMRITI_EMBED_API_DIMS").is_ok_and(|v| v == "1") {
            r.api_dims = Some(dims_cap);
        }
        let state = if embed.is_some() { "probing" } else { "off" };
        if embed.is_none() {
            eprintln!("smriti: no embedding model set (SMRITI_EMBED_URL, SMRITI_EMBED_MODEL): search is keyword-only");
        }
        let dim = 0;
        let floor = std::env::var("SMRITI_EMBED_FLOOR").ok().and_then(|v| v.parse().ok());
        let chat = Role::from_env("CHAT");
        match &chat {
            Some(r) => eprintln!("smriti: chat model on: {} at {} (memory_answer)", r.model, r.url),
            None => eprintln!("smriti: no chat model set (SMRITI_CHAT_URL, SMRITI_CHAT_MODEL): memory_answer says so"),
        }
        let brain_role = Role::brain_from_env(chat.as_ref());
        let off = std::env::var("SMRITI_BRAIN").is_ok_and(|v| v == "off");
        match (&brain_role, off) {
            (_, true) => eprintln!("smriti: the brain is off (SMRITI_BRAIN=off): search and cited answers work, no facts or pages are built"),
            (Some(r), _) => eprintln!("smriti: brain model: {} at {}", r.model, r.url),
            (None, _) => {}
        }
        let cache_max = std::env::var("SMRITI_QUERY_CACHE").ok().and_then(|v| v.trim().parse::<usize>().ok()).map_or(256, |n| n.min(100_000));
        let (read, warnings) = smriti_mcp::cheap::ReadCfg::from_lookup(&|k| std::env::var(k).ok());
        for w in warnings {
            eprintln!("smriti: {w}");
        }
        let cap = std::env::var("SMRITI_DAILY_EXTRACTIONS").ok().filter(|v| !v.trim().is_empty()).map(|v| v.trim().parse::<u32>().unwrap_or_else(|_| fail("SMRITI_DAILY_EXTRACTIONS must be a whole number")));
        let rerank = models::Reranker::from_env();
        if rerank.is_some() {
            eprintln!("smriti: reranking on (SMRITI_RERANK)");
        }
        Setup { cap, rerank, embed, chat, brain_role, dim: dim.into(), floor, brain: std::env::var("SMRITI_BRAIN").map_or(true, |v| v != "off"), cache: std::sync::Arc::new(Mutex::new(smriti_mcp::cheap::QueryCache::new(cache_max))), dims_cap, read, embed_state: Mutex::new(state.to_string()) }
    }
    /// Asks the embedding model once for the width of its vectors. Until it answers, calls are keyword-only.
    fn probe(&self) -> bool {
        let Some(r) = &self.embed else { return false };
        match r.embed_one("dimension probe") {
            Ok(v) => {
                self.dim.store(v.len().min(self.dims_cap), std::sync::atomic::Ordering::Relaxed);
                *self.embed_state.lock().unwrap_or_else(|p| p.into_inner()) = "ready".into();
                eprintln!("smriti: embeddings on: {} at {} ({} dims stored); search is keyword plus vector", r.model, r.url, self.dim());
                true
            }
            Err(e) => {
                *self.embed_state.lock().unwrap_or_else(|p| p.into_inner()) = format!("unreachable: {e}");
                eprintln!("smriti: embedding model unreachable ({e}); search stays keyword-only, and the background job retries");
                false
            }
        }
    }
    fn dim(&self) -> usize {
        self.dim.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Runs `work` with this call's models; also returns the milliseconds spent in model calls (kept apart from store time).
    fn with<T>(&self, work: impl FnOnce(&mut Models) -> T) -> (T, f64) {
        // Until the model has answered once its width is unknown, and calls are keyword-only.
        let mut e = self.embed.clone().filter(|_| self.dim() > 0).map(|r| HttpEmbed { role: r, cache: self.cache.clone(), dim: self.dim(), ms: 0.0 });
        let mut c = self.chat.clone().map(|r| HttpChat { role: r, ms: 0.0 });
        let mut r = self.rerank.clone();
        let out = {
            let mut m = Models { rerank: r.as_mut().map(|r| r as &mut dyn smriti_mcp::Rerank), embed: e.as_mut().map(|e| e as &mut dyn smriti_memory::Embedder), chat: c.as_mut().map(|c| c as &mut dyn smriti_mcp::Chat), dim: self.dim(), brain: self.brain, floor: self.floor, read: self.read.clone() };
            work(&mut m)
        };
        (out, e.map_or(0.0, |e| e.ms) + c.map_or(0.0, |c| c.ms))
    }
}

struct Host;
impl Env for Host {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
    }
    fn random(&self, out: &mut [u8]) {
        getrandom::fill(out).expect("the system random source");
    }
    fn wants_deleted(&self) -> bool {
        NOTIFY.get().is_some()
    }
    fn label_order(&self) -> Vec<String> {
        smriti_mcp::marks::label_order(std::env::var("SMRITI_LABEL_ORDER").ok().as_deref())
    }
}

/// The delete notification (docs/DELETE-WEBHOOK.md): set once at start when `SMRITI_DELETE_WEBHOOK_URL` is.
static NOTIFY: std::sync::OnceLock<webhook::Webhook> = std::sync::OnceLock::new();
fn start_notify(db_path: &Path) {
    let cfg = webhook::Config::from_env().unwrap_or_else(|e| fail(&e));
    if let Some(cfg) = cfg {
        let path = db_path.to_path_buf();
        let _ = NOTIFY.set(webhook::Webhook::start(cfg, move || open(&path)));
    }
}
/// Hands the events for what a call deleted to the notifier (it returns at once).
fn notify(after: &smriti_mcp::After) {
    notify_to(NOTIFY.get(), after)
}
fn notify_to(to: Option<&webhook::Webhook>, after: &smriti_mcp::After) {
    if let Some(w) = to
        && (!after.deleted.is_empty() || !after.updated.is_empty())
    {
        w.send(smriti_mcp::webhook::events_of(after, &Host));
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("smriti: {msg}");
    std::process::exit(2)
}

fn open(path: &Path) -> Native {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let conn = rusqlite::Connection::open(path).unwrap_or_else(|e| fail(&format!("cannot open {}: {e}", path.display())));
    // WAL for readers beside the writer; secure_delete zeroes freed pages so a forget or an erase leaves no text behind.
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA secure_delete=ON; PRAGMA busy_timeout=5000; PRAGMA synchronous=NORMAL;")
        .unwrap_or_else(|e| fail(&e.to_string()));
    let mut db = Native(conn);
    smriti_mcp::create(&mut db).unwrap_or_else(|e| fail(&e.to_string()));
    db
}

/// After `memory_erase`: shrink the file so freed pages are gone, then make the tables again for the next call.
fn after_erase(db: &mut Native) {
    let _ = db.0.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);");
    let _ = smriti_mcp::create(db);
}

/// After a forget or an erase: cached query embeddings go, and after a forget the write-ahead log is folded into the file
/// (freed pages are already zeroed by `secure_delete`), so no old page image keeps the text.
fn after_forget(db: &mut Native, setup: &Setup, after: &smriti_mcp::After) {
    if !after.forgot && !after.erased {
        return;
    }
    setup.cache.lock().unwrap_or_else(|p| p.into_inner()).clear();
    if after.forgot {
        let _ = db.0.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }
}

fn token_for(db: &Path) -> String {
    if let Ok(t) = std::env::var("SMRITI_TOKEN")
        && !t.trim().is_empty()
    {
        return t.trim().to_string();
    }
    let file = token_path(db);
    // A first run: the folder of the store (~/.smriti) does not exist yet.
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(t) = std::fs::read_to_string(&file)
        && !t.trim().is_empty()
    {
        return t.trim().to_string();
    }
    let mut raw = [0u8; 32];
    Host.random(&mut raw);
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file).unwrap_or_else(|e| fail(&format!("cannot write {}: {e}", file.display())));
        let _ = f.write_all(token.as_bytes());
    }
    #[cfg(not(unix))]
    std::fs::write(&file, &token).unwrap_or_else(|e| fail(&format!("cannot write {}: {e}", file.display())));
    token
}
fn token_path(db: &Path) -> PathBuf {
    let mut s = db.as_os_str().to_owned();
    s.push(".token");
    PathBuf::from(s)
}

/// Equal without leaking where they differ: compare digests, byte by byte, all of them.
fn same(a: &str, b: &str) -> bool {
    let (x, y) = (Sha256::digest(a.as_bytes()), Sha256::digest(b.as_bytes()));
    x.iter().zip(y.iter()).fold(0u8, |acc, (p, q)| acc | (p ^ q)) == 0
}

fn loopback_origin(origin: &str) -> bool {
    let host = origin.split("://").nth(1).unwrap_or(origin).split('/').next().unwrap_or("");
    let host = host.rsplit_once(':').filter(|(_, p)| p.bytes().all(|c| c.is_ascii_digit())).map_or(host, |(h, _)| h);
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// One parsed request: the first line's method and path, the headers we use, and the body.
struct Req {
    method: String,
    path: String,
    origin: Option<String>,
    bearer: Option<String>,
    /// The optional label the caller gave itself (`x-smriti-client`), for hooks. Not authenticated.
    client: Option<String>,
    close: bool,
    body: Vec<u8>,
    /// `x-smriti-store`: which of the server's stores the call is for (the default one when absent).
    store: Option<String>,
}

/// A caller's self-chosen label: 1 to 128 printable characters, else none.
fn client_label(v: &str) -> Option<String> {
    (!v.is_empty() && v.chars().count() <= 128 && v.chars().all(|c| !c.is_control())).then(|| v.to_string())
}

/// The principal of a connection: `--principal`, else $SMRITI_PRINCIPAL, else `local`.
fn principal_name(flag: Option<String>) -> String {
    flag.or_else(|| std::env::var("SMRITI_PRINCIPAL").ok()).filter(|v| !v.trim().is_empty()).unwrap_or_else(|| "local".into())
}

/// Reads one HTTP/1.1 request from `stream` (`pending` holds bytes already read). `Ok(None)`: the peer is done.
fn read_request(stream: &mut std::net::TcpStream, pending: &mut Vec<u8>, client_header: &str) -> std::io::Result<Option<Req>> {
    let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
    let mut buf = [0u8; 8192];
    let end = loop {
        if let Some(i) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if pending.len() > 16 * 1024 {
            return Err(bad("headers too large"));
        }
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return if pending.is_empty() { Ok(None) } else { Err(bad("closed mid-request")) };
        }
        pending.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&pending[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split(' ');
    let (method, target) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
    let mut req = Req { method, path: target.split('?').next().unwrap_or("").to_string(), origin: None, bearer: None, client: None, close: first.ends_with("HTTP/1.0"), body: vec![], store: None };
    let (mut length, mut expect) = (0usize, false);
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim();
        let k = k.trim().to_ascii_lowercase();
        if k == client_header {
            req.client = client_label(v);
            continue;
        }
        match k.as_str() {
            "content-length" => length = v.parse().map_err(|_| bad("bad content-length"))?,
            "origin" => req.origin = Some(v.to_string()),
            STORE_HEADER => req.store = Some(v.to_string()),
            "authorization" => req.bearer = v.strip_prefix("Bearer ").map(str::to_string),
            "connection" => req.close |= v.eq_ignore_ascii_case("close"),
            "expect" => expect = v.eq_ignore_ascii_case("100-continue"),
            "transfer-encoding" => return Err(bad("chunked requests are not supported")),
            _ => {}
        }
    }
    if length as u64 > MAX_BODY {
        req.body = Vec::new();
        req.method = "TOOBIG".into();
        req.close = true;
        return Ok(Some(req));
    }
    pending.drain(..end + 4);
    if expect && pending.len() < length {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    while pending.len() < length {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Err(bad("closed mid-body"));
        }
        pending.extend_from_slice(&buf[..n]);
    }
    req.body = pending.drain(..length).collect();
    Ok(Some(req))
}

fn respond(stream: &mut std::net::TcpStream, status: u16, body: &str, extra: &str, millis: f64, embed: f64, close: bool) -> std::io::Result<()> {
    let reason = match status { 200 => "OK", 202 => "Accepted", 401 => "Unauthorized", 403 => "Forbidden", 404 => "Not Found", 405 => "Method Not Allowed", 413 => "Payload Too Large", _ => "Error" };
    // Head and body leave in one write: two small writes on a kept-alive connection cost a 40 ms Nagle and delayed-ACK stall.
    let out = format!("HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncache-control: no-store\r\nserver-timing: store;dur={:.2}, model;dur={embed:.2}\r\n{extra}content-length: {}\r\nconnection: {}\r\n\r\n{body}",
        (millis - embed).max(0.0), body.len(), if close { "close" } else { "keep-alive" });
    stream.write_all(out.as_bytes())
}

/// One message through the hook list (a fresh set of hooks per request), or straight through `handle` when there is none.
#[allow(clippy::too_many_arguments)]
fn run_message(db: &mut Native, setup: &Setup, specs: &[hookcfg::Spec], store: &str, principal: &str, client: &str, text: &str) -> ((Option<String>, smriti_mcp::After), f64) {
    if specs.is_empty() {
        return setup.with(|m| handle(db, &Host, Scopes::ALL, text, m));
    }
    let mut boxed = hookcfg::instantiate_for(specs, store);
    let mut chain = Chain::new(principal).with_client(client);
    for h in boxed.iter_mut() {
        chain.push(&mut **h);
    }
    setup.with(|m| handle_hooked(db, &Host, &mut Access::open(Scopes::ALL), &mut chain, text, m))
}

/// What one connection needs from the server's settings: the hooks and the principal name they see.
struct Hooked<'a> {
    specs: &'a [hookcfg::Spec],
    principal: &'a str,
    /// The request header (lowercase) that carries the caller's own label.
    client_header: &'a str,
}

const DEFAULT_CLIENT_HEADER: &str = "x-smriti-client";
const STORE_HEADER: &str = "x-smriti-store";
const DEFAULT_STORE: &str = "owner";

/// 1 to 64 characters of a-z, 0-9, _ or -, not starting with _ or - (the rule of the Cloudflare host, so no name leaves the folder).
fn store_name(name: &str) -> Result<&str, String> {
    let ok = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    let b = name.as_bytes();
    if b.first().is_some_and(|c| ok(*c)) && b.len() <= 64 && b.iter().all(|c| ok(*c) || *c == b'_' || *c == b'-') {
        Ok(name)
    } else {
        Err(format!("{STORE_HEADER} must be 1 to 64 characters of a-z, 0-9, _ or -"))
    }
}
/// The file of a named store: `<db>.stores/<name>.db`, apart from the default store whatever the name.
fn store_path(db: &Path, name: &str) -> PathBuf {
    let mut dir = db.as_os_str().to_owned();
    dir.push(".stores");
    PathBuf::from(dir).join(format!("{name}.db"))
}

/// One open store: its connection, its background task's flags and its delete notifier.
struct Store {
    name: String,
    db: Mutex<Native>,
    jobs: Jobs,
    /// A named store's own notifier (its outbox is in its own file); the default store uses [`NOTIFY`].
    notify: Option<webhook::Webhook>,
}

/// The stores a server holds. One is opened (with its background task) at its first call, or at start when its file exists,
/// so that a queued cycle goes on after a restart.
struct Stores {
    path: PathBuf,
    setup: Arc<Setup>,
    open: Mutex<std::collections::BTreeMap<String, Arc<Store>>>,
}
impl Stores {
    /// `name` was checked by [`store_name`]; `None` is the default store.
    fn get(&self, name: Option<&str>) -> Arc<Store> {
        let key = name.map_or_else(String::new, str::to_string);
        let mut all = self.open.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = all.get(&key) {
            return s.clone();
        }
        let path = name.map_or_else(|| self.path.clone(), |n| store_path(&self.path, n));
        let label = name.unwrap_or(DEFAULT_STORE).to_string();
        let db = Mutex::new(open(&path));
        let own = name.and_then(|n| {
            let cfg = webhook::Config::from_env().ok().flatten()?;
            let cfg = webhook::Config { url: cfg.url.replace("{store}", n), ..cfg };
            let path = path.clone();
            Some(webhook::Webhook::start(cfg, move || open(&path)))
        });
        let store = Arc::new(Store { name: label, db, jobs: Jobs::default(), notify: own });
        all.insert(key, store.clone());
        // Its one background task: it sleeps until something queues work (no timer), then drains the queue in batches.
        store.jobs.kick_brain(); // a cycle left queued by an earlier run
        if self.setup.dim() > 0 {
            store.jobs.kick();
        }
        let (s, setup) = (store.clone(), self.setup.clone());
        std::thread::spawn(move || background(&s, &setup));
        store
    }
    /// The named stores that have a file.
    fn named(&self) -> Vec<String> {
        let mut dir = self.path.as_os_str().to_owned();
        dir.push(".stores");
        let files = std::fs::read_dir(PathBuf::from(dir)).into_iter().flatten().flatten();
        files.filter_map(|f| f.file_name().to_str()?.strip_suffix(".db").and_then(|n| store_name(n).ok()).map(str::to_string)).collect()
    }
    fn all(&self) -> Vec<Arc<Store>> {
        self.open.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect()
    }
}

/// A header name for a setting: an RFC 7230 token, compared case-insensitively (returned lowercase), and not one the server or HTTP
/// itself uses (authorization, host, cookie, content-*, and the connection-level ones).
fn header_name(name: &str) -> Result<String, String> {
    const TCHAR: &str = "!#$%&'*+-.^_`|~";
    let n = name.trim().to_ascii_lowercase();
    if n.is_empty() || n.len() > 64 || !n.chars().all(|c| c.is_ascii_alphanumeric() || TCHAR.contains(c)) {
        return Err(format!("{name:?} is not a valid header name (letters, digits and !#$%&'*+-.^_`|~, at most 64)"));
    }
    const STANDARD: [&str; 13] = ["authorization", STORE_HEADER, "host", "cookie", "set-cookie", "origin", "connection", "transfer-encoding", "expect", "upgrade", "te", "trailer", "www-authenticate"];
    if n.starts_with("content-") || STANDARD.contains(&n.as_str()) {
        return Err(format!("{n} is a standard header and cannot carry the client label"));
    }
    Ok(n)
}

#[cfg(test)]
mod header_tests {
    use super::header_name;
    #[test]
    fn names() {
        assert_eq!(header_name("X-Agent").unwrap(), "x-agent");
        assert_eq!(header_name(" x-smriti-client ").unwrap(), "x-smriti-client");
        for bad in ["", "bad name", "a:b", "x/y", "Authorization", "HOST", "Cookie", "content-type", "Content-Length", "origin"] {
            assert!(header_name(bad).is_err(), "{bad}");
        }
    }
}

fn serve_connection(mut stream: std::net::TcpStream, stores: &Stores, token: &str, allow_remote: bool, hooked: Hooked<'_>) -> std::io::Result<()> {
    let setup = &*stores.setup;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(120)))?;
    let mut pending = Vec::new();
    while let Some(req) = read_request(&mut stream, &mut pending, hooked.client_header)? {
        let started = Instant::now();
        let mut extra = "";
        let mut embed_spent = 0.0f64;
        let (status, body): (u16, String) = if req.method == "TOOBIG" {
            (413, "{\"error\":\"request too large\"}".into())
        } else if req.path == "/health" {
            {
            let embed = setup.embed_state.lock().unwrap_or_else(|p| p.into_inner()).clone();
            (200, format!("{{\"status\":\"ok\",\"embedding\":{},\"chat\":\"{}\"}}", serde_json::Value::String(embed), if setup.chat.is_some() { "on" } else { "off" }))
        }
        } else if req.path == "/__test/sql" && std::env::var("SMRITI_TEST_OPS").is_ok_and(|v| v == "1") {
            // Proofs only (SMRITI_TEST_OPS=1, set by parity.sh): runs the statements in `{"statements":[...]}` on the store, then makes the
            // tables again, as the next start does, so a store seeded in an older form is upgraded. Never on in a real run.
            if !req.bearer.as_deref().is_some_and(|t| same(t, token)) || req.method != "POST" {
                (401, "{}".into())
            } else {
                let parsed: Option<serde_json::Value> = std::str::from_utf8(&req.body).ok().and_then(|t| serde_json::from_str(t).ok());
                let store = stores.get(None);
                let mut d = store.db.lock().unwrap_or_else(|p| p.into_inner());
                let done = parsed.as_ref().and_then(|v| v["statements"].as_array()).map(|list| {
                    use smriti_memory::Db as _;
                    list.iter().filter_map(|x| x.as_str()).try_for_each(|q| d.exec(q, &[]).map(|_| ())).and_then(|()| smriti_mcp::create(&mut *d))
                });
                match done {
                    Some(Ok(())) => (200, "{\"ok\":true}".into()),
                    Some(Err(e)) => (400, serde_json::json!({"error": e.to_string()}).to_string()),
                    None => (400, "{\"error\":\"statements required\"}".into()),
                }
            }
        } else if req.path != "/mcp" {
            (404, "{}".into())
        } else if req.origin.as_deref().is_some_and(|o| !loopback_origin(o) && !allow_remote) {
            (403, "{\"error\":\"origin not allowed\"}".into())
        } else if !req.bearer.as_deref().is_some_and(|t| same(t, token)) {
            extra = "www-authenticate: Bearer\r\n";
            (401, "{\"error\":\"missing or wrong bearer token\"}".into())
        } else if req.method != "POST" {
            extra = "allow: POST\r\n";
            (405, "{}".into())
        } else {
            match std::str::from_utf8(&req.body) {
                Err(_) => (400, "{\"error\":\"not text\"}".into()),
                Ok(_) if req.store.as_deref().is_some_and(|n| store_name(n).is_err()) => {
                    (400, serde_json::json!({"error": format!("{STORE_HEADER} must be 1 to 64 characters of a-z, 0-9, _ or -")}).to_string())
                }
                Ok(text) => {
                    // The token was checked above, so the caller is trusted to name the store.
                    let store = stores.get(req.store.as_deref());
                    let mut db = store.db.lock().unwrap_or_else(|p| p.into_inner());
                    let ((reply, after), embed_ms) = run_message(&mut db, setup, hooked.specs, &store.name, hooked.principal, req.client.as_deref().unwrap_or(""), text);
                    embed_spent = embed_ms;
                    if after.brain {
                        store.jobs.kick_brain();
                    }
                    if after.backfill || (after.wrote && setup.embed.is_some() && setup.dim() == 0) {
                        store.jobs.kick();
                    }
                    if after.erased {
                        after_erase(&mut db);
                    }
                    after_forget(&mut db, setup, &after);
                    notify_to(store.notify.as_ref().or_else(|| NOTIFY.get()), &after);
                    match reply {
                        Some(r) => (200, r),
                        None => (202, String::new()),
                    }
                }
            }
        };
        respond(&mut stream, status, &body, extra, started.elapsed().as_secs_f64() * 1000.0, embed_spent, req.close)?;
        if req.close {
            break;
        }
    }
    Ok(())
}

/// Wakes the background task. A flag and a condition variable: nothing runs, and nothing is polled, while it is clear.
#[derive(Default)]
struct Jobs {
    /// (embedding backfill wanted, brain cycle wanted)
    flag: Mutex<(bool, bool)>,
    cv: std::sync::Condvar,
}
impl Jobs {
    fn kick(&self) {
        self.flag.lock().unwrap_or_else(|p| p.into_inner()).0 = true;
        self.cv.notify_one();
    }
    fn kick_brain(&self) {
        self.flag.lock().unwrap_or_else(|p| p.into_inner()).1 = true;
        self.cv.notify_one();
    }
    /// Sleeps for `most`, or until a new note queues the cycle.
    fn wait(&self, most: std::time::Duration) {
        let f = self.flag.lock().unwrap_or_else(|p| p.into_inner());
        let (mut f, _) = self.cv.wait_timeout_while(f, most, |f| !f.1).unwrap_or_else(|p| p.into_inner());
        f.1 = false;
    }
}

/// The brain's cycle (SPEC-DEPLOY 4a): bounded steps, the store lock held for one step only, until nothing is queued. The
/// phases are rules, so no model is called and the cycle costs only local CPU. A failing step is not retried in a loop:
/// the next write or a restart queues it again.
/// Model units one pass sends together (the Cloudflare host sends 6; a local model is one machine, so fewer).
const BRAIN_PARALLEL: usize = 4;

fn brain_cycle(db: &Mutex<Native>, setup: &Setup, jobs: &Jobs) {
    let chat = setup.brain_role.as_ref();
    let model = chat.map(|r| r.model.as_str());
    // Until the cycle is done, like the cloud chain: a unit that fails waits out its own retry delay below, and an error ends the pass.
    loop {
        let now = Host.now_ms();
        if let (Some(role), Some(m)) = (chat, model) {
            // Units of model work (facts, takes, judged pairs): up to BRAIN_PARALLEL consecutive ones of a phase go to the model together
            // (as on the Cloudflare host), the store lock is not held across the calls, and the replies are applied in order.
            let ask = { let mut d = db.lock().unwrap_or_else(|p| p.into_inner()); smriti_mcp::brain_asks_capped(&mut *d, now, m, BRAIN_PARALLEL, setup.cap) };
            match ask {
                Ok(units) if !units.is_empty() => {
                    let replies: Vec<Option<String>> = std::thread::scope(|sc| {
                        let handles: Vec<_> = units.into_iter().map(|messages| sc.spawn(move || role.chat(messages).ok())).collect();
                        handles.into_iter().map(|h| h.join().unwrap_or(None)).collect()
                    });
                    for reply in &replies {
                        let mut d = db.lock().unwrap_or_else(|p| p.into_inner());
                        if let Err(e) = smriti_mcp::brain_answer_with(&mut *d, Host.now_ms(), m, reply.as_deref(), std::env::var("SMRITI_FACT_OPS").ok().as_deref()) {
                            return eprintln!("smriti: the brain's model step failed ({e})");
                        }
                        if reply.is_none() {
                            break; // a failed unit delays its cursor; the units after it are asked again
                        }
                    }
                    continue;
                }
                Ok(_) => {}
                Err(e) => return eprintln!("smriti: the brain's cycle stopped ({e}); it starts again on the next write"),
            }
        }
        let next = { let mut d = db.lock().unwrap_or_else(|p| p.into_inner()); smriti_mcp::brain_step_capped(&mut *d, now, model, setup.cap) };
        match next {
            Ok(None) => return,
            Ok(Some(0)) => continue,
            // A failed model unit waits for its retry: the only timer there is, and only while a unit is queued.
            // A new note ends the wait: a store held back by the daily cap still gets its rule phases at once.
            Ok(Some(t)) => jobs.wait(std::time::Duration::from_millis(((t - now).max(0) as u64).min(600_000))),
            Err(e) => return eprintln!("smriti: the brain's cycle stopped ({e}); it starts again on the next write"),
        }
    }
}

/// The embedding backfill (SPEC-DEPLOY 4): embeds notes that lack a vector, 20 at a time, model calls outside the
/// store lock. A failing model backs off (2 s doubling to 5 min) and the job gives up after 8 tries; the next write
/// that finds a model failing, or a restart, starts it again.
fn background(store: &Store, setup: &Setup) {
    use std::sync::atomic::Ordering;
    let (db, jobs) = (&store.db, &store.jobs);
    loop {
        let (want_embed, want_brain);
        {
            let mut f = jobs.flag.lock().unwrap_or_else(|p| p.into_inner());
            while !(f.0 || f.1) {
                f = jobs.cv.wait(f).unwrap_or_else(|p| p.into_inner());
            }
            (want_embed, want_brain) = *f;
            *f = (false, false);
        }
        if want_brain && setup.brain {
            brain_cycle(db, setup, jobs);
        }
        if !(want_embed || want_brain) {
            continue;
        }
        let Some(role) = setup.embed.as_ref() else { continue };
        let (mut wait, mut fails) = (2u64, 0);
        loop {
            let step: Result<bool, String> = (|| {
                if setup.dim() == 0 {
                    let v = role.embed_one("dimension probe").map_err(|e| e.to_string())?;
                    setup.dim.store(v.len().min(setup.dims_cap), Ordering::Relaxed);
                    eprintln!("smriti: embedding model reachable now ({} dims stored)", setup.dim());
                }
                let dim = setup.dim();
                let todo = {
                    let mut d = db.lock().unwrap_or_else(|p| p.into_inner());
                    if smriti_mcp::reconcile(&mut *d, &role.model, dim).map_err(|e| e.to_string())? {
                        eprintln!("smriti: the embedding model changed; every note is embedded again");
                    }
                    smriti_mcp::missing_with(&mut *d, role.batch, &setup.read).map_err(|e| e.to_string())?
                };
                if todo.is_empty() {
                    return Ok(false);
                }
                // One request for the whole batch (the model's API takes a list).
                let texts: Vec<&str> = todo.iter().map(|(_, b)| b.as_str()).collect();
                let vectors = role.embed_many(&texts).map_err(|e| e.to_string())?;
                let got: Vec<(i64, Vec<f32>)> = todo.iter().map(|(id, _)| *id).zip(vectors).collect();
                let mut d = db.lock().unwrap_or_else(|p| p.into_inner());
                for (id, v) in &got {
                    smriti_mcp::store_vector(&mut *d, dim, *id, &role.model, v).map_err(|e| e.to_string())?;
                }
                Ok(true)
            })();
            match step {
                Ok(true) => (fails, wait) = (0, 2),
                Ok(false) => break,
                Err(e) => {
                    fails += 1;
                    if fails >= 8 {
                        eprintln!("smriti: embedding backfill gave up ({e}); it starts again on the next write or restart");
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_secs(wait));
                    wait = (wait * 2).min(300);
                }
            }
        }
    }
}

fn serve(db_path: PathBuf, addr: String, allow_remote: bool, specs: Arc<Vec<hookcfg::Spec>>, principal: String, client_header: String) {
    let host: std::net::SocketAddr = addr.parse().unwrap_or_else(|_| fail("--addr must be like 127.0.0.1:8787"));
    if !host.ip().is_loopback() && !allow_remote {
        fail("that address is not loopback; add --allow-remote only if you mean to expose your memory to the network");
    }
    let token = Arc::new(token_for(&db_path));
    let setup = Arc::new(Setup::quick());
    let stores = Arc::new(Stores { path: db_path.clone(), setup: setup.clone(), open: Default::default() });
    stores.get(None);
    for name in stores.named() {
        stores.get(Some(&name));
    }
    // The model is probed after the server listens: retried (2 s doubling to 60 s) until it answers, then each store's embedding
    // job runs (work left from an earlier run, or a changed model).
    if setup.embed.is_some() {
        let stores = stores.clone();
        std::thread::spawn(move || {
            let mut wait = 2;
            while !stores.setup.probe() {
                std::thread::sleep(std::time::Duration::from_secs(wait));
                wait = (wait * 2).min(60);
            }
            for s in stores.all() {
                s.jobs.kick();
            }
        });
    }
    let listener = std::net::TcpListener::bind(host).unwrap_or_else(|e| fail(&format!("cannot listen on {addr}: {e}")));
    eprintln!("smriti: serving {} at http://{addr}/mcp", db_path.display());
    if !host.ip().is_loopback() {
        eprintln!("smriti: WARNING: reachable from the network over plain HTTP; put TLS in front");
    }
    if !specs.is_empty() {
        eprintln!("smriti: {} hook(s) on, in list order", specs.len());
    }
    eprintln!("smriti: bearer token in {} (or $SMRITI_TOKEN)", token_path(&db_path).display());
    eprintln!("smriti: claude mcp add --transport http smriti http://{addr}/mcp --header \"Authorization: Bearer $(cat {})\"", token_path(&db_path).display());
    for stream in listener.incoming().flatten() {
        let (stores, token, specs, principal) = (stores.clone(), token.clone(), specs.clone(), principal.clone());
        let client_header = client_header.clone();
        std::thread::spawn(move || {
            let _ = serve_connection(stream, &stores, &token, allow_remote, Hooked { specs: &specs, principal: &principal, client_header: &client_header });
        });
    }
}

fn stdio(db_path: PathBuf, specs: Vec<hookcfg::Spec>, principal: String) {
    let setup = Setup::from_env();
    let mut db = open(&db_path);
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let ((reply, after), _) = run_message(&mut db, &setup, &specs, DEFAULT_STORE, &principal, "", &line);
        if after.erased {
            after_erase(&mut db);
        }
        after_forget(&mut db, &setup, &after);
        notify(&after);
        if let Some(r) = reply {
            let _ = writeln!(out, "{r}");
            let _ = out.flush();
        }
    }
    if let Some(w) = NOTIFY.get() {
        w.finish();
    }
}

fn export(db_path: PathBuf) {
    let mut db = open(&db_path);
    let mut after = 0i64;
    loop {
        let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_export","arguments":{"after":after}}}).to_string();
        let (reply, _) = handle(&mut db, &Host, Scopes::ALL, &body, &mut Models::none());
        let v: serde_json::Value = serde_json::from_str(&reply.unwrap_or_default()).unwrap_or_default();
        let page = &v["result"]["structuredContent"];
        for note in page["notes"].as_array().into_iter().flatten() {
            println!("{note}");
        }
        match page["next"].as_i64() {
            Some(n) => after = n,
            None => break,
        }
    }
}

/// The whole store to a file only the owner can read: notes, facts, the history of corrections and the vectors.
fn move_out(db_path: PathBuf, file: &Path) {
    let mut db = open(&db_path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = std::io::BufWriter::new(options.open(file).unwrap_or_else(|e| fail(&format!("cannot write {}: {e}", file.display()))));
    // One read transaction, so the pages are of one moment even beside a running server.
    db.0.execute_batch("BEGIN").unwrap_or_else(|e| fail(&e.to_string()));
    let mut at = Some(smriti_mcp::transfer::Cursor::default());
    let mut lines = 0;
    while let Some(c) = at {
        let (page, next) = smriti_mcp::transfer::export_page(&mut db, c, smriti_mcp::transfer::PAGE_BYTES).unwrap_or_else(|e| fail(&e.to_string()));
        for l in &page {
            writeln!(out, "{l}").unwrap_or_else(|e| fail(&format!("cannot write {}: {e}", file.display())));
        }
        lines += page.len();
        at = next;
    }
    out.flush().unwrap_or_else(|e| fail(&format!("cannot write {}: {e}", file.display())));
    println!("moved out {} rows to {}", lines.saturating_sub(1), file.display());
}

/// A `move-out` file into an empty store, all of it or nothing.
fn move_in(db_path: PathBuf, file: &Path) {
    let mut db = open(&db_path);
    let read = std::fs::File::open(file).unwrap_or_else(|e| fail(&format!("cannot read {}: {e}", file.display())));
    let lines: Vec<String> = std::io::BufReader::new(read).lines().collect::<Result<_, _>>().unwrap_or_else(|e| fail(&format!("cannot read {}: {e}", file.display())));
    if !lines.first().is_some_and(|l| l.contains(smriti_mcp::transfer::FORMAT)) {
        fail("that file is not a move-out export");
    }
    let rows = smriti_mcp::transfer::import_page(&mut db, &lines).unwrap_or_else(|e| fail(&e.to_string()));
    println!("moved in {rows} rows from {}", file.display());
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let command = if args.is_empty() { String::new() } else { args.remove(0) };
    let mut db = std::env::var("SMRITI_DB").ok().map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".smriti/smriti.db")
    });
    let mut addr = "127.0.0.1:8787".to_string();
    let (mut remote, mut yes) = (false, false);
    let (mut file, mut chat_me, mut order) = (None::<PathBuf>, String::new(), None);
    let mut hooks_file = None::<PathBuf>;
    let mut store = None::<String>;
    let mut principal = None::<String>;
    let mut client_header = None::<String>;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--db" => db = PathBuf::from(it.next().unwrap_or_else(|| fail("--db needs a file"))),
            "--addr" => addr = it.next().unwrap_or_else(|| fail("--addr needs host:port")),
            "--allow-remote" => remote = true,
            "--yes" => yes = true,
            "--store" => store = Some(it.next().unwrap_or_else(|| fail("--store needs a name"))),
            "--hooks" => hooks_file = Some(PathBuf::from(it.next().unwrap_or_else(|| fail("--hooks needs a file")))),
            "--principal" => principal = Some(it.next().unwrap_or_else(|| fail("--principal needs a name"))),
            "--client-header" => client_header = Some(it.next().unwrap_or_else(|| fail("--client-header needs a header name"))),
            "--chat" => chat_me = it.next().unwrap_or_else(|| fail("--chat needs the name you go by in the chat")),
            "--day-first" => order = Some(smriti_mcp::import::DateOrder::Dmy),
            "--month-first" => order = Some(smriti_mcp::import::DateOrder::Mdy),
            f if matches!(command.as_str(), "import" | "move-out" | "move-in") && !f.starts_with("--") && file.is_none() => file = Some(PathBuf::from(f)),
            // Ollama on this machine, for both roles, unless the person set them: the models the docs name.
            "--ollama" => {
                for (k, v) in [("SMRITI_EMBED_URL", "ollama"), ("SMRITI_EMBED_MODEL", "qwen3-embedding:0.6b"), ("SMRITI_CHAT_URL", "ollama"), ("SMRITI_CHAT_MODEL", "qwen3:1.7b")] {
                    if std::env::var_os(k).is_none() {
                        // SAFETY: argument parsing runs before any thread starts.
                        unsafe { std::env::set_var(k, v) };
                    }
                }
            }
            _ => fail(&format!("unknown argument {a}\n\n{USAGE}")),
        }
    }
    if let Some(name) = &store {
        if command == "serve" {
            fail("serve holds every store: name one per call with the x-smriti-store header");
        }
        db = store_path(&db, store_name(name).unwrap_or_else(|e| fail(&e)));
    }
    let specs = if matches!(command.as_str(), "serve" | "stdio") { hookcfg::load(hooks_file.as_deref()).unwrap_or_else(|e| fail(&e)) } else { Vec::new() };
    let client_header = if command == "serve" { header_name(&client_header.or_else(|| std::env::var("SMRITI_CLIENT_HEADER").ok()).filter(|v| !v.trim().is_empty()).unwrap_or_else(|| DEFAULT_CLIENT_HEADER.into())).unwrap_or_else(|e| fail(&format!("--client-header: {e}"))) } else { DEFAULT_CLIENT_HEADER.to_string() };
    match command.as_str() {
        "serve" => {
            start_notify(&db);
            serve(db, addr, remote, Arc::new(specs), principal_name(principal), client_header)
        }
        "stdio" => {
            start_notify(&db);
            stdio(db, specs, principal_name(principal))
        }
        "export" => export(db),
        "import" => {
            let file = file.unwrap_or_else(|| fail("import needs a file: smriti import FILE"));
            let text = std::fs::read_to_string(&file).unwrap_or_else(|e| fail(&format!("cannot read {}: {e}", file.display())));
            let mut d = open(&db);
            let brain = std::env::var("SMRITI_BRAIN").map_or(true, |v| v != "off");
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_millis() as i64);
            let r = smriti_mcp::import::import(&mut d, &text, &chat_me, order, brain, now).unwrap_or_else(|e| fail(&e.to_string()));
            let people = if r.people > 0 { format!(", {} people to confirm", r.people) } else { String::new() };
            println!("imported {} from {}: {} found, {} added, {} skipped{people}", r.format, file.display(), r.found, r.added, r.skipped);
        }
        "move-out" => move_out(db, &file.unwrap_or_else(|| fail("move-out needs a file: smriti move-out FILE"))),
        "move-in" => move_in(db, &file.unwrap_or_else(|| fail("move-in needs a file: smriti move-in FILE"))),
        "reembed" => {
            let setup = Setup::from_env();
            let mut d = open(&db);
            if setup.embed.is_none() || setup.dim() == 0 {
                fail("no embedding model is reachable (SMRITI_EMBED_URL and SMRITI_EMBED_MODEL)");
            }
            let n = smriti_mcp::reembed_reset(&mut d).unwrap_or_else(|e| fail(&e.to_string()));
            let mut done = 0;
            loop {
                let (r, _) = setup.with(|m| smriti_mcp::backfill(&mut d, m, 50));
                let (k, looked) = r.unwrap_or_else(|e| fail(&e.to_string()));
                done += k;
                if k == 0 || looked < 50 {
                    break;
                }
            }
            println!("re-embedded {done} of {n} notes");
        }
        "token" => {
            token_for(&db);
            println!("{}", token_path(&db).display());
        }
        "erase" => {
            if !yes {
                fail("this destroys every note; run again with --yes");
            }
            let mut d = open(&db);
            start_notify(&db);
            let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_erase","arguments":{"confirm":smriti_mcp::ERASE_PHRASE}}}).to_string();
            let (reply, after) = handle(&mut d, &Host, Scopes::ALL, &body, &mut Models::none());
            if after.erased {
                after_erase(&mut d);
            }
            notify(&after);
            if let Some(w) = NOTIFY.get() {
                w.finish();
            }
            println!("{}", reply.unwrap_or_default());
        }
        _ => {
            println!("{USAGE}");
        }
    }
}
