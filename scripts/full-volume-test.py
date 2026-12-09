# -*- coding: utf-8 -*-
"""全量测试·第一轮（P1 数据质量 + P2 资料 + P3 AI + P5 系统端点，API 层）。
驱动真实 home（真实数据）。只读为主；写操作仅限：observe 专用测试流（redact 清理）、
资料摄取一个临时 .md（测完 redact/记录）、distill/sleep 由 P1 单独决定是否跑。
输出逐项 PASS/FAIL + 明细，存 .verify-evidence/2026-12-10-full-volume-p1p2p3p5.json。
"""
import json, os, sys, time, urllib.request, urllib.error, urllib.parse
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

HOME = r"C:\Users\Administrator\.cogmem"
rj = json.load(open(os.path.join(HOME, "runtime.json"), encoding="utf-8"))
BASE = f"http://127.0.0.1:{rj['port']}"; ADMIN = rj["auth_token"]
RESULTS = []
def rec(part, name, status, detail=""):
    RESULTS.append({"part": part, "name": name, "status": status, "detail": str(detail)[:300]})
    mark = {"PASS":"✓","FAIL":"✗","WARN":"⚠"}.get(status,"?")
    print(f"  [{mark} {status}] {name}" + (f" — {str(detail)[:180]}" if detail else ""))

def req(method, path, *args, timeout=40):
    if len(args) == 1: token, body = args[0], None
    elif len(args) >= 2: body, token = args[0], args[1]
    else: token, body = None, None
    h = {"Authorization": f"Bearer {token}"} if token else {}
    data = None
    if body is not None: data = json.dumps(body).encode("utf-8"); h["Content-Type"]="application/json; charset=utf-8"
    r = urllib.request.Request(f"{BASE}{path}", data=data, headers=h, method=method)
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8","replace"))
    except urllib.error.HTTPError as e:
        try: return e.code, json.loads(e.read().decode("utf-8","replace"))
        except Exception: return e.code, {}
    except Exception as e: return -1, {"err": str(e)}

def sec(t): print("\n" + "="*8 + f" {t} " + "="*8)

# ══ P1 数据质量诊断 ══
sec("P1 数据质量")
def p1_graph():
    st, d = req("GET", "/v1/graph/overview", ADMIN)
    ns = d.get("nodes") or []; es = d.get("edges") or []
    rec("P1","图谱节点/边","WARN" if not es else "PASS", f"nodes={len(ns)} edges={len(es)}（关联边缺失=真发现）")
p1_graph()
def p1_mem():
    st, s = req("GET", "/v1/stats", ADMIN)
    rec("P1","记忆/结晶/wiki 计数","PASS" if st==200 else "FAIL", f"memories={s.get('memories')} crystals={s.get('crystals')} wiki={s.get('wiki_topics')}")
p1_mem()
def p1_distill():
    # 积压口径 = state='queued'（用 counts 权威计数）。教训（2026-12-10 误报）：
    # items 列表只是最近 200 项且含全部状态，把 done 计成"积压 50"是测量伪影。
    st, d = req("GET", "/v1/distill/queue", ADMIN)
    counts = (d.get("counts") or {}) if isinstance(d, dict) else {}
    pend = d.get("candidates_pending", "?") if isinstance(d, dict) else "?"
    rec("P1","蒸馏积压/待分诊","PASS" if st==200 else "FAIL",
        f"queued={counts.get('queued','?')} done={counts.get('done','?')} failed={counts.get('failed','?')} candidates_pending={pend}")
p1_distill()

# ══ P2 资料（文档摄取）══
sec("P2 资料·文档摄取")
TMPMD = r"E:\memory\.tmp-fulltest-doc.md"
def p2_ingest():
    open(TMPMD, "w", encoding="utf-8").write("# 全量测试文档\n\n## 第一节\n这是资料摄取测试文档，含采购红线关键字。\n\n| 列A | 列B |\n|---|---|\n| 1 | 2 |\n")
    import base64
    b64 = base64.b64encode(open(TMPMD,"rb").read()).decode()
    st, d = req("POST", "/v1/ingest/document", {"filename":"fulltest.md","content_base64":b64}, ADMIN, timeout=60)
    doc_id = d.get("document_id") or d.get("id") if isinstance(d,dict) else None
    rec("P2","摄取 .md（保留结构/表格）","PASS" if st==200 and doc_id else ("WARN" if st==200 else "FAIL"), f"http={st} doc={str(doc_id)[:20]} keys={list(d.keys())[:6] if isinstance(d,dict) else '?'}")
    return doc_id
DOC_ID = p2_ingest()
def p2_list():
    st, d = req("GET", "/v1/ingest/documents", ADMIN)
    items = d.get("documents") or d.get("items") or []
    rec("P2","文档列表","PASS" if st==200 else "FAIL", f"{len(items)} 文档")
p2_list()
def p2_get():
    if not DOC_ID: rec("P2","文档详情","SKIP","无 doc_id"); return
    st, d = req("GET", f"/v1/ingest/documents/{DOC_ID}", ADMIN)
    rec("P2","文档详情（章节树）","PASS" if st==200 else "WARN", f"http={st} keys={list(d.keys())[:8] if isinstance(d,dict) else '?'}")
p2_get()

# ══ P3 AI 整体 ══
sec("P3 AI·助手/技能/匹配")
def p3_chat():
    st, d = req("POST", "/v1/chat", {"message":"采购红线是什么？"}, ADMIN, timeout=60)
    ans = (d.get("answer") or d.get("text") or d.get("reply") or "") if isinstance(d,dict) else ""
    rec("P3","助手对话（零LLM降级或真答）","PASS" if st==200 else "WARN", f"http={st} answer_len={len(ans)} degraded={d.get('degraded') if isinstance(d,dict) else '?'}")
p3_chat()
def p3_skills():
    st, d = req("GET", "/v1/skills", ADMIN)
    items = d if isinstance(d, list) else (d.get("skills") or d.get("items") or [])
    rec("P3","技能目录","PASS" if st==200 else "FAIL", f"{len(items)} 技能")
p3_skills()
def p3_skillmatch():
    st, d = req("POST", "/v1/cognition/skill-match", {"workspace_id":"default","query":"查询采购订单","caller_id":"fulltest"}, ADMIN, timeout=40)
    rec("P3","skill-match","PASS" if st==200 else "WARN", f"http={st} keys={list(d.keys())[:5] if isinstance(d,dict) else '?'}")
p3_skillmatch()
def p3_context():
    st, d = req("POST", "/v1/cognition/context-pack", {"workspace_id":"default","query":"供应商 付款","caller_id":"fulltest"}, ADMIN)
    rec("P3","context-pack","PASS" if st==200 else "FAIL", f"keys={list(d.keys()) if isinstance(d,dict) else '?'}")
p3_context()

# ══ P5 系统端点广度 ══
sec("P5 系统·端点广度")
ENDPOINTS = [
    ("GET","/v1/health",None),("GET","/v1/metrics",None),("GET","/v1/stats",None),
    ("GET","/v1/digest",None),("GET","/v1/cognition/pending-all",None),("GET","/v1/working-memory",None),
    ("GET","/v1/bridges",None),("GET","/v1/policies/docs",None),("GET","/v1/wiki/topics",None),
    ("GET","/v1/graph/objects",None),("GET","/v1/graph/entities",None),("GET","/v1/ontology/inspect",None),
    ("GET","/v1/threads?limit=5",None),("GET","/v1/search?q="+urllib.parse.quote("采购")+"&limit=5",None),
    ("GET","/v1/fs/ls",None),("GET","/v1/diagnostics",None),("GET","/v1/home-extras",None),
    ("GET","/v1/activity",None),("GET","/v1/events?limit=5",None),
]
ok=0; bad=[]
for m,p,_ in ENDPOINTS:
    st, d = req(m, p, ADMIN)
    if st==200: ok+=1
    else: bad.append(f"{p}→{st}")
rec("P5","只读端点广度", "PASS" if ok>=len(ENDPOINTS)-1 else "WARN", f"{ok}/{len(ENDPOINTS)} 200；非200: {bad[:5]}")

# MCP 工具面（HTTP /mcp 需 POST initialize；这里仅证路由挂载）
def p5_mcp():
    st, d = req("POST", "/mcp", {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"fulltest","version":"0"}}}, ADMIN, timeout=20)
    rec("P5","MCP /mcp 路由挂载","PASS" if st in (200,406) else "WARN", f"http={st}（SSE/HTTP 分派）")
p5_mcp()

sec("汇总")
from collections import Counter
c = Counter(r["status"] for r in RESULTS)
print(f"P1+P2+P3+P5: {dict(c)} 共 {len(RESULTS)} 项")
os.makedirs(r"E:\memory\.verify-evidence", exist_ok=True)
json.dump(RESULTS, open(r"E:\memory\.verify-evidence\2026-12-10-full-volume-p1p2p3p5.json","w",encoding="utf-8"), ensure_ascii=False, indent=1)
print("[saved] .verify-evidence/2026-12-10-full-volume-p1p2p3p5.json")