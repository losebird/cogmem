#!/usr/bin/env python3
"""规模化观察复核探针（只读测量波，2026-12-12）。

四个在册规模化项的实测数据：backfill 节流 / match_entities 索引 /
overview LIMIT / merge-scan 批量。方法：复制真库为两个隔离 home
（基线 294 单元/75 实体；扩量 ~10k 单元/~300 实体/~20k 边），各起一个
隔离 daemon，顺序计时同一组端点（每项两次取热态），打印对照表。

首写吸收启动投影守卫（2026-12-12 实测归因修正）：写者 Actor 进入命令
循环前执行版本守卫——FTS 全量重投 + HawDB 全新库全量同步（10k 单元
~150s，I/O 密集）。因此首次 backfill 单独计时为 first-write 行，其余
端点在守卫完成后计时（稳态口径）。

扩量数据离线注入副本（不触真库、不触活 daemon 的 writer）；merge-scan
会写提案——只在隔离 home 跑，真库不跑。

运行：python scripts/scale-probe.py（需 release 二进制在位）。
"""
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import time
import urllib.request

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(REPO, "target", "release", "cogmem.exe")
REAL_DB = "C:/Users/Administrator/.cogmem/cogmem.db"
VHOME = os.path.join(REPO, ".verify-evidence", "vhome-scale-%d" % os.getpid())
UNITS_TO_ADD = 9706
ENTITIES_TO_ADD = 225
EDGES_TO_ADD = 20000

GISTS = [
    "客户偏好 PDF 报表格式与展示要求",
    "发版窗口定在周五下午并提前通知",
    "仓库消防通道每月检查保持畅通",
    "供应商分类改动须留项目代号备注",
    "测试环境网关地址走内网段配置",
    "备件采购特批上限十万元需特批单号",
    "周报统一使用简洁表格格式汇报",
    "激活码授权仅采用离线签名机制",
    "对账周期固定为每月五号执行",
    "温湿度记录每日两次并归档",
]
METAS = [
    "{}",
    '{"distill": {"candidate_id": "dc_x", "msg_seq": 1}}',
    '{"document_id": "doc_x"}',
    '{"gate": "surprise", "trace_id": "tr_x"}',
    '{"epistemics": {"speaker": "user", "adoption": "human_accepted", "basis": {}}}',
]
ORIGINS = ["note://desktop", "ingest://doc.md#0", "thread://t1", "observe://e1", "other://x"]


def inflate(home_db):
    conn = sqlite3.connect(home_db)
    for i in range(UNITS_TO_ADD):
        conn.execute(
            "INSERT INTO semantic_units (id, workspace_id, space_id, scope_tier, unit_type, gist,"
            " lifecycle_state, trust_tier, origin_uri, content_sha256, metadata_json,"
            " created_at, updated_at, last_accessed_at) VALUES (?1, 'default', 'default', 'workspace',"
            " ?2, ?3, ?4, 'verified_memory', ?5, 'sha', ?6, 't', 't', 't')",
            (
                "su_scale_%05d" % i,
                ["fact", "preference", "learning", "decision", "context"][i % 5],
                GISTS[i % len(GISTS)] + " #%d" % i,
                ["active", "active", "active", "active", "active", "active", "active", "active", "muted", "superseded"][i % 10],
                ORIGINS[i % len(ORIGINS)],
                METAS[i % len(METAS)],
            ),
        )
    for i in range(ENTITIES_TO_ADD):
        conn.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name,"
            " aliases_json, match_keys_json, updated_at) VALUES (?1, 'default', 'company',"
            " ?2, ?3, '{}', 't')",
            ("ent_scale_%04d" % i, "深圳腾讯云科技%04d有限公司" % (i % 50), json.dumps(["腾讯云", "腾讯%04d" % i])),
        )
    ent_ids = [r[0] for r in conn.execute("SELECT id FROM canonical_entities")]
    for i in range(EDGES_TO_ADD):
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind,"
            " confidence, reason, created_at) VALUES (?1, 'default', ?2, ?3, 'lineage', 'data_flow',"
            " 0.8, '', 't')",
            ("ce_scale_%06d" % i, "su_scale_%05d" % (i % UNITS_TO_ADD), ent_ids[i % len(ent_ids)]),
        )
    conn.commit()
    conn.close()


class Client:
    def __init__(self, home):
        log = open(os.path.join(home, "stderr.log"), "wb")
        self.proc = subprocess.Popen(
            [EXE, "--home", home.replace("\\", "/"), "--port", "0"],
            stdout=log, stderr=log, cwd=REPO,
        )
        for _ in range(80):
            rt = os.path.join(home, "runtime.json")
            if os.path.exists(rt):
                try:
                    self.rt = json.load(open(rt, encoding="utf-8"))
                    break
                except Exception:
                    pass
            time.sleep(0.25)
        else:
            raise RuntimeError("daemon not up")
        self.base = "http://127.0.0.1:%d" % self.rt["port"]
        self.token = self.rt["auth_token"]

    def call(self, method, path, body=None):
        req = urllib.request.Request(
            self.base + path,
            data=json.dumps(body).encode() if body is not None else None,
            method=method,
            headers={"authorization": "Bearer " + self.token, "content-type": "application/json"},
        )
        t0 = time.perf_counter()
        with urllib.request.urlopen(req, timeout=300) as r:
            v = json.load(r)
        return (time.perf_counter() - t0) * 1000, v

    def timed(self, method, path, body=None):
        ms = []
        for _ in range(2):  # 两次取热态
            t, _ = self.call(method, path, body)
            ms.append(t)
        return max(ms)

    def stop(self):
        self.proc.terminate()
        try:
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()


def probe(home, label):
    c = Client(home)
    rows = {}
    # 首写：吸收启动投影守卫（FTS 重投 + HawDB 全新同步），单独成行
    t_guard, _ = c.call(
        "POST", "/v1/memories/epistemics-backfill", {"workspace_id": "default"}
    )
    rows["first-write"] = t_guard
    # 冷却：首写的长静默期会让睡眠门开火（10k 巩固 ≈ 11s 一条 Actor 命令，
    # 排队会污染后续计时）。等它落地再进稳态表。
    time.sleep(25)
    rows["backfill-rerun"] = c.timed("POST", "/v1/memories/epistemics-backfill", {"workspace_id": "default"})
    rows["anchor"] = c.timed("POST", "/v1/graph/entities/anchor-memories", {"workspace_id": "default"})
    rows["merge-scan"] = c.timed("POST", "/v1/graph/entities/merge-scan", {"workspace_id": "default"})
    rows["overview"] = c.timed("GET", "/v1/graph/overview?workspace_id=default")
    rows["list-50"] = c.timed("GET", "/v1/memories?workspace_id=default&limit=50&sort=newest")
    rows["search"] = c.timed("GET", "/v1/search?q=report&workspace_id=default")
    c.stop()
    print("%s: %s" % (label, json.dumps({k: round(v, 1) for k, v in rows.items()})))
    return rows


def main():
    os.makedirs(VHOME, exist_ok=True)
    base = os.path.join(VHOME, "base")
    scale = os.path.join(VHOME, "scale")
    os.makedirs(base, exist_ok=True)
    os.makedirs(scale, exist_ok=True)
    shutil.copy(REAL_DB, os.path.join(base, "cogmem.db"))
    shutil.copy(REAL_DB, os.path.join(scale, "cogmem.db"))
    inflate(os.path.join(scale, "cogmem.db").replace("\\", "/"))
    n = sqlite3.connect(os.path.join(scale, "cogmem.db")).execute(
        "SELECT (SELECT COUNT(*) FROM semantic_units), (SELECT COUNT(*) FROM canonical_entities),"
        " (SELECT COUNT(*) FROM cognitive_edges)"
    ).fetchone()
    print("scale inventory: units=%s entities=%s edges=%s" % n)
    rb = probe(base, "BASE(294)")
    rs = probe(scale, "SCALE(10k)")
    print("\n== table (ms, warm) ==")
    print("%-12s %10s %10s %8s" % ("endpoint", "base", "scale", "x"))
    for k in rb:
        x = rs[k] / rb[k] if rb[k] else 0
        print("%-12s %10.1f %10.1f %8.1f" % (k, rb[k], rs[k], x))
    shutil.rmtree(VHOME, ignore_errors=True)
    print("\ncleanup done")


if __name__ == "__main__":
    main()