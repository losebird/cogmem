#!/usr/bin/env python3
"""宿主适配层验收 E2E（SPEC §5.2 / PRD 旅程 5 跨工具共享，宿主侧验证）。

三段全在隔离 home 上跑（不碰真库）：
1. **observe_hook**（adapters/claude-code/observe_hook.py）：合成
   UserPromptSubmit / PostToolUse 钩子载荷 → 真 daemon HTTP 契约落档
   （event_traces 行 caller_id=claude-code）；fail-open 两路（home 缺失 /
   空载荷）必须 exit 0 不阻塞宿主。
2. **MCP stdio 协议握手**：两个独立子进程客户端（模拟两个宿主挂载）对同一
   隔离 daemon 走 initialize → tools/list → tools/call——Antigravity /
   Claude Code 等任何 MCP 客户端说的就是这套线协议。
3. **跨宿主共享**（PRD 旅程 5）：客户端 A memory_propose 落 draft →
   客户端 B memory_search 即刻检索到（RYOW + 同真相源跨宿主）。

运行：python scripts/host-adapters-e2e.py（仓库根；需 release 二进制在位）。
坑位防护：home 用仓库路径（原生 python 可见）；查询词 ASCII（避开编码坑）。
"""
import json
import os
import sqlite3
import subprocess
import sys
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(REPO, "target", "release", "cogmem.exe")
HOOK = os.path.join(REPO, "adapters", "claude-code", "observe_hook.py")
VHOME = os.path.join(REPO, ".verify-evidence", "vhome-hosts-hook-%d" % os.getpid())
# MCP stdio 是进程内直开引擎（Engine::open(home)），与 daemon HTTP 写路径不同：
# 两客户共享第二个隔离 home，避免三进程同写一库的锁争用。
VHOME_MCP = os.path.join(REPO, ".verify-evidence", "vhome-hosts-mcp-%d" % os.getpid())


def die(msg):
    print("E2E FAIL:", msg)
    sys.exit(1)


def start_daemon():
    os.makedirs(VHOME, exist_ok=True)
    log = open(os.path.join(VHOME, "stderr.log"), "wb")
    proc = subprocess.Popen(
        [EXE, "--home", VHOME, "--port", "0"],
        stdout=log, stderr=log, cwd=REPO,
    )
    for _ in range(80):
        if proc.poll() is not None:
            die("daemon exited early: %s" % proc.returncode)
        rt = os.path.join(VHOME, "runtime.json")
        if os.path.exists(rt):
            try:
                return proc, json.load(open(rt, encoding="utf-8"))
            except Exception:
                pass
        time.sleep(0.25)
    die("daemon runtime.json timeout")


def run_hook(payload, home):
    env = dict(os.environ, COGMEM_HOME=home)
    r = subprocess.run(
        [sys.executable, HOOK],
        input=json.dumps(payload).encode("utf-8"),
        env=env, capture_output=True, timeout=15,
    )
    return r.returncode


class McpClient:
    """MCP stdio NDJSON 客户端（initialize → tools/list → tools/call）。"""

    def __init__(self, name):
        self.proc = subprocess.Popen(
            [EXE, "--mcp"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            cwd=REPO, env=dict(os.environ, COGMEM_HOME=VHOME_MCP),
        )
        self.name = name
        self.next_id = 0

    def _send(self, msg):
        self.proc.stdin.write((json.dumps(msg) + "\n").encode("utf-8"))
        self.proc.stdin.flush()

    def _rpc(self, method, params=None):
        self.next_id += 1
        rid = self.next_id
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}})
        deadline = time.time() + 20
        while time.time() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                die("%s: mcp stdout closed" % self.name)
            try:
                m = json.loads(line)
            except Exception:
                continue
            if m.get("id") == rid:
                if "error" in m:
                    die("%s: %s error: %s" % (self.name, method, m["error"]))
                return m.get("result", {})
        die("%s: %s timeout" % (self.name, method))

    def handshake(self):
        self._rpc("initialize", {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": self.name, "version": "0"},
        })
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        return self._rpc("tools/list")

    def call(self, tool, args):
        res = self._rpc("tools/call", {"name": tool, "arguments": args})
        txt = (res.get("content") or [{}])[0].get("text", "")
        try:
            return json.loads(txt)
        except Exception:
            return {"raw": txt}

    def close(self):
        self.proc.terminate()
        try:
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()


def main():
    daemon, rt = start_daemon()
    print("== daemon up: pid=%s port=%s ==" % (rt["pid"], rt["port"]))

    # ── 1. observe_hook E2E ──
    rc = run_hook({
        "hook_event_name": "UserPromptSubmit",
        "session_id": "e2e-s1",
        "prompt": "host adapter probe turn alpha",
    }, VHOME)
    if rc != 0:
        die("UserPromptSubmit hook exit %d" % rc)
    rc = run_hook({
        "hook_event_name": "PostToolUse",
        "session_id": "e2e-s1",
        "tool_name": "Bash",
        "tool_input": {"command": "echo probe"},
        "tool_response": "probe",
    }, VHOME)
    if rc != 0:
        die("PostToolUse hook exit %d" % rc)
    db = sqlite3.connect("file:%s/cogmem.db?mode=ro" % VHOME.replace("\\", "/"), uri=True)
    rows = db.execute(
        "SELECT event_type FROM event_traces WHERE caller_id='claude-code' ORDER BY seq"
    ).fetchall()
    types = [r[0] for r in rows]
    if types != ["turn", "tool_result"]:
        die("hook observe rows wrong: %s" % types)
    # fail-open：home 缺失 / 空载荷 → exit 0
    if run_hook({"hook_event_name": "UserPromptSubmit", "prompt": "x"}, "/nonexistent-home") != 0:
        die("fail-open (missing home) must exit 0")
    if run_hook({}, VHOME) != 0:
        die("fail-open (empty payload) must exit 0")
    print("== observe_hook: turn+tool_result landed, fail-open x2 exit 0 ==")

    # ── 2+3. 双 MCP 客户端握手 + 跨宿主共享 ──
    a, b = McpClient("host-a-claude-code"), McpClient("host-b-antigravity")
    try:
        tools_a = a.handshake()
        names = sorted(t["name"] for t in tools_a.get("tools", []))
        want = sorted([
            "memory_search", "memory_propose", "onto_inspect", "onto_propose",
            "precheck_action", "skill_match", "fs_ls", "fs_cat", "fs_grep",
            "fs_recall", "context_pack",
        ])
        if names != want:
            die("tool surface mismatch: %s" % names)
        tools_b = b.handshake()
        if sorted(t["name"] for t in tools_b.get("tools", [])) != want:
            die("client B tool surface mismatch")
        print("== mcp handshake x2: %d tools each, surface == SPEC list ==" % len(want))

        gist = "cross-host sharing probe unit alpha beta"
        res_a = a.call("memory_propose", {"workspace_id": "ws-e2e", "gist": gist})
        uid = res_a.get("unit_id") or res_a.get("result", {}).get("unit_id")
        if not uid:
            die("memory_propose no unit_id: %s" % res_a)
        res_b = b.call("memory_search", {"workspace_id": "ws-e2e", "query": "alpha beta", "limit": 5})
        hits = res_b.get("hits") or res_b.get("result", {}).get("hits") or []
        ids = [h.get("ref_id") for h in hits]
        if uid not in ids:
            die("cross-host RYOW break: propose via A not visible to B: %s" % ids)
        print("== cross-host sharing: A propose -> B search hit %s ==" % uid)
    finally:
        a.close()
        b.close()

    daemon.terminate()
    try:
        daemon.wait(timeout=5)
    except Exception:
        daemon.kill()
    import shutil
    shutil.rmtree(VHOME, ignore_errors=True)
    shutil.rmtree(VHOME_MCP, ignore_errors=True)
    print("E2E RESULT: PASS (daemon %s cleaned)" % rt["pid"])


if __name__ == "__main__":
    main()