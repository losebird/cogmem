#!/usr/bin/env python3
"""Claude Code hook → cogmem observe（记忆自动沉淀，issue #8 接入层补全）。

UserPromptSubmit / PostToolUse hook 经 stdin 传入会话数据，本脚本转成
POST /v1/observe，由 CogMem 双门控自动决定是否学习（重复跳过、新流程留
轨迹、重要夜间结晶）——宿主无需显式说"记住"。

fail-open：守护进程未跑、网络异常、任何意外一律静默 exit 0，绝不阻塞
宿主会话（hook 失败会被 Claude Code 视为错误中断提示）。

安装（settings.json hooks 片段见同目录 README）：
  command: python <abs>/adapters/claude-code/observe_hook.py
"""
import json
import os
import sys
import urllib.request

TIMEOUT = 3


def main() -> int:
    try:
        # hook JSON 由宿主以 UTF-8 经 stdin 传入；Windows 上 sys.stdin 默认
        # 按 locale 编码（cp936/GBK）解码，中文 prompt 会整串乱码（生产
        # trace 实证）。读原始字节流并显式 UTF-8 解码——与 print/open 默认
        # 编码同族的坑，stdin 方向。
        payload = json.loads(sys.stdin.buffer.read().decode("utf-8", "replace"))
    except Exception:
        return 0
    event = payload.get("hook_event_name", "")
    if event == "UserPromptSubmit":
        event_type = "turn"
        input_json = {"prompt": (payload.get("prompt") or "")[:1000]}
        expected = actual = ""
    elif event == "PostToolUse":
        event_type = "tool_result"
        input_json = {
            "tool": payload.get("tool_name", ""),
            "input": json.dumps(
                payload.get("tool_input") or {}, ensure_ascii=False
            )[:800],
        }
        expected = ""
        actual = json.dumps(
            payload.get("tool_response") or "", ensure_ascii=False
        )[:800]
    else:
        return 0

    home = os.environ.get("COGMEM_HOME") or os.path.join(
        os.path.expanduser("~"), ".cogmem"
    )
    rt_path = os.path.join(home, "runtime.json")
    if not os.path.exists(rt_path):
        return 0
    try:
        rt = json.load(open(rt_path, encoding="utf-8"))
    except Exception:
        return 0

    body = json.dumps(
        {
            "workspace_id": os.environ.get("COGMEM_WORKSPACE", "default"),
            "stream_id": payload.get("session_id", "hook") or "hook",
            "caller_id": "claude-code",
            "event_type": event_type,
            "input_json": input_json,
            "expected_outcome": expected,
            "actual_outcome": actual,
        }
    ).encode("utf-8")
    req = urllib.request.Request(
        f"http://127.0.0.1:{rt.get('port')}/v1/observe",
        data=body,
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {rt.get('auth_token', '')}",
        },
    )
    try:
        urllib.request.urlopen(req, timeout=TIMEOUT).read()
    except Exception:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())