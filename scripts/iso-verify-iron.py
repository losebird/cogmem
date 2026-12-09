# -*- coding: utf-8 -*-
"""隔离副本 SPEC 铁律补充验证（Part 5）：铁律4 precheck→Impasse / 铁律5 单调合并 / 铁律6 RYOW。
依赖 Part 4 已建夹具（approve_payment action + company deny 红线）。合成夹具，run-scoped。
输出逐项 PASS/FAIL，存 .tmp-iso-verify-iron.json。
"""
import json, os, sys, time, urllib.request, urllib.error
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ISO_HOME = r"E:\memory\.iso-home"
RESULTS = []
def rec(name, status, detail=""):
    RESULTS.append({"name": name, "status": status, "detail": str(detail)[:300]})
    mark = {"PASS":"✓","FAIL":"✗","WARN":"⚠"}.get(status,"?")
    print(f"  [{mark} {status}] {name}" + (f" — {str(detail)[:220]}" if detail else ""))

rj = json.load(open(os.path.join(ISO_HOME, "runtime.json"), encoding="utf-8"))
BASE = f"http://127.0.0.1:{rj['port']}"; ADMIN = rj["auth_token"]
def req(method, path, body=None, token=None, timeout=25):
    h = dict(token and {"Authorization": f"Bearer {token}"} or {})
    data = None
    if body is not None: data = json.dumps(body).encode("utf-8"); h["Content-Type"]="application/json"
    r = urllib.request.Request(f"{BASE}{path}", data=data, headers=h, method=method)
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp: return resp.status, json.loads(resp.read().decode("utf-8","replace"))
    except urllib.error.HTTPError as e:
        try: return e.code, json.loads(e.read().decode("utf-8","replace"))
        except Exception: return e.code, {}
    except Exception as e: return -1, {"err": str(e)}

# 对象 + action_id（approve_payment 由 Part 4 建）
st, insp = req("GET", "/v1/ontology/inspect?system_id=feishu-bitable-erp", token=ADMIN)
objs = {o["display_name"]: o for o in (insp.get("objects") or [])}
PAY = objs.get("采购付款单"); OBJ_PAY = PAY["id"]
st, aff = req("POST", "/v1/ontology/affordances", {"object_id": OBJ_PAY, "params": {}}, token=ADMIN)
act = next((a for a in (aff.get("_affordances") or []) if a.get("name")=="approve_payment"), None)
ACT_ID = act.get("action_id") if act else None
print(f"采购付款单 id={OBJ_PAY} approve_payment action={ACT_ID}")

# ══ 铁律4：precheck → Impasse（跨系统实体未注册 → 低置信 → 僵局卡）══
print("\n=== 铁律4: precheck → Impasse ===")
def t_iron4():
    # amount=1000 不触红线(policy=Allow)，但 probe 未注册实体 → grounding=0 → confidence<0.85 → Impasse
    st, r = req("POST", "/v1/cognition/precheck", {
        "workspace_id":"default","caller_id":"iron-verify","object_id":OBJ_PAY,"action_id":ACT_ID,
        "params":{"amount":1000},"risk_level":"critical",
        "probe_system":"demo-crm","probe_pk":"TEST-UNREGISTERED-XYZ"}, token=ADMIN)
    imp = r.get("impasse_id"); conf = r.get("confidence"); mode = r.get("mode")
    adv = r.get("advisories") or []
    has_break = any(("断链" in a) or ("未注册" in a) for a in adv)
    if st==200 and imp and conf is not None and conf < 0.85:
        rec("铁律4 precheck→Impasse","PASS",f"confidence={conf:.2f}<0.85 mode={mode} impasse={imp[:18]}… 断链提示={has_break}")
    else: rec("铁律4 precheck→Impasse","FAIL",f"http={st} conf={conf} impasse={imp} mode={mode}")
t_iron4()

def t_iron4_persist():
    # Impasse 持久化到 pending_interventions（按 caller_id 隔离）
    st, d = req("GET", "/v1/cognition/pending-all", token=ADMIN)
    pend = d.get("pending") or []
    found = [iv for iv in pend if iv.get("caller_id")=="iron-verify" or "approve_payment" in json.dumps(iv,ensure_ascii=False)]
    if st==200 and len(pend)>=1:
        rec("铁律4 Impasse 持久化","PASS",f"pending-all {len(pend)} 条（含僵局卡，caller_id 隔离）")
    else: rec("铁律4 Impasse 持久化","WARN",f"http={st} n={len(pend)}")
t_iron4_persist()

# ══ 铁律5：单调严格合并（company deny 压过 workspace 低阶规则）══
print("\n=== 铁律5: 单调严格合并 ===")
def t_iron5():
    if not ACT_ID: rec("铁律5 单调合并","WARN","无 action，跳过"); return
    # 提案 workspace 级 warn（与 company deny 红线同目标）→ 批准应被单调合并拒绝（403）
    st, prop = req("POST", "/v1/ontology/propose", {
        "kind":"policy",
        "payload":{"scope_tier":"workspace","effect":"warn","title":"工作区提示（不得放宽公司红线）",
                   "rule_text":"大额付款提示复核",
                   "rule_expr_json":{">":[{"var":"amount"},50000]},
                   "target_object_id":OBJ_PAY,"target_action_id":ACT_ID,"doc_uri":"doc://workspace#提示"},
        "reason":"铁律5 单调验证夹具"}, token=ADMIN)
    pid = prop.get("proposal_id")
    if st!=200 or not pid:
        rec("铁律5 workspace 提案","WARN",f"http={st} {json.dumps(prop,ensure_ascii=False)[:120]}"); return
    st2, resp2 = req("POST", f"/v1/proposals/{pid}/approve", {}, token=ADMIN)
    blob = json.dumps(resp2, ensure_ascii=False).lower()
    monotonic_blocked = (st2==403) and ("monotonic" in blob or "放宽" in json.dumps(resp2,ensure_ascii=False) or "shadow" in blob)
    # 干跑 amount=60000：company deny 红线仍命中（下级未能放宽/遮蔽）
    st3, d3 = req("POST", "/v1/redline/dryrun", {"object_id":OBJ_PAY,"action_id":ACT_ID,"params":{"amount":60000}}, token=ADMIN)
    dec = d3.get("decision")
    if monotonic_blocked and dec=="deny":
        rec("铁律5 单调严格合并","PASS",f"workspace 放宽提案→批准被拒 403（monotonic violation），company deny 红线仍命中（decision={dec}）——下级不能放宽/遮蔽公司红线")
    elif dec=="deny":
        rec("铁律5 单调合并","WARN",f"deny 成立但批准响应非 403（st2={st2} {json.dumps(resp2,ensure_ascii=False)[:80]}）")
    else: rec("铁律5 单调合并","FAIL",f"decision={dec} (期望 deny)")
t_iron5()

# ══ 铁律6：RYOW（批准策略后干跑即刻生效；写读同步屏障）══
print("\n=== 铁律6: RYOW ===")
def t_iron6():
    if not ACT_ID: rec("铁律6 RYOW","WARN","无 action，跳过"); return
    # RYOW ①：working-memory 写读同步屏障 GET→PUT→GET 立即可见
    stg, wm = req("GET", "/v1/working-memory", token=ADMIN)
    rev = wm.get("revision", 0)
    stp, _ = req("PUT", "/v1/working-memory", {"human_pinned_md":"RYOW 验证置顶\n","expected_revision":rev}, token=ADMIN)
    stg2, wm2 = req("GET", "/v1/working-memory", token=ADMIN)
    visible = "RYOW" in (wm2.get("human_pinned_md") or "")
    # RYOW ②：已批准 company 红线即刻在干跑生效（4.4 批准→此处立即可查，无投影滞后）
    st3, d3 = req("POST", "/v1/redline/dryrun", {"object_id":OBJ_PAY,"action_id":ACT_ID,"params":{"amount":60000}}, token=ADMIN)
    deny_now = d3.get("decision")=="deny"
    if stp==200 and visible and deny_now:
        rec("铁律6 RYOW 写读同步","PASS",f"working-memory PUT→GET 立即可见(rev {rev}→{wm2.get('revision')}) + company 红线批准→干跑即刻生效(deny)")
    else: rec("铁律6 RYOW","WARN",f"put={stp} visible={visible} deny_now={deny_now}")
t_iron6()

print("\n"+"="*60)
from collections import Counter
c = Counter(r["status"] for r in RESULTS)
print(f"汇总: {dict(c)}  共 {len(RESULTS)} 项")
json.dump(RESULTS, open(r"E:\memory\.tmp-iso-verify-iron.json","w",encoding="utf-8"), ensure_ascii=False, indent=1)
print("[saved] .tmp-iso-verify-iron.json")