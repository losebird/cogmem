# MEM — 记忆写入与检索

用户让 agent 记住一件事，之后任何 agent 提问都能立刻查到。这是 CogMem 的主路径：
`POST /v1/observe` 写入，`GET /v1/search` 立即可见（RYOW——写返回即检索可见），
且写入时的双门控决策决定这件事是留成轨迹、还是蒸馏成语义记忆。

**本功能已于 2026-12-07 端到端实测跑通**，证据见
`.verify-evidence/2026-12-07-observe-ryow.md`。

## Sub-features

- `MEM-1` observe 写入：服务端原子分配 `seq`，返回 `id`（`evt_…`）与 `gate.decision`。
- `MEM-2` RYOW 可见性：写返回后 `GET /v1/search` 立即命中同一 `ref_id`。
- `MEM-3` 双门控：常规重复 → `skip_known`（零新增语义记忆，仅留 trace）；
  报错/纠偏 → `learn_semantic`；数值微调（≤10%）默认不学成规则。
- `MEM-4` 写前脱敏：命中密钥形态的内容时 `redacted: true` + `redaction_hits`。
- `MEM-5` 静音：`POST /v1/memories/{id}/mute` 后该记忆从检索消失，可逆。
- `MEM-6` 持久性：重开实例后仍可检索（证明落盘，不只是进程内缓存）。已实测，
  **硬杀进程后仍成立**。

## How to get to it (user POV)

- agent 在对话中调 `mcp__cogmem__memory_propose` / observe（stdio MCP：`cogmem.exe --mcp`）。
- 宿主经 REST：`POST /v1/observe`（`agent_standard` 档即可）。
- 用户提问召回：`GET /v1/search?q=…`，或 `cogmem-cli recall` 取 before_prompt 上下文。
- 控制台"上下文胶囊"模块走同一 `/v1/search`。

## Driving it with curl + cogmem-cli

Preconditions: 按 SKILL.md 的 Launch 起了隔离实例并过了 Doctor；`$A`、`$TOKEN` 已就位。

- **写入一条记忆（MEM-1）** — 先用 Write 工具建 UTF-8 body 文件：

  ```json
  {"workspace_id":"ws-verify-mem","stream_id":"s1","caller_id":"verify-skill",
   "event_type":"turn","input_json":{"q":"deployment scripts must be validated with --dry-run before execution"}}
  ```

  ```bash
  curl -s -X POST "$A/v1/observe" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"$BODY_FILE"
  ```

  可观察结果：`200`，body 含 `"seq":1`、`"id":"evt_…"`、`"gate":{…}`、`"redacted":false`。

- **确认检索立即可见（MEM-2）**：

  ```bash
  curl -s -G "$A/v1/search" -H "authorization: Bearer $TOKEN" \
    --data-urlencode "q=dry-run" --data-urlencode "workspace_id=ws-verify-mem"
  ```

  可观察结果：`hits[]` 非空，`ref_id` 与上一步返回的 `id` **逐字相同**，
  `trust_tier: "verified_memory"`。这个 id 对应关系就是 RYOW 的证明本身。

- **确认双门控按设计工作（MEM-3）** — 把同一 body 再 POST 一次：

  可观察结果：`seq` 递增到 2，两次 `gate.decision` 都是 `skip_known`，
  `reason` 为"低 Surprise 常规事件：零新增记忆"。**这是正确行为**——
  常规重复事件留轨迹但不蒸馏。要触发 `learn_semantic`，用带纠偏语义的内容
  （如 `actual_outcome` 与 `expected_outcome` 相矛盾，或 `event_type: "tool_result"`
  配错误信息），不要靠调 `surprise_score` 凑数字。

- **确认落盘（MEM-6）** — 杀掉实例后用**同一 `--home`** 重开，再 search 一次：

  ```bash
  PID=$(sed -n 's/.*"pid": \([0-9]*\).*/\1/p' "$VHOME/runtime.json")
  taskkill //PID $PID //F          # 只杀本次启动的 pid
  rm -f "$VHOME/runtime.json" "$VHOME/daemon.pid"
  ./target/release/cogmem.exe --home "$VHOME" --port 0 &
  ```

  可观察结果（实测）：同一 `q` 仍命中**同一 `ref_id`**
  （`evt_01M98G4N22KP3SPFSYH71KW71V`，`trust_tier: verified_memory`）。
  这条不做，前几条只证明了进程内可见。

  **连硬杀都成立**：实测在 `-wal` 尚有 111272 字节未 checkpoint 时 `taskkill /F`，
  重开后数据完整。原因是 `synchronous = NORMAL` 的丢数据风险针对**机器掉电/OS 崩溃**，
  不是进程被杀——进程死掉后页缓存仍由 OS 持有并落盘，SQLite 打开时从 WAL 恢复。
  所以这条断言可以放心用进程重启来证明；但**别**把它外推到"掉电也安全"。

- **权限降级（可选，MEM-1 的边界）** — 用 `read_only` 令牌打 observe：
  可观察结果 `403`（`$VHOME/tokens.json` 的 `read_only_token`）。无令牌则 `401`。

## Gotchas

- **不要在 Git Bash 命令行里内联中文 body。** 会被转成非法码点，服务端回
  `input_json.q: invalid unicode code point`，看起来像服务端 bug 其实是 shell 编码。
  一律 Write 成 UTF-8 文件再 `--data-binary @file`。
- **`workspace_id` 是必填**，缺了回
  `missing field 'workspace_id'`。`stream_id`、`event_type` 同样必填；
  `caller_id`、`input_json` 等可省。
- **`event_type` 取值有限**：`turn` / `tool_call` / `tool_result` / `human_edit` /
  `breakdown` / `impasse`。乱填不会被拒但门控行为不确定。
- **`skip_known` 不是失败。** 见上。为了"让记忆出现"而调 `surprise_score` 会让证明作废。
- **search 的 `snippet` 是截断的**，可能从 JSON 中间切开（形如
  `be validated with --dry-run…"}`）。不要据此判断内容丢失——用 `ref_id` 对齐。
- **`q` 要 urlencode**，中文与空格不加 `--data-urlencode` 会 400 或查空。
- **别用 `~/.cogmem`。** 那里面有用户真实记忆，写进去会污染生产数据。
- **search 默认可能落到 `default_workspace()`**：不传 `workspace_id` 时行为随
  实例默认值变。每条配方都显式传。