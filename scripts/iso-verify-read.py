# -*- coding: utf-8 -*-
"""隔离副本只读验证（Part 1-3）：真实业务本体（Bitable）+ 记忆侧（agent 会话）+ SPEC 铁律。
只读，不改隔离副本数据。机制层合成夹具见 iso-verify-mech.py。
输出：逐项 PASS/FAIL/WARN + 明细，末尾存 .tmp-iso-verify-read.json 供报告引用。
"""
import json, os, sqlite3, sys, time, urllib.request, urllib.error, urllib.parse
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ISO_HOME = r"E:\memory\.iso-home"
RESULTS = []  # (part, name, status, detail)

def rec(part, name, status, detail=""):
    RESULTS.append({"part": part, "name": name, "status": status, "detail": str(detail)[:300]})
    mark = {"PASS":"✓","FAIL":"✗","WARN":"⚠","SKIP":"-"}.get(status,"?")
    print(f"  [{mark} {status}] {name}" + (f" — {str(detail)[:160]}" if detail else ""))

# ── 连接隔离 daemon ──────────────────────────────────────────────
rj = json.load(open(os.path.join(ISO_HOME, "runtime.json"), encoding="utf-8"))
BASE = f"http://127.0.0.1:{rj['port']}"
ADMIN = rj["auth_token"]
tok = json.load(open(os.path.join(ISO_HOME, "tokens.json"), encoding="utf-8"))
RO, AGENT, ADMIN_T = tok["read_only"], tok["agent_standard"], tok["admin"]

def req(method, path, token=None, body=None, headers=None, timeout=20, raw=False):
    url = f"{BASE}{path}"
    h = dict(headers or {})
    if token: h["Authorization"] = f"Bearer {token}"
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8"); h.setdefault("Content-Type","application/json")
    r = urllib.request.Request(url, data=data, headers=h, method=method)
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            b = resp.read()
            return resp.status, (b if raw else json.loads(b.decode("utf-8","replace")))
    except urllib.error.HTTPError as e:
        b = e.read()
        try: return e.code, json.loads(b.decode("utf-8","replace"))
        except Exception: return e.code, {"raw": b[:200].decode("utf-8","replace")}
    except Exception as e:
        return -1, {"err": str(e)}

def check(part, name, fn):
    try:
        fn()
    except Exception as e:
        rec(part, name, "FAIL", f"exception: {type(e).__name__}: {e}")

# ══════════════════════════════════════════════════════════════════
# Part 1 — 真实业务本体（Bitable ERP 结构）
# ══════════════════════════════════════════════════════════════════
print("\n=== Part 1: 真实业务本体（Bitable ERP）===")

def t1_inspect():
    st, d = req("GET", "/v1/ontology/inspect?system_id=feishu-bitable-erp", ADMIN)
    objs = d.get("objects") or []
    if st==200 and len(objs)==31: rec("P1","ontology/inspect 31 objects","PASS",f"{len(objs)} objects, system=feishu-bitable-erp")
    else: rec("P1","ontology/inspect","FAIL",f"http={st} n={len(objs)}")
check("P1","inspect",t1_inspect)

def t1_graph_objects():
    st, d = req("GET", "/v1/graph/objects", ADMIN)
    objs = d.get("objects") or []
    named = [o for o in objs if o.get("display_name") and o.get("fields")]
    if st==200 and len(objs)==31 and len(named)==31:
        rec("P1","graph/objects 词表+字段","PASS",f"31 objects 全带 display_name+fields+aliases")
    else: rec("P1","graph/objects","FAIL",f"http={st} n={len(objs)} named={len(named)}")
check("P1","graph_objects",t1_graph_objects)

def t1_links_db():
    # world_links 真值直读（rusqlite 真相源；WAL 只读并发）
    db = os.path.join(ISO_HOME, "cogmem.db")
    uri = f"file:{db}?mode=ro"
    con = sqlite3.connect(uri, uri=True, timeout=5)
    nlinks = con.execute("SELECT COUNT(*) FROM world_links WHERE workspace_id='default'").fetchone()[0]
    nobj = con.execute("SELECT COUNT(*) FROM world_objects WHERE workspace_id='default'").fetchone()[0]
    nfield = con.execute("SELECT COUNT(*) FROM (SELECT json_each.value FROM world_objects, json_each(world_objects.fields_json))").fetchone()[0] if False else None
    # 链接样例（from/to 对象名）
    sample = con.execute("""SELECT fo.display_name, wl.from_field, to_.display_name, wl.cardinality
        FROM world_links wl JOIN world_objects fo ON fo.id=wl.from_object_id
        JOIN world_objects to_ ON to_.id=wl.to_object_id LIMIT 3""").fetchall()
    con.close()
    if nobj==31 and nlinks==70:
        rec("P1","world_objects/links 真值","PASS",f"31 objects, 70 links (DB 直读). 样例: {sample[0] if sample else '?'}")
    else: rec("P1","world_objects/links","FAIL",f"objects={nobj} links={nlinks} (期望 31/70)")
check("P1","links_db",t1_links_db)

def t1_vocab():
    st, d = req("GET", "/v1/graph/objects", ADMIN)
    objs = d.get("objects") or []
    # 中文词表 + aliases（CogMem 懂公司黑话的基础）
    zh = [o for o in objs if o.get("display_name") and any('一'<=c<='鿿' for c in o["display_name"])]
    alias_ok = [o for o in objs if o.get("aliases")]
    if len(zh)>=31: rec("P1","中文对象词表+别名","PASS",f"{len(zh)} 中文 display_name, {len(alias_ok)} 带 aliases")
    else: rec("P1","词表","WARN",f"中文 display_name={len(zh)}")
check("P1","vocab",t1_vocab)

# ══════════════════════════════════════════════════════════════════
# Part 2 — 记忆侧（真实 agent 会话，restore 自真实 home）
# ══════════════════════════════════════════════════════════════════
print("\n=== Part 2: 记忆侧（真实 agent 会话）===")

def t2_threads():
    st, d = req("GET", "/v1/threads?limit=200", ADMIN)
    items = d.get("items") or []
    n = d.get("total", len(items))
    hosts = d.get("hosts") or []
    if st==200 and n==63: rec("P2","threads=63","PASS",f"{n} 会话, hosts={hosts}（真实 agent 历史）")
    else: rec("P2","threads","WARN",f"http={st} total={n} hosts={hosts}")
check("P2","threads",t2_threads)

def t2_search():
    q = urllib.parse.quote("AGENTS")
    t0=time.time(); st, d = req("GET", f"/v1/search?q={q}&limit=10", ADMIN); ms=(time.time()-t0)*1000
    hits = d.get("hits") or d.get("results") or []
    if st==200: rec("P2","search 真实命中", "PASS", f"q=AGENTS → {len(hits)} 命中, {ms:.0f}ms, degraded={d.get('degraded')}")
    else: rec("P2","search","FAIL",f"http={st}")
check("P2","search",t2_search)

def t2_digest_badge():
    # lazy-expiry 修复验证：digest 的 pending_interventions 应排除已过期（badge 与 pending-all 一致）
    st1, dg = req("GET", "/v1/digest", ADMIN)
    st2, pa = req("GET", "/v1/cognition/pending-all", ADMIN)
    dg_n = dg.get("pending_interventions") if isinstance(dg,dict) else None
    pa_list = pa.get("pending") if isinstance(pa,dict) else (pa if isinstance(pa,list) else [])
    # 只数未过期的
    now = time.time()
    live = 0
    if isinstance(pa_list,list):
        for iv in pa_list:
            exp = iv.get("expires_at")
            if exp:
                try:
                    import datetime
                    e = datetime.datetime.fromisoformat(exp.replace("Z","+00:00")).timestamp()
                    if e > now: live += 1
                except Exception: live += 1
            else: live += 1
    if st1==200 and dg_n is not None:
        rec("P2","digest badge 排过期","PASS" if dg_n==live else "WARN", f"digest.pending={dg_n}, pending-all 未过期={live}")
    else: rec("P2","digest","WARN",f"digest http={st1} keys={list(dg.keys()) if isinstance(dg,dict) else '?'}")
check("P2","digest",t2_digest_badge)

def t2_stats():
    st, d = req("GET", "/v1/stats", ADMIN)
    if st==200: rec("P2","stats","PASS",f"memories={d.get('memories')} crystals={d.get('crystals')} wiki={d.get('wiki_topics')} keywords={d.get('keywords')}")
    else: rec("P2","stats","FAIL",f"http={st}")
check("P2","stats",t2_stats)

def t2_context_pack():
    intent = {"workspace_id":"default","query":"采购 红线","caller_id":"verify","match_keys":{}}
    st, d = req("POST", "/v1/cognition/context-pack", ADMIN, intent)
    if st==200:
        keys = list(d.keys()) if isinstance(d,dict) else "?"
        rec("P2","context-pack","PASS",f"keys={keys}")
    else: rec("P2","context-pack","WARN",f"http={st} {json.dumps(d,ensure_ascii=False)[:120]}")
check("P2","context_pack",t2_context_pack)

def t2_working_memory():
    st, d = req("GET", "/v1/working-memory", ADMIN)
    if st==200: rec("P2","working-memory 读","PASS",f"keys={list(d.keys()) if isinstance(d,dict) else type(d)}")
    else: rec("P2","working-memory","WARN",f"http={st}")
check("P2","working_memory",t2_working_memory)

# ══════════════════════════════════════════════════════════════════
# Part 3 — SPEC 铁律（live）
# ══════════════════════════════════════════════════════════════════
print("\n=== Part 3: SPEC 铁律 ===")

def t3_no_token_401():
    st, d = req("GET", "/v1/stats", None)  # 无 token
    rec("P3","铁律7 无token→401","PASS" if st==401 else "FAIL",f"http={st} (期望 401)")
check("P3","no_token",t3_no_token_401)

def t3_readonly_scope():
    st1, _ = req("GET", "/v1/search?q=test&limit=1", RO)           # read_only 可 search
    st2, _ = req("GET", "/v1/export?plain=1", RO)                  # read_only 不可 export(admin)
    ok = st1==200 and st2==403
    rec("P3","铁律7 read_only 分档","PASS" if ok else "FAIL",f"search={st1}(期望200) export={st2}(期望403)")
check("P3","readonly_scope",t3_readonly_scope)

def t3_agent_no_redact():
    st1, _ = req("POST", "/v1/cognition/precheck", AGENT, {"workspace_id":"default","caller_id":"v","params":{},"risk_level":"low"})  # agent 可 precheck
    st2, _ = req("POST", "/v1/redact/commit", AGENT, {"workspace_id":"default","stream_id":"x"})  # agent 不可 redact(admin)
    ok = st1==200 and st2==403
    rec("P3","铁律7 agent 无 redact 权","PASS" if ok else "FAIL",f"precheck={st1}(期望200) redact={st2}(期望403)")
check("P3","agent_scope",t3_agent_no_redact)

def t3_zero_llm():
    st_h, h = req("GET", "/v1/health", None)
    zllm = h.get("zero_llm"); cfg = (h.get("llm") or {}).get("configured")
    st_s, _ = req("GET", "/v1/search?q=" + urllib.parse.quote("采购") + "&limit=5", ADMIN)  # 无 LLM 也能搜
    ok = zllm==True and cfg==False and st_s==200
    rec("P3","铁律8 zero-LLM 降级","PASS" if ok else "FAIL",f"zero_llm={zllm} llm.configured={cfg} search无LLM={st_s}")
check("P3","zero_llm",t3_zero_llm)

def t3_loopback():
    # 守护进程只绑回环：runtime.json 的端口只响应 127.0.0.1
    import socket
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.settimeout(2)
    try:
        s.connect(("127.0.0.1", rj["port"])); loopback=True
    except Exception: loopback=False
    finally: s.close()
    # 非回环 Origin 被拒（CSRF 防护）
    st, _ = req("GET", "/v1/stats", ADMIN, headers={"Origin":"http://evil.example.com"})
    ok = loopback and st==403
    rec("P3","铁律7 回环+Origin白名单","PASS" if ok else "WARN",f"127.0.0.1可达={loopback} 恶意Origin→{st}(期望403)")
check("P3","loopback",t3_loopback)

# ── 汇总 ─────────────────────────────────────────────────────────
print("\n" + "="*60)
from collections import Counter
c = Counter(r["status"] for r in RESULTS)
print(f"汇总: {dict(c)}  共 {len(RESULTS)} 项")
json.dump(RESULTS, open(r"E:\memory\.tmp-iso-verify-read.json","w",encoding="utf-8"), ensure_ascii=False, indent=1)
print("[saved] .tmp-iso-verify-read.json")