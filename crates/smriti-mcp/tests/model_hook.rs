//! The model call hook with a toy rewrite: upper case on the way out, lower case on the way back.
use serde_json::{Value, json};
use smriti_memory::MemoryError;
use smriti_mcp::model_hook::{self, Context, ModelHook, ModelRole};

struct Upper;
fn up(v: &mut Value) {
    match v {
        Value::String(s) => *s = s.to_uppercase(),
        Value::Array(a) => a.iter_mut().for_each(up),
        Value::Object(o) => o.iter_mut().filter(|(k, _)| *k != "role").for_each(|(_, v)| up(v)),
        _ => {}
    }
}
impl ModelHook for Upper {
    fn before_model(&self, _role: ModelRole, request: &mut Value) -> Result<Context, MemoryError> {
        up(request);
        Ok(Box::new("lower"))
    }
    fn after_model(&self, reply: String, context: Context) -> Result<String, MemoryError> {
        assert_eq!(context.downcast_ref::<&str>(), Some(&"lower"));
        Ok(reply.to_lowercase())
    }
}

struct Refuses;
impl ModelHook for Refuses {
    fn before_model(&self, _role: ModelRole, _request: &mut Value) -> Result<Context, MemoryError> {
        Err(MemoryError("no".into()))
    }
}

#[test]
fn a_hook_rewrites_what_goes_out_and_what_comes_back() {
    let messages = json!([{"role":"user","content":"the kiln is booked"}]);
    let reply = model_hook::chat(Some(&Upper), &messages, |sent| {
        assert_eq!(*sent, json!([{"role":"user","content":"THE KILN IS BOOKED"}]));
        Ok(sent[0]["content"].as_str().unwrap().to_string())
    });
    assert_eq!(reply.unwrap(), "the kiln is booked");
    model_hook::embed(Some(&Upper), &["a", "b"], |t| {
        assert_eq!(t, ["A", "B"]);
        Ok(())
    })
    .unwrap();
    model_hook::rerank(Some(&Upper), "q", &["a"], |q, t| {
        assert_eq!((q, t), ("Q", &["A"][..]));
        Ok(())
    })
    .unwrap();
}

#[test]
fn without_a_hook_nothing_changes_and_a_refusing_hook_sends_nothing() {
    assert!(model_hook::installed().is_none());
    let messages = json!([{"role":"user","content":"Mixed Case"}]);
    assert_eq!(model_hook::chat(None, &messages, |m| Ok(m[0]["content"].as_str().unwrap().to_string())).unwrap(), "Mixed Case");
    assert!(model_hook::chat(Some(&Refuses), &messages, |_| panic!("sent")).is_err());
    assert!(model_hook::embed::<()>(Some(&Refuses), &["a"], |_| panic!("sent")).is_err());
    assert!(model_hook::rerank::<()>(Some(&Refuses), "q", &["a"], |_, _| panic!("sent")).is_err());
}
