# Cursor 接入

把 `mcp.json` 合并进 Cursor 的 MCP 配置（`~/.cursor/mcp.json` 或项目级
`.cursor/mcp.json`）：

```json
{ "mcpServers": { "cogmem": { "command": "cogmem", "args": ["--mcp"] } } }
```

约定与 Claude Code 相同（见 `../claude-code/README.md`），`caller_id`
建议用 `cursor`。经验跨宿主同步：同一 workspace 下 Cursor 沉淀的记忆
在 Claude Code 中立即可检索（RYOW）。