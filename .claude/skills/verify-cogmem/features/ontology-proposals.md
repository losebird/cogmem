# ONT — 本体提案与批准

agent 不能直接改企业规则，只能**提案**；管理员批准后规则才生效并被后续 precheck
读到。这条路径证明"提案 → 待审 → 批准 → 生效"的完整闭环，以及批准的 RYOW 语义
（批准返回即检索可见）。

> 本配方取自源码里真实的请求结构（`routes.rs` 的 `ProposeBody` / `approve_proposal`），
> **尚未端到端实测跑通**。第一次驱动时先确认它真能跑，再把结论写回本文件与
> `features/README.md` 的索引说明。

## Sub-features

- `ONT-1` 提案登记：`POST /v1/ontology/propose`（`agent_standard` 档）返回提案 `id`，状态 pending。
- `ONT-2` 提案列表：`GET /v1/proposals?workspace_id=…` 列出待审项。
- `ONT-3` 批准生效：`POST /v1/proposals/{id}/approve`（**admin**）→ `compile_checked` +
  单调门禁复验 → 落档 active。
- `ONT-4` 权限边界：`agent_standard` 令牌打 approve → `403`。
- `ONT-5` 提案链接：`POST /v1/ontology/propose-links` 由已有实例推导候选关系。
- `ONT-6` 本体检视：`GET /v1/ontology/inspect` 读三层 Objects/Links/Actions/Policies。

## How to get to it (user POV)

- agent 在对话中发现规则缺失，调 `mcp__cogmem__onto_propose` 提交提案。
- 管理员在控制台"批量审阅"模块看到待审列表并批准。
- 之后任何 agent 的 `precheck` 就该受这条新规则约束——这是闭环的终点。

## Driving it with curl + cogmem-cli

Preconditions: 按 SKILL.md 的 Launch 起了隔离实例并过了 Doctor。

- **提交一条 policy 提案（ONT-1）** — body 走文件：

  ```json
  {"workspace_id":"ws-verify-ont","kind":"policy",
   "payload":{"rule":"deploy.requires_dry_run","object_id":"deployment","action_id":"execute"},
   "reason":"verify-skill: 验证提案闭环"}
  ```

  `kind` 取值：`policy` / `alias` / `link` / `entity_merge` / `precondition`。

  ```bash
  curl -s -X POST "$A/v1/ontology/propose" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"$BODY_FILE"
  ```

  可观察结果：`200`，body 含提案 `id`。

- **确认它进了待审（ONT-2）**：

  ```bash
  curl -s -G "$A/v1/proposals" -H "authorization: Bearer $TOKEN" \
    --data-urlencode "workspace_id=ws-verify-ont"
  ```

  可观察结果：列表里出现上一步的 `id`。

- **确认权限边界（ONT-4）** — 用 `$VHOME/tokens.json` 的 `agent_standard_token`：

  ```bash
  curl -s -o /dev/null -w "%{http_code}\n" -X POST "$A/v1/proposals/$PID/approve" \
    -H "authorization: Bearer $AGENT_TOKEN" -H 'content-type: application/json' -d '{}'
  ```

  可观察结果：`403`。**这条要先跑**，因为它证明治理权没漏给外部 agent。

- **批准（ONT-3）** — 用 admin `$TOKEN`：

  ```bash
  curl -s -X POST "$A/v1/proposals/$PID/approve" \
    -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' -d '{}'
  ```

  可观察结果：返回 report。批准即生效（`compile_checked` + 单调门禁复验），
  ContextPack/precheck 直读真相源。

- **确认生效闭环（ONT-3 的终点）** — 批准后再打一次 precheck，看新规则是否约束该动作：

  ```bash
  curl -s -X POST "$A/v1/cognition/precheck" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"$PRECHECK_FILE"
  ```

  可观察结果：决策受新 policy 影响。这一步不做，前面只证明了"提案存下来了"。

## Gotchas

- **`approve` 的 body 是 `Option<WorkspaceBody>`**，可以传 `{}` 或省略；但 curl 发无 body
  的 POST 配 `content-type: application/json` 可能触发反序列化失败。传 `-d '{}'` 最稳。
- **`payload` 的结构随 `kind` 变**，schema 不统一。`policy` 的 payload 要能被
  `compile_checked` 编译——写了个编译不过的规则，批准会失败，这是**正确**行为不是 bug。
- **单调严格策略**：Company > Workspace > Personal 只紧不松，`deny > require > warn`。
  提一条比现有规则松的 policy 会被门禁拒。验证时先 `GET /v1/ontology/inspect`
  看现有规则，别盲提。
- **`workspace_id` 在 propose 上可省**（回落 `default_workspace()`），但为了让证明可对齐
  还是显式传，且每条配方用自己的前缀。
- **提案是写路径，经单写者 Actor 串行**。并发打多个提案时 seq 顺序才是可信的，
  不要假设响应到达顺序等于提交顺序。
- 未实测——见文件顶部的说明。跑通前不要把这里的可观察结果当已验证事实。