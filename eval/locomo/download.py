#!/usr/bin/env python3
"""Fetch LoCoMo (snap-research/locomo, CC BY-NC 4.0: non-commercial use, attribution) into data/locomo10.json.
The dataset is not part of this repository."""
import hashlib
import urllib.request
from pathlib import Path

URL = "https://raw.githubusercontent.com/snap-research/locomo/3eb6f2c585f5e1699204e3c3bdf7adc5c28cb376/data/locomo10.json"
SHA256 = "79fa87e90f04081343b8c8debecb80a9a6842b76a7aa537dc9fdf651ea698ff4"

out = Path(__file__).resolve().parent / "data" / "locomo10.json"
data = urllib.request.urlopen(URL, timeout=120).read()
got = hashlib.sha256(data).hexdigest()
if got != SHA256:
    raise SystemExit(f"checksum differs: {got}")
out.parent.mkdir(exist_ok=True)
out.write_bytes(data)
print("wrote", out)
