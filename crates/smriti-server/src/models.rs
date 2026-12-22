//! The person's model settings, one per role (docs/SPEC-DEPLOY.md 4): any OpenAI-compatible endpoint, or Ollama
//! (`url = ollama` means its local OpenAI-compatible address). Unset means the role is off.
use smriti_memory::{Embedder, Kind, MemoryError};
use smriti_mcp::Chat;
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
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).http_status_as_error(false).build().into();
        Some(Role { url, key: get("KEY"), model, agent, omit: Arc::new(AtomicU8::new(0)) })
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
        // Some OpenAI-compatible providers refuse `response_format` or `temperature` with a 400. Both are sent first; a 400 whose
        // message names one of them is retried without it, and the role remembers, so the failed call happens once per process.
        // (A setting would need every person to find out which fields their provider dislikes; the provider's own error says so.
        // The replies are read for the first {...} block either way, so a model without JSON mode still answers.)
        let r = loop {
            let omit = self.omit.load(Ordering::Relaxed);
            let mut body = json!({"model":self.model,"messages":messages,"stream":false});
            if omit & NO_TEMPERATURE == 0 {
                body["temperature"] = json!(0);
            }
            if omit & NO_JSON_MODE == 0 {
                body["response_format"] = json!({"type":"json_object"});
            }
            if let (Some(b), Some(extra)) = (body.as_object_mut(), smriti_mcp::chat_extras(&self.model).as_object()) {
                b.extend(extra.clone());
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

#[cfg(test)]
mod tests {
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
        Role { url, key: None, model: "m".into(), agent, omit: Arc::new(AtomicU8::new(0)) }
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
