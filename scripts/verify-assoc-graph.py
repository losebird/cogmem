# -*- coding: utf-8 -*-
"""隔离 home 活体验证：associate 关联边（图断连修复）。
用户路径：observe（高 surprise 相似内容×2）→ 图总览应见 associate 边（写入时链接）
→ recompute（回填/聚类）→ observe 第三条（stream-c）→ redact commit → 级联清理。
证据：.verify-evidence/2026-12-10-assoc-graph-verify.json
"""
import json, os, sys, time, urllib.request, urllib.error, urllib.parse, subprocess
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

VHOME = sys.argv[1]
RESULTS = []
def rec(name, status, detail=""):
    RESULTS.append({"name": name, "status": status, "detail": str(detail)[:300]})
    mark = {"PASS": "✓", "FAIL": "✗", "WARN": "⚠"}.get(status, "?")
    print(f"  [{mark} {status}] {name}" + (f" — {detail}" if detail else ""))

# 等 daemon 就绪
rj_path = os.path.join(VHOME, "runtime.json")
for _ in range(60):
    if os.path.exists(rj_path):
        break
    time.sleep(0.5)
rj = json.load(open(rj_path, encoding="utf-8"))
BASE = f"http://127.0.0.1:{rj['port']}"; ADMIN = rj["auth_token"]

def req(method, path, *args, timeout=30):
    if len(args) == 1: token, body = args[0], None
    elif len(args) >= 2: body, token = args[0], args[1]
    h = {"Authorization": f"Bearer {token}"} if token else {}
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8"); h["Content-Type"] = "application/json; charset=utf-8"
    r = urllib.request.Request(f"{BASE}{path}", data=data, headers=h, method=method)
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as e:
        try: return e.code, json.loads(e.read().decode("utf-8", "replace"))
        except Exception: return e.code, {}

def observe(stream, content, surprise=0.9):
    return req("POST", "/v1/observe", {
        "workspace_id": "default", "stream_id": stream, "caller_id": "assoc-verify",
        "event_type": "turn", "actor": "assoc-verify",
        "input_json": {"content": content}, "expected_outcome": "ok", "actual_outcome": content,
        "origin_uri": f"verify://{stream}", "surprise_score": surprise, "novelty_flag": True,
    }, ADMIN)

def overview():
    st, d = req("GET", "/v1/graph/overview", ADMIN)
    return st, d.get("nodes") or [], d.get("edges") or []

A = "采购付款红线制度：金额超过五万元必须走特批流程"
B = "采购付款红线制度补充：特批流程缺单号时禁止过审"
C = "采购付款红线制度附录：特批流程电子单据存档"

st, health = req("GET", "/v1/health", ADMIN)
rec("health", "PASS" if st == 200 else "FAIL", f"http={st}")

st, ra = observe("va", A)
ga = (ra.get("gate") or {}).get("decision")
rec("observe A（应 learn_semantic）", "PASS" if st == 200 and ga == "learn_semantic" else "FAIL", f"http={st} gate={ga}")
st, rb = observe("vb", B)
gb = (rb.get("gate") or {}).get("decision")
rec("observe B（相似内容，应 learn_semantic）", "PASS" if st == 200 and gb == "learn_semantic" else "FAIL", f"http={st} gate={gb}")

st, nodes, edges = overview()
fams = sorted({e["family"] for e in edges})
rec("总览：写入时链接即点亮（无需 recompute）",
    "PASS" if st == 200 and len(nodes) == 2 and len(edges) >= 1 and "associate" in fams else "FAIL",
    f"nodes={len(nodes)} edges={len(edges)} families={fams}")

st, rep = req("POST", "/v1/graph/communities/recompute", {}, ADMIN)
rec("recompute：聚类点亮",
    "PASS" if st == 200 and rep.get("edges", 0) >= 1 and rep.get("communities", 0) >= 1 else "FAIL",
    f"http={st} linked={rep.get('linked')} edges={rep.get('edges')} communities={rep.get('communities')}")

st, nodes, edges = overview()
comm = {n["id"]: n["community"] for n in nodes}
rec("总览：社区已分配",
    "PASS" if st == 200 and len(set(c for c in comm.values() if c >= 0)) >= 1 else "FAIL",
    f"communities={sorted(set(comm.values()))}")

# redact 级联：stream-vc 写入 → associate 边增加 → redact commit → 边回落且无悬边
st, nodes_before, edges_before = overview()
st, rc = observe("vc", C)
gc = (rc.get("gate") or {}).get("decision")
st, nodes2, edges2 = overview()
new_edges = len(edges2) - len(edges_before)
rec("observe C + redact 前：关联边增加",
    "PASS" if st == 200 and gc == "learn_semantic" and new_edges >= 1 else "FAIL",
    f"gate={gc} edges {len(edges_before)}→{len(edges2)}")

st, cmt = req("POST", "/v1/redact/commit", {"stream_id": "vc"}, ADMIN)
st, nodes3, edges3 = overview()
ids = {n["id"] for n in nodes3}
dangling = [e for e in edges3 if e["source"] not in ids or e["target"] not in ids]
rec("redact commit：单位删除 + associate 边级联清理（无悬边）",
    "PASS" if st == 200 and len(edges3) == len(edges_before) and not dangling else "FAIL",
    f"tombstoned={cmt.get('events_tombstoned')} removed={cmt.get('semantic_removed')} edges {len(edges2)}→{len(edges3)} dangling={len(dangling)}")

st, rep2 = req("POST", "/v1/graph/communities/recompute", {}, ADMIN)
rec("recompute 幂等（二次 linked=0）",
    "PASS" if st == 200 and rep2.get("linked") == 0 and rep2.get("edges") == len(edges3) else "FAIL",
    f"linked={rep2.get('linked')} edges={rep2.get('edges')}")

from collections import Counter
c = Counter(r["status"] for r in RESULTS)
print(f"\n汇总: {dict(c)}")
os.makedirs(r"E:\memory\.verify-evidence", exist_ok=True)
json.dump({"home": VHOME, "results": RESULTS},
          open(r"E:\memory\.verify-evidence\2026-12-10-assoc-graph-verify.json", "w", encoding="utf-8"),
          ensure_ascii=False, indent=1)
print("[saved] .verify-evidence/2026-12-10-assoc-graph-verify.json")
sys.exit(0 if all(r["status"] == "PASS" for r in RESULTS) else 1)