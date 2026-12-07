# 通用宿主接入（任意 MCP 客户端 / REST 直连）

## A. Streamable HTTP MCP（免子进程）

守护进程常驻时，任何 MCP 客户端可直接挂 HTTP 面：

```
POST http://127.0.0.1:<port>/mcp
Authorization: Bearer <agent_standard 或 admin 令牌>
Content-Type: application/json
Accept: application/json, text/event-stream
```

- 端口与令牌：读 `~/.cogmem/runtime.json`（`{port, pid, auth_token}`；
  三档令牌在 `tokens.json`，键 `read_only` / `agent_standard` / `admin`）
- 会话：`initialize` 响应头带 `Mcp-Session-Id`，后续请求原样带回
- `read_only` 令牌会被档位门拒绝（403）——外部工具面恒为 agent_standard
- 仅监听 127.0.0.1；Host 头校验只认 loopback（rmcp 内建 DNS-rebinding 防护）

Python 客户端示例（LangGraph / 自研 harness 同理）：

```python
import json, urllib.request
rt = json.load(open("~/.cogmem/runtime.json".replace("~", __import__("os").path.expanduser("~"))))
url = f"http://127.0.0.1:{rt['port']}/mcp"

def post(payload, session=None):
    h = {"Content-Type": "application/json",
         "Accept": "application/json, text/event-stream",
         "Authorization": f"Bearer {rt['auth_token']}"}
    if session: h["mcp-session-id"] = session
    req = urllib.request.Request(url, json.dumps(payload).encode(), h)
    with urllib.request.urlopen(req) as r:
        return r.status, r.read().decode(), r.headers.get("mcp-session-id")

status, body, session = post({"jsonrpc": "2.0", "id": 1, "method": "initialize",
    "params": {"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "my-harness", "version": "1.0"}}})
post({"jsonrpc": "2.0", "method": "notifications/initialized"}, session)
status, body, _ = post({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}, session)
```

## B. REST + SSE 直连（不用 MCP 协议栈时）

| 目的 | 端点 |
|---|---|
| 上下文胶囊 | `POST /v1/cognition/context-pack` |
| 检索 | `GET /v1/search?q=…&workspace_id=…` |
| 记忆沉淀 | `POST /v1/observe`（RYOW：返回即可检索） |
| 行动预检 | `POST /v1/cognition/precheck` → `mode`/`confidence`/`critic` |
| 澄清卡 | `GET /v1/cognition/pending?caller_id=…` + admin `…/resolve` |
| 事件流 | `GET /v1/events`（SSE，`since` 游标回放，按 caller 过滤） |
| 降级召回 | `cogmem-cli recall`（2s 预算 → today.md 缓存） |

## C. 一致性自检

```bash
python adapters/selftest_mcp.py --binary <cogmem 二进制路径>
```

覆盖 stdio/HTTP 双面握手、11 工具清单、401/403 档位门。接入新宿主后
跑一遍即可证明链路健康。