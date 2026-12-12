# Claude Code 接入

## 1. MCP 挂载（stdio）

把 `mcp.json` 合并进项目的 `.mcp.json`（或 `~/.claude.json` 全局）：

```json
{ "mcpServers": { "cogmem": { "command": "cogmem", "args": ["--mcp"] } } }
```

`cogmem` 需在 PATH（或写绝对路径）。能力面恒为 agent_standard：
`memory_search` / `memory_propose` / `onto_inspect` / `onto_propose` /
`precheck_action` / `skill_match` / `context_pack` / `fs_ls` / `fs_cat` /
`fs_grep` / `fs_recall`。

## 2. 自动沉淀 + before_prompt 召回（hooks）

记忆**不需要显式说"记住"**：`observe_hook.py` 把每轮 prompt 与工具结果
自动送进 `/v1/observe`，由 CogMem 双门控自动决定学习/去重/留轨迹
（重复已知操作零新增记忆；重要经验夜间自动结晶）。守护进程未跑时
hook 静默跳过（fail-open），绝不阻塞会话。

`.claude/settings.json`（或项目级 settings）hooks 片段：

```json
{
  "hooks": {
    "UserPromptSubmit": [
      { "hooks": [
        { "type": "command", "command": "python <abs>/adapters/claude-code/observe_hook.py" },
        { "type": "command", "command": "cogmem-cli recall" }
      ] }
    ],
    "PostToolUse": [
      { "hooks": [
        { "type": "command", "command": "python <abs>/adapters/claude-code/observe_hook.py" }
      ] }
    ]
  }
}
```

`<abs>` 换成本机 `adapters/` 绝对路径。`cogmem-cli recall` 在每轮 prompt
前注入当日工作记忆（守护进程挂起时 2s 内自动降级 `today.md` 缓存）。

显式 `memory_propose` 仍保留给「制度性知识」这类刻意记忆（落 draft、
进批审队列）；日常经验沉淀交给上面的自动通道。

## 3. 约定

- 记忆写入走 MCP 工具（`memory_propose`）或宿主侧 `POST /v1/observe`；
  `caller_id` 用 `claude-code`。
- 高风险动作先 `precheck_action`；返回 `breakdown` 时把 `impasse_id`
  呈现给用户，裁决走 admin 面（`/v1/cognition/interventions/:id/resolve`）。
## 活体验证记录（2026-12-12）

- 本会话挂载形态：`~/.claude.json` mcpServers.cogmem = stdio
  `E:/memory/target/release/cogmem.exe --mcp`；守护进程两次重启后 MCP 工具
  持续可用（发现经 runtime.json，重启透明）。
- 工具面活体 11 项 == SPEC §4.2 清单（含 context_pack）。
- observe_hook E2E（`scripts/host-adapters-e2e.py`）：UserPromptSubmit →
  event_type=turn、PostToolUse → tool_result 落档（caller_id=claude-code）；
  fail-open 两路（home 缺失/空载荷）exit 0 不阻塞宿主。
- 跨宿主共享（PRD 旅程 5）：两个独立 MCP 客户端对同一隔离真相源，
  A `memory_propose` → B `memory_search` 即刻命中（RYOW）。
