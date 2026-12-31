"""Shared by both systems: the data, the reader and judge prompts, and the answer-and-judge loop."""
import datetime
import hashlib
import json
import os
import re
import threading
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = Path(os.environ.get("EVAL_OUT", HERE / "out"))
PROXY = os.environ.get("EVAL_PROXY", "http://127.0.0.1:18995")
MODEL = "claude-haiku-5-5"  # reader, judge and both systems' extraction
CATEGORIES = (1, 2, 3, 4)   # multi-hop, temporal, open-domain, single-hop; 5 (adversarial) is left out: 1,540 questions

READER = """You answer a question about a user, using memories retrieved from their past conversations. Each memory may carry the date it is from. Use only the memories; reason about dates when asked about time. If the memories do not contain the information, say the information is not available.

Memories (most relevant first):
{mem}

Current date: {now}
Question: {q}
Answer concisely."""

JUDGE = """Your task is to label an answer to a question as 'CORRECT' or 'WRONG'. You will be given the following data:
    (1) a question (posed by one user to another user),
    (2) a 'gold' (ground truth) answer,
    (3) a generated answer
which you will score as CORRECT/WRONG.

The point of the question is to ask about something one user should know about the other user based on their prior conversations.
The gold answer will usually be a concise and short answer that includes the referenced topic, for example:
Question: Do you remember what I got the last time I went to Hawaii?
Gold answer: A shell necklace
The generated answer might be much longer, but you should be generous with your grading - as long as it touches on the same topic as the gold answer, it should be counted as CORRECT.

For time related questions, the gold answer will be a specific date, month, year, etc. The generated answer might be much longer or use relative time references (like "last Tuesday" or "next month"), but you should be generous with your grading - as long as it refers to the same date or time period as the gold answer, it should be counted as CORRECT. Even if the format differs (e.g., "May 7th" vs "7 May"), consider it CORRECT if it's the same date.

Now it's time for the real question:
Question: {question}
Gold answer: {gold}
Generated answer: {gen}

First, provide a short (one sentence) explanation of your reasoning, then finish with CORRECT or WRONG.
Do NOT include both CORRECT and WRONG in your response, or it will be treated as WRONG.
Just return the label CORRECT or WRONG in a json format with the key as "label"."""


def url(tag):
    return f"{PROXY}/t/{tag}/v1"


def chat(tag, prompt, max_tokens, **extra):
    body = {"model": MODEL, "messages": [{"role": "user", "content": prompt}], "max_tokens": max_tokens, **extra}
    req = urllib.request.Request(url(tag) + "/chat/completions", data=json.dumps(body).encode(), headers={"content-type": "application/json"})
    last = None
    for attempt in range(3):
        try:
            with urllib.request.urlopen(req, timeout=300) as r:
                return json.loads(r.read())["choices"][0]["message"].get("content") or ""
        except urllib.error.HTTPError as e:
            if e.code == 402:
                raise SystemExit("spend stop reached")
            last = f"{e.code} {e.read()[:200]!r}"
        except Exception as e:
            last = repr(e)
        time.sleep(3 * (attempt + 1))
    raise RuntimeError(f"chat failed: {last}")


def conversations():
    """[(id, speaker_a, sessions, today, questions)]; sessions are (datetime, [(speaker, text)]) in order."""
    path = HERE / "data" / "locomo10.json"
    if not path.exists():
        raise SystemExit("run download.py first")
    out = []
    for conv in json.load(open(path)):
        c, sessions, n = conv["conversation"], [], 1
        while f"session_{n}" in c:
            when = datetime.datetime.strptime(c[f"session_{n}_date_time"], "%I:%M %p on %d %B, %Y")
            sessions.append((when, [(t["speaker"], t["text"]) for t in c[f"session_{n}"]]))
            n += 1
        today = (sessions[-1][0] + datetime.timedelta(days=1)).strftime("%Y-%m-%d")
        out.append((conv["sample_id"], c["speaker_a"], sessions, today, [q for q in conv["qa"] if q["category"] in CATEGORIES]))
    return out


def lines(path):
    return [json.loads(line) for line in open(path)] if Path(path).exists() else []


def answer_and_judge(arm, contexts, workers=8):
    """contexts: {(conversation, question index): [memory, ...]}. Writes out/<arm>/answers.jsonl (resumable)."""
    meta = {(cid, i): (q["question"], str(q["answer"]), q["category"], today) for cid, _, _, today, qs in conversations() for i, q in enumerate(qs)}
    d = OUT / arm
    d.mkdir(parents=True, exist_ok=True)
    done = {(r["conv"], r["i"]) for r in lines(d / "answers.jsonl")}
    verdicts = {j["h"]: j["ok"] for j in lines(OUT / "judged.jsonl")}
    lock = threading.Lock()

    def one(key):
        question, gold, category, today = meta[key]
        cid, i = key
        memories = contexts[key]
        text = chat(f"R-{arm}-{cid}.{i}", READER.format(mem="\n".join(f"- {m}" for m in memories) or "(none)", now=today, q=question), 1500)
        h = hashlib.sha1(json.dumps([question, gold, text]).encode()).hexdigest()
        ok = verdicts.get(h)
        if ok is None:
            raw = chat(f"J-{arm}-{cid}.{i}", JUDGE.format(question=question, gold=gold, gen=text), 200, response_format={"type": "json_object"})
            m = re.search(r'"label"\s*:\s*"?(CORRECT|WRONG)', raw, re.I)
            ok = bool(m and m.group(1).upper() == "CORRECT")
        with lock:
            with open(OUT / "judged.jsonl", "a") as f:
                f.write(json.dumps({"h": h, "ok": ok}) + "\n")
            with open(d / "answers.jsonl", "a") as f:
                f.write(json.dumps({"conv": cid, "i": i, "category": category, "correct": ok, "memory_chars": sum(len(m) + 3 for m in memories), "memories": len(memories), "answer": text}) + "\n")

    with ThreadPoolExecutor(workers) as ex:
        list(ex.map(one, [k for k in sorted(contexts) if k not in done]))
