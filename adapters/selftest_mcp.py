#!/usr/bin/env python3
"""CogMem MCP 宿主接入一致性自检（issue #8）。

任何 agent harness 接入 cogmem 前后跑一遍：
  1. stdio 面：spawn `cogmem --mcp`，initialize → initialized → tools/list，
     断言 11 个工具齐全（agent_standard 能力面）；
  2. HTTP 面（守护进程在跑时）：POST /mcp Streamable HTTP 握手 +
     tools/list，断言鉴权生效（无 token 401、read_only 403）。

用法：
  python adapters/selftest_mcp.py [--binary target/debug/cogmem.exe] [--home ~/.cogmem]

退出码 0 = 全部通过。本脚本只读不写（tools/list 不触发任何记忆写入）。
"""
import argparse
import json
import os
import subprocess
import sys
import urllib.error
import urllib.request

EXPECTED_TOOLS = {
    "memory_search", "memory_propose", "onto_inspect", "onto_propose",
    "precheck_action", "skill_match", "context_pack",
    "fs_ls", "fs_cat", "fs_grep", "fs_recall",
}

INIT = {
    "jsonrpc": "2.0", "id": 1, "method": "initialize",
    "params": {
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": {"name": "cogmem-selftest", "version": "0.1.0"},
    },
}
INITIALIZED = {"jsonrpc": "2.0", "method": "notifications/initialized"}
LIST_TOOLS = {"jsonrpc": "2.0", "id": 2, "method": "tools/list"}

failures = []


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + (f"  ({detail})" if detail else ""))
    if not ok:
        failures.append(name)


def rpc_over_stdio(binary, home):
    env = dict(os.environ, COGMEM_HOME=str(home))
    proc = subprocess.Popen(
        [str(binary), "--mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, env=env,
    )

    def readline_json():
        line = proc.stdout.readline()
        if not line:
            raise RuntimeError("cogmem --mcp 提前退出（stdio 无响应）")
        return json.loads(line.decode("utf-8", "replace"))

    try:
        for msg in (INIT, INITIALIZED, LIST_TOOLS):
            proc.stdin.write((json.dumps(msg) + "\n").encode("utf-8"))
            proc.stdin.flush()
        init_resp = readline_json()
        tools_resp = readline_json()
        names = {t["name"] for t in tools_resp.get("result", {}).get("tools", [])}
        check("stdio initialize", init_resp.get("result", {}).get("serverInfo") is not None,
              json.dumps(init_resp.get("result", {}).get("serverInfo", {})))
        check("stdio tools/list == 11 expected", names == EXPECTED_TOOLS,
              f"got {len(names)}: missing={EXPECTED_TOOLS - names} extra={names - EXPECTED_TOOLS}")
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=8)
        except subprocess.TimeoutExpired:
            proc.kill()


def http_post(url, body, token=None, timeout=10):
    headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, data=json.dumps(body).encode(), headers=headers, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status, dict(r.headers), r.read()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read()


def parse_sse_or_json(raw):
    text = raw.decode("utf-8", "replace")
    if text.lstrip().startswith("{"):
        return json.loads(text)
    # SSE：跳过空 data  priming/retry 行，取第一个可解析的 JSON 载荷
    for line in text.splitlines():
        if line.startswith("data:"):
            payload = line[5:].strip()
            if payload:
                try:
                    return json.loads(payload)
                except json.JSONDecodeError:
                    continue
    return {}


def rpc_over_http(binary_home):
    rt_path = os.path.join(binary_home, "runtime.json")
    if not os.path.exists(rt_path):
        print("SKIP http /mcp（守护进程未运行：runtime.json 不存在）")
        return
    rt = json.load(open(rt_path, encoding="utf-8"))
    base = f"http://127.0.0.1:{rt['port']}"
    url = base + "/mcp"

    status, _, _ = http_post(url, INIT)
    check("http /mcp 无 token → 401", status == 401, f"got {status}")

    # read_only token 若存在则验证 403（tokens.json 三档）
    tok_path = os.path.join(binary_home, "tokens.json")
    if os.path.exists(tok_path):
        tokens = json.load(open(tok_path, encoding="utf-8"))
        ro = tokens.get("read_only")
        if isinstance(ro, str) and ro:
            status, _, _ = http_post(url, INIT, token=ro)
            check("http /mcp read_only → 403", status == 403, f"got {status}")

    admin = rt.get("auth_token")
    status, headers, raw = http_post(url, INIT, token=admin)
    check("http /mcp initialize → 200", status == 200, f"got {status}: {raw[:120]!r}")
    session = headers.get("mcp-session-id") or headers.get("Mcp-Session-Id")
    if status == 200 and session:
        req_headers = {"Content-Type": "application/json",
                       "Accept": "application/json, text/event-stream",
                       "Authorization": f"Bearer {admin}", "mcp-session-id": session}
        req = urllib.request.Request(url, data=json.dumps(LIST_TOOLS).encode(),
                                     headers=req_headers, method="POST")
        try:
            with urllib.request.urlopen(req, timeout=10) as r:
                s2, raw2 = r.status, r.read()
        except urllib.error.HTTPError as e:
            s2, raw2 = e.code, e.read()
        resp = parse_sse_or_json(raw2)
        names = {t["name"] for t in resp.get("result", {}).get("tools", [])}
        check("http tools/list == 11 expected", names == EXPECTED_TOOLS and s2 == 200,
              f"status={s2} got {len(names)}")
    else:
        check("http session id present", False, f"session={session!r}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--binary", default="target/release/cogmem.exe")
    ap.add_argument("--home", default=os.path.join(os.path.expanduser("~"), ".cogmem"))
    args = ap.parse_args()
    if not os.path.exists(args.binary):
        print(f"binary not found: {args.binary}")
        return 2
    rpc_over_stdio(args.binary, args.home)
    rpc_over_http(args.home)
    print()
    if failures:
        print(f"SELFTEST FAILED: {len(failures)} check(s): {failures}")
        return 1
    print("SELFTEST OK: stdio 与 HTTP /mcp 一致性全部通过")
    return 0


if __name__ == "__main__":
    sys.exit(main())