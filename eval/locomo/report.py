#!/usr/bin/env python3
"""The table from per-question results. Reads results/*.jsonl (the published run), or out/<arm>/answers.jsonl with --own.

  report.py                     the published run
  report.py --own smriti-auto mem0-top18 ...      your own arms, next to each other"""
import json
import math
import sys

import common

NAMES = {1: "multi-hop", 2: "temporal", 3: "open-domain", 4: "single-hop"}


def load(path):
    return {(r["conv"], r["i"]): r for r in common.lines(path)}


def accuracy(rows, keys):
    return 100 * sum(rows[k]["correct"] for k in keys) / len(keys)


def paired(a, b, keys):
    """a minus b in points, with a 95% half-width that treats questions as independent."""
    w = sum(a[k]["correct"] and not b[k]["correct"] for k in keys)
    lost = sum(b[k]["correct"] and not a[k]["correct"] for k in keys)
    n = len(keys)
    return 100 * (w - lost) / n, 196 * math.sqrt(w + lost - (w - lost) ** 2 / n) / n


def main():
    own = sys.argv[1:2] == ["--own"]
    if own:
        arms = {a: load(common.OUT / a / "answers.jsonl") for a in sys.argv[2:]}
    else:
        arms = {p.stem: load(p) for p in sorted((common.HERE / "results").glob("*.jsonl"))}
    full = {n: r for n, r in arms.items() if len(r) == 1540}
    print(f"{'arm':24} {'correct':>9} {'all':>6} " + " ".join(f"{NAMES[c]:>11}" for c in NAMES) + f" {'chars':>6} {'tokens':>6}")
    for name, rows in full.items():
        cats = " ".join(f"{accuracy(rows, [k for k in rows if rows[k]['category'] == c]):11.1f}" for c in NAMES)
        tokens = [r.get("reader_prompt_tokens") for r in rows.values()]
        tokens = f"{sum(tokens) / len(tokens):6.0f}" if all(tokens) else "     -"
        print(f"{name:24} {sum(r['correct'] for r in rows.values()):4}/1540 {accuracy(rows, list(rows)):6.1f} {cats} {sum(r['memory_chars'] for r in rows.values()) / 1540:6.0f} {tokens}")
    base_name = "smriti-auto"
    if base_name in full:
        base = full[base_name]
        print()
        for name, rows in full.items():
            if name != base_name:
                d, h = paired(base, rows, list(base))
                print(f"{base_name} - {name}: {d:+.2f} +/- {h:.2f}")


if __name__ == "__main__":
    main()
