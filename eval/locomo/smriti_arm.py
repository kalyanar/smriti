#!/usr/bin/env python3
"""Smriti on LoCoMo through its MCP endpoint.

  smriti_arm.py build                 one store per conversation (brain on: facts are extracted); run once
  smriti_arm.py run <arm> [NAME=V..]  retrieve on copies of the stores with these settings, then answer and judge

SMRITI=<path to the smriti binary>. The proxy (proxy.py) must be running."""
import datetime
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor

import common

BIN = os.environ.get("SMRITI", str(common.HERE.parents[1] / "target" / "release" / "smriti"))
STORES = common.OUT / "smriti-stores"


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Store:
    """`smriti serve` over one store file."""

    def __init__(self, directory, name, extra=None):
        directory.mkdir(parents=True, exist_ok=True)
        self.db, self.port, self.token = directory / "s.db", free_port(), os.urandom(16).hex()
        env = {k: v for k, v in os.environ.items() if not k.startswith(("SMRITI_", "CF_", "ANTHROPIC_")) or k.startswith("SMRITI_RERANK")}
        env.update({"SMRITI_EMBED_URL": common.url(f"emb-{name}"), "SMRITI_EMBED_MODEL": "@cf/qwen/qwen3-embedding-0.6b", "SMRITI_TOKEN": self.token,
                    "SMRITI_INDEX_UNIT": "round", "SMRITI_BRAIN_URL": common.url(f"brain-{name}"), "SMRITI_BRAIN_MODEL": common.MODEL, **(extra or {})})
        self.log = open(directory / "log", "a")
        self.p = subprocess.Popen([BIN, "serve", "--db", str(self.db), "--addr", f"127.0.0.1:{self.port}"], env=env, stdout=self.log, stderr=self.log)
        for _ in range(900):
            try:
                urllib.request.urlopen(f"http://127.0.0.1:{self.port}/health", timeout=2).read()
                return
            except Exception:
                time.sleep(0.2)
        raise RuntimeError(f"smriti did not start: see {directory / 'log'}")

    def call(self, tool, arguments):
        body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}
        req = urllib.request.Request(f"http://127.0.0.1:{self.port}/mcp", data=json.dumps(body).encode(),
                                     headers={"content-type": "application/json", "accept": "application/json, text/event-stream", "authorization": f"Bearer {self.token}"})
        with urllib.request.urlopen(req, timeout=600) as r:
            reply = json.loads(r.read())
        result = reply.get("result") or {}
        if result.get("isError") or "error" in reply:
            raise RuntimeError(f"{tool}: {json.dumps(reply)[:300]}")
        return result.get("structuredContent") or json.loads(result["content"][0]["text"])

    def close(self):
        self.p.terminate()
        self.p.wait(timeout=30)


def split_long(text, limit=7000):
    """A note holds 8 KiB, so a longer message goes in as consecutive parts."""
    out = []
    while len(text.encode()) > limit:
        cut = limit
        while len(text[:cut].encode()) > limit:
            cut -= 200
        k = text.rfind(" ", cut // 2, cut)
        k = k if k > 0 else cut
        out.append(text[:k].strip())
        text = text[k:].strip()
    out.append(text)
    return [x for x in out if x]


def chat_export(sessions):
    """The sessions as WhatsApp export text (the dated import path), cut between messages into pieces the tool accepts."""
    pieces, current, chars = [], [], 0
    for when, turns in sessions:
        for i, (sender, text) in enumerate(turns):
            text = text.replace("\r", "").strip()
            for j, part in enumerate(split_long(text) if text else []):
                stamp = (when + datetime.timedelta(seconds=20 * i + j)).strftime("%d/%m/%Y, %H:%M:%S")
                line = f"[{stamp}] {sender}: {part}"
                if current and (chars + len(line) > 190_000 or len(current) >= 450):
                    pieces.append("\n".join(current))
                    current, chars = [], 0
                current.append(line)
                chars += len(line) + 1
    if current:
        pieces.append("\n".join(current))
    return pieces


def query(db, sql):
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=10)
    try:
        return c.execute(sql).fetchall()
    finally:
        c.close()


def wait_read(store, limit=2400):
    """Until the brain has read every note and every vector is stored, unchanged for 20 s."""
    start, last, still = time.time(), None, 0
    while time.time() - start < limit:
        time.sleep(5)
        try:
            state = (query(store.db, "select state from smr_enrich_job where id=1"), query(store.db, "select count(*) from smr_fact")[0][0],
                     query(store.db, "select count(*) from smr_fact where vec=0")[0][0],
                     query(store.db, "select count(*) from smriti_mem_item where state=0 and vec<=0")[0][0],
                     query(store.db, "select unit,input_hash from smr_cycle where status='cursor'"))
        except sqlite3.OperationalError:
            continue
        still = still + 1 if state == last else 0
        last = state
        if state[0] and state[0][0][0] == "done" and state[2] == 0 and state[3] == 0 and still >= 4:
            return
    raise RuntimeError(f"the store never settled: {last}")


def build():
    for cid, me, sessions, _, _ in common.conversations():
        d = STORES / cid
        if (d / "built").exists():
            continue
        shutil.rmtree(d, ignore_errors=True)
        store = Store(d, cid)
        try:
            for piece in chat_export(sessions):
                arguments = {"text": piece, "me": me, "date_order": "day_first"}
                r = store.call("memory_import_chat", arguments)
                while r.get("next_line"):
                    r = store.call("memory_import_chat", {**arguments, "from_line": r["next_line"]})
            wait_read(store)
        finally:
            store.close()
        (d / "built").touch()
        print("built", cid, flush=True)


def memory_line(hit):
    if hit.get("fact"):
        return hit["text"]
    day = datetime.datetime.fromtimestamp(hit["at_ms"] / 1000, datetime.timezone.utc).strftime("%Y-%m-%d") if hit.get("at_ms") else ""
    return f"[{day}] {hit['text']}"


def run(arm, settings):
    path = common.OUT / arm / "contexts.json"
    if not path.exists():
        contexts = []
        for cid, _, _, today, questions in common.conversations():
            work = common.OUT / arm / "work" / cid
            shutil.rmtree(work, ignore_errors=True)
            shutil.copytree(STORES / cid, work)
            store = Store(work, cid, settings)
            try:
                def one(i):
                    hits = store.call("memory_search", {"query": questions[i]["question"][:512], "limit": 5, "today": today, "read": "auto"})["hits"]
                    return [cid, i, [memory_line(h) for h in hits]]
                with ThreadPoolExecutor(4) as ex:
                    contexts += list(ex.map(one, range(len(questions))))
            finally:
                store.close()
            shutil.rmtree(work)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(contexts))
    common.answer_and_judge(arm, {(c, i): m for c, i, m in json.loads(path.read_text())})


if __name__ == "__main__":
    if sys.argv[1:] == ["build"]:
        build()
    elif len(sys.argv) >= 3 and sys.argv[1] == "run":
        run(sys.argv[2], dict(a.split("=", 1) for a in sys.argv[3:]))
    else:
        raise SystemExit(__doc__)
