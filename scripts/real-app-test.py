# -*- coding: utf-8 -*-
"""真实应用测试（API 侧）——驱动真实在跑的 CogMem（真实 home、真实数据），非隔离副本。

安全约束（用户已确认「真实 home 直接写 + 接受夹具留下」）：
  - 绝不 PUT/覆盖真实 today.md（working-memory 只读）
  - 业务机制夹具用 [验证夹具] 标记（合成数据，无真实 ERP 记录值）；action/policy 无删除端点 → 接受留下、报告列明
  - observe 写测试走专用流 realtest-<RUN>，测完 redact commit 干净擦除（不碰真实事件）
  - 记忆侧读全部只读

覆盖：A 本体确认 / B 记忆侧读（真实数据）/ C 业务机制（消歧·红线·单调·Impasse·affordances）/ D observe RYOW+清理
"""
import json, os, sys, time, urllib.request, urllib.error, urllib.parse
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

HOME = r"C:\Users\Administrator\.cogmem"
RUN = str(int(time.time()) % 1000000)
RESULTS = []
def rec(part, name, status, detail=""):
    RESULTS.append({"part": part, "name": name, "status": status, "detail": str(detail)[:400]})
    mark = {"PASS":"✓","FAIL":"✗","WARN":"⚠","SKIP":"-"}.get(status,"?")
    print(f"  [{mark} {status}] {name}" + (f" — {str(detail)[:200]}" if detail else ""))

rj = json.load(open(os.path.join(HOME, "runtime.json"), encoding="utf-8"))
BASE = f"http://127.0.0.1:{rj['port']}"; ADMIN = rj["auth_token"]
tok = json.load(open(os.path.join(HOME, "tokens.json"), encoding="utf-8"))
RO, AGENT = tok["read_only"], tok["agent_standard"]

def req(method, path, *args, timeout=30):
    # 调用约定（按参数个数分派）：GET 用 req("GET", path, TOKEN)；
    # POST 用 req("POST", path, BODY, TOKEN)。
    # 修复：原先 body 是第3位置参，GET 调用把 ADMIN 误传成 body → token=None → 401。
    if len(args) == 1:   token, body = args[0], None
    elif len(args) >= 2: body, token = args[0], args[1]
    else:                token, body = None, None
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

def hits_of(d):
    if isinstance(d, dict): return d.get("hits") or d.get("results") or []
    return d if isinstance(d, list) else []

def section(t): print("\n" + "="*8 + f" {t} " + "="*8)

# ══ A. 本体确认（真实 ERP，已同步）══
section("A 业务本体（真实 ERP）")
def a_ontology():
    st, d = req("GET", "/v1/ontology/inspect?system_id=feishu-bitable-erp", ADMIN)
    objs = d.get("objects") or []
    rec("A","ERP 本体已入真实 home","PASS" if st==200 and len(objs)==31 else "FAIL", f"{len(objs)} objects（飞书 Bitable 同步）")
    st2, g = req("GET", "/v1/graph/objects", ADMIN)
    rec("A","graph/objects 词表","PASS" if st2==200 and len(g.get('objects') or [])==31 else "WARN", f"{len(g.get('objects') or [])} objects 带词表+字段")
a_ontology()

# ══ B. 记忆侧读（真实 agent 会话数据，全只读）══
section("B 记忆侧（真实数据·只读）")
def b_search():
    st, d = req("GET", "/v1/search?q=" + urllib.parse.quote("AGENTS") + "&limit=10", ADMIN)
    rec("B","search 真实记忆","PASS" if st==200 else "FAIL", f"q=AGENTS → {len(hits_of(d))} 命中")
b_search()
def b_threads():
    st, d = req("GET", "/v1/threads?limit=200", ADMIN)
    rec("B","浏览 63 agent 会话","PASS" if st==200 and d.get("total")==63 else "WARN", f"total={d.get('total')} hosts={d.get('hosts')}")
b_threads()
def b_thread_detail():
    st, d = req("GET", "/v1/threads?limit=1", ADMIN)
    items = d.get("items") or []
    if items:
        tid = items[0]["id"]
        st2, dt = req("GET", f"/v1/threads/{tid}", ADMIN)
        rec("B","会话详情+转录","PASS" if st2==200 else "WARN", f"thread {tid[:18]}… detail http={st2}")
b_thread_detail()
def b_digest():
    st, d = req("GET", "/v1/digest", ADMIN)
    rec("B","批审摘要 digest","PASS" if st==200 else "WARN", f"keys={list(d.keys())[:6] if isinstance(d,dict) else '?'} pending={d.get('pending_interventions')}")
b_digest()
def b_ctxpack():
    st, d = req("POST", "/v1/cognition/context-pack", {"workspace_id":"default","query":"采购 红线 制度","caller_id":"real-app-test"}, ADMIN)
    rec("B","context-pack 真实组装","PASS" if st==200 else "WARN", f"keys={list(d.keys()) if isinstance(d,dict) else '?'}")
b_ctxpack()
def b_wm_read():
    st, d = req("GET", "/v1/working-memory", ADMIN)  # 只读，绝不 PUT
    rec("B","today.md 读（不覆盖）","PASS" if st==200 else "WARN", f"revision={d.get('revision')} human_pinned_len={len(d.get('human_pinned_md') or '')} ai_brief_len={len(d.get('ai_brief_md') or '')}")
b_wm_read()
def b_wiki():
    st, d = req("GET", "/v1/wiki/topics", ADMIN)
    rec("B","wiki 主题（真实）","PASS" if st==200 else "WARN", f"http={st} topics={len(d.get('topics') or d if isinstance(d,list) else [])}")
b_wiki()

# ══ C. 业务机制（[验证夹具] 合成数据，接受留下）══
section("C 业务机制（合成夹具·标记·接受留下）")
st, insp = req("GET", "/v1/ontology/inspect?system_id=feishu-bitable-erp", ADMIN)
objs = {o["display_name"]: o for o in (insp.get("objects") or [])}
OBJ_CUST = objs.get("客户信息", {}).get("id"); OBJ_PAY = objs.get("采购付款单", {}).get("id")
PAY_NAME = objs.get("采购付款单", {}).get("name")

def c_disambig():
    tax = f"91110000RT{RUN}A"
    stA, rA = req("POST", "/v1/ontology/instances", {"system_id":"feishu-bitable-erp","object_id":OBJ_CUST,"object_type":"customer","canonical_name":"[验证夹具]鹅厂科技有限公司","external_pk":f"REALTEST-erp-{RUN}","aliases":["鹅厂"],"match_keys":{"tax_id":tax}}, ADMIN)
    stB, rB = req("POST", "/v1/ontology/instances", {"system_id":"realtest-crm","object_id":OBJ_CUST,"object_type":"customer","canonical_name":"[验证夹具]腾讯科技（深圳）","external_pk":f"REALTEST-crm-{RUN}","match_keys":{"tax_id":tax}}, ADMIN)
    same = rA.get("canonical_entity_id")==rB.get("canonical_entity_id"); merged = rB.get("created_entity")==False and rB.get("xref_verified")
    rec("C","跨系统 tax_id 消歧","PASS" if stA==200 and stB==200 and same and merged else "FAIL", f"同实体={same} 合并={merged} ent={str(rA.get('canonical_entity_id'))[:16]}")
c_disambig()
def c_xref():
    st, d = req("GET", "/v1/graph/entities", ADMIN)
    xs = d.get("xrefs") or []
    rec("C","entity_xref 跨系统连通","PASS" if st==200 and len(xs)>=2 else "WARN", f"{len(d.get('entities') or [])} 实体 {len(xs)} xrefs")
c_xref()
def c_afford_redline():
    # 同步 [验证夹具] action 到采购付款单
    st, d = req("POST", "/v1/ontology/sync", {"system_id":"feishu-bitable-erp","objects":[],"links":[],
        "actions":[{"object":PAY_NAME,"name":"realtest_approve_payment","risk_level":"critical","requires_confirmation":True,"input_schema":{},"rule_fields":["amount","special_approval_no"],"preconditions":[],"hateoas_hint":"[验证夹具]POST /erp/payment/approve"}]}, ADMIN)
    if d.get("actions_upserted",0)<1: rec("C","夹具 action 同步","FAIL",f"upserted={d.get('actions_upserted')}"); return None
    st2, aff = req("POST", "/v1/ontology/affordances", {"object_id":OBJ_PAY,"params":{}}, ADMIN)
    act = next((a for a in (aff.get("_affordances") or []) if a.get("name")=="realtest_approve_payment"), None)
    rec("C","affordances 计算","PASS" if act else "WARN", f"risk={act.get('risk_level') if act else '?'} decision={act.get('decision') if act else '?'}")
    return act.get("action_id") if act else None
ACT_ID = c_afford_redline()
def c_redline(act_id):
    if not act_id: rec("C","红线干跑","SKIP","无 action"); return
    st, prop = req("POST", "/v1/ontology/propose", {"kind":"policy","payload":{"scope_tier":"company","effect":"deny","title":"[验证夹具]禁止跳过特批过审","rule_text":"金额超过 5 万且缺特批单号时禁止过审","rule_expr_json":{"and":[{">":[{"var":"amount"},50000]},{"==":[{"var":"special_approval_no"},None]}]},"target_object_id":OBJ_PAY,"target_action_id":act_id,"doc_uri":"doc://验证夹具#第12条"},"reason":"真实应用测试夹具"}, ADMIN)
    pid = prop.get("proposal_id")
    if not pid: rec("C","红线提案","FAIL",json.dumps(prop,ensure_ascii=False)[:120]); return
    req("POST", f"/v1/proposals/{pid}/approve", {}, ADMIN)
    st4, hit = req("POST", "/v1/redline/dryrun", {"object_id":OBJ_PAY,"action_id":act_id,"params":{"amount":60000}}, ADMIN)
    st5, miss = req("POST", "/v1/redline/dryrun", {"object_id":OBJ_PAY,"action_id":act_id,"params":{"amount":1000}}, ADMIN)
    ok = hit.get("decision")=="deny" and miss.get("decision") in ("allow","pass",None,"")
    rec("C","红线干跑（命中拦/未命中放）","PASS" if ok else "WARN", f"6万缺特批→{hit.get('decision')} | 1千→{miss.get('decision')}")
    # 单调：workspace 放宽 → 403
    stw, wp = req("POST", "/v1/ontology/propose", {"kind":"policy","payload":{"scope_tier":"workspace","effect":"warn","title":"[验证夹具]工作区放宽尝试","rule_text":"大额付款提示","rule_expr_json":{">":[{"var":"amount"},50000]},"target_object_id":OBJ_PAY,"target_action_id":act_id,"doc_uri":"doc://验证夹具#ws"},"reason":"单调验证"}, ADMIN)
    wpid = wp.get("proposal_id")
    if wpid:
        st2, r2 = req("POST", f"/v1/proposals/{wpid}/approve", {}, ADMIN)
        blob = json.dumps(r2, ensure_ascii=False)
        rec("C","单调合并（workspace 放宽被拒）","PASS" if st2==403 and ("monotonic" in blob.lower() or "放宽" in blob) else "WARN", f"approve→{st2} {blob[:80]}")
c_redline(ACT_ID)
def c_impasse():
    if not ACT_ID: rec("C","precheck→Impasse","SKIP","无 action"); return
    st, r = req("POST", "/v1/cognition/precheck", {"workspace_id":"default","caller_id":"real-app-test","object_id":OBJ_PAY,"action_id":ACT_ID,"params":{"amount":1000},"risk_level":"critical","probe_system":"realtest-crm","probe_pk":"REALTEST-NONEXIST"}, ADMIN)
    imp = r.get("impasse_id"); conf = r.get("confidence")
    rec("C","precheck→Impasse（断链求证）","PASS" if st==200 and imp and (conf or 0)<0.85 else "WARN", f"conf={conf} mode={r.get('mode')} impasse={str(imp)[:16]}")
c_impasse()

# ══ D. observe 写 RYOW（专用流·redact 清理）══
section("D observe RYOW + redact 清理")
STREAM = f"realtest-{RUN}"
MARKER = f"ryowprobe{RUN}zqx"
def d_ryow():
    body = {"workspace_id":"default","stream_id":STREAM,"caller_id":"real-app-test","event_type":"turn","actor":"real-app-test","input_json":{"content":f"{MARKER} 真实应用测试事件"},"expected_outcome":"ryow","actual_outcome":"ryow","origin_uri":"realtest://ryow","surprise_score":0.9,"novelty_flag":True}
    st, r = req("POST", "/v1/observe", body, ADMIN)
    gate = (r.get("gate") or {}).get("decision") if isinstance(r,dict) else None
    rec("D","observe 写入（专用流）","PASS" if st==200 else "FAIL", f"http={st} gate={gate} unit={r.get('semantic_unit_id') if isinstance(r,dict) else '?'}")
    # redact_preview 确认事件落真相源（写侧 RYOW）
    stp, prev = req("POST", "/v1/redact/preview", {"stream_id":STREAM}, ADMIN)
    ev = prev.get("events") if isinstance(prev,dict) else None
    rec("D","redact_preview 计数（写侧可见）","PASS" if stp==200 and (ev or 0)>=1 else "WARN", f"events={ev} derived={prev.get('derived') if isinstance(prev,dict) else '?'}")
    # 读侧 RYOW：search 找 marker（投影可能异步，重试几次）
    found = 0
    for i in range(6):
        sts, sd = req("GET", "/v1/search?q=" + urllib.parse.quote(MARKER) + "&limit=10", ADMIN)
        found = len(hits_of(sd))
        if found: break
        time.sleep(0.4)
    rec("D","search 读侧 RYOW","PASS" if found else "WARN", f"marker 命中={found}（投影异步则可能延迟；写侧已由 redact_preview 证实）")
    # 清理：redact commit（擦除专用流，不碰真实事件）
    stc, c = req("POST", "/v1/redact/commit", {"stream_id":STREAM}, ADMIN)
    tomb = c.get("tombstoned") if isinstance(c,dict) else None
    sem = c.get("removed_semantic") if isinstance(c,dict) else None
    rec("D","redact commit 擦除测试流","PASS" if stc==200 else "FAIL", f"tombstoned={tomb} removed_semantic={sem}")
d_ryow()

# ══ 汇总 + 证据 ══
section("汇总")
from collections import Counter
c = Counter(r["status"] for r in RESULTS)
print(f"真实应用测试（API 侧）: {dict(c)}  共 {len(RESULTS)} 项")
print(f"\n[留下夹具清单]（用户已接受留下，无删除端点）:")
print(f"  - canonical_entities: [验证夹具]鹅厂科技有限公司 / 腾讯科技（深圳）（realtest-crm xref）")
print(f"  - world_actions: 采购付款单.realtest_approve_payment（critical）")
print(f"  - world_policies: [验证夹具]禁止跳过特批过审（company deny，已批准生效）")
print(f"  - 已清理: observe 测试流 {STREAM}（redact commit 擦除）")
os.makedirs(r"E:\memory\.verify-evidence", exist_ok=True)
json.dump({"run":RUN,"home":HOME,"results":RESULTS}, open(rf"E:\memory\.verify-evidence\2026-12-10-real-app-test.json","w",encoding="utf-8"), ensure_ascii=False, indent=1)
print(f"\n[saved] .verify-evidence/2026-12-10-real-app-test.json")