#!/usr/bin/env python3
"""OpenAI-shaped localhost endpoint for both systems, so every model call is counted in one place.

  /t/<tag>/v1/chat/completions -> Anthropic /v1/messages (thinking off, no sampling settings: the model refuses them)
  /t/<tag>/v1/embeddings       -> EMBEDDINGS=workers-ai (CF_ACCOUNT_ID, CF_API_TOKEN) or EMBEDDINGS=<url of embed_server.py>

Keys come from the environment (ANTHROPIC_API_KEY, CF_*) and are never written. One line per call goes to --ledger;
the proxy answers 402 once the ledger's total reaches STOP_USD."""
import argparse
import hashlib
import json
import os
import re
import sqlite3
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

EMB_MODEL = "@cf/qwen/qwen3-embedding-0.6b"
# US$ per million tokens: input, output, cache read, cache write. The list prices used for the published run (December 2026).
PRICES = {"claude-haiku-5-5": (0.10, 0.50, 0.01, 0.125), "claude-sonnet-5-5": (2.0, 10.0, 0.10, 2.5)}
EMB_USD_PER_MTOK = 0.012

args = None
spent = 0.0
lock = threading.Lock()
cache = None


def record(rec):
    global spent
    with lock:
        spent += rec["usd"]
        with open(args.ledger, "a") as f:
            f.write(json.dumps(rec) + "\n")


def post(url, body, headers, timeout=300):
    req = urllib.request.Request(url, data=json.dumps(body).encode(), headers={"content-type": "application/json", "user-agent": "locomo-eval", **headers})
    for attempt in range(4):
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                return json.loads(r.read())
        except urllib.error.HTTPError as e:
            if e.code not in (429, 500, 502, 503, 529) or attempt == 3:
                raise RuntimeError(f"{e.code} {e.read()[:200]!r}")
            time.sleep(2 + 3 * attempt)


def embed(tag, texts):
    target = os.environ.get("EMBEDDINGS", "workers-ai")
    hashes = [hashlib.sha256((target + "\0" + t).encode()).hexdigest() for t in texts]
    with lock:
        got = {h: json.loads(r[0]) for h in hashes if (r := cache.execute("select v from v where h=?", (h,)).fetchone())}
    missing = list({h: t for h, t in zip(hashes, texts) if h not in got}.items())
    for i in range(0, len(missing), 32):
        part = missing[i:i + 32]
        body = {"model": EMB_MODEL, "input": [t for _, t in part]}
        if target == "workers-ai":
            account, token = os.environ["CF_ACCOUNT_ID"], os.environ["CF_API_TOKEN"]
            out = post(f"https://api.cloudflare.com/client/v4/accounts/{account}/ai/v1/embeddings", body, {"authorization": f"Bearer {token}"}, 60)
            tokens = (out.get("usage") or {}).get("prompt_tokens") or sum(len(t) for _, t in part) // 3
            record({"t": round(time.time(), 2), "tag": tag, "ep": "embeddings", "model": EMB_MODEL, "pt": tokens, "ct": 0, "usd": tokens * EMB_USD_PER_MTOK / 1e6})
        else:
            out = post(target.rstrip("/") + "/v1/embeddings", body, {}, 900)
        with lock:
            for (h, _), d in zip(part, sorted(out["data"], key=lambda d: d["index"])):
                got[h] = d["embedding"]
                cache.execute("insert or replace into v values(?,?)", (h, json.dumps(d["embedding"])))
            cache.commit()
    return [got[h] for h in hashes]


def chat(tag, body):
    model = body.get("model", "")
    if model not in PRICES:
        raise RuntimeError(f"no price for model {model!r}: add it to PRICES")
    system, messages = [], []
    for m in body["messages"]:
        c = m["content"]
        if isinstance(c, list):
            c = "".join(p.get("text", "") for p in c if isinstance(p, dict))
        (system if m["role"] in ("system", "developer") else messages).append(c if m["role"] in ("system", "developer") else {"role": m["role"], "content": c})
    json_mode = (body.get("response_format") or {}).get("type") in ("json_object", "json_schema")
    if json_mode:
        system.append("Respond with a single valid JSON object only, no prose and no code fences.")
    limit = body.get("max_completion_tokens") or body.get("max_tokens") or 8192
    req = {"model": model, "max_tokens": min(int(limit), 8192), "messages": messages, "thinking": {"type": "disabled" if "haiku" in model else "between_tools"}}
    if system:
        req["system"] = "\n".join(system)
    out = post("https://api.anthropic.com/v1/messages", req, {"x-api-key": os.environ["ANTHROPIC_API_KEY"], "anthropic-version": "2023-06-01"})
    u = out.get("usage") or {}
    plain, read, write, done = u.get("input_tokens", 0), u.get("cache_read_input_tokens", 0) or 0, u.get("cache_creation_input_tokens", 0) or 0, u.get("output_tokens", 0)
    pin, pout, pread, pwrite = PRICES[model]
    record({"t": round(time.time(), 2), "tag": tag, "ep": "chat", "model": model, "served": out.get("model"), "pt": plain + read + write, "ct": done,
            "usd": (plain * pin + read * pread + write * pwrite + done * pout) / 1e6})
    text = "".join(b.get("text", "") for b in out.get("content", []) if b.get("type") == "text")
    if json_mode:
        text = re.sub(r"^```(?:json)?\s*|\s*```$", "", text.strip())
    reason = {"end_turn": "stop", "max_tokens": "length", "stop_sequence": "stop"}.get(out.get("stop_reason"), "stop")
    return {"id": out.get("id"), "object": "chat.completion", "created": int(time.time()), "model": model,
            "choices": [{"index": 0, "message": {"role": "assistant", "content": text}, "finish_reason": reason}],
            "usage": {"prompt_tokens": plain + read + write, "completion_tokens": done, "total_tokens": plain + read + write + done}}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def send(self, code, body):
        data = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.send_header("connection", "close")
        self.end_headers()
        self.close_connection = True
        self.wfile.write(data)

    def do_GET(self):
        self.send(200, {"spent_usd": spent, "stop_usd": args.stop})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))))
        parts = self.path.split("/")
        tag, endpoint = parts[2], "/".join(parts[4:])
        try:
            if endpoint == "embeddings":
                texts = body["input"]
                texts = [texts] if isinstance(texts, str) else texts
                return self.send(200, {"object": "list", "data": [{"object": "embedding", "index": i, "embedding": v} for i, v in enumerate(embed(tag, texts))]})
            if spent >= args.stop:
                return self.send(402, {"error": {"message": f"spend stop reached ({spent:.3f})"}})
            return self.send(200, chat(tag, body))
        except Exception as e:  # reported to the caller, which retries or stops
            print(tag, endpoint, repr(e)[:300], file=sys.stderr)
            return self.send(502, {"error": {"message": repr(e)[:300]}})


class Server(ThreadingHTTPServer):
    request_queue_size = 512
    daemon_threads = True


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=18995)
    ap.add_argument("--ledger", default=str(Path(__file__).resolve().parent / "out" / "spend.jsonl"))
    ap.add_argument("--stop", type=float, default=float(os.environ.get("STOP_USD", "3")))
    args = ap.parse_args()
    Path(args.ledger).parent.mkdir(parents=True, exist_ok=True)
    if os.path.exists(args.ledger):
        spent = sum(json.loads(line)["usd"] for line in open(args.ledger))
    cache = sqlite3.connect(str(Path(args.ledger).parent / "vectors.db"), check_same_thread=False)
    cache.execute("create table if not exists v(h text primary key, v text)")
    Server(("127.0.0.1", args.port), Handler).serve_forever()
