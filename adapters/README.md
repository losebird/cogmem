# CogMem 宿主接入层（任意 agent harness）

CogMem 不绑定特定宿主（SPEC §0.1「Brain Only, Never Hands」）：任何 agent
harness 都能通过三个标准面接入同一本机底座，经验跨宿主同步（PRD 定位）。

## 三个接入面

| 面 | 形态 | 适用宿主 | 鉴权 |
|---|---|---|---|
| **MCP stdio** | `cogmem --mcp` 子进程，11 工具 | Claude Code / Cursor / LangGraph 等一切 MCP 客户端 | 子进程内部持 agent_standard 令牌 |
| **MCP Streamable HTTP** | `POST/GET/DELETE http://127.0.0.1:<port>/mcp` | 免子进程宿主 / 远程宿主 / Electron 渲染层 | Bearer ≥ agent_standard |
| **REST + SSE** | `/v1/*` 全量 API + `/v1/events` 游标回放 | 自研宿主 / 脚本 / 仪表盘 | Bearer 三档能力令牌 |

能力档位：外部面**恒为 agent_standard**（只读检索 + observe + 提案 + precheck +
VFS）；治理动作（redact/approve/ingest/export…）仅 admin，永不对外暴露。

## 接入约定

1. **caller_id 命名**：每个宿主用自己的稳定标识（`claude-code` / `cursor` /
   `fde-x-desktop` / …）。Impasse 澄清卡按 `(workspace_id, caller_id,
   session_id)` 隔离，串台即事故。
2. **召回契约**：宿主在 prompt 组装前调 `cogmem-cli recall`（或
   `POST /v1/cognition/context-pack`）。守护进程挂起时 CLI 在 2s 预算内
   自动降级 `today.md` 本地缓存——宿主无需实现降级逻辑。
3. **写回边界**：底座只沉淀记忆/提案/预检意见；业务动作的真实执行、
   外部 API 写回一律归宿主（SPEC §0.1 权责切分表）。
4. **发现**：守护进程把 `{port, pid, auth_token}` 写入
   `~/.cogmem/runtime.json`（`COGMEM_HOME` 可覆盖）；宿主启动时读取。

## 一致性自检

接入任何宿主前后跑一遍（stdio + HTTP 双面握手、11 工具清单、档位门）：

```bash
python adapters/selftest_mcp.py --binary target/release/cogmem.exe
# 期望输出：SELFTEST OK
```

## 目录

- `claude-code/` `.mcp.json` 挂载片段 + before_prompt 召回 hook
- `cursor/` MCP 配置片段
- `generic/` 任意 MCP 客户端（LangGraph 等）与 REST/SSE 直连说明
- `fde-x-desktop/BLUEPRINT.md` SPEC §5.2 实例化蓝图（首发宿主）
- `selftest_mcp.py` 一致性自检脚本