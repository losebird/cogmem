# PRE — 行动预检与 Impasse 仲裁

agent 执行一个动作前先问"这步安全吗"。CogMem 回一个带置信度的决策；置信度不够时
不硬猜，而是**熔断成 Impasse**（持久化的澄清卡），等人裁决。这条路径证明预检给出
可执行决策、以及元认知仲裁在不确定时真的停下来。

**本功能已于 2026-12-07 端到端实测跑通**（PRE-1~PRE-7 全部验证），
证据见 `.verify-evidence/2026-12-07-ont-pre-cli-ui.md`。

## Sub-features

- `PRE-1` 预检决策：`POST /v1/cognition/precheck` 返回 `{decision, confidence, mode,
  impasse_id, probe_hops_used, advisories, components}`。已实测。
- `PRE-2` 置信度熔断：`confidence < 0.85` → 升级为 Impasse（`mode: "breakdown"`）。
  `MAX_PROBE_HOPS = 2`。**已实测**，公式见下。
- `PRE-3` 待裁决列表：`GET /v1/cognition/pending?workspace_id=…&caller_id=…&session_id=…`。
  已实测，含 caller 隔离。
- `PRE-4` 人工裁决：`POST /v1/cognition/interventions/{id}/resolve`（**admin**），
  幂等键重放返回 `replayed: true`，异键 → 409。已实测。
- `PRE-5` 上下文包：`POST /v1/cognition/context-pack`。已实测（空库返回空数组 + `mode: "ready"`）。
- `PRE-6` 技能匹配：`POST /v1/cognition/skill-match`。已实测（空库 `mode: "breakdown"`、
  `reasons: ["无候选技能"]`）。
- `PRE-7` 因果回溯：`GET /v1/cognition/causal-trace?workspace_id=…&event_id=…`。已实测。

## How to get to it (user POV)

- agent 动手前调 `mcp__cogmem__precheck_action`。
- 拿到 Impasse 时，用户在控制台"中断卡片"模块看到澄清卡并裁决。
- 宿主启动前调 `mcp__cogmem__context_pack` 拿上下文胶囊。

## Driving it with curl + cogmem-cli

Preconditions: 按 SKILL.md 的 Launch 起了隔离实例并过了 Doctor。

- **提交一次预检（PRE-1，不熔断的路径）** — body 走文件：

  ```json
  {"workspace_id":"ws-verify-pre","caller_id":"verify-skill","session_id":"s1",
   "object_id":"deployment","action_id":"execute","params":{"target":"prod"},
   "risk_level":"critical"}
  ```

  `risk_level` 取值：`low` / `medium` / `high` / `critical`。
  `object_id`、`action_id`、`params`、`session_id` 可省；`workspace_id` 与 `caller_id` 必填。
  可选 `probe_system` / `probe_pk` 是实体探针起点（用于 xref 翻译跳）。

  ```bash
  curl -s -X POST "$A/v1/cognition/precheck" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"$BODY_FILE"
  ```

  可观察结果（实测，带 `object_id`）：

  ```json
  {"confidence":0.85,"decision":"allow","mode":"advisory","impasse_id":null,
   "probe_hops_used":0,"components":{"det":1.0,"grounding":0.5,"policy":1.0,"conflict":0.0}}
  ```

- **触发 Impasse（PRE-2）—— 关键是省掉 `object_id`**：

  ```json
  {"workspace_id":"ws-verify-pre","caller_id":"verify-skill","session_id":"s1",
   "params":{"target":"prod"},"risk_level":"medium"}
  ```

  可观察结果（实测）：

  ```json
  {"confidence":0.7,"decision":"allow","mode":"breakdown",
   "impasse_id":"imp_01M98F5F…","components":{"det":1.0,"grounding":0.0,...},
   "advisories":["置信度 0.70 < 0.85：已生成澄清卡（僵局求证），不强行执行"]}
  ```

  置信度公式（`arbiter.rs`，实测吻合）：

      confidence = 0.40*det + 0.30*grounding + 0.20*policy_score + 0.10*(1-conflict)
      CONFIDENCE_THRESHOLD = 0.85   // 判据是严格小于

  `grounding`：有 `object_id` → 0.5，无 → 0.0。**所以带 object_id 恰好 0.85，卡在阈值上
  不熔断**；省掉它才得 0.70 → 熔断。想稳定造 Impasse，就省 `object_id`。

- **确认待裁决列表（PRE-3）**：

  ```bash
  curl -s -G "$A/v1/cognition/pending" -H "authorization: Bearer $TOKEN" \
    --data-urlencode "workspace_id=ws-verify-pre" \
    --data-urlencode "caller_id=verify-skill" \
    --data-urlencode "session_id=s1"
  ```

  可观察结果（实测）：命中 Impasse，`payload.options` 为
  `abort`（取消本次操作）/ `confirm_override`（我确认承担风险，继续执行），
  `expires_at` = 创建 +24h。

- **确认 caller 隔离（PRE-3 的边界）** — 换 `caller_id=someone-else` 查同一个 workspace：
  可观察结果（实测）：`{"pending":[]}`。**必须先在同一个 workspace 里真的产生过 Impasse**，
  否则两边都空，这个测试什么也没证明。

- **裁决（PRE-4）** — admin 档，body 必须含 `resolution` 与 `idempotency_key`：

  ```json
  {"resolution":{"choice":"abort"},"idempotency_key":"verify-run-1","resolved_by":"verify-skill"}
  ```

  ```bash
  curl -s -w "\nHTTP %{http_code}\n" -X POST "$A/v1/cognition/interventions/$IID/resolve" \
    -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' --data-binary "@/tmp/res.json"
  ```

  可观察结果（实测三连）：

  | 调用 | 结果 |
  |---|---|
  | 首次裁决 | 200 `{"status":"resolved","replayed":false}` |
  | **同** `idempotency_key` 重放 | 200 `{"status":"resolved","replayed":true}` — 幂等 |
  | **异** `idempotency_key` | 409 `conflict: intervention already resolved with a different idempotency_key` |

- **PRE-5/6/7**：

  ```bash
  # context-pack
  echo '{"workspace_id":"default","caller_id":"verify-skill","query":"deployment dry-run"}' > /tmp/cp.json
  curl -s -X POST "$A/v1/cognition/context-pack" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary "@/tmp/cp.json"
  # → {"entities":[],"memories":[],"policies":[],"mode":"ready","fence":{...}}

  # skill-match
  echo '{"workspace_id":"default","query":"deploy to prod"}' > /tmp/sm.json
  curl -s -X POST "$A/v1/cognition/skill-match" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary "@/tmp/sm.json"
  # → {"mode":"breakdown","reasons":["无候选技能"],"semantic_score":0.0,"skill_id":null}

  # causal-trace —— event_id 必填，先 observe 拿一个
  curl -s -G "$A/v1/cognition/causal-trace" -H "authorization: Bearer $TOKEN" \
    --data-urlencode "workspace_id=default" --data-urlencode "event_id=$EID"
  # → {"events":[{...,"seq":1}],"derived":[],"root_event_id":"evt_…"}
  ```

## Gotchas

- **`caller_id` 必填**，且 Impasse 按 caller 隔离。查 pending 时 `caller_id` 传错会
  得到空列表，看起来像"没有 Impasse"其实是查错了人。
- **`session_id` 可省但默认空串**，与 `session_id: "s1"` 是不同的键。
  precheck 和 pending 要用同一个 `session_id`，否则查不到自己产生的卡。
- **裁决只在 `default` workspace 里好使。** `cognition_resolve` 写死
  `engine.default_workspace()`（`routes.rs:450`），**不接受请求里的 `workspace_id`**。
  在别的 workspace 建的 Impasse 去裁决 → **404** `not found: intervention imp_…`。
  本次实测最反直觉的一条：precheck 能建在任意 workspace，resolve 只能裁决 `default` 里的。
  验证裁决路径时，precheck 也要用 `"workspace_id":"default"`。
- **`confidence` 恰好 0.85 不熔断**（判据是 `<`）。带 `object_id` 的稳定结果是 0.85，
  看着"差一点点"其实永远不会触发。要熔断就省 `object_id`（grounding → 0）。
- **caller 隔离测试要在有 Impasse 的前提下做**。两边都返回空数组时，这个测试毫无意义——
  先确认本 caller 能查到卡，再换 caller 查不到，才叫证明了隔离。
- **`params` 是自由 `serde_json::Value`**，没有 schema 校验。传什么都收，
  所以"返回 200"不证明参数被正确理解——要证明就得看决策内容是否随 `params` 变化。
- **`causal-trace` 的 `event_id` 必填**，缺了是 400 `missing field 'event_id'`，
  不是"没数据"。先 `POST /v1/observe` 拿一个 `evt_…` 再查。
- **`resolve` 仅 admin**，`agent_standard` 打上去是 `403`。这是设计如此。