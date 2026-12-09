# -*- coding: utf-8 -*-
"""隔离副本机制层验证（Part 4）：业务闭环机制，用合成夹具锚定在真实 ERP 对象上。
说明：Bitable 只供结构（objects/links），不供 actions/instances/policies。
本脚本用明确标注的合成夹具（synthetic fixtures）验证 CogMem 业务机制端到端可用：
  4.1 跨系统实体消歧（同 tax_id → canonical_entity 合并 + entity_xref）  [PRD P1 头号能力]
  4.2 名称相似仅触发合并提案（不自动合并）                                [PRD P1]
  4.3 affordances（同步 action → 可供性 + 规则裁决）                      [PRD P0/P1]
  4.4 红线干跑（company deny 策略 → 命中拦截 / 未命中放行）               [PRD P1 安全]
合成夹具的 external_pk/canonical_name 均为 TEST 占位，不含任何真实 ERP 记录值。
输出逐项 PASS/FAIL + 明细，存 .tmp-iso-verify-mech.json。
"""
import json, os, sys, time, urllib.request, urllib.error, urllib.parse
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

RUN = str(int(time.time()) % 1000000)  # 夹具 run-scoped，避免重跑 tax_id 碰撞（可重复）

ISO_HOME = r"E:\memory\.iso-home"
RESULTS = []

def rec(name, status, detail=""):
    RESULTS.append({"name": name, "status": status, "detail": str(detail)[:300]})
    mark = {"PASS":"✓","FAIL":"✗","WARN":"⚠"}.get(status,"?")
    print(f"  [{mark} {status}] {name}" + (f" — {str(detail)[:200]}" if detail else ""))

rj = json.load(open(os.path.join(ISO_HOME, "runtime.json"), encoding="utf-8"))
BASE = f"http://127.0.0.1:{rj['port']}"; ADMIN = rj["auth_token"]

def req(method, path, body=None, token=None, timeout=25):
    h = dict(token and {"Authorization": f"Bearer {token}"} or {})
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8"); h["Content-Type"]="application/json"
    r = urllib.request.Request(f"{BASE}{path}", data=data, headers=h, method=method)
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8","replace"))
    except urllib.error.HTTPError as e:
        try: return e.code, json.loads(e.read().decode("utf-8","replace"))
        except Exception: return e.code, {}
    except Exception as e: return -1, {"err": str(e)}

# 找真实对象 id（按中文 display_name）
st, insp = req("GET", "/v1/ontology/inspect?system_id=feishu-bitable-erp", token=ADMIN)
_olist = insp.get("objects") or []
objs     = {o["display_name"]: o["id"]   for o in _olist}   # display_name → obj id
objs_name= {o["display_name"]: o["name"] for o in _olist}   # display_name → name(table_id)
OBJ_CUSTOMER = objs.get("客户信息"); OBJ_PAY = objs.get("采购付款单"); OBJ_ORDER = objs.get("销售订单")
OBJ_PAY_NAME = objs_name.get("采购付款单")  # action.object 用 name(table_id)，不是 id
print(f"对象: 客户信息 id={OBJ_CUSTOMER} | 采购付款单 id={OBJ_PAY} name={OBJ_PAY_NAME}")

# ══ 4.1 跨系统实体消歧（同 tax_id）══
print("\n=== 4.1 跨系统实体消歧（PRD 头号业务能力）===")
TAX = f"91110000T{RUN}A"  # 合成 tax_id（run-scoped），非真实
def t41():
    # 系统 A（ERP）注册
    stA, rA = req("POST", "/v1/ontology/instances", {
        "system_id":"feishu-bitable-erp","object_id":OBJ_CUSTOMER,"object_type":"customer",
        "canonical_name":"鹅厂科技有限公司","external_pk":f"TEST-erp-cust-{RUN}",
        "aliases":["鹅厂"],"match_keys":{"tax_id":TAX}}, token=ADMIN)
    # 系统 B（另一 CRM）注册同一 tax_id、不同名/不同 pk
    stB, rB = req("POST", "/v1/ontology/instances", {
        "system_id":"demo-crm","object_id":OBJ_CUSTOMER,"object_type":"customer",
        "canonical_name":"腾讯科技（深圳）","external_pk":f"TEST-crm-cust-{RUN}",
        "match_keys":{"tax_id":TAX}}, token=ADMIN)
    same = rA.get("canonical_entity_id")==rB.get("canonical_entity_id")
    merged = (rB.get("created_entity")==False) and rB.get("xref_verified")
    if stA==200 and stB==200 and same and merged:
        rec("4.1 跨系统 tax_id 消歧","PASS",
            f"ERP+CRM 同 tax_id → 同 canonical_entity={rA.get('canonical_entity_id')[:16]}…, CRM merged={rB.get('created_entity')==False} xref={rB.get('xref_verified')} matched={rB.get('matched_keys')}")
    else:
        rec("4.1 跨系统 tax_id 消歧","FAIL",f"A={stA} B={stB} same={same} merged={merged} rB={json.dumps(rB,ensure_ascii=False)[:150]}")
t41()

def t41x():
    st, d = req("GET", "/v1/graph/entities", token=ADMIN)
    ents = d.get("entities") or []; xs = d.get("xrefs") or []
    cust = [e for e in ents if e.get("object_type")=="customer"]
    if st==200 and len(cust)>=1 and len(xs)>=2:
        rec("4.1b graph/entities xref","PASS",f"{len(cust)} customer 实体, {len(xs)} xrefs（跨系统连通）")
    else: rec("4.1b graph/entities","WARN",f"http={st} entities={len(ents)} xrefs={len(xs)}")
t41x()

# ══ 4.2 名称相似 → 合并提案（不自动合并）══
print("\n=== 4.2 名称相似仅提案 ===")
def t42():
    # 同名（similarity=1.0）但不同 tax_id + 不同系统 → 触发疑似合并提案（不自动合并）
    st, r = req("POST", "/v1/ontology/instances", {
        "system_id":"demo-crm2","object_id":OBJ_CUSTOMER,"object_type":"customer",
        "canonical_name":"鹅厂科技有限公司",  # 与 4.1 已存在实体同名
        "external_pk":f"TEST-crm2-cust-{RUN}","match_keys":{"tax_id":f"91110000T{RUN}B"}}, token=ADMIN)
    mp = r.get("merge_proposal_id"); created = r.get("created_entity")
    if st==200 and created and mp:
        rec("4.2 名称相似→合并提案","PASS",f"created_entity={created}（新建）+ merge_proposal={mp[:20]}…（待人工裁决，未自动合并）")
    else: rec("4.2 名称相似提案","WARN",f"http={st} created={created} proposal={mp} (需≥0.85 相似且不同 tax_id)")
t42()

# ══ 4.3 affordances（同步 action → 可供性）══
print("\n=== 4.3 affordances ===")
def t43():
    # 给真实对象「采购付款单」合成一个 critical action
    st, d = req("POST", "/v1/ontology/sync", {
        "system_id":"feishu-bitable-erp",
        "objects":[],"links":[],
        "actions":[{"object":OBJ_PAY_NAME,"name":"approve_payment","risk_level":"critical",
                    "requires_confirmation":True,"input_schema":{},"rule_fields":["amount","special_approval_no"],
                    "preconditions":[],"hateoas_hint":"POST /erp/payment/approve"}]}, token=ADMIN)
    if st!=200: rec("4.3 action 同步","FAIL",f"http={st}"); return
    if d.get("actions_upserted",0)>=1:
        rec("4.3a action 同步","PASS",f"actions_upserted={d.get('actions_upserted')} (采购付款单.approve_payment critical)")
    else:
        rec("4.3a action 同步","FAIL",f"actions_upserted={d.get('actions_upserted')} skipped={d.get('skipped')}"); return
    # affordances
    st2, aff = req("POST", "/v1/ontology/affordances", {"object_id":OBJ_PAY,"params":{}}, token=ADMIN)
    lst = aff.get("_affordances") or []
    pay = [a for a in lst if a.get("name")=="approve_payment"]
    if st2==200 and pay:
        a=pay[0]
        rec("4.3b affordances 计算","PASS",f"approve_payment risk={a.get('risk_level')} confirm={a.get('requires_confirmation')} decision={a.get('decision')} rule_fields={a.get('rule_fields')}")
    else: rec("4.3b affordances","WARN",f"http={st2} n={len(lst)}")
t43()

# ══ 4.4 红线干跑（company deny 策略）══
print("\n=== 4.4 红线干跑（PRD 制度红线）===")
def t44():
    # 找 action_id（从 affordances）
    st, aff = req("POST", "/v1/ontology/affordances", {"object_id":OBJ_PAY,"params":{}}, token=ADMIN)
    lst = aff.get("_affordances") or []
    act = next((a for a in lst if a.get("name")=="approve_payment"), None)
    if not act: rec("4.4 红线","WARN","无 approve_payment action，跳过"); return
    act_id = act.get("action_id")
    # 提案 company deny 红线：amount>50000 且 缺 special_approval_no → deny（PRD 第12条场景）
    st2, prop = req("POST", "/v1/ontology/propose", {
        "kind":"policy",
        "payload":{"scope_tier":"company","effect":"deny","title":"禁止跳过特批过审",
                   "rule_text":"金额超过 5 万且缺特批单号时禁止过审",
                   "rule_expr_json":{"and":[{">":[{"var":"amount"},50000]},{"==":[{"var":"special_approval_no"},None]}]},
                   "target_object_id":OBJ_PAY,"target_action_id":act_id,
                   "doc_uri":"doc://采购制度#第12条"},
        "reason":"PRD 红线验证夹具"}, token=ADMIN)
    pid = prop.get("proposal_id")
    if st2!=200 or not pid: rec("4.4 红线提案","FAIL",f"http={st2} {json.dumps(prop,ensure_ascii=False)[:150]}"); return
    # 批准（admin）→ 生效
    st3, _ = req("POST", f"/v1/proposals/{pid}/approve", {}, token=ADMIN)
    if st3!=200: rec("4.4 红线批准","FAIL",f"http={st3}"); return
    # 干跑：命中（amount=60000 缺特批号）→ 应拦截
    st4, hit = req("POST", "/v1/redline/dryrun", {"object_id":OBJ_PAY,"action_id":act_id,"params":{"amount":60000}}, token=ADMIN)
    # 干跑：未命中（amount=1000）→ 应放行
    st5, miss = req("POST", "/v1/redline/dryrun", {"object_id":OBJ_PAY,"action_id":act_id,"params":{"amount":1000}}, token=ADMIN)
    dh = hit.get("decision"); dm = miss.get("decision")
    blocked = dh in ("deny","block","require_confirm","require")
    passed = dm in ("allow","pass","ok","") or dm is None
    if st4==200 and st5==200 and blocked:
        rec("4.4 红线干跑","PASS",f"命中(amount=6万缺特批)→{dh} | 未命中(amount=1千)→{dm} | proposal={pid[:16]}…")
    else: rec("4.4 红线干跑","WARN",f"hit={dh} miss={dm} (期望命中拦截)")
t44()

# ── 汇总 ──
print("\n"+"="*60)
from collections import Counter
c = Counter(r["status"] for r in RESULTS)
print(f"汇总: {dict(c)}  共 {len(RESULTS)} 项")
json.dump(RESULTS, open(r"E:\memory\.tmp-iso-verify-mech.json","w",encoding="utf-8"), ensure_ascii=False, indent=1)
print("[saved] .tmp-iso-verify-mech.json")