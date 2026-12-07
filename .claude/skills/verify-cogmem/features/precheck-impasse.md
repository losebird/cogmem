# PRE — 行动预检与 Impasse 仲裁

agent 执行一个动作前先问"这步安全吗"。CogMem 回一个带置信度的决策；置信度不够时
不硬猜，而是**熔断成 Impasse**（持久化的澄清卡），等人裁决。这条路径证明预检给出
可执行决策、以及元认知仲裁在不确定时真的停下来。

> 本配方取自源码里真实的请求结构（`arbiter.rs` 的 `PrecheckRequest`），
> **尚未端到端实测跑通**。第一次驱动时先确认它真能跑，再把结论写回本文件与
> `features/README.md` 的索引说明。

## Sub-features

- `PRE-1` 预检决策：`POST /v1/cognition/precheck` 返回带置信度的决策与 `probe_hops`。
- `PRE-2` 探针熔断：`probe_hops ≤ 2` 上限；超过即熔断为 Impasse，不无限探索。
- `PRE-3` 待裁决列表：`GET /v1/cognition/pending?workspace_id=…&caller_id=…` 列出 Impasse。
- `PRE-4` 人工裁决：`POST /v1/cognition/interventions/{id}/resolve`（**admin**），
  按 caller 隔离、幂等。
- `PRE-5` 上下文包：`POST /v1/cognition/context-pack` 组装 before_prompt 上下文。
- `PRE-6` 技能匹配：`POST /v1/cognition/skill-match`。
- `PRE-7` 因果回溯：`GET /v1/cognition/causal-trace`。

## How to get to it (user POV)

- agent 动手前调 `mcp__cogmem__precheck_action`。
- 拿到 Impasse 时，用户在控制台"中断卡片"模块看到澄清卡并裁决。
- 宿主启动前调 `mcp__cogmem__context_pack` 拿上下文胶囊。

## Driving it with curl + cogmem-cli

Preconditions: 按 SKILL.md 的 Launch 起了隔离实例并过了 Doctor。

- **提交一次预检（PRE-1）** — body 走文件：

  ```json
  {"workspace_id":"ws-verify-pre","caller_id":"verify-skill","session_id":"s1",
   "object_id":"deployment","action_id":"execute","params":{"target":"prod"},
   "risk_level":"high"}
  ```

  `risk_level` 取值：`low` / `medium` / `high` / `critical`。
  `object_id`、`action_id`、`params`、`session_id` 可省；`workspace_id` 与 `caller_id` 必填。
  可选 `probe_system` / `probe_pk` 是实体探针起点（用于 xref 翻译跳）。

  ```bash
  curl -s -X POST "$A/v1/cognition/precheck" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"$BODY_FILE"
  ```

  可观察结果：`200`，body 含决策与置信度。

- **确认待裁决列表（PRE-3）**：

  ```bash
  curl -s -G "$A/v1/cognition/pending" -H "authorization: Bearer $TOKEN" \
    --data-urlencode "workspace_id=ws-verify-pre" \
    --data-urlencode "caller_id=verify-skill" \
    --data-urlencode "session_id=s1"
  ```

  可观察结果：产生 Impasse 时列表非空；否则为空数组（**空是合法结果**，见 Gotchas）。

- **裁决（PRE-4）** — admin 档，路径含动态 id：

  ```bash
  curl -s -X POST "$A/v1/cognition/interventions/$IID/resolve" \
    -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' -d '{}'
  ```

  可观察结果：裁决落档。**幂等**——同一 id 再裁决一次不应报 5xx。

- **确认 caller 隔离（PRE-3 的边界）** — 换一个 `caller_id` 查 pending：
  可观察结果：看不到别人的 Impasse。这条证明澄清卡没跨 caller 泄漏。

## Gotchas

- **`caller_id` 必填**，且 Impasse 按 caller 隔离。查 pending 时 `caller_id` 传错会
  得到空列表，看起来像"没有 Impasse"其实是查错了人。
- **`session_id` 可省但默认空串**，与 `session_id: "s1"` 是不同的键。
  precheck 和 pending 要用同一个 `session_id`，否则查不到自己产生的卡。
- **空 pending 不等于失败**。空基线库里 precheck 可能直接给出可执行决策而不产生
  Impasse。要稳定触发熔断，需要构造本体里缺前提的场景（未注册的对象/动作），
  或者依赖 `probe_hops` 走不完的路径。**不要**为了让卡片出现而伪造数据绕过仲裁。
- **`resolve` 仅 admin**，`agent_standard` 打上去是 `403`。这是设计如此。
- **`params` 是自由 `serde_json::Value`**，没有 schema 校验。传什么都收，
  所以"返回 200"不证明参数被正确理解——要证明就得看决策内容是否随 `params` 变化。
- 未实测——见文件顶部的说明。跑通前不要把这里的可观察结果当已验证事实。