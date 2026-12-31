//! The model call hook (docs/MODEL-HOOK.md): a host may rewrite what is about to be sent to a model, and rewrite the reply
//! before Smriti reads it. Smriti ships none: with no hook installed every call goes out and comes back unchanged.
//!
//! `smriti serve` and every host that calls its models through [`chat`], [`embed`] and [`rerank`] pass through it. The hook
//! fails closed: when [`ModelHook::before_model`] errs, nothing is sent.
use serde_json::{Value, json};
use smriti_memory::MemoryError;
use std::any::Any;
use std::sync::OnceLock;

/// Which model is about to be called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelRole {
    /// The request is the OpenAI-style message list (`[{"role","content"}]`): answers and the brain's extraction.
    Chat,
    /// The request is a list of strings to embed (notes, facts, questions). There is no text reply.
    Embed,
    /// The request is `{"query": "...", "texts": ["..."]}`. There is no text reply.
    Rerank,
}

/// What a hook remembers about one call, handed back to it with the reply.
pub type Context = Box<dyn Any + Send>;

pub trait ModelHook: Send + Sync {
    /// Rewrites `request` in place (its shape, and for lists the number of items, must stay). An error stops the call.
    fn before_model(&self, role: ModelRole, request: &mut Value) -> Result<Context, MemoryError>;
    /// The reply of a [`ModelRole::Chat`] call, as it should be read. `context` is what `before_model` returned for it.
    fn after_model(&self, reply: String, context: Context) -> Result<String, MemoryError> {
        let _ = context;
        Ok(reply)
    }
}

static HOOK: OnceLock<&'static dyn ModelHook> = OnceLock::new();

/// Installs the process's hook. Call once at start-up, before any model call; `false`: one was installed already.
pub fn install(hook: &'static dyn ModelHook) -> bool {
    HOOK.set(hook).is_ok()
}

/// The installed hook, if any.
pub fn installed() -> Option<&'static dyn ModelHook> {
    HOOK.get().copied()
}

fn texts_of(v: &Value, n: usize) -> Result<Vec<&str>, MemoryError> {
    v.as_array()
        .filter(|a| a.len() == n)
        .and_then(|a| a.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
        .ok_or_else(|| MemoryError("the model hook changed the number or type of texts".into()))
}

/// One chat call through `hook`: `send` gets the rewritten messages, the caller gets the rewritten reply.
pub fn chat(hook: Option<&dyn ModelHook>, messages: &Value, send: impl FnOnce(&Value) -> Result<String, MemoryError>) -> Result<String, MemoryError> {
    let Some(hook) = hook else { return send(messages) };
    let mut request = messages.clone();
    let context = hook.before_model(ModelRole::Chat, &mut request)?;
    hook.after_model(send(&request)?, context)
}

/// One embeddings call through `hook`.
pub fn embed<T>(hook: Option<&dyn ModelHook>, texts: &[&str], send: impl FnOnce(&[&str]) -> Result<T, MemoryError>) -> Result<T, MemoryError> {
    let Some(hook) = hook else { return send(texts) };
    let mut request = json!(texts);
    hook.before_model(ModelRole::Embed, &mut request)?;
    send(&texts_of(&request, texts.len())?)
}

/// One rerank call through `hook`. The scores come back in the order of the texts, so they need no rewriting.
pub fn rerank<T>(hook: Option<&dyn ModelHook>, query: &str, texts: &[&str], send: impl FnOnce(&str, &[&str]) -> Result<T, MemoryError>) -> Result<T, MemoryError> {
    let Some(hook) = hook else { return send(query, texts) };
    let mut request = json!({"query": query, "texts": texts});
    hook.before_model(ModelRole::Rerank, &mut request)?;
    let query = request["query"].as_str().ok_or_else(|| MemoryError("the model hook removed the query".into()))?;
    send(query, &texts_of(&request["texts"], texts.len())?)
}
