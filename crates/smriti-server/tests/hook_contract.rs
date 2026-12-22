//! The remote hook wire contract (docs/HOOKS.md, "Remote hook contract") against the fixture docs/hook-contract.json: a stub
//! hook service on a local port records what it is sent and answers with the fixture's replies. Synthetic notes only.
use serde_json::{Value, json};
use smriti_mcp::access::Access;
use smriti_mcp::hooks::Chain;
use smriti_mcp::{Env, Models, Scopes, handle_hooked};
use smriti_memory::native::Native;
use smriti_server::hookcfg;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

static N: AtomicUsize = AtomicUsize::new(0);
struct E;
impl Env for E {
    fn now_ms(&self) -> i64 { 1_700_000_000_000 + N.fetch_add(1000, Ordering::Relaxed) as i64 }
    fn random(&self, out: &mut [u8]) { for b in out.iter_mut() { *b = N.fetch_add(7, Ordering::Relaxed) as u8 } }
}
fn fixture() -> Value {
    serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/hook-contract.json")).unwrap()).unwrap()
}

type Seen = Arc<Mutex<Vec<(String, Vec<(String, String)>, Value)>>>;
/// A stub hook service: `answer(path, body)` gives `(status, reply body, delay)`. Returns its base URL and the requests it saw.
fn stub(answer: impl Fn(&str, &Value) -> (u16, String, Duration) + Send + 'static) -> (String, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let seen: Seen = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let (head_end, len) = loop {
                let n = s.read(&mut chunk).unwrap_or(0);
                if n == 0 { break (0, 0) }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                    let len = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0usize);
                    break (i + 4, len);
                }
            };
            while head_end > 0 && buf.len() < head_end + len {
                let n = s.read(&mut chunk).unwrap_or(0);
                if n == 0 { break }
                buf.extend_from_slice(&chunk[..n]);
            }
            if head_end == 0 { continue }
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let headers: Vec<(String, String)> = head.lines().skip(1).filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string())).collect();
            let body: Value = serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
            let (status, reply, delay) = answer(&path, &body);
            log.lock().unwrap().push((path, headers, body));
            std::thread::sleep(delay);
            let _ = write!(s, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len());
        }
    });
    (url, seen)
}

fn call(db: &mut Native, specs: &str, tool: &str, args: Value) -> Value {
    let specs = hookcfg::parse(specs).unwrap();
    let mut boxed = hookcfg::instantiate(&specs);
    let mut chain = Chain::new("local");
    for h in boxed.iter_mut() {
        chain.push(&mut **h);
    }
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
    let (r, _) = handle_hooked(db, &E, &mut Access::open(Scopes::ALL), &mut chain, &body, &mut Models::none());
    serde_json::from_str(&r.unwrap()).unwrap()
}
fn db() -> Native {
    let mut d = Native::in_memory().unwrap();
    smriti_mcp::create(&mut d).unwrap();
    d
}
/// Replaces the request id by the placeholder (after checking that it is one non-empty string).
fn plain(mut v: Value) -> Value {
    assert!(v["request_id"].as_str().is_some_and(|s| !s.is_empty()));
    v["request_id"] = json!("<request_id>");
    v
}
fn texts(v: &Value) -> String { v["result"]["content"][0]["text"].as_str().unwrap_or("").to_string() }

#[test]
fn before_done_and_error_have_the_documented_shapes() {
    let f = fixture();
    let (reply_allow, reply_deny, reply_done) = (f["before"]["reply_allow"].to_string(), f["before"]["reply_deny"].to_string(), f["done"]["reply"].to_string());
    let deny = Arc::new(Mutex::new(false));
    let d2 = deny.clone();
    let (url, seen) = stub(move |path, _| match path {
        "/before" => (200, if *d2.lock().unwrap() { reply_deny.clone() } else { reply_allow.clone() }, Duration::ZERO),
        _ => (200, reply_done.clone(), Duration::ZERO),
    });
    let cfg = format!(r#"[{{"id":"contract","url":"{url}","timeout_ms":2000}}]"#);
    let mut d = db();
    // An allowed remember: /before then /done(effect).
    let args = f["before"]["request"]["op"]["args"].clone();
    let r = call(&mut d, &cfg, "memory_remember", args.clone());
    assert_eq!(r["result"]["isError"], false, "{r}");
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["/before", "/done"]);
        assert_eq!(plain(s[0].2.clone()), f["before"]["request"]);
        assert_eq!(plain(s[1].2.clone()), f["done"]["request"]);
        assert_eq!(s[0].2["request_id"], s[1].2["request_id"]);
        let h = &s[0].1;
        assert!(h.iter().any(|(k, v)| k == "content-type" && v.starts_with("application/json")));
        assert!(!h.iter().any(|(k, _)| k == "authorization"), "no token configured: no Authorization header");
    }
    // A deny: the caller sees `Not allowed: <reason>`, the earlier-allowed hooks (here none) hear no_effect, the denier is not told.
    seen.lock().unwrap().clear();
    *deny.lock().unwrap() = true;
    let r = call(&mut d, &cfg, "memory_remember", args);
    assert_eq!(r["result"]["isError"], true);
    assert_eq!(texts(&r), "Not allowed: over budget");
    assert_eq!(seen.lock().unwrap().iter().map(|x| x.0.clone()).collect::<Vec<_>>(), ["/before"]);
}

#[test]
fn a_rewrite_in_the_reply_changes_what_is_stored() {
    let f = fixture();
    let reply = f["before"]["reply_allow_rewrite"].to_string();
    let (url, _) = stub(move |path, _| (200, if path == "/before" { reply.clone() } else { "{}".into() }, Duration::ZERO));
    let mut d = db();
    let r = call(&mut d, &format!(r#"[{{"id":"rw","url":"{url}"}}]"#), "memory_remember", f["before"]["request"]["op"]["args"].clone());
    assert_eq!(r["result"]["isError"], false, "{r}");
    let key = r["result"]["structuredContent"]["key"].as_str().unwrap().to_string();
    let item = call(&mut d, "[]", "memory_item", json!({"key": key}));
    assert_eq!(item["result"]["structuredContent"]["text"], "Synthetic note one (checked)");
}

#[test]
fn after_has_the_documented_shape_and_may_only_remove_or_redact() {
    let f = fixture();
    let mut d = db();
    for (t, sub) in [("Synthetic note one", "demo"), ("Synthetic note two", "demo2")] {
        call(&mut d, "[]", "memory_remember", json!({"text": t, "kind": "fact", "subject": sub}));
    }
    let hits = call(&mut d, "[]", "memory_search", json!({"query": "Synthetic"}));
    let keys: Vec<String> = hits["result"]["structuredContent"]["hits"].as_array().unwrap().iter().map(|h| h["key"].as_str().unwrap().to_string()).collect();
    assert_eq!(keys.len(), 2, "{hits}");
    // The stub keeps only the first note, with redacted text (and tries to smuggle in a note that was never there).
    let keep = keys[0].clone();
    let (url, seen) = stub(move |path, body| match path {
        "/after" => {
            let n = body["output"]["notes"].as_array().unwrap().iter().find(|n| n["key"] == keep.as_str()).unwrap();
            (200, json!({"notes": [{"key": keep, "text": n["text"].as_str().unwrap().replace("note", "[redacted]")}, {"key": "invented", "text": "x"}]}).to_string(), Duration::ZERO)
        }
        "/before" => (200, r#"{"verdict":"allow"}"#.into(), Duration::ZERO),
        _ => (200, "{}".into(), Duration::ZERO),
    });
    let r = call(&mut d, &format!(r#"[{{"id":"af","url":"{url}","ops":["search"]}}]"#), "memory_search", json!({"query": "Synthetic"}));
    let out = &r["result"]["structuredContent"];
    assert_eq!(out["count"], 1);
    assert_eq!(out["hits"][0]["key"], keys[0].as_str());
    assert!(out["hits"][0]["text"].as_str().unwrap().contains("[redacted]"));
    let s = seen.lock().unwrap();
    let after = s.iter().find(|x| x.0 == "/after").unwrap();
    let req = plain(after.2.clone());
    assert_eq!(req["op"], f["after"]["request"]["op"]);
    assert_eq!(req["principal"], "local");
    assert_eq!(req["output"]["notes"].as_array().unwrap().len(), 2);
    for n in req["output"]["notes"].as_array().unwrap() {
        assert_eq!(n.as_object().unwrap().keys().cloned().collect::<std::collections::BTreeSet<_>>(), ["key", "kind", "subject", "text"].iter().map(|s| s.to_string()).collect());
    }
    assert_eq!(s.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["/before", "/after", "/done"]);
}

#[test]
fn error_is_sent_before_done_when_a_call_fails_after_it_was_allowed() {
    let (url, seen) = stub(|path, body| (200, match path { "/before" => r#"{"verdict":"allow"}"#.into(), "/after" => json!({"notes": body["output"]["notes"]}).to_string(), _ => "{}".into() }, Duration::ZERO));
    let mut d = db();
    // `memory_answer` with no chat model set fails inside the tool, after the hook allowed it.
    call(&mut d, "[]", "memory_remember", json!({"text": "Synthetic note one", "kind": "fact", "subject": "demo"}));
    let r = call(&mut d, &format!(r#"[{{"id":"er","url":"{url}"}}]"#), "memory_answer", json!({"question": "Synthetic note one"}));
    assert_eq!(r["result"]["isError"], true, "{r}");
    let s = seen.lock().unwrap();
    assert_eq!(s.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["/before", "/after", "/error", "/done"]);
    let f = fixture();
    let req = plain(s[2].2.clone());
    assert!(req["error"].is_string());
    assert_eq!(req.as_object().unwrap().keys().collect::<Vec<_>>(), f["error"]["request"].as_object().unwrap().keys().collect::<Vec<_>>());
    assert_eq!(req["op"], f["error"]["request"]["op"].as_str().map(|_| "memory_answer").unwrap());
    assert_eq!(s[3].2["outcome"], "no_effect");
}

#[test]
fn a_failing_hook_is_closed_or_open_by_its_policy() {
    let mut d = db();
    let args = json!({"text": "Synthetic note one", "kind": "fact", "subject": "demo"});
    // Non-2xx, malformed JSON, no verdict and a timeout are all failures.
    let cases: Vec<(&str, u16, &str, u64)> = vec![("HTTP 500", 500, r#"{"verdict":"allow"}"#, 0), ("not JSON", 200, "ok", 0), ("no verdict", 200, "{}", 0), ("timeout", 200, r#"{"verdict":"allow"}"#, 600)];
    for (name, status, body, delay) in cases {
        let (b, delay) = (body.to_string(), Duration::from_millis(delay));
        let (url, _) = stub(move |path, _| if path == "/before" { (status, b.clone(), delay) } else { (200, "{}".into(), Duration::ZERO) });
        let closed = call(&mut d, &format!(r#"[{{"id":"f","url":"{url}","timeout_ms":200}}]"#), "memory_remember", args.clone());
        assert_eq!(closed["result"]["isError"], true, "{name}: closed refuses");
        assert!(texts(&closed).starts_with("Not allowed: "), "{name}: {closed}");
        let open = call(&mut d, &format!(r#"[{{"id":"f","url":"{url}","timeout_ms":200,"failure":"open"}}]"#), "memory_remember", args.clone());
        assert_eq!(open["result"]["isError"], false, "{name}: open goes on: {open}");
    }
}

#[test]
fn an_after_reply_without_notes_is_a_failure() {
    let mut d = db();
    call(&mut d, "[]", "memory_remember", json!({"text": "Synthetic note one", "kind": "fact", "subject": "demo"}));
    let (url, _) = stub(|path, _| (200, if path == "/before" { r#"{"verdict":"allow"}"#.into() } else { "{}".into() }, Duration::ZERO));
    let closed = call(&mut d, &format!(r#"[{{"id":"a","url":"{url}"}}]"#), "memory_search", json!({"query": "Synthetic"}));
    assert_eq!(closed["result"]["structuredContent"]["count"], 0, "closed: nothing the hook did not clear leaves");
    let open = call(&mut d, &format!(r#"[{{"id":"a","url":"{url}","failure":"open"}}]"#), "memory_search", json!({"query": "Synthetic"}));
    assert_eq!(open["result"]["structuredContent"]["count"], 1);
}

#[test]
fn the_bearer_token_comes_from_the_environment() {
    // SAFETY: a variable only this test reads, set before any thread of this test starts.
    unsafe { std::env::set_var("SMRITI_HOOK_TOKEN_TOKENED", "synthetic-token") };
    let (url, seen) = stub(|path, _| (200, if path == "/before" { r#"{"verdict":"allow"}"#.into() } else { "{}".into() }, Duration::ZERO));
    let mut d = db();
    call(&mut d, &format!(r#"[{{"id":"tokened","url":"{url}"}}]"#), "memory_remember", json!({"text": "Synthetic note one", "kind": "fact", "subject": "demo"}));
    let s = seen.lock().unwrap();
    assert!(s.iter().all(|x| x.1.iter().any(|(k, v)| k == "authorization" && v == "Bearer synthetic-token")));
}

/// The optional `client` field: present in every request of a call when the connection has one, absent otherwise.
#[test]
fn client_identity_is_an_optional_field_on_every_request() {
    let f = fixture();
    let (url, seen) = stub(|_, _| (200, "{\"verdict\":\"allow\",\"notes\":[]}".into(), Duration::ZERO));
    let cfg = format!(r#"[{{"id":"who","url":"{url}","timeout_ms":2000}}]"#);
    let specs = hookcfg::parse(&cfg).unwrap();
    let mut d = db();
    let args = f["before"]["request"]["op"]["args"].clone();
    let send = |d: &mut Native, principal: &str, client: &str, tool: &str, args: &Value| {
        let mut boxed = hookcfg::instantiate(&specs);
        let mut chain = Chain::new(principal).with_client(client);
        for h in boxed.iter_mut() {
            chain.push(&mut **h);
        }
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
        handle_hooked(d, &E, &mut Access::open(Scopes::ALL), &mut chain, &body, &mut Models::none());
    };
    send(&mut d, "work-laptop", "editor-agent", "memory_remember", &args);
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["/before", "/done"]);
        assert_eq!(plain(s[0].2.clone()), f["before"]["request_with_client"]);
        assert_eq!(s[1].2["client"], "editor-agent");
        assert_eq!(s[1].2["principal"], "work-laptop");
    }
    seen.lock().unwrap().clear();
    send(&mut d, "work-laptop", "editor-agent", "memory_search", &json!({"query":"Synthetic"}));
    assert!(seen.lock().unwrap().iter().any(|x| x.0 == "/after" && x.2["client"] == "editor-agent"));
    // No client: the field is not sent at all.
    seen.lock().unwrap().clear();
    send(&mut d, "local", "", "memory_remember", &args);
    assert!(seen.lock().unwrap().iter().all(|x| x.2.get("client").is_none()));
}

/// `smriti stdio --principal NAME` and $SMRITI_PRINCIPAL name the connection in every hook request (default `local`).
#[test]
fn stdio_principal_reaches_the_hook() {
    use std::process::{Command, Stdio};
    let (url, seen) = stub(|_, _| (200, "{\"verdict\":\"allow\"}".into(), Duration::ZERO));
    let dir = std::env::temp_dir().join(format!("smriti-principal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("hooks.json");
    std::fs::write(&cfg, format!(r#"[{{"id":"who","url":"{url}","timeout_ms":2000}}]"#)).unwrap();
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_remember","arguments":{"text":"Synthetic note"}}}).to_string();
    for (flag, env, want) in [(Some("agent-a"), None, "agent-a"), (None, Some("agent-b"), "agent-b"), (None, None, "local")] {
        seen.lock().unwrap().clear();
        let mut c = Command::new(env!("CARGO_BIN_EXE_smriti"));
        c.args(["stdio", "--db"]).arg(dir.join("s.db")).arg("--hooks").arg(&cfg);
        if let Some(f) = flag { c.args(["--principal", f]); }
        c.env_remove("SMRITI_PRINCIPAL").env_remove("SMRITI_EMBED_URL").env_remove("SMRITI_CHAT_URL").env_remove("SMRITI_HOOKS");
        if let Some(e) = env { c.env("SMRITI_PRINCIPAL", e); }
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        writeln!(child.stdin.take().unwrap(), "{body}").unwrap();
        child.wait_with_output().unwrap();
        let s = seen.lock().unwrap();
        assert!(!s.is_empty(), "the hook was asked");
        assert!(s.iter().all(|x| x.2["principal"] == want && x.2.get("client").is_none()), "{want}: {s:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `smriti serve`: `--principal` names the connection and the optional `x-smriti-client` header becomes `client`.
#[test]
fn serve_sends_principal_and_client_label() {
    use std::process::{Command, Stdio};
    let (url, seen) = stub(|_, _| (200, "{\"verdict\":\"allow\"}".into(), Duration::ZERO));
    let dir = std::env::temp_dir().join(format!("smriti-serve-who-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("hooks.json");
    std::fs::write(&cfg, format!(r#"[{{"id":"who","url":"{url}","timeout_ms":2000}}]"#)).unwrap();
    let addr = { let l = TcpListener::bind("127.0.0.1:0").unwrap(); l.local_addr().unwrap().to_string() };
    let mut child = Command::new(env!("CARGO_BIN_EXE_smriti"))
        .args(["serve", "--addr", &addr, "--principal", "laptop", "--db"]).arg(dir.join("s.db")).arg("--hooks").arg(&cfg)
        .env("SMRITI_TOKEN", "test-token").env_remove("SMRITI_EMBED_URL").env_remove("SMRITI_CHAT_URL").env_remove("SMRITI_HOOKS")
        .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    for _ in 0..100 {
        if std::net::TcpStream::connect(&addr).is_ok() { break }
        std::thread::sleep(Duration::from_millis(50));
    }
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_remember","arguments":{"text":"Synthetic note"}}}).to_string();
    let post = |extra: &str| {
        let mut s = std::net::TcpStream::connect(&addr).unwrap();
        write!(s, "POST /mcp HTTP/1.1\r\nhost: x\r\nauthorization: Bearer test-token\r\ncontent-type: application/json\r\n{extra}connection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    };
    post("x-smriti-client: editor-agent\r\n");
    {
        let s = seen.lock().unwrap();
        assert!(!s.is_empty() && s.iter().all(|x| x.2["principal"] == "laptop" && x.2["client"] == "editor-agent"), "{s:?}");
    }
    seen.lock().unwrap().clear();
    post("");
    post("x-smriti-client: \r\n");
    let s = seen.lock().unwrap();
    assert!(!s.is_empty() && s.iter().all(|x| x.2["principal"] == "laptop" && x.2.get("client").is_none()), "{s:?}");
    drop(s);
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The client-label header is configurable: `--client-header` / `$SMRITI_CLIENT_HEADER`, case-insensitive; the default name stops
/// counting once another is set; a bad name stops the server at start.
#[test]
fn client_header_name_is_configurable() {
    use std::process::{Command, Stdio};
    let (url, seen) = stub(|_, _| (200, "{\"verdict\":\"allow\"}".into(), Duration::ZERO));
    let dir = std::env::temp_dir().join(format!("smriti-serve-hdr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("hooks.json");
    std::fs::write(&cfg, format!(r#"[{{"id":"who","url":"{url}","timeout_ms":2000}}]"#)).unwrap();
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_remember","arguments":{"text":"Synthetic note"}}}).to_string();
    let start = |flag: Option<&str>, env: Option<&str>| {
        let addr = { let l = TcpListener::bind("127.0.0.1:0").unwrap(); l.local_addr().unwrap().to_string() };
        let mut c = Command::new(env!("CARGO_BIN_EXE_smriti"));
        c.args(["serve", "--addr", &addr, "--db"]).arg(dir.join("s.db")).arg("--hooks").arg(&cfg);
        if let Some(f) = flag { c.args(["--client-header", f]); }
        c.env("SMRITI_TOKEN", "test-token").env_remove("SMRITI_CLIENT_HEADER").env_remove("SMRITI_EMBED_URL").env_remove("SMRITI_CHAT_URL").env_remove("SMRITI_HOOKS");
        if let Some(e) = env { c.env("SMRITI_CLIENT_HEADER", e); }
        let child = c.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        (child, addr)
    };
    let post = |addr: &str, header: &str| -> Option<Value> {
        for _ in 0..100 {
            if std::net::TcpStream::connect(addr).is_ok() { break }
            std::thread::sleep(Duration::from_millis(50));
        }
        seen.lock().unwrap().clear();
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        write!(s, "POST /mcp HTTP/1.1\r\nhost: x\r\nauthorization: Bearer test-token\r\ncontent-type: application/json\r\n{header}connection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        let g = seen.lock().unwrap();
        g.first().map(|x| x.2.clone())
    };
    // The default name.
    let (mut c, addr) = start(None, None);
    assert_eq!(post(&addr, "x-smriti-client: a1\r\n").unwrap()["client"], "a1");
    let _ = c.kill(); let _ = c.wait();
    // A custom name (any case, flag), the default name ignored.
    let (mut c, addr) = start(Some("X-Agent-Id"), None);
    assert_eq!(post(&addr, "x-agent-id: a2\r\n").unwrap()["client"], "a2");
    assert_eq!(post(&addr, "X-AGENT-ID: a3\r\n").unwrap()["client"], "a3");
    assert!(post(&addr, "x-smriti-client: a4\r\n").unwrap().get("client").is_none(), "the old default is ignored once a name is set");
    let _ = c.kill(); let _ = c.wait();
    // A custom name from the environment.
    let (mut c, addr) = start(None, Some("x-from-env"));
    assert_eq!(post(&addr, "x-from-env: a5\r\n").unwrap()["client"], "a5");
    assert!(post(&addr, "x-smriti-client: a6\r\n").unwrap().get("client").is_none());
    let _ = c.kill(); let _ = c.wait();
    // Bad names stop the server at start.
    for bad in ["bad name", "Authorization", "content-type", "Cookie", "host", ""] {
        if bad.is_empty() { continue }
        let out = Command::new(env!("CARGO_BIN_EXE_smriti")).args(["serve", "--addr", "127.0.0.1:0", "--client-header", bad, "--db"]).arg(dir.join("b.db"))
            .env("SMRITI_TOKEN", "t").output().unwrap();
        assert!(!out.status.success(), "{bad} was accepted");
        assert!(String::from_utf8_lossy(&out.stderr).contains("--client-header"), "{bad}: {}", String::from_utf8_lossy(&out.stderr));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
