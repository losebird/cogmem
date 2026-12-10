"""Docling 活体 E2E：隔离 home daemon + PDF → Docling → Markdown → 入档 → RYOW 可搜。
用后即清理（杀 pid + 删 home）。凭据/令牌绝不回显。"""
import base64
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

HOME = os.path.join(os.environ.get("TEMP", "/tmp"), "cogmem-docling-e2e")
PDF = os.path.abspath(".tmp-docling-test.pdf")
EXE = os.path.abspath("target/release/cogmem.exe")

shutil.rmtree(HOME, ignore_errors=True)
os.makedirs(HOME)
json.dump(
    {"provider": "docling", "base_url": "http://127.0.0.1:5001",
     "timeout_secs": 600, "extensions": ["pdf"]},
    open(os.path.join(HOME, "parser-service.json"), "w"),
)

proc = subprocess.Popen([EXE, "--home", HOME, "--port", "0"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
port = token = None
for _ in range(60):
    rj = os.path.join(HOME, "runtime.json")
    if os.path.exists(rj):
        try:
            d = json.load(open(rj))
            port, token = d["port"], d["auth_token"]
            break
        except Exception:
            pass
    time.sleep(0.5)
if port is None:
    print("DAEMON_NOT_READY")
    proc.kill()
    sys.exit(1)
print(f"isolated daemon up port={port}")

try:
    pdf_bytes = open(PDF, "rb").read()
    body = json.dumps({
        "filename": "报销制度2026测试.pdf",
        "content_base64": base64.b64encode(pdf_bytes).decode(),
    }).encode()
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/ingest/document",
        data=body,
        headers={"content-type": "application/json",
                 "authorization": "Bearer " + token},
    )
    t0 = time.time()
    try:
        r = json.load(urllib.request.urlopen(req, timeout=660))
        print(f"ingest OK in {time.time()-t0:.0f}s:",
              json.dumps({k: r.get(k) for k in ("filename", "chunks", "inserted", "parsed_by")},
                         ensure_ascii=False))
    except urllib.error.HTTPError as e:
        print("ingest FAIL:", e.code, e.read().decode()[:300])
        sys.exit(2)

    # RYOW：转录内容可搜（关键词在 PDF 正文中部）
    q = urllib.parse.quote("总监审批")
    sreq = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/search?q={q}",
        headers={"authorization": "Bearer " + token},
    )
    s = json.load(urllib.request.urlopen(sreq, timeout=15))
    hits = s.get("hits", [])
    print("search 总监审批 →", len(hits), "hits;",
          [(h["kind"], h["trust_tier"]) for h in hits[:3]])
    if hits:
        print("snippet:", hits[0]["snippet"][:80].replace("\n", " "))
    # 文档列表治理状态
    dreq = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/ingest/documents",
        headers={"authorization": "Bearer " + token},
    )
    docs = json.load(urllib.request.urlopen(dreq, timeout=10))["documents"]
    print("documents:", [(d["filename"], d.get("status"), d.get("chunks")) for d in docs])
    ok = r.get("parsed_by") == "docling" and len(hits) > 0
    print("E2E_RESULT:", "PASS" if ok else "FAIL")
finally:
    rt = json.load(open(os.path.join(HOME, "runtime.json")))
    subprocess.run(["taskkill", "//PID", str(rt["pid"]), "//F"], capture_output=True)
    shutil.rmtree(HOME, ignore_errors=True)
    print("isolated home cleaned")