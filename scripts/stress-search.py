# -*- coding: utf-8 -*-
"""KPI-2 万条规模检索压测：search P95 < 100ms + today.md 降级读 < 30ms。

方法（忠实且高效）：
  1. 临时 home 起 daemon（建 schema）→ 停 daemon
  2. 直接 bulk insert N 条合成 semantic_units（真相源；真实 CJK+英文混合内容，FTS 索引有代表性）
  3. 重启 daemon → POST /v1/rebuild（search_fts 从真相源 100% 重建）
  4. 跑 Q 条检索查询，测客户端墙钟 P50/P95/P99/max + 读 daemon 服务端 search_fast_p95_ms
  5. today.md 降级读：GET /v1/working-memory 多次测 P95
  6. 报告 + 销毁临时 home

合成数据全部为虚构内容，不含任何真实用户/ERP 数据。可重复（--seed 固定）。
"""
import argparse, json, os, random, shutil, sqlite3, statistics, subprocess, sys, tempfile, time
import urllib.request, urllib.error, urllib.parse
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

COGMEM = r"E:\memory\target\release\cogmem.exe"

# ── 合成语料（虚构；CJK + 英文混合，让 FTS 索引有代表性）──
CJK_TOPICS = ["采购","报销","供应商","销售订单","客户","红线制度","审批流程","库存","生产计划","财务",
              "合同","物流","质检","售后","预算","发票","仓库","付款","入库","出库","盘点","调拨","工单","报工","方案"]
CJK_TYPES  = ["偏好","决策","事实","学习","计划","经验","规则","先例","惯例","约束"]
CJK_ACTS   = ["需要复核","已批准","被驳回","待确认","已归档","需特批","超额","合规","违规","加急","延期","变更"]
EN = ["purchase","approval","vendor","order","customer","policy","redline","inventory","production",
      "finance","contract","logistics","quality","after-sales","budget","invoice","warehouse","payment",
      "compliance","urgent","revision","schedule","dispatch","reconcile","audit"]

def gen_gist(i, rnd):
    s = rnd.random()
    n = rnd.randint(1000, 99999)
    if s < 0.55:   # CJK 为主
        return f"{rnd.choice(CJK_TOPICS)}相关的{rnd.choice(CJK_TYPES)}：{rnd.choice(EN)} 编号{n}，{rnd.choice(CJK_ACTS)}，参考{rnd.randint(100,999)}号文"
    if s < 0.80:   # 英文为主
        return f"{rnd.choice(EN)} {rnd.choice(EN)} for item {n}: ref {rnd.randint(100,999)}, status {rnd.choice(['ok','pending','flagged','closed'])}, owner {rnd.choice(EN)}"
    return f"客户{rnd.choice(CJK_TOPICS)}{rnd.choice(EN)}记录{n}：{rnd.choice(CJK_ACTS)}，{rnd.choice(CJK_TYPES)}{rnd.randint(1,9)}"

def gen_query(rnd):
    if rnd.random() < 0.6:
        return rnd.choice(CJK_TOPICS)
    if rnd.random() < 0.5:
        return rnd.choice(EN)
    return f"{rnd.choice(CJK_TOPICS)} {rnd.choice(EN)}"

# ── daemon 生命周期 ──
def start_daemon(home):
    p = subprocess.Popen([COGMEM, "--home", home, "--port", "0"],
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    rj = os.path.join(home, "runtime.json")
    t0 = time.time()
    while time.time() - t0 < 20:
        if os.path.exists(rj):
            try:
                d = json.load(open(rj, encoding="utf-8"))
                port, tok = d["port"], d["auth_token"]
                # 等 health
                req = urllib.request.Request(f"http://127.0.0.1:{port}/v1/health")
                with urllib.request.urlopen(req, timeout=2) as r:
                    if r.status == 200:
                        return p, port, tok
            except Exception:
                pass
        time.sleep(0.03)
    p.terminate(); p.wait(timeout=5)
    raise RuntimeError("daemon 启动超时")

def stop_daemon(p):
    try:
        p.terminate(); p.wait(timeout=8)
    except Exception:
        p.kill()

def api(port, tok, path, method="GET", body=None, timeout=30):
    h = {"Authorization": f"Bearer {tok}"}
    data = None
    if body is not None:
        data = json.dumps(body).encode(); h["Content-Type"] = "application/json"
    r = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=data, headers=h, method=method)
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as e:
        try: return e.code, json.loads(e.read().decode("utf-8","replace"))
        except Exception: return e.code, {}
    except Exception as e:
        return -1, {"err": str(e)}

def pct(sorted_vals, q):
    if not sorted_vals: return 0.0
    k = max(0, min(len(sorted_vals)-1, int(round(q/100.0*(len(sorted_vals)-1)))))
    return sorted_vals[k]

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--memories", type=int, default=10000)
    ap.add_argument("--queries", type=int, default=1000)
    ap.add_argument("--wm-reads", type=int, default=100)
    ap.add_argument("--seed", type=int, default=42)
    args = ap.parse_args()
    rnd = random.Random(args.seed)

    home = tempfile.mkdtemp(prefix="cogmem-stress-")
    print(f"临时 home: {home}")
    print(f"目标: {args.memories} 条记忆 / {args.queries} 条查询 / today.md 读 {args.wm_reads} 次")

    # ── Phase 1: 起 daemon 建 schema ──
    print("\n[1] 起 daemon（建 schema）…")
    p, port, tok = start_daemon(home)
    print(f"    schema 就绪 port={port}")
    stop_daemon(p)

    # ── Phase 2: bulk insert semantic_units（真相源）──
    print(f"[2] bulk insert {args.memories} 条 semantic_units…")
    db = os.path.join(home, "cogmem.db")
    con = sqlite3.connect(db, timeout=60)
    now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    rows = []
    for i in range(args.memories):
        gist = gen_gist(i, rnd)
        rows.append((f"su_stress_{i:06d}", "default", rnd.choice(["fact","preference","decision","learning","plan"]),
                     gist, now, "stress://synthetic", f"sha256-{i}", "active", rnd.uniform(0.3,0.9), now))
    con.executemany("""INSERT INTO semantic_units
        (id, workspace_id, unit_type, gist, last_accessed_at, origin_uri, content_sha256,
         lifecycle_state, importance, created_at, updated_at)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10)""",
        [(r[0],r[1],r[2],r[3],r[4],r[5],r[6],r[7],r[8],r[9]) for r in rows])
    con.commit()
    n = con.execute("SELECT COUNT(*) FROM semantic_units").fetchone()[0]
    con.close()
    print(f"    插入完成: semantic_units={n}")
    if n < args.memories:
        print(f"[FAIL] 插入数 {n} < {args.memories}"); shutil.rmtree(home, ignore_errors=True); sys.exit(1)

    # ── Phase 3: 重启 daemon + rebuild ──
    print("[3] 重启 daemon + rebuild（search_fts 重建）…")
    p, port, tok = start_daemon(home)
    t_rb = time.time()
    st, rep = api(port, tok, "/v1/rebuild", method="POST", body={}, timeout=180)
    print(f"    rebuild http={st} 耗时{time.time()-t_rb:.1f}s report={json.dumps(rep, ensure_ascii=False)[:200]}")
    # 验证索引真填满：搜几个高频词，确认命中数 > 0
    for probe in ["采购", "policy", "审批"]:
        stp, dp = api(port, tok, "/v1/search?q=" + urllib.parse.quote(probe) + "&limit=100")
        hits = dp.get("hits") or dp.get("results") or (dp if isinstance(dp, list) else [])
        print(f"    验证 search[{probe!r}] → {len(hits) if isinstance(hits,list) else '?'} 命中 (http={stp})")

    # ── Phase 4: search 基准 ──
    print(f"[4] search 基准 {args.queries} 条查询…")
    # 预热
    for _ in range(20):
        api(port, tok, "/v1/search?q=" + urllib.parse.quote(gen_query(rnd)) + "&limit=20")
    lat = []
    hit_counts = []
    t_start = time.time()
    for i in range(args.queries):
        q = gen_query(rnd)
        url = f"/v1/search?q=" + urllib.parse.quote(q) + "&limit=20"
        t0 = time.perf_counter()
        st, d = api(port, tok, url)
        dt = (time.perf_counter() - t0) * 1000
        if st == 200:
            lat.append(dt)
            hits = d.get("hits") or d.get("results") or (d if isinstance(d, list) else [])
            hit_counts.append(len(hits) if isinstance(hits, list) else 0)
    wall = time.time() - t_start
    lat.sort()
    p50, p95, p99, mx = pct(lat,50), pct(lat,95), pct(lat,99), (lat[-1] if lat else 0)
    nonzero = sum(1 for h in hit_counts if h > 0)
    avg_hits = statistics.mean(hit_counts) if hit_counts else 0
    # daemon 服务端指标
    st_m, met = api(port, tok, "/v1/metrics")
    srv_p95 = met.get("search_fast_p95_ms") if st_m==200 else None
    print(f"    客户端墙钟: P50={p50:.1f}ms P95={p95:.1f}ms P99={p99:.1f}ms max={mx:.1f}ms  (n={len(lat)}, 总耗时{wall:.1f}s)")
    print(f"    服务端 search_fast_p95_ms={srv_p95}")
    print(f"    命中: 平均{avg_hits:.1f}条/查询, {nonzero}/{len(hit_counts)} 查询有命中（证明索引非空、真在检索）")

    # ── Phase 5: today.md 降级读 ──
    print(f"[5] today.md 降级读 {args.wm_reads} 次…")
    wm = []
    for _ in range(args.wm_reads):
        t0 = time.perf_counter()
        st, d = api(port, tok, "/v1/working-memory")
        wm.append((time.perf_counter()-t0)*1000)
    wm.sort()
    wm_p95 = pct(wm, 95)
    print(f"    working-memory 读: P50={pct(wm,50):.1f}ms P95={wm_p95:.1f}ms max={wm[-1]:.1f}ms")

    stop_daemon(p)

    # ── 判定 ──
    print("\n" + "="*60)
    kpi_search = p95 < 100
    kpi_wm = wm_p95 < 30
    print(f"KPI-2 快搜 P95 < 100ms @ {args.memories} 条: {'✓ PASS' if kpi_search else '✗ FAIL'}  (实测 P95={p95:.1f}ms)")
    print(f"KPI-2 today.md 降级读 P95 < 30ms:           {'✓ PASS' if kpi_wm else '✗ FAIL'}  (实测 P95={wm_p95:.1f}ms)")
    result = {"memories": args.memories, "queries": args.queries,
              "client_p50": round(p50,1), "client_p95": round(p95,1), "client_p99": round(p99,1), "client_max": round(mx,1),
              "server_search_fast_p95_ms": srv_p95,
              "avg_hits": round(avg_hits,1), "queries_with_hits": f"{nonzero}/{len(hit_counts)}",
              "wm_p95": round(wm_p95,1), "wm_max": round(wm[-1],1),
              "kpi_search_pass": kpi_search, "kpi_wm_pass": kpi_wm}
    json.dump(result, open(r"E:\memory\.tmp-stress-search.json","w",encoding="utf-8"), ensure_ascii=False, indent=1)
    print("[saved] .tmp-stress-search.json")

    shutil.rmtree(home, ignore_errors=True)
    print(f"[teardown] 临时 home 已销毁")

if __name__ == "__main__":
    main()