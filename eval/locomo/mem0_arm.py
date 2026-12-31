#!/usr/bin/env python3
"""Mem0 (open source, PyPI mem0ai 2.2.1) on LoCoMo.

  mem0_arm.py build            one local Qdrant store per conversation; one `add` per session
  mem0_arm.py run <arm> <k>    search with top_k=k, then answer and judge with the same prompts as Smriti

The proxy must be running with EMBEDDINGS=http://127.0.0.1:18994 (embed_server.py) to match the published run."""
import json
import os
import shutil
import subprocess
import sys

import common

STORES = common.OUT / "mem0-stores"


def memory(cid):
    d = STORES / cid
    os.environ["MEM0_TELEMETRY"] = "False"
    os.environ["MEM0_DIR"] = str(d / "home")  # read at import: one process per conversation
    from mem0 import Memory

    tag = common.url(f"mem0-{cid}")
    return Memory.from_config({
        "llm": {"provider": "openai", "config": {"model": common.MODEL, "temperature": 0, "api_key": "x", "openai_base_url": tag, "max_tokens": 4000}},
        # the name is only a label here: the proxy sends the text to EMBEDDINGS whatever it says
        "embedder": {"provider": "openai", "config": {"model": "text-embedding-3-small", "embedding_dims": 1024, "api_key": "x", "openai_base_url": tag}},
        "vector_store": {"provider": "qdrant", "config": {"path": str(d / "qdrant"), "embedding_model_dims": 1024, "collection_name": "m", "on_disk": True}},
        "history_db_path": str(d / "history.db")})


def build_one(cid):
    sessions = next(c[2] for c in common.conversations() if c[0] == cid)
    d = STORES / cid
    shutil.rmtree(d, ignore_errors=True)
    d.mkdir(parents=True)
    m = memory(cid)
    for when, turns in sessions:
        # two people talking: both are "user", the name says who spoke
        messages = [{"role": "user", "content": f"{sender}: {text}"} for sender, text in turns]
        messages[0]["content"] = f"[Conversation date: {when.strftime('%Y-%m-%d %H:%M')}] " + messages[0]["content"]
        note = (f"These messages are from a conversation that took place on {when.strftime('%A %d %B %Y')} (not today). Resolve every relative time "
                "(yesterday, last week, next month, ...) against that date and write it as an absolute date in the memory text.")
        m.add(messages, user_id=cid, prompt=note)
    (d / "built").touch()


def search_one(cid, top_k):
    questions = next(c[4] for c in common.conversations() if c[0] == cid)
    m = memory(cid)
    out = []
    for i, q in enumerate(questions):
        r = m.search(q["question"], top_k=top_k, filters={"user_id": cid})
        out.append([cid, i, [x.get("memory") or "" for x in (r["results"] if isinstance(r, dict) else r)]])
    print("CONTEXTS " + json.dumps(out))


def child(*argv):
    return subprocess.run([sys.executable, __file__, *argv], check=True, capture_output=True, text=True).stdout


if __name__ == "__main__":
    a = sys.argv[1:]
    if a[:1] == ["build"]:
        for cid, *_ in common.conversations():
            if not (STORES / cid / "built").exists():
                child("build-one", cid)
                print("built", cid, flush=True)
    elif a[:1] == ["build-one"]:
        build_one(a[1])
    elif a[:1] == ["search-one"]:
        search_one(a[1], int(a[2]))
    elif len(a) == 3 and a[0] == "run":
        path = common.OUT / a[1] / "contexts.json"
        if not path.exists():
            contexts = []
            for cid, *_ in common.conversations():
                reply = child("search-one", cid, a[2])
                contexts += json.loads(next(line for line in reply.splitlines() if line.startswith("CONTEXTS "))[9:])
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(contexts))
        common.answer_and_judge(a[1], {(c, i): m for c, i, m in json.loads(path.read_text())})
    else:
        raise SystemExit(__doc__)
