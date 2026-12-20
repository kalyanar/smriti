//! The person's model settings, one per role (docs/SPEC-DEPLOY.md 4): any OpenAI-compatible endpoint, or Ollama
//! (`url = ollama` means its local OpenAI-compatible address). Unset means the role is off.
use smriti_memory::{Embedder, Kind, MemoryError};
use smriti_mcp::Chat;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone)]
pub struct Role {
    pub url: String,
    pub key: Option<String>,
    pub model: String,
    agent: ureq::Agent,
}

impl Role {
    /// `SMRITI_<ROLE>_URL`, `_KEY`, `_MODEL`. The URL is the API base (`https://api.openai.com/v1`, `ollama`, ...).
    pub fn from_env(role: &str) -> Option<Role> {
        let get = |s: &str| std::env::var(format!("SMRITI_{role}_{s}")).ok().filter(|v| !v.trim().is_empty());
        let url = get("URL")?;
        let url = if url == "ollama" { "http://127.0.0.1:11434/v1".to_string() } else { url.trim_end_matches('/').to_string() };
        let model = get("MODEL").unwrap_or_else(|| {
            eprintln!("smriti: SMRITI_{role}_URL is set but SMRITI_{role}_MODEL is not; the {role} role stays off");
            String::new()
        });
        if model.is_empty() {
            return None;
        }
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).build().into();
        Some(Role { url, key: get("KEY"), model, agent })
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

    fn post(&self, path: &str, body: &Value) -> Result<Value, MemoryError> {
        let mut req = self.agent.post(&format!("{}{path}", self.url));
        if let Some(k) = &self.key {
            req = req.header("authorization", &format!("Bearer {k}"));
        }
        let mut resp = req.send_json(body).map_err(|e| MemoryError(format!("model call failed: {e}")))?;
        resp.body_mut().read_json().map_err(|e| MemoryError(format!("model reply unreadable: {e}")))
    }

    /// One embedding, `/embeddings`.
    pub fn embed_one(&self, text: &str) -> Result<Vec<f32>, MemoryError> {
        let r = self.post("/embeddings", &json!({"model":self.model,"input":text}))?;
        let arr = r["data"][0]["embedding"].as_array().ok_or_else(|| MemoryError("the embedding reply has no vector".into()))?;
        Ok(arr.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect())
    }

    /// Many embeddings in one request (`input` is a list), in the order of `texts`.
    pub fn embed_many(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, MemoryError> {
        let r = self.post("/embeddings", &json!({"model":self.model,"input":texts}))?;
        let data = r["data"].as_array().ok_or_else(|| MemoryError("the embedding reply has no vectors".into()))?;
        let mut rows: Vec<(usize, Vec<f32>)> = data.iter().enumerate().filter_map(|(i, d)| Some((d["index"].as_u64().map_or(i, |x| x as usize), d["embedding"].as_array()?.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect()))).collect();
        rows.sort_by_key(|(i, _)| *i);
        if rows.len() != texts.len() {
            return Err(MemoryError("the embedding reply has the wrong number of vectors".into()));
        }
        Ok(rows.into_iter().map(|(_, v)| v).collect())
    }

    /// One chat completion, `/chat/completions`: the reply text.
    pub fn chat(&self, messages: Value) -> Result<String, MemoryError> {
        // `reasoning_effort: none` keeps reasoning models (Qwen3 on Ollama) from spending the call on a think block.
        let mut body = json!({"model":self.model,"messages":messages,"stream":false,"temperature":0,"response_format":{"type":"json_object"}});
        if let (Some(b), Some(extra)) = (body.as_object_mut(), smriti_mcp::chat_extras(&self.model).as_object()) {
            b.extend(extra.clone());
        }
        let r = self.post("/chat/completions", &body)?;
        if let Some(u) = r.get("usage") {
            eprintln!("smriti: chat {} tokens in {} out {} (reasoning {})", self.model, u["prompt_tokens"], u["completion_tokens"], u["completion_tokens_details"]["reasoning_tokens"]);
        }
        r["choices"][0]["message"]["content"].as_str().map(str::to_string).ok_or_else(|| MemoryError("the chat reply has no text".into()))
    }
}

/// The embedding role as the store's port.
pub struct HttpEmbed {
    pub role: Role,
    pub cache: Cache,
    /// Milliseconds spent in model calls during this request.
    pub ms: f64,
}
pub type Cache = std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<(String, Vec<f32>)>>>;
const CACHE_MAX: usize = 256;
impl Embedder for HttpEmbed {
    fn model(&self) -> &str {
        &self.role.model
    }
    fn embed(&mut self, text: &str, kind: Kind) -> Result<Vec<f32>, MemoryError> {
        // Only questions are cached: a note is embedded once, a question may be asked again.
        let key = format!("{}\u{1}{text}", self.role.model);
        if kind == Kind::Query
            && let Some((_, v)) = self.cache.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(k, _)| *k == key)
        {
            return Ok(v.clone());
        }
        let t = std::time::Instant::now();
        let v = self.role.embed_one(text);
        self.ms += t.elapsed().as_secs_f64() * 1000.0;
        let v = v?;
        if kind == Kind::Query {
            let mut c = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            if c.len() >= CACHE_MAX {
                c.pop_front();
            }
            c.push_back((key, v.clone()));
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
