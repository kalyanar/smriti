"""A deterministic OpenAI-compatible stub for wiring proofs: /v1/embeddings (synonym groups) and /v1/chat/completions (canned).
Records every request path in stub.log so a proof can count model calls. Not a model."""
import json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
GROUPS = [{"car","automobile","vehicle","drive"},{"tea","chai"},{"garden","plants","greenery","watering","water"}]
import hashlib, os
DIM=int(os.environ.get("STUB_DIM","0"))
def hashvec(t):  # a deterministic pseudo-random vector, for scan-size benchmarks only
    out=[]; i=0
    while len(out)<DIM:
        d=hashlib.sha256(f"{i}|{t}".encode()).digest(); out+= [(b-127.5)/127.5 for b in d]; i+=1
    return out[:DIM]
def emb(t):
    if DIM: return hashvec(t)
    v=[0.0]*8
    for w in "".join(c if c.isalnum() else " " for c in t.lower()).split():
        for i,g in enumerate(GROUPS):
            if w in g: v[i]+=1
    return v
DOWN=False
import re
def brain_reply(system, user):
    """The brain's model units, deterministic: one fact per message (its first sentence, quoted exactly), about the first
    capitalised word that does not start the sentence, else the owner. Takes and verdicts: none."""
    if "list the facts" not in system: return {"takes":[]} if "judgments" in system else {"verdicts":[]}
    facts=[]
    for m in re.finditer(r"Message (\d+) \(from [^)]*\):\n(.*?)\n\n", user, re.S):
        text=m.group(2).strip(); first=re.split(r"(?<=[.!?])\s", text)[0]
        words=first.split(); about="subject"
        for w in words[1:]:
            c=w.strip(".,!?")
            if c[:1].isupper() and c.isalpha(): about=c; break
        facts.append({"msg":int(m.group(1)),"claim":first.rstrip("."),"kind":"fact","about":about,"quote":first,"when":"","value":"","unit":"","attribute":""})
    return {"facts":facts}
class H(BaseHTTPRequestHandler):
    def log_message(self,*a): pass
    def do_POST(self):
        n=int(self.headers.get("content-length",0)); b=json.loads(self.rfile.read(n) or b"{}")
        global DOWN
        if self.path=="/ctl":  # proofs only: {"down": true} makes /embeddings answer 503 until {"down": false}
            DOWN=bool(b.get("down")); self.send_response(200); self.send_header("content-length","0"); self.end_headers(); return
        if DOWN and self.path.endswith("/embeddings"):
            open(sys.argv[2],"a").write("DOWN "+self.path+"\n"); self.send_response(503); self.send_header("content-length","0"); self.end_headers(); return
        open(sys.argv[2],"a").write(self.path+"\n")
        if self.path.endswith("/embeddings"):
            ins=[b["input"]] if isinstance(b["input"],str) else b["input"]
            r={"data":[{"index":i,"embedding":emb(t)} for i,t in enumerate(ins)]}
        elif self.path.endswith("/chat/completions"):
            sysm=b["messages"][0]["content"] if len(b["messages"])>1 else ""
            # which role called: the brain's units (facts, takes, verdicts) or an answer; the model each used is checked by parity.sh
            kind="brain" if ("list the facts" in sysm or "list the judgments" in sysm or "say whether they contradict" in sysm) else "answer"
            open(sys.argv[2]+".models","a").write(kind+" "+str(b.get("model"))+"\n")
            if "list the facts" in sysm or "list the judgments" in sysm or "say whether they contradict" in sysm:
                r={"choices":[{"message":{"content":json.dumps(brain_reply(sysm,b["messages"][-1]["content"]))}}]}
                o=json.dumps(r).encode(); self.send_response(200); self.send_header("content-type","application/json"); self.send_header("content-length",str(len(o))); self.end_headers(); self.wfile.write(o); return
            u=b["messages"][-1]["content"]; q=u.rsplit("Question:",1)[-1].strip().lower()
            notes=[l[4:] for l in u.split("\n") if l.startswith("[1] ")]
            if "unknowable" in q or not notes: reply={"answer":None,"cites":[]}
            elif "daystamp" in q and "Today is 2031-05-17." not in sysm: reply={"answer":None,"cites":[]}  # the day the caller gave must reach the prompt
            elif "badcite" in q: reply={"answer":notes[0],"cites":[9]}
            elif "invent" in q: reply={"answer":notes[0]+" 99999","cites":[1]}
            else: reply={"answer":notes[0],"cites":[1]}
            r={"choices":[{"message":{"content":"<think>x</think>"+json.dumps(reply)}}]}
        else: self.send_response(404); self.end_headers(); return
        o=json.dumps(r).encode(); self.send_response(200); self.send_header("content-type","application/json"); self.send_header("content-length",str(len(o))); self.end_headers(); self.wfile.write(o)
ThreadingHTTPServer(("127.0.0.1",int(sys.argv[1])),H).serve_forever()
