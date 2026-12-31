//! The delete notification on the local server (docs/DELETE-WEBHOOK.md). Off unless `SMRITI_DELETE_WEBHOOK_URL` (or
//! `DELETE_WEBHOOK_URL`) is set; then one background thread posts the events of what a call deleted, so a delete never waits for
//! the endpoint. Each event gets 1 try + 3 retries with backoff; one that still fails is kept in the store's outbox
//! (`smriti_mcp::webhook`: 1 row, at most 1,000 events, the oldest dropped and counted) and tried again when it is due, also
//! after a restart. The thread sleeps until a message or the next due time: nothing polls.
use smriti_memory::native::Native;
use sha2::{Digest, Sha256};
use smriti_mcp::webhook::{self, Event};
use std::sync::Mutex;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

/// Where to post, and the optional secret that signs the body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub url: String,
    pub secret: Option<String>,
}
impl Config {
    /// From `SMRITI_DELETE_WEBHOOK_URL` / `_SECRET` (the unprefixed `DELETE_WEBHOOK_URL` / `_SECRET` also work). No URL: `Ok(None)`.
    pub fn from_env() -> Result<Option<Config>, String> {
        let get = |a: &str, b: &str| std::env::var(a).ok().or_else(|| std::env::var(b).ok()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let Some(url) = get("SMRITI_DELETE_WEBHOOK_URL", "DELETE_WEBHOOK_URL") else { return Ok(None) };
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("SMRITI_DELETE_WEBHOOK_URL must start with http:// or https://".into());
        }
        Ok(Some(Config { url, secret: get("SMRITI_DELETE_WEBHOOK_SECRET", "DELETE_WEBHOOK_SECRET") }))
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `sha256=<hex HMAC-SHA256 of body with secret>` (RFC 2104).
pub fn signature(secret: &str, body: &str) -> String {
    let mut key = secret.as_bytes().to_vec();
    if key.len() > 64 {
        key = Sha256::digest(&key).to_vec();
    }
    key.resize(64, 0);
    let pad = |p: u8| key.iter().map(|k| k ^ p).collect::<Vec<u8>>();
    let mut inner = Sha256::new();
    inner.update(pad(0x36));
    inner.update(body.as_bytes());
    let mut outer = Sha256::new();
    outer.update(pad(0x5c));
    outer.update(inner.finalize());
    format!("sha256={}", hex(&outer.finalize()))
}

/// Posting, retrying and the outbox, on the calling thread (tests drive it directly; `Webhook` runs it on its own).
pub struct Delivery {
    cfg: Config,
    db: Native,
    agent: ureq::Agent,
    delays: Vec<Duration>,
}
impl Delivery {
    pub fn new(cfg: Config, db: Native, delays: Vec<Duration>) -> Delivery {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).http_status_as_error(false).max_redirects(0).build().into();
        Delivery { cfg, db, agent, delays }
    }
    fn now_ms() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
    }
    /// One POST of the exact body: true on any 2xx.
    fn post(&self, body: &str) -> bool {
        let mut req = self.agent.post(&self.cfg.url).header("content-type", "application/json");
        if let Some(s) = &self.cfg.secret {
            req = req.header("x-smriti-signature", &signature(s, body));
        }
        match req.send(body.as_bytes()) {
            Ok(r) => r.status().is_success(),
            Err(e) => {
                eprintln!("smriti: delete webhook: post failed: {e}");
                false
            }
        }
    }
    fn attempt(&self, body: &str) -> bool {
        for i in 0..=self.delays.len() {
            if self.post(body) {
                return true;
            }
            if let Some(d) = self.delays.get(i) {
                std::thread::sleep(*d);
            }
        }
        false
    }
    /// Sends events in order; once one has used up its tries the endpoint counts as down and the rest go straight to the outbox.
    pub fn send(&mut self, events: &[Event]) {
        let mut down = false;
        for e in events {
            if !down && self.attempt(&e.body) {
                continue;
            }
            down = true;
            if let Err(err) = webhook::put(&mut self.db, e, Self::now_ms()) {
                eprintln!("smriti: delete webhook: could not keep event {}: {err}", e.id);
            }
        }
    }
    /// Tries the events that are due (once each, up to 20, stopping at the first failure). Returns when to look again.
    pub fn retry_due(&mut self) -> Option<Duration> {
        let now = Self::now_ms();
        match webhook::due(&mut self.db, now, 20) {
            Ok(list) => {
                for p in &list {
                    if self.post(&p.body) {
                        let _ = webhook::sent(&mut self.db, p);
                    } else {
                        let _ = webhook::failed(&mut self.db, p, Self::now_ms());
                        break;
                    }
                }
            }
            Err(e) => eprintln!("smriti: delete webhook: outbox read failed: {e}"),
        }
        let next = webhook::next_due(&mut self.db).ok().flatten()?;
        Some(Duration::from_millis((next - Self::now_ms()).clamp(1000, 3_600_000) as u64))
    }
    pub fn status(&mut self) -> webhook::Status {
        webhook::status(&mut self.db).unwrap_or_default()
    }
}

enum Msg {
    Events(Vec<Event>),
    Stop,
}

/// The running notifier: a thread and a queue.
pub struct Webhook {
    tx: Mutex<Sender<Msg>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}
impl Webhook {
    /// Starts the thread on its own connection to the store (`open` makes it). Events left in the outbox by an earlier run are tried first.
    pub fn start(cfg: Config, open: impl FnOnce() -> Native + Send + 'static) -> Webhook {
        let (tx, rx) = mpsc::channel::<Msg>();
        let thread = std::thread::spawn(move || {
            let mut d = Delivery::new(cfg, open(), vec![Duration::from_millis(500), Duration::from_secs(2), Duration::from_secs(8)]);
            let mut wait = d.retry_due();
            loop {
                let msg = match wait {
                    Some(t) => rx.recv_timeout(t),
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match msg {
                    Ok(Msg::Events(e)) => d.send(&e),
                    Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                }
                wait = d.retry_due();
            }
            let s = d.status();
            if s.waiting > 0 || s.dropped > 0 {
                eprintln!("smriti: delete webhook: {} event(s) waiting in the outbox, {} dropped", s.waiting, s.dropped);
            }
        });
        Webhook { tx: Mutex::new(tx), thread: Mutex::new(Some(thread)) }
    }
    /// Queues events; returns at once.
    pub fn send(&self, events: Vec<Event>) {
        if !events.is_empty() {
            let _ = self.tx.lock().unwrap_or_else(|p| p.into_inner()).send(Msg::Events(events));
        }
    }
    /// Sends what is queued (each with its tries), then stops the thread. For a command that exits.
    pub fn finish(&self) {
        let _ = self.tx.lock().unwrap_or_else(|p| p.into_inner()).send(Msg::Stop);
        if let Some(t) = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, atomic::{AtomicU16, Ordering}};

    type Seen = Arc<Mutex<Vec<(Option<String>, String)>>>;
    /// A stub endpoint: answers with `status` (changeable) and records each request's signature header and body.
    fn stub() -> (String, Seen, Arc<AtomicU16>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/deleted", listener.local_addr().unwrap());
        let (seen, status): (Seen, Arc<AtomicU16>) = (Default::default(), Arc::new(AtomicU16::new(200)));
        let (s2, st2) = (seen.clone(), status.clone());
        std::thread::spawn(move || {
            for mut c in listener.incoming().flatten() {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head_end, len) = loop {
                    let n = c.read(&mut chunk).unwrap_or(0);
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(i) = text.find("\r\n\r\n") {
                        let len = text[..i].lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if buf.len() >= i + 4 + len { break (i, len) }
                    }
                    if n == 0 { break (buf.len(), 0) }
                };
                let text = String::from_utf8_lossy(&buf).to_string();
                let sig = text[..head_end.min(text.len())].lines().find_map(|l| l.to_lowercase().strip_prefix("x-smriti-signature:").map(|v| v.trim().to_string()));
                s2.lock().unwrap().push((sig, text[head_end + 4..head_end + 4 + len].to_string()));
                let code = st2.load(Ordering::SeqCst);
                let _ = c.write_all(format!("HTTP/1.1 {code} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").as_bytes());
            }
        });
        (url, seen, status)
    }
    fn db() -> Native {
        let mut d = Native::in_memory().unwrap();
        smriti_mcp::create(&mut d).unwrap();
        d
    }
    fn ev(n: usize) -> Event {
        Event { id: format!("e{n:05}"), body: format!("{{\"id\":\"e{n:05}\",\"at\":1,\"event\":\"note.deleted\",\"notes\":[]}}") }
    }
    fn cfg(url: &str) -> Config {
        Config { url: url.into(), secret: Some("s3cret".into()) }
    }

    #[test]
    fn hmac_matches_the_rfc_4231_vectors() {
        // RFC 4231 test case 2: key "Jefe", data "what do ya want for nothing?"
        assert_eq!(signature("Jefe", "what do ya want for nothing?"), "sha256=5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        // A key longer than the block is hashed first (test case 6 shape): just check it is stable and differs.
        assert_ne!(signature(&"k".repeat(100), "x"), signature("k", "x"));
    }

    #[test]
    fn no_url_means_no_config() {
        // from_env reads the process environment; the names are specific enough to leave unset in tests.
        assert!(std::env::var("SMRITI_DELETE_WEBHOOK_URL").is_err() && std::env::var("DELETE_WEBHOOK_URL").is_err());
        assert_eq!(Config::from_env().unwrap(), None);
    }

    #[test]
    fn a_post_carries_the_exact_body_and_a_valid_signature() {
        let (url, seen, _) = stub();
        let mut d = Delivery::new(cfg(&url), db(), vec![]);
        let e = ev(1);
        d.send(std::slice::from_ref(&e));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].1, e.body);
        assert_eq!(seen[0].0.as_deref(), Some(signature("s3cret", &e.body).as_str()));
        assert_eq!(d.status(), webhook::Status::default(), "delivered at once: no outbox row");
    }

    #[test]
    fn a_failing_endpoint_keeps_the_event_and_a_later_try_sends_it() {
        let (url, seen, status) = stub();
        status.store(500, Ordering::SeqCst);
        let mut d = Delivery::new(cfg(&url), db(), vec![Duration::ZERO, Duration::ZERO, Duration::ZERO]);
        d.send(&[ev(1), ev(2)]);
        assert_eq!(seen.lock().unwrap().len(), 4, "1 try + 3 retries for the first; the second goes straight to the outbox");
        assert_eq!(d.status().waiting, 2);
        // not due yet
        let wait = d.retry_due();
        assert!(wait.is_some());
        assert_eq!(seen.lock().unwrap().len(), 4);
        // due (the stub is up again)
        status.store(200, Ordering::SeqCst);
        use smriti_memory::Db as _;
        d.db.exec("UPDATE smr_webhook_outbox SET next_ms = 0", &[]).unwrap();
        assert_eq!(d.retry_due(), None, "nothing left to wait for");
        assert_eq!(d.status().waiting, 0);
        let bodies: Vec<String> = seen.lock().unwrap().iter().skip(4).map(|s| s.1.clone()).collect();
        assert_eq!(bodies, vec![ev(1).body, ev(2).body]);
    }

    #[test]
    fn the_thread_does_not_block_the_caller_and_finish_waits_for_the_queue() {
        let (url, seen, _) = stub();
        let w = Webhook::start(cfg(&url), db);
        w.send(vec![ev(7)]);
        w.finish();
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
