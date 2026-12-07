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

## 2. before_prompt 召回（hook）

`.claude/settings.json` 加 UserPromptSubmit hook，每轮 prompt 前注入当日
工作记忆（守护进程挂起时 2s 内自动降级 `today.md` 缓存）：

```json
{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          { "type": "command", "command": "cogmem-cli recall" }
        ]
      }
    ]
  }
}
```

## 3. 约定

- 记忆写入走 MCP 工具（`memory_propose`）或宿主侧 `POST /v1/observe`；
  `caller_id` 用 `claude-code`。
- 高风险动作先 `precheck_action`；返回 `breakdown` 时把 `impasse_id`
  呈现给用户，裁决走 admin 面（`/v1/cognition/interventions/:id/resolve`）。