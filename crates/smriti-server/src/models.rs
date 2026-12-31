//! The person's model settings, one per role (docs/SPEC-DEPLOY.md 4): any OpenAI-compatible endpoint, or Ollama
//! (`url = ollama` means its local OpenAI-compatible address). Unset means the role is off.
use smriti_memory::{Embedder, Kind, MemoryError};
use smriti_mcp::{Chat, Rerank, model_hook};
use smriti_mcp::model_hook::ModelHook;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

const NO_JSON_MODE: u8 = 1;
const NO_TEMPERATURE: u8 = 2;

#[derive(Clone)]
pub struct Role {
    pub url: String,
    pub key: Option<String>,
    pub model: String,
    agent: ureq::Agent,
    /// Request fields this endpoint has refused (`NO_*` bits), learned from a 400 that named them and shared by clones of the role.
    omit: Arc<AtomicU8>,
    /// Texts per embeddings request (SMRITI_EMBED_BATCH, 1 to 100, default 32).
    pub batch: usize,
    /// Ask the endpoint itself for vectors of this width (`dimensions`, SMRITI_EMBED_API_DIMS=1 with SMRITI_EMBED_DIMS) instead of only cutting them here.
    pub api_dims: Option<usize>,
    /// The host's model call hook (docs/MODEL-HOOK.md): every call of this role passes through it.
    pub hook: Option<&'static dyn ModelHook>,
}

impl Role {
    /// `SMRITI_<ROLE>_URL`, `_KEY`, `_MODEL`. The URL is the API base (`https://api.openai.com/v1`, `ollama`, ...).
    pub fn from_env(role: &str) -> Option<Role> {
        let get = |s: &str| std::env::var(format!("SMRITI_{role}_{s}")).ok().filter(|v| !v.trim().is_empty());
        let url = get("URL")?;
        // `ollama`: a local Ollama. `workers-ai`: Cloudflare Workers AI's OpenAI-compatible endpoint for the account in
        // SMRITI_<ROLE>_ACCOUNT (or CLOUDFLARE_ACCOUNT_ID); the key is a Cloudflare API token with Workers AI access.
        let url = match url.as_str() {
            "ollama" => "http://127.0.0.1:11434/v1".to_string(),
            "workers-ai" => match get("ACCOUNT").or_else(|| std::env::var("CLOUDFLARE_ACCOUNT_ID").ok().filter(|v| !v.trim().is_empty())) {
                Some(a) => format!("https://api.cloudflare.com/client/v4/accounts/{}/ai/v1", a.trim()),
                None => {
                    eprintln!("smriti: SMRITI_{role}_URL=workers-ai needs SMRITI_{role}_ACCOUNT or CLOUDFLARE_ACCOUNT_ID; the {role} role stays off");
                    return None;
                }
            },
            _ => url.trim_end_matches('/').to_string(),
        };
        let model = get("MODEL").unwrap_or_else(|| {
            eprintln!("smriti: SMRITI_{role}_URL is set but SMRITI_{role}_MODEL is not; the {role} role stays off");
            String::new()
        });
        if model.is_empty() {
            return None;
        }
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).http_status_as_error(false).build().into();
        let batch = std::env::var("SMRITI_EMBED_BATCH").ok().and_then(|v| v.trim().parse::<usize>().ok()).map_or(32, |n| n.clamp(1, 100));
        Some(Role { url, key: get("KEY"), model, agent, omit: Arc::new(AtomicU8::new(0)), batch, api_dims: None, hook: model_hook::installed() })
    }

    /// The brain's role, `SMRITI_BRAIN_URL` / `_MODEL` / `_KEY` (SMRITI_BRAIN itself is only the on/off switch): what is not set is the chat
    /// role's, except that a URL of its own brings its own key and model (a key for one endpoint is never sent to another). With none of
    /// them set it is the chat role, so the brain can run on a cheap model and answers on a better one, or the reverse.
    pub fn brain_from_env(chat: Option<&Role>) -> Option<Role> {
        let get = |s: &str| std::env::var(format!("SMRITI_BRAIN_{s}")).ok().filter(|v| !v.trim().is_empty());
        if get("URL").is_some() {
            return Role::from_env("BRAIN"); // its own endpoint: all of it its own
        }
        let (model, key) = (get("MODEL"), get("KEY"));
        let base = chat?;
        if model.is_none() && key.is_none() {
            return Some(base.clone());
        }
        Some(Role { model: model.unwrap_or_else(|| base.model.clone()), key: key.or_else(|| base.key.clone()), ..base.clone() })
    }

    /// The HTTP status and the reply body (parsed as JSON when it is, else as a string) of one POST.
    fn post_raw(&self, path: &str, body: &Value) -> Result<(u16, Value), MemoryError> {
        let mut req = self.agent.post(&format!("{}{path}", self.url));
        if let Some(k) = &self.key {
            req = req.header("authorization", &format!("Bearer {k}"));
        }
        let mut resp = req.send_json(body).map_err(|e| MemoryError(format!("model call failed: {e}")))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().map_err(|e| MemoryError(format!("model reply unreadable: {e}")))?;
        Ok((status, serde_json::from_str(&text).unwrap_or(Value::String(text))))
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, MemoryError> {
        let (status, v) = self.post_raw(path, body)?;
        if status >= 400 {
            return Err(MemoryError(format!("model call failed: http status: {status}")));
        }
        if v.is_string() {
            return Err(MemoryError("model reply unreadable: not JSON".into()));
        }
        Ok(v)
    }

    fn embed_body(&self, input: Value) -> Value {
        let mut b = json!({"model":self.model,"input":input});
        if let Some(d) = self.api_dims { b["dimensions"] = d.into() }
        b
    }

    /// One embedding, `/embeddings`.
    pub fn embed_one(&self, text: &str) -> Result<Vec<f32>, MemoryError> {
        let r = model_hook::embed(self.hook, &[text], |t| self.post("/embeddings", &self.embed_body(json!(t[0]))))?;
        let arr = r["data"][0]["embedding"].as_array().ok_or_else(|| MemoryError("the embedding reply has no vector".into()))?;
        Ok(arr.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect())
    }

    /// Many embeddings, `batch` texts to a request (`input` is a list), in the order of `texts`. Logs the calls saved against one
    /// request per text.
    pub fn embed_many(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, MemoryError> {
        let mut all = Vec::with_capacity(texts.len());
        let mut calls = 0;
        for chunk in texts.chunks(self.batch.max(1)) {
            calls += 1;
            let r = model_hook::embed(self.hook, chunk, |t| self.post("/embeddings", &self.embed_body(json!(t))))?;
            let data = r["data"].as_array().ok_or_else(|| MemoryError("the embedding reply has no vectors".into()))?;
            let mut rows: Vec<(usize, Vec<f32>)> = data.iter().enumerate().filter_map(|(i, d)| Some((d["index"].as_u64().map_or(i, |x| x as usize), d["embedding"].as_array()?.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect()))).collect();
            rows.sort_by_key(|(i, _)| *i);
            if rows.len() != chunk.len() {
                return Err(MemoryError("the embedding reply has the wrong number of vectors".into()));
            }
            all.extend(rows.into_iter().map(|(_, v)| v));
        }
        if texts.len() > 1 {
            eprintln!("smriti: embed batch texts={} requests={calls} saved_calls={} batch_size={}", texts.len(), texts.len() - calls, self.batch);
        }
        Ok(all)
    }

    /// One chat completion, `/chat/completions`: the reply text.
    pub fn chat(&self, messages: Value) -> Result<String, MemoryError> {
        model_hook::chat(self.hook, &messages, |m| self.send_chat(m.clone()))
    }

    fn send_chat(&self, messages: Value) -> Result<String, MemoryError> {
        // `reasoning_effort: none` keeps reasoning models (Qwen3 on Ollama) from spending the call on a think block.
        // Some OpenAI-compatible providers refuse `response_format` or `temperature` with a 400. Both are sent first; a 400 whose
        // message names one of them is retried without it, and the role remembers, so the failed call happens once per process.
        // (A setting would need every person to find out which fields their provider dislikes; the provider's own error says so.
        // The replies are read for the first {...} block either way, so a model without JSON mode still answers.)
        let r = loop {
            let omit = self.omit.load(Ordering::Relaxed);
            let mut body = json!({"model":self.model,"messages":messages,"stream":false});
            if omit & NO_JSON_MODE == 0 {
                body["response_format"] = json!({"type":"json_object"});
            }
            if let (Some(b), Some(extra)) = (body.as_object_mut(), smriti_mcp::chat_extras(&self.model).as_object()) {
                b.extend(extra.clone());
            }
            // Temperature is set only where chat_extras sets it (open-weight families); a provider that refuses it has it taken out.
            if omit & NO_TEMPERATURE != 0
                && let Some(b) = body.as_object_mut()
            {
                b.remove("temperature");
            }
            let (status, v) = self.post_raw("/chat/completions", &body)?;
            if status == 400 {
                let said = v.to_string().to_lowercase();
                let bit = if omit & NO_JSON_MODE == 0 && (said.contains("response_format") || said.contains("json_object") || said.contains("json mode")) {
                    NO_JSON_MODE
                } else if omit & NO_TEMPERATURE == 0 && said.contains("temperature") {
                    NO_TEMPERATURE
                } else {
                    0
                };
                if bit != 0 {
                    eprintln!("smriti: chat {} refused {}; retrying without it", self.model, if bit == NO_JSON_MODE { "response_format" } else { "temperature" });
                    self.omit.fetch_or(bit, Ordering::Relaxed);
                    continue;
                }
            }
            if status >= 400 {
                return Err(MemoryError(format!("model call failed: http status: {status}")));
            }
            break v;
        };
        if let Some(u) = r.get("usage") {
            eprintln!("smriti: chat {} tokens in {} (cached {}) out {} (reasoning {})", self.model, u["prompt_tokens"], u["prompt_tokens_details"]["cached_tokens"], u["completion_tokens"], u["completion_tokens_details"]["reasoning_tokens"]);
        }
        r["choices"][0]["message"]["content"].as_str().map(str::to_string).ok_or_else(|| MemoryError("the chat reply has no text".into()))
    }
}

/// The embedding role as the store's port.
pub struct HttpEmbed {
    pub role: Role,
    pub cache: Cache,
    /// The stored vector width, part of the cache key (a query embedded for another width is never reused).
    pub dim: usize,
    /// Milliseconds spent in model calls during this request.
    pub ms: f64,
}
/// The query-embedding LRU (SMRITI_QUERY_CACHE entries, default 256, 0 = off), shared by every request of this process.
pub type Cache = std::sync::Arc<std::sync::Mutex<smriti_mcp::cheap::QueryCache>>;
impl Embedder for HttpEmbed {
    fn model(&self) -> &str {
        &self.role.model
    }
    fn embed(&mut self, text: &str, kind: Kind) -> Result<Vec<f32>, MemoryError> {
        // Only questions are cached: a note is embedded once, a question may be asked again.
        let key = smriti_mcp::cheap::QueryCache::key(&self.role.model, self.dim, text);
        if kind == Kind::Query
            && let Some(v) = self.cache.lock().unwrap_or_else(|p| p.into_inner()).get(&key)
        {
            eprintln!("smriti: query embedding cache hit saved_calls=1 saved_chars={}", text.chars().count());
            return Ok(v);
        }
        let t = std::time::Instant::now();
        let v = self.role.embed_one(text);
        self.ms += t.elapsed().as_secs_f64() * 1000.0;
        let v = v?;
        if kind == Kind::Query {
            self.cache.lock().unwrap_or_else(|p| p.into_inner()).put(key, v.clone());
        }
        Ok(v)
    }
    fn embed_batch(&mut self, texts: &[&str], _kind: Kind) -> Result<Vec<Vec<f32>>, MemoryError> {
        let t = std::time::Instant::now();
        let v = self.role.embed_many(texts);
        self.ms += t.elapsed().as_secs_f64() * 1000.0;
        v
    }
}

/// The chat role as the tools' port.
pub struct HttpChat {
    pub role: Role,
    pub ms: f64,
}
impl Chat for HttpChat {
    fn model(&self) -> &str {
        &self.role.model
    }
    fn complete(&mut self, messages: &serde_json::Value) -> Result<String, MemoryError> {
        let t = std::time::Instant::now();
        let r = self.role.chat(messages.clone());
        self.ms += t.elapsed().as_secs_f64() * 1000.0;
        r
    }
}

/// The reranker (`SMRITI_RERANK`): a cross-encoder taking Workers AI's `{query, contexts}` request.
#[derive(Clone)]
pub struct Reranker {
    pub url: String,
    key: Option<String>,
    agent: ureq::Agent,
    hook: Option<&'static dyn ModelHook>,
}
impl Reranker {
    /// `SMRITI_RERANK`: `workers-ai` (the account in SMRITI_RERANK_ACCOUNT or CLOUDFLARE_ACCOUNT_ID, the model in
    /// SMRITI_RERANK_MODEL) or the whole URL of an endpoint of the same shape; unset or `off`: none. The key is SMRITI_RERANK_KEY.
    pub fn from_env() -> Option<Reranker> {
        let get = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let url = get("SMRITI_RERANK").filter(|v| v != "off")?;
        let url = if url == "workers-ai" {
            let Some(account) = get("SMRITI_RERANK_ACCOUNT").or_else(|| get("CLOUDFLARE_ACCOUNT_ID")) else {
                eprintln!("smriti: SMRITI_RERANK=workers-ai needs SMRITI_RERANK_ACCOUNT or CLOUDFLARE_ACCOUNT_ID; no reranking");
                return None;
            };
            let model = get("SMRITI_RERANK_MODEL").unwrap_or_else(|| "@cf/baai/bge-reranker-base".into());
            format!("https://api.cloudflare.com/client/v4/accounts/{account}/ai/run/{model}")
        } else {
            url
        };
        Some(Reranker::new(url, get("SMRITI_RERANK_KEY"), Duration::from_secs(5)))
    }
    fn new(url: String, key: Option<String>, wait: Duration) -> Reranker {
        Reranker { url, key, agent: ureq::Agent::config_builder().timeout_global(Some(wait)).build().into(), hook: model_hook::installed() }
    }
}
impl Rerank for Reranker {
    fn rerank(&mut self, question: &str, texts: &[&str]) -> Result<Vec<f32>, MemoryError> {
        model_hook::rerank(self.hook, question, texts, |q, t| self.send(q, t))
    }
}

impl Reranker {
    fn send(&self, question: &str, texts: &[&str]) -> Result<Vec<f32>, MemoryError> {
        let mut req = self.agent.post(&self.url);
        if let Some(k) = &self.key {
            req = req.header("authorization", &format!("Bearer {k}"));
        }
        let contexts: Vec<Value> = texts.iter().map(|t| json!({"text":t})).collect();
        let mut resp = req.send_json(json!({"query":question,"contexts":contexts})).map_err(|e| MemoryError(format!("rerank call failed: {e}")))?;
        let body: Value = resp.body_mut().read_json().map_err(|e| MemoryError(format!("rerank reply unreadable: {e}")))?;
        scores(&body, texts.len())
    }
}

/// `{response: [{id, score}]}` (inside `result` over REST), as one score per text in the order sent.
fn scores(body: &Value, n: usize) -> Result<Vec<f32>, MemoryError> {
    let list = body["result"]["response"].as_array().or_else(|| body["response"].as_array()).ok_or_else(|| MemoryError("the rerank reply has no scores".into()))?;
    let mut out = vec![None; n];
    for r in list {
        if let (Some(i), Some(s)) = (r["id"].as_u64(), r["score"].as_f64())
            && let Some(slot) = out.get_mut(i as usize)
        {
            *slot = Some(s as f32);
        }
    }
    out.into_iter().collect::<Option<Vec<f32>>>().ok_or_else(|| MemoryError("the rerank reply does not score every text".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};

    /// A one-thread fake `/embeddings` endpoint on a free loopback port: answers a vector per input text, records each request body.
    fn fake(bodies: Arc<Mutex<Vec<Value>>>) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut buf = vec![0u8; 65536];
                let mut n = s.read(&mut buf).unwrap_or(0);
                let head_end = |b: &[u8]| b.windows(4).position(|w| w == b"\r\n\r\n");
                while head_end(&buf[..n]).is_none() { n += s.read(&mut buf[n..]).unwrap_or(0) }
                let h = head_end(&buf[..n]).unwrap() + 4;
                let len: usize = String::from_utf8_lossy(&buf[..h]).lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok())).unwrap_or(0);
                while n < h + len { n += s.read(&mut buf[n..]).unwrap_or(0) }
                let body: Value = serde_json::from_slice(&buf[h..h + len]).unwrap();
                let count = body["input"].as_array().map_or(1, Vec::len);
                let data: Vec<Value> = (0..count).map(|i| json!({"index":i,"embedding":[1.0,0.5,0.25,0.125]})).collect();
                bodies.lock().unwrap().push(body);
                let out = json!({"data":data}).to_string();
                let _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}", out.len());
            }
        });
        url
    }
    fn role(url: String, batch: usize, api_dims: Option<usize>) -> Role {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).build().into();
        Role { url, key: None, model: "toy".into(), agent, omit: Arc::new(AtomicU8::new(0)), batch, api_dims, hook: None }
    }

    #[test]
    fn rerank_scores_come_back_in_the_order_sent_and_a_dead_or_partial_reply_is_an_error() {
        let ok = json!({"result":{"response":[{"id":1,"score":0.9},{"id":0,"score":0.1}]}});
        assert_eq!(scores(&ok, 2).unwrap(), [0.1, 0.9]);
        assert!(scores(&ok, 3).is_err() && scores(&json!({"success":false}), 1).is_err());
        // Nothing answers: the call gives up after the wait, so a read is never held up by it.
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut r = Reranker::new(format!("http://{}", dead.local_addr().unwrap()), None, Duration::from_millis(200));
        let t = std::time::Instant::now();
        assert!(r.rerank("q", &["a"]).is_err() && t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_chat_request_has_sampling_settings_only_for_open_weight_models() {
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let mut r = role(fake(bodies.clone()), 1, None);
        for model in ["claude-haiku-5-5", "a-model-not-in-any-list", "gemma-4-26b"] {
            r.model = model.into();
            let _ = r.chat(json!([{"role":"user","content":"hello"}])); // the fake has no chat reply: only the request matters
        }
        let b = bodies.lock().unwrap();
        assert!(b.iter().take(2).all(|x| ["temperature", "top_p", "top_k"].iter().all(|k| x.get(k).is_none())), "{b:?}");
        assert_eq!(b[2]["temperature"], 0, "{b:?}");
    }

    /// A toy hook: upper case on the way out.
    struct Upper;
    impl ModelHook for Upper {
        fn before_model(&self, _role: model_hook::ModelRole, request: &mut Value) -> Result<model_hook::Context, MemoryError> {
            *request = serde_json::from_str(&request.to_string().to_uppercase().replace("\"CONTENT\"", "\"content\"").replace("\"ROLE\"", "\"role\"")).unwrap();
            Ok(Box::new(()))
        }
    }

    #[test]
    fn every_request_of_a_role_passes_through_the_model_hook() {
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let mut r = role(fake(bodies.clone()), 2, None);
        r.hook = Some(&Upper);
        r.embed_one("one kiln").unwrap();
        r.embed_many(&["a", "b", "c"]).unwrap();
        let _ = r.chat(json!([{"role":"user","content":"hello"}])); // the fake has no chat reply: only the request matters
        let b = bodies.lock().unwrap();
        assert_eq!(b[0]["input"], "ONE KILN", "{b:?}");
        assert_eq!((&b[1]["input"], &b[2]["input"]), (&json!(["A", "B"]), &json!(["C"])), "{b:?}");
        assert_eq!(b[3]["messages"][0]["content"], "HELLO", "{b:?}");
    }

    #[test]
    fn embeddings_go_out_in_batches_of_the_configured_size() {
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let r = role(fake(bodies.clone()), 4, Some(512));
        let texts: Vec<String> = (0..10).map(|i| format!("note {i}")).collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        assert_eq!(r.embed_many(&refs).unwrap().len(), 10);
        let b = bodies.lock().unwrap();
        assert_eq!(b.iter().map(|x| x["input"].as_array().unwrap().len()).collect::<Vec<_>>(), [4, 4, 2], "10 texts, 3 requests");
        assert!(b.iter().all(|x| x["dimensions"] == 512), "the endpoint is asked for the width");
    }

    #[test]
    fn a_repeated_question_costs_no_second_call_and_width_is_part_of_the_key() {
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let cache: Cache = Arc::new(Mutex::new(smriti_mcp::cheap::QueryCache::new(8)));
        let url = fake(bodies.clone());
        let mut e = HttpEmbed { role: role(url.clone(), 32, None), cache: cache.clone(), dim: 4, ms: 0.0 };
        e.embed("What is  my passport number?", Kind::Query).unwrap();
        e.embed(" what is my passport number? ", Kind::Query).unwrap();
        assert_eq!(bodies.lock().unwrap().len(), 1, "the second, differently spaced and cased, was served from the cache");
        let mut other = HttpEmbed { role: role(url.clone(), 32, None), cache: cache.clone(), dim: 2, ms: 0.0 };
        other.embed("what is my passport number?", Kind::Query).unwrap();
        assert_eq!(bodies.lock().unwrap().len(), 2, "another width is another key");
        e.embed("a note body", Kind::Document).unwrap();
        e.embed("a note body", Kind::Document).unwrap();
        assert_eq!(bodies.lock().unwrap().len(), 4, "documents are never cached");
        assert_eq!(cache.lock().unwrap().hits, 1);
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// A stub chat endpoint that answers 400 to any request holding a field in `refuse`, naming it; returns the bodies it saw.
    fn stub(refuse: &'static [&'static str]) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let body = loop {
                    let n = c.read(&mut chunk).unwrap_or(0);
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(i) = text.find("\r\n\r\n") {
                        let len = text.to_lowercase().split("content-length:").nth(1).and_then(|r| r.trim().split("\r\n").next()?.trim().parse::<usize>().ok()).unwrap_or(0);
                        if buf.len() >= i + 4 + len { break text[i + 4..].to_string(); }
                    }
                    if n == 0 { break String::new(); }
                };
                log.lock().unwrap().push(body.clone());
                let (code, reply) = match refuse.iter().find(|f| body.contains(&format!("\"{f}\""))) {
                    Some(f) => (400, format!("{{\"error\":{{\"message\":\"unsupported parameter: {f}\"}}}}")),
                    None => (200, "{\"choices\":[{\"message\":{\"content\":\"text {\\\"answer\\\":\\\"ok\\\"}\"}}]}".to_string()),
                };
                let _ = write!(c, "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len());
            }
        });
        (url, seen)
    }
    fn role(url: String) -> Role {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).http_status_as_error(false).build().into();
        Role { url, key: None, model: "gemma-4-26b".into(), agent, omit: Arc::new(AtomicU8::new(0)), batch: 32, api_dims: None, hook: None }
    }

    #[test]
    fn a_provider_that_refuses_response_format_and_temperature_is_retried_without_them_once() {
        let (url, seen) = stub(&["response_format", "temperature"]);
        let r = role(url);
        let msgs = json!([{"role":"user","content":"hi"}]);
        assert!(r.chat(msgs.clone()).unwrap().contains("answer"));
        assert_eq!(seen.lock().unwrap().len(), 3, "full request, then without response_format, then without temperature");
        // Learned: the next call goes out clean in one request.
        assert!(r.chat(msgs).is_ok());
        let all = seen.lock().unwrap().clone();
        assert_eq!(all.len(), 4);
        assert!(!all[3].contains("response_format") && !all[3].contains("temperature"));
    }

    #[test]
    fn a_provider_that_accepts_both_gets_both() {
        let (url, seen) = stub(&[]);
        assert!(role(url).chat(json!([{"role":"user","content":"hi"}])).is_ok());
        let all = seen.lock().unwrap().clone();
        assert_eq!(all.len(), 1);
        assert!(all[0].contains("response_format") && all[0].contains("temperature"));
    }

    #[test]
    fn a_400_that_names_no_field_is_an_error() {
        let (url, seen) = stub(&["messages"]);
        assert!(role(url).chat(json!([{"role":"user","content":"hi"}])).is_err());
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
