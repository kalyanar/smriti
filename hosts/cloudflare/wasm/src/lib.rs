//! The object's wasm. One entry point, `call`: JSON in, JSON out. The shell (`worker.mjs`) owns the transport, sign-in
//! and the storage; this owns what a tool does. Imports: `h_sql` (one statement on `ctx.storage.sql`), `h_tx`
//! (`transactionSync`), `h_now`, `h_random`.
use smriti_memory::{Db, MemoryError, Sql};
use serde_json::{Value, json};
use smriti_mcp::access::{Access, Target, parse_scope};
use smriti_mcp::hooks::{Chain, Preset, Presets};
use smriti_mcp::{AskedRerank, Env, Models, Precomputed, PrecomputedChat, PrecomputedRerank, Rerank, Scopes};
use std::cell::{Cell, RefCell};

#[link(wasm_import_module = "env")]
unsafe extern "C" {
    fn h_sql(ptr: *const u8, len: usize) -> u64;
    /// One BLOB as raw bytes (all ones: none; all ones less one: the store threw): vector segments are large.
    fn h_sql_blob(ptr: *const u8, len: usize) -> u64;
    fn h_tx() -> u32;
    fn h_now() -> f64;
    fn h_random(ptr: *mut u8, len: usize);
}

thread_local! {
    static BODY: RefCell<Vec<Box<dyn FnOnce() -> bool>>> = const { RefCell::new(Vec::new()) };
    /// The tables were made since this activation began (asked once, not on every request).
    static MADE: Cell<bool> = const { Cell::new(false) };
    /// This request asked for the notes it deletes (the shell has a delete webhook configured): see `Env::wants_deleted`.
    static WANT_DELETED: Cell<bool> = const { Cell::new(false) };
    static ALL_SUBJECTS: Cell<bool> = const { Cell::new(false) };
    /// `SMRITI_LABEL_ORDER`, as the shell passes it.
    static LABEL_ORDER: RefCell<String> = const { RefCell::new(String::new()) };
}

fn take(packed: u64) -> Vec<u8> {
    let (ptr, len) = ((packed >> 32) as usize, (packed & 0xffff_ffff) as usize);
    unsafe { Vec::from_raw_parts(ptr as *mut u8, len, len) }
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect()
}

struct Object;
impl Db for Object {
    fn exec(&mut self, sql: &str, params: &[Sql]) -> Result<u64, MemoryError> {
        self.query(sql, params).map(|_| 1)
    }
    fn query(&mut self, sql: &str, params: &[Sql]) -> Result<Vec<Vec<Sql>>, MemoryError> {
        let p: Vec<Value> = params.iter().map(|v| match v {
            Sql::Null => Value::Null,
            Sql::Int(n) => json!(n),
            Sql::Real(x) => json!(x),
            Sql::Text(t) => json!(t),
            Sql::Blob(b) => json!({"x":hex(b)}),
        }).collect();
        let request = serde_json::to_vec(&json!({"q":sql,"p":p})).map_err(|e| MemoryError(e.to_string()))?;
        let reply = take(unsafe { h_sql(request.as_ptr(), request.len()) });
        let mut reply: Value = serde_json::from_slice(&reply).map_err(|e| MemoryError(e.to_string()))?;
        if let Some(e) = reply["err"].as_str() {
            return Err(MemoryError(e.to_string()));
        }
        let rows = match reply["rows"].take() { Value::Array(r) => r, _ => vec![] };
        Ok(rows.into_iter().map(|row| match row {
            Value::Array(cells) => cells.into_iter().map(|c| match c {
                Value::Number(n) => n.as_i64().map_or_else(|| Sql::Real(n.as_f64().unwrap_or(0.0)), Sql::Int),
                Value::String(t) => Sql::Text(t),
                Value::Object(o) => o.get("x").and_then(Value::as_str).and_then(unhex).map_or(Sql::Null, Sql::Blob),
                _ => Sql::Null,
            }).collect(),
            _ => vec![],
        }).collect())
    }
    fn blob(&mut self, sql: &str, params: &[Sql]) -> Result<Option<Vec<u8>>, MemoryError> {
        let p: Vec<Value> = params.iter().map(|v| match v {
            Sql::Null => Value::Null,
            Sql::Int(n) => json!(n),
            Sql::Real(x) => json!(x),
            Sql::Text(t) => json!(t),
            Sql::Blob(b) => json!({"x":hex(b)}),
        }).collect();
        let request = serde_json::to_vec(&json!({"q":sql,"p":p})).map_err(|e| MemoryError(e.to_string()))?;
        match unsafe { h_sql_blob(request.as_ptr(), request.len()) } {
            u64::MAX => Ok(None),
            0xffff_ffff_ffff_fffe => Err(MemoryError("The store threw on a blob read".into())),
            packed => Ok(Some(take(packed))),
        }
    }
    fn transaction(&mut self, work: &mut dyn FnMut(&mut dyn Db) -> Result<(), MemoryError>) -> Result<(), MemoryError> {
        let outcome: std::rc::Rc<RefCell<Option<Result<(), MemoryError>>>> = Default::default();
        let out = outcome.clone();
        let body: Box<dyn FnOnce() -> bool + '_> = Box::new(move || {
            let r = work(&mut Object);
            let ok = r.is_ok();
            *out.borrow_mut() = Some(r);
            ok
        });
        // `work` outlives this call: h_tx runs the body before it returns.
        let body: Box<dyn FnOnce() -> bool> = unsafe { std::mem::transmute(body) };
        BODY.with(|b| b.borrow_mut().push(body));
        unsafe { h_tx() };
        outcome.borrow_mut().take().unwrap_or_else(|| Err(MemoryError("The transaction did not run".into())))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tx_body() -> u32 {
    let body = BODY.with(|b| b.borrow_mut().pop()).expect("a transaction body");
    if body() { 0 } else { 1 }
}

/// The read defaults the shell passes (`read`: the SMRITI_SEARCH_MODE, ... vars as strings); absent means the defaults.
fn read_cfg(request: &Value) -> smriti_mcp::cheap::ReadCfg {
    smriti_mcp::cheap::ReadCfg::from_lookup(&|k| request["read"][k].as_str().map(str::to_string)).0
}

/// The host's daily cap on extraction calls (`SMRITI_DAILY_EXTRACTIONS`; absent: none).
fn cap_of(request: &Value) -> Option<u32> {
    request["cap"].as_u64().map(|n| n.min(u64::from(u32::MAX)) as u32)
}

/// The reranker's scores the shell fetched for this message (`rerank`: `[[text, score], ..]`).
fn rerank_of(request: &Value) -> Option<PrecomputedRerank> {
    request["rerank"].as_array().map(|a| PrecomputedRerank(a.iter().filter_map(|p| Some((p[0].as_str()?.to_string(), p[1].as_f64()? as f32))).collect()))
}

struct Host;
impl Env for Host {
    fn now_ms(&self) -> i64 {
        unsafe { h_now() as i64 }
    }
    fn random(&self, out: &mut [u8]) {
        unsafe { h_random(out.as_mut_ptr(), out.len()) }
    }
    fn wants_deleted(&self) -> bool {
        WANT_DELETED.with(Cell::get)
    }
    fn all_subjects(&self) -> bool {
        ALL_SUBJECTS.with(Cell::get)
    }
    fn label_order(&self) -> Vec<String> {
        LABEL_ORDER.with(|o| smriti_mcp::marks::label_order(Some(&o.borrow())))
    }
}

/// The answers a host fetched from its remote hooks: `{scope, calls: [{seq, name, deny?, args?, scope?}], answer_keys: [key] | null}` (see `hook_plan`).
fn presets_of(h: &Value) -> Result<Presets, String> {
    let mut calls = Vec::new();
    for c in h["calls"].as_array().into_iter().flatten() {
        calls.push(Preset {
            seq: c["seq"].as_u64().unwrap_or(0) as usize,
            name: c["name"].as_str().unwrap_or("").to_string(),
            deny: c["deny"].as_str().map(String::from),
            args: c.get("args").filter(|a| a.is_object()).cloned(),
            scope: parse_scope(&c["scope"])?,
        });
    }
    let keys = h["answer_keys"].as_array().map(|a| a.iter().filter_map(|k| k.as_str().map(String::from)).collect());
    Ok(Presets::new(calls, keys))
}

/// `{"scopes":"smriti:read smriti:write","body":"<json-rpc>","embed":{"model","vector"},"dim":768}` -> `{"body":"<reply or null>","erased":bool}` or `{"err":..}`.
fn serve(request: Value) -> Value {
    if let Some(op) = request["op"].as_str() {
        return job(op, &request);
    }
    let (Some(body), Some(scopes)) = (request["body"].as_str(), request["scopes"].as_str()) else {
        return json!({"err":"body and scopes are required"});
    };
    let mut db = Object;
    if !MADE.with(Cell::get) {
        if let Err(e) = smriti_mcp::create(&mut db) {
            return json!({"err":e.to_string()});
        }
        MADE.with(|m| m.set(true));
    }
    WANT_DELETED.with(|w| w.set(request["delete_webhook"].as_bool() == Some(true)));
    ALL_SUBJECTS.with(|w| w.set(request["all_subjects"].as_bool() == Some(true)));
    LABEL_ORDER.with(|o| *o.borrow_mut() = request["label_order"].as_str().unwrap_or("").to_string());
    // The shell embedded the call's text already (its model call is async); `embed` is that vector.
    let mut pre = request["embed"]["vector"].as_array().map(|a| Precomputed {
        model: request["embed"]["model"].as_str().unwrap_or("").to_string(),
        vector: a.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect(),
        batch: Vec::new(),
    });
    // A call that stores many notes: the shell embedded all their texts in one request (`embed.vectors`, one per note in order).
    if let Some(vs) = request["embed"]["vectors"].as_array() {
        pre = Some(Precomputed {
            model: request["embed"]["model"].as_str().unwrap_or("").to_string(),
            vector: Vec::new(),
            batch: vs.iter().map(|v| v.as_array().into_iter().flatten().filter_map(|x| x.as_f64().map(|f| f as f32)).collect()).collect(),
        });
    }
    let dim = request["dim"].as_u64().unwrap_or(0) as usize;
    let mut chat = request["chat"].as_str().map(|r| PrecomputedChat(r.to_string()));
    let mut rerank = rerank_of(&request);
    let mut models = Models { rerank: rerank.as_mut().map(|r| r as &mut dyn Rerank), embed: pre.as_mut().map(|p| p as &mut dyn smriti_memory::Embedder), chat: chat.as_mut().map(|c| c as &mut dyn smriti_mcp::Chat), dim, brain: request["brain"].as_bool().unwrap_or(true), floor: request["floor"].as_f64().map(|f| f as f32), read: read_cfg(&request) };
    let mut access = Access { scopes: Scopes::parse(scopes), scope: None };
    // `hooks` (set when the host has remote hooks): the answers fetched for this message, run as one hook (see `presets_of`).
    let hooks = request.get("hooks").filter(|a| a.is_object());
    let mut presets = match hooks.map(presets_of).transpose() {
        Ok(p) => p,
        Err(e) => return json!({"err":e}),
    };
    let hscope = match hooks.map(|h| parse_scope(&h["scope"])).transpose() {
        Ok(s) => s.flatten(),
        Err(e) => return json!({"err":e}),
    };
    if hooks.is_some() {
        access.scope = hscope;
        access = access.normalized();
    }
    let mut chain = Chain::new(request["principal"].as_str().unwrap_or("")).with_client(request["client"].as_str().unwrap_or(""));
    if let Some(p) = presets.as_mut() {
        chain.push(p);
    }
    let (reply, after) = smriti_mcp::handle_hooked(&mut db, &Host, &mut access, &mut chain, body, &mut models);
    drop(chain);
    let finished: Vec<Value> = presets.map(|p| p.finished.iter().map(|(s, o)| json!({"seq":s,"effect":*o == smriti_mcp::hooks::Outcome::Effect})).collect()).unwrap_or_default();
    if after.erased {
        MADE.with(|m| m.set(false));
    }
    // The delete notification's events (docs/DELETE-WEBHOOK.md), built here so there is one copy of the body; the shell sends them.
    let webhook: Vec<Value> = smriti_mcp::webhook::events_of(&after, &Host).into_iter().map(|e| json!({"id":e.id,"body":e.body})).collect();
    WANT_DELETED.with(|w| w.set(false));
    json!({"body":reply,"erased":after.erased,"forgot":after.forgot,"wrote":after.wrote,"backfill":after.backfill,"brain":after.brain,"finished":finished,"webhook":webhook})
}

#[unsafe(no_mangle)]
pub extern "C" fn mem_alloc(len: usize) -> *mut u8 {
    let mut buffer = Vec::<u8>::with_capacity(len);
    let ptr = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    ptr
}
/// # Safety
/// `ptr` and `len` are a buffer `mem_alloc` returned, filled by the shell, and not used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn call(ptr: *mut u8, len: usize) -> u64 {
    let request = unsafe { Vec::from_raw_parts(ptr, len, len) };
    let reply = match serde_json::from_slice::<Value>(&request) {
        Ok(r) => serve(r),
        Err(e) => json!({"err":e.to_string()}),
    };
    let mut bytes = serde_json::to_vec(&reply).unwrap_or_else(|_| b"{}".to_vec());
    bytes.shrink_to_fit();
    let packed = ((bytes.as_ptr() as u64) << 32) | bytes.len() as u64;
    std::mem::forget(bytes);
    packed
}
/// # Safety
/// `ptr` and `len` are a reply `call` returned, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mem_free(ptr: *mut u8, len: usize) {
    drop(unsafe { Vec::from_raw_parts(ptr, len, len) });
}

/// The backfill job's steps, driven by the shell's alarm (the shell does the async model calls between them):
/// `{"op":"missing","limit":20,"model":m,"dim":d}` -> `{"items":[[id,text],...],"reset":bool}` (it first drops vectors of another model);
/// `{"op":"put","dim":d,"items":[{"id","model","vector"}]}` -> `{"stored":n,"reset":bool}`.
fn job(op: &str, request: &Value) -> Value {
    let mut db = Object;
    if !MADE.with(Cell::get) {
        if let Err(e) = smriti_mcp::create(&mut db) {
            return json!({"err":e.to_string()});
        }
        MADE.with(|m| m.set(true));
    }
    let dim = request["dim"].as_u64().unwrap_or(0) as usize;
    let run = |db: &mut Object| -> Result<Value, MemoryError> {
        match op {
            // The brain's cycle, one bounded step (`model`: the chat model's id, when one is set): `{"next":null|0|ms}` (null: nothing is
            // queued, the shell sets no timer; 0: call again now; ms: the retry of a failed model unit is due then).
            "brain_step" => Ok(json!({"next":smriti_mcp::brain_step_capped(db, Host.now_ms(), request["model"].as_str(), cap_of(request))?})),
            // The next unit of model work as chat messages, or null. The shell makes the (async) call and answers with `brain_answer`.
                        "brain_ask" => Ok(json!({"messages":smriti_mcp::brain_ask(db, Host.now_ms(), request["model"].as_str().unwrap_or(""))?})),
            "brain_asks" => Ok(json!({"asks":smriti_mcp::brain_asks_capped(db, Host.now_ms(), request["model"].as_str().unwrap_or(""), request["most"].as_u64().unwrap_or(1).clamp(1, 12) as usize, cap_of(request))?})),
            "brain_answer" => Ok(json!({"written":smriti_mcp::brain_answer_with(db, Host.now_ms(), request["model"].as_str().unwrap_or(""), request["reply"].as_str(), request["ops"].as_str())?})),
            // The cycle's job row as counts and a short state (never a message): for the host's log.
            "brain_state" => Ok(json!({"job":smriti_mcp::brain_state_capped(db, Host.now_ms(), cap_of(request))?})),
            // Move a whole store (notes, facts, history, vectors), a page at a time: `{"op":"export_page","table":0,"offset":0}`
            // -> `{"lines":[..],"next":{"table","offset"}|null}`; `{"op":"import_page","lines":[..]}` into an empty store.
            "export_page" => {
                let at = smriti_mcp::transfer::Cursor { table: request["table"].as_u64().unwrap_or(0) as usize, offset: request["offset"].as_i64().unwrap_or(0).max(0) };
                let (lines, next) = smriti_mcp::transfer::export_page(db, at, smriti_mcp::transfer::PAGE_BYTES)?;
                Ok(json!({"lines":lines,"next":next.map(|c| json!({"table":c.table,"offset":c.offset}))}))
            }
            "import_page" => {
                let lines: Vec<&str> = request["lines"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                Ok(json!({"rows":smriti_mcp::transfer::import_page(db, &lines)?}))
            }
            // The fields that turn the chat model's thinking off, from the one shared table.
            "chat_extras" => Ok(json!({"extras":smriti_mcp::chat_extras(request["model"].as_str().unwrap_or(""))})),
            "reconcile" => Ok(json!({"reset":smriti_mcp::reconcile(db, request["model"].as_str().unwrap_or(""), dim)?})),
            "missing" => {
                let reset = false;
                let items: Vec<Value> = smriti_mcp::missing_with(db, request["limit"].as_u64().unwrap_or(20) as usize, &read_cfg(request))?.into_iter().map(|(id, t)| json!([id, t])).collect();
                Ok(json!({"items":items,"reset":reset}))
            }
            // What a message would ask its hooks, in order, with nothing run: `{"op":"hook_plan","scopes":s,"body":b,"hooks":{"scope":..}}`
            // -> `{"ops":[{seq,name,args,targets:[{kind,subject,id}]}]}`. The shell asks the remote hooks and runs the message with their answers.
            "hook_plan" => {
                let scope = parse_scope(&request["hooks"]["scope"]).map_err(MemoryError)?;
                let mut rerank = rerank_of(request);
                let mut models = Models { rerank: rerank.as_mut().map(|r| r as &mut dyn Rerank), embed: None, chat: None, dim, brain: false, floor: None, read: read_cfg(request) };
                let ops = smriti_mcp::hooks::plan(db, &Host, scope, Scopes::parse(request["scopes"].as_str().unwrap_or("")), request["body"].as_str().unwrap_or(""), &mut models);
                Ok(json!({"ops":ops.iter().map(|o| json!({"seq":o.seq,"name":o.name,"args":o.args,"targets":o.targets.iter().map(|t| json!({"kind":t.kind,"subject":t.subject,"id":t.id})).collect::<Vec<_>>()})).collect::<Vec<_>>()}))
            }
            // The delete notification's outbox (docs/DELETE-WEBHOOK.md). The shell sends; these keep what failed. `put` makes the table on the
            // first failure, `due` lists the events whose next try has come (nothing when the table does not exist).
            "webhook_put" => {
                let e = smriti_mcp::webhook::Event { id: request["id"].as_str().unwrap_or("").into(), body: request["body"].as_str().unwrap_or("").into() };
                smriti_mcp::webhook::put(db, &e, Host.now_ms())?;
                Ok(json!({}))
            }
            "webhook_due" => {
                let items = smriti_mcp::webhook::due(db, Host.now_ms(), request["limit"].as_u64().unwrap_or(20).clamp(1, 100) as usize)?;
                let waiting = smriti_mcp::webhook::waiting(db)?;
                Ok(json!({"items":items.iter().map(|p| json!({"queued_ms":p.queued_ms,"id":p.id,"body":p.body,"tries":p.tries})).collect::<Vec<_>>(),"waiting":waiting}))
            }
            "webhook_sent" | "webhook_failed" => {
                let p = smriti_mcp::webhook::Pending { queued_ms: request["queued_ms"].as_i64().unwrap_or(0), id: request["id"].as_str().unwrap_or("").into(), body: String::new(), tries: request["tries"].as_u64().unwrap_or(0) as u32 };
                if op == "webhook_sent" { smriti_mcp::webhook::sent(db, &p)? } else { smriti_mcp::webhook::failed(db, &p, Host.now_ms())? }
                Ok(json!({"waiting":smriti_mcp::webhook::waiting(db)?}))
            }
            // The events an owner's wipe of the whole store reports (the wipe destroys the store without a `memory_erase` call).
            "webhook_wipe_events" => {
                let notes = smriti_mcp::all_notes(db)?;
                Ok(json!({"webhook":smriti_mcp::webhook::events(&notes, &Host).into_iter().map(|e| json!({"id":e.id,"body":e.body})).collect::<Vec<_>>()}))
            }
            "webhook_status" => {
                let s = smriti_mcp::webhook::status(db)?;
                Ok(json!({"waiting":s.waiting,"dropped":s.dropped}))
            }
            // What a search or an answer would have the reranker score: `{"op":"rerank_ask","scopes":s,"body":b,"embed":{..},"dim":d}`
            // -> `{"query":q,"texts":[..]}` (empty when there is nothing to score). The message is run read-only and its reply dropped.
            "rerank_ask" => {
                let mut pre = request["embed"]["vector"].as_array().map(|a| Precomputed {
                    model: request["embed"]["model"].as_str().unwrap_or("").to_string(),
                    vector: a.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect(),
                    batch: Vec::new(),
                });
                let mut asked = AskedRerank::default();
                let body = request["body"].as_str().unwrap_or("");
                // Only a read is run here: anything else would be done twice.
                let tool = serde_json::from_str::<Value>(body).ok().filter(|m| m["method"] == "tools/call").map(|m| m["params"]["name"].clone());
                if tool.is_some_and(|t| t == "memory_search" || t == "memory_answer") {
                    let mut models = Models { rerank: Some(&mut asked), embed: pre.as_mut().map(|p| p as &mut dyn smriti_memory::Embedder), chat: None, dim, brain: true, floor: request["floor"].as_f64().map(|f| f as f32), read: read_cfg(request) };
                    // `scope`: what the hooks narrowed the call to, so that nothing outside it is sent to be scored.
                    let mut access = Access { scopes: Scopes::parse(request["scopes"].as_str().unwrap_or("")), scope: parse_scope(&request["scope"]).map_err(MemoryError)? }.normalized();
                    smriti_mcp::handle_with(db, &Host, &mut access, body, &mut models);
                }
                Ok(json!({"query":asked.question,"texts":asked.texts}))
            }
            // The question's prompt, for the shell's chat call: `{"op":"answer_prepare","question":q,"embed":{..},"dim":d}`.
            "answer_prepare" => {
                let mut pre = request["embed"]["vector"].as_array().map(|a| Precomputed {
                    model: request["embed"]["model"].as_str().unwrap_or("").to_string(),
                    vector: a.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect(),
                    batch: Vec::new(),
                });
                let mut rerank = rerank_of(request);
                let mut models = Models { rerank: rerank.as_mut().map(|r| r as &mut dyn Rerank), embed: pre.as_mut().map(|p| p as &mut dyn smriti_memory::Embedder), chat: None, dim, brain: true, floor: request["floor"].as_f64().map(|f| f as f32), read: read_cfg(request) };
                let question = request["question"].as_str().unwrap_or("");
                let now = unsafe { h_now() } as i64;
                // `scope`: the call's own `scope` argument. Only notes inside it reach the model.
                let own = parse_scope(&request["scope"]).map_err(MemoryError)?;
                // With hooks (`auth`): `{"auth":{"scope":..,"candidates":true}}` lists the notes that would be offered,
                // `{"auth":{"scope":..,"results":[key]}}` offers only those the hooks' `after` let through.
                if let Some(auth) = request.get("auth").or(request.get("hooks")).filter(|a| a.is_object()) {
                    let scope = parse_scope(&auth["scope"]).map_err(MemoryError)?;
                    let scope = match (scope, own) { (Some(a), Some(b)) => Some(a.narrow(&b)), (a, b) => a.or(b) };
                    let scope = scope.filter(|s| !s.is_open());
                    let allowed: std::collections::BTreeSet<String> = auth["results"].as_array().into_iter().flatten().filter_map(|k| k.as_str().map(String::from)).collect();
                    let listing = auth["candidates"].as_bool() == Some(true);
                    let mut seen: Vec<Value> = Vec::new();
                    let mut filter = |t: &Target| {
                        if listing { seen.push(json!({"id":t.id,"kind":t.kind,"subject":t.subject})); true } else { allowed.contains(t.id) }
                    };
                    let p = smriti_mcp::answer::prepare_with(db, &mut models, question, now, scope.as_ref(), Some(&mut filter))?;
                    return Ok(if listing { json!({"candidates":seen}) } else { json!({"notes":p.notes.len(),"messages":p.messages}) });
                }
                let p = match own.filter(|s| !s.is_open()) {
                    Some(scope) => smriti_mcp::answer::prepare_with(db, &mut models, question, now, Some(&scope), None)?,
                    None => smriti_mcp::answer::prepare(db, &mut models, question, now)?,
                };
                Ok(json!({"notes":p.notes.len(),"messages":p.messages}))
            }
            // Whether a chat reply is in the expected form: the shell retries once when it is not.
            // Proofs only: the tables are made (and a store of an older form upgraded) now, not at the next activation.
            "recreate" => { smriti_mcp::create(db)?; MADE.with(|m| m.set(true)); Ok(json!({})) }
            "answer_ok" => Ok(json!({"ok":smriti_mcp::answer::parses(request["reply"].as_str().unwrap_or(""))})),
            "put" => {
                let (mut stored, mut reset) = (0, false);
                for it in request["items"].as_array().into_iter().flatten() {
                    let v: Vec<f32> = it["vector"].as_array().into_iter().flatten().filter_map(|x| x.as_f64().map(|f| f as f32)).collect();
                    if smriti_mcp::store_vector(db, dim, it["id"].as_i64().unwrap_or(0), it["model"].as_str().unwrap_or(""), &v)? { stored += 1 } else { reset = true }
                }
                Ok(json!({"stored":stored,"reset":reset}))
            }
            _ => Err(MemoryError("unknown op".into())),
        }
    };
    run(&mut db).unwrap_or_else(|e| json!({"err":e.to_string()}))
}
