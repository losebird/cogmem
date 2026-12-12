# Antigravity 宿主接入

CogMem 对 Antigravity 的适配 = 标准 MCP 挂载（SPEC §4.2 / adapters/README 三接入面之一）。
本体已装于本机（`%LOCALAPPDATA%\Programs\antigravity\Antigravity.exe`）。

## 挂载（一次性手动）

Antigravity 的 MCP 配置面板添加服务器，粘贴 `mcp.json` 内容（stdio 形态：
`cogmem.exe --mcp` 子进程，进程内直开引擎/经 runtime.json 发现守护进程，
生命周期 = MCP 会话）。远程/免子进程形态改用 Streamable HTTP：
`http://127.0.0.1:<port>/mcp` + Bearer ≥ agent_standard（port/token 取
`~/.cogmem/runtime.json`）。

## 验证状态（2026-12-12）

- 线协议级已验：`scripts/host-adapters-e2e.py` 双独立 MCP 客户端 NDJSON
  握手（initialize → tools/list 11 工具 == SPEC 清单 → tools/call）全绿；
  跨宿主共享（A propose → B search 即刻命中，PRD 旅程 5）全绿。
- Claude Code 侧为全活体验证（本会话真实挂载 + daemon 重启透明 +
  observe_hook E2E），见 `adapters/claude-code/README.md` 验证记录节。
- Antigravity UI 内连接成功与否需用户在 MCP 面板粘贴配置后确认（IDE 操作
  不headless 自动化）；本目录交付的是 paste-ready 工件 + 协议级证明。

## 约定

- 制度性知识走 `memory_propose`（落 draft 进批审队列）；日常沉淀经 observe
  通道（Antigravity 无 Claude Code 式 hook 面时，可用 REST `POST /v1/observe`，
  `caller_id` 用 `antigravity`）。
- 高风险动作先 `precheck_action`；`breakdown` 时 `impasse_id` 呈现用户，
  裁决走 admin 面。