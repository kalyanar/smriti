#!/usr/bin/env python3
"""/v1/embeddings over a local Qwen3-Embedding-0.6B on the CPU (1024 dimensions): the Mem0 arm of the published run."""
import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import torch
from sentence_transformers import SentenceTransformer

torch.set_num_threads(int(os.environ.get("EMB_THREADS", "4")))
model = SentenceTransformer("Qwen/Qwen3-Embedding-0.6B", device="cpu")
lock = threading.Lock()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_POST(self):
        texts = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))))["input"]
        texts = [texts] if isinstance(texts, str) else texts
        with lock:
            vectors = model.encode([t[:8000] for t in texts], normalize_embeddings=True, batch_size=16)
        body = json.dumps({"data": [{"index": i, "embedding": [float(x) for x in v]} for i, v in enumerate(vectors)]}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class Server(ThreadingHTTPServer):
    request_queue_size = 256
    daemon_threads = True


Server(("127.0.0.1", int(sys.argv[1]) if len(sys.argv) > 1 else 18994), Handler).serve_forever()
