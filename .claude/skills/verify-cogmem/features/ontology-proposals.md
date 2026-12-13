# ONT — 本体提案与批准

agent 不能直接改企业规则，只能**提案**；管理员批准后规则才生效并被后续 precheck
读到。这条路径证明"提案 → 待审 → 批准 → 生效"的完整闭环，以及批准的 RYOW 语义
（批准返回即检索可见）。

**本功能已于 2026-12-07 端到端实测跑通**（ONT-1/2/3/4/6 全部验证，ONT-5 仅走到空路径），
证据见 `.verify-evidence/2026-12-07-ont-pre-cli-ui.md`。
**2026-12-13 增补 ONT-7**（账号切换受控刷新，PRD P0 L1 的 C22 缺口清零波），
隔离实例实测，证据见 `.verify-evidence/2026-12-13-c22-r9.md`。
**同日 ONT-5 非空推导实测闭环**（并修复 link 提案契约断裂），证据见
`.verify-evidence/2026-12-13-ont5-cli5-ui5.md`。

## Sub-features

- `ONT-1` 提案登记：`POST /v1/ontology/propose`（`agent_standard` 档）返回提案 `id`，状态 pending。
- `ONT-2` 提案列表：`GET /v1/proposals?workspace_id=…` 列出待审项。
- `ONT-3` 批准生效：`POST /v1/proposals/{id}/approve`（**admin**）→ `compile_checked` +
  单调门禁复验 → 落档 active。已实测：返回 `lifecycle_state: "active"` + `policy_id`。
- `ONT-4` 权限边界：`agent_standard` 令牌打 approve → `403`
  `{"error":"token scope too low (need Admin)"}`。已实测。
- `ONT-5` 提案链接：`POST /v1/ontology/propose-links` 由跨系统共享字段名推导
  候选关系（`relation: same_field_name`，签名幂等）。**2026-12-13 已实测**
  （推导→幂等→批准→world_links 全链）；首轮活体暴露生产/消费契约断裂
  （payload 缺 `from_field`/`to_field`，批准 400），已修复并加端到端契约测试。
- `ONT-6` 本体检视：`GET /v1/ontology/inspect`。已实测，返回
  `{active_policies, canonical_entities, objects, pending_proposal_list, pending_proposals}`
  —— 注意 `active_policies` 与 `pending_proposals` 是**整数计数**，不是数组。
- `ONT-7` 账号切换受控刷新（C22）：`POST /v1/ontology/sync` 检测到
  `account_fingerprint` 变化时，描述性内容照常刷新，但既有动作的安全属性
  （`risk_level` / `requires_confirmation`）**只升不降**——放宽被拒并记入
  响应 `relaxations_rejected`，切换经 `account_switched: true` 暴露。已实测。

## How to get to it (user POV)

- agent 在对话中发现规则缺失，调 `mcp__cogmem__onto_propose` 提交提案。
- 管理员在控制台"批量审阅"模块看到待审列表并批准。
- 之后任何 agent 的 `precheck` 就该受这条新规则约束——这是闭环的终点。

## Driving it with curl + cogmem-cli

Preconditions: 按 SKILL.md 的 Launch 起了隔离实例并过了 Doctor。

- **提交一条 policy 提案（ONT-1）** — body 走文件。`payload` 是 `PolicyInput`，
  实测可用的最小形状：

  ```json
  {"workspace_id":"ws-verify-ont","kind":"policy",
   "payload":{"scope_tier":"workspace","effect":"require",
              "title":"Deployment requires dry-run validation",
              "rule_text":"Executing a deployment must be preceded by a dry-run validation.",
              "rule_expr_json":{">":[{"var":"risk_level"},"high"]},
              "doc_uri":"verify://ont"},
   "reason":"verify-skill: 验证提案闭环"}
  ```

  `scope_tier`: `company` / `workspace` / `personal`。`effect`: `deny` / `require` / `warn`。
  `kind` 取值：`policy` / `alias` / `link` / `entity_merge` / `precondition`
  （**只有这五种可批准**，其余 kind 批准时报 "requires LLM-assisted rule synthesis … not
  approvable yet"）。

  ```bash
  curl -s -X POST "$A/v1/ontology/propose" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"$BODY_FILE"
  ```

  可观察结果（实测）：`{"kind":"policy","proposal_id":"prop_01M98F…"}`。
  注意字段名是 **`proposal_id`**，不是 `id`。

- **确认它进了待审（ONT-2）**：

  ```bash
  curl -s -G "$A/v1/proposals" -H "authorization: Bearer $TOKEN" \
    --data-urlencode "workspace_id=ws-verify-ont"
  ```

  可观察结果（实测）：数组，每项含 `id`（这里是 `id`，与 propose 返回的 `proposal_id`
  **不同名**）、`status: "pending"`、`confidence: 0.5`、`proposal_kind`、`payload` 原样回显。

- **确认权限边界（ONT-4）** — 用 `$VHOME/tokens.json` 的 `agent_standard`（**扁平键**）：

  ```bash
  AGENT=$(python -c "import json;print(json.load(open('$VHOME/tokens.json'))['agent_standard'])")
  curl -s -w "\nHTTP %{http_code}\n" -X POST "$A/v1/proposals/$PID/approve" \
    -H "authorization: Bearer $AGENT" -H 'content-type: application/json' -d '{}'
  ```

  可观察结果（实测）：`403 {"error":"token scope too low (need Admin)"}`。
  **这条要先跑**，因为它证明治理权没漏给外部 agent。

- **批准（ONT-3）** — admin，**body 必须带 `workspace_id`**：

  ```bash
  echo '{"workspace_id":"ws-verify-ont"}' > /tmp/ws.json
  curl -s -X POST "$A/v1/proposals/$PID/approve" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary "@/tmp/ws.json"
  ```

  可观察结果（实测）：

  ```json
  {"applied":true,"proposal_id":"prop_01M98F…","proposal_kind":"policy",
   "result":{"lifecycle_state":"active","policy_id":"pol_01M98F…","policy_version":1}}
  ```

- **确认生效闭环（ONT-3 的终点）** — 批准后再打 precheck，看新规则是否约束该动作：

  ```bash
  curl -s -X POST "$A/v1/cognition/precheck" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"$PRECHECK_FILE"
  ```

  **注意**：本次实测只证明了 policy 落档 active（见下条 inspect），**没有**证明它改变
  precheck 决策——那条路径未验证，别当成已证事实。

- **确认落档（ONT-6）**：

  ```bash
  curl -s -G "$A/v1/ontology/inspect" -H "authorization: Bearer $TOKEN" \
    --data-urlencode "workspace_id=ws-verify-ont"
  ```

  可观察结果（实测）：`{"active_policies":1,…,"pending_proposal_list":[],"pending_proposals":0}`
  —— 提案已出待审、policy 已生效。

- **账号切换受控刷新（ONT-7）** — 同一 `system_id` 连打两次 `/v1/ontology/sync`
  （admin 档），第二次换指纹并试图放宽。body 走文件，最小形状：

  ```json
  {"workspace_id":"ws-verify-ont","system_id":"verifysys","account_fingerprint":"acct-A",
   "objects":[{"name":"deploytest","display_name":"部署测试对象","primary_key":"id",
               "aliases":[],"fields":[{"name":"f1","type":"string","enum_values":[]}]}],
   "links":[],
   "actions":[{"object":"deploytest","name":"risky_op","risk_level":"high",
               "requires_confirmation":true,"input_schema":{},
               "rule_fields":[],"preconditions":[],"hateoas_hint":""}]}
  ```

  ```bash
  curl -s -X POST "$A/v1/ontology/sync" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"$BODY_FILE"
  ```

  第一次用 `acct-A`（high + 需确认），第二次把 `account_fingerprint` 换成 `acct-B`
  且动作改 `risk_level: "low"`、`requires_confirmation: false`、`display_name` 改掉。

  可观察结果（实测）：

  - sync1：`objects_created: 1`、`account_switched: false`（首次同步无旧指纹可比）。
  - sync2：`account_switched: true`，`relaxations_rejected` 两条——
    `"action 'risky_op': risk_level high -> low 拒绝，保留 high"` 与
    `"action 'requires_confirmation' true -> false 拒绝，保留 true"` 样式；
    `objects_updated: 1`（描述性内容照常刷新）。
  - 落库核验（隔离库只读）：`risk_level` 仍 `high`、`requires_confirmation` 仍 `1`、
    `display_name` 已是新值、`account_fingerprint` 已更新为 `acct-B`。
  - 反向对照：第二次若改 `risk_level: "critical"`（收紧），应被接受、
    `relaxations_rejected` 为空。

- **非空链接推导（ONT-5）** — 先 `/v1/ontology/sync` 两个**不同** `system_id`
  各一个对象、共享一个字段名（如 crm.customer 与 erp.client 都带 `tax_id`），
  再打：

  ```bash
  curl -s -X POST "$A/v1/ontology/propose-links" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"$BODY_FILE"
  # body: {"workspace_id":"ws-verify-ont"}
  ```

  可观察结果（实测）：`{"count":1,"proposals":[{"proposal_id":"prop_…",
  "field":"tax_id","from_system":"crm","to_system":"erp",…}]}`；
  `/v1/proposals` 里 `kind=link`、`status=pending`、`confidence=0.5`、
  payload 含 `sig`/`from_field`/`to_field`/`relation=same_field_name`；
  **重跑 count=0**（签名幂等）；批准（ONT-3 配方）→
  `{"applied":true,"result":{"created":true,"link_id":"lnk_…"}}`，
  `world_links` 落行（`origin='proposal'`）。空库路径仍返回 `count:0`。

## Gotchas

- **批准必须带 `workspace_id`，否则静默查错库。** `approve_proposal` 缺省时回落到
  `default_workspace()`（字符串 `"default"`）。提案建在 `ws-verify-ont`、批准发
  `-d '{}'` → **404** `not found: proposal … not found in workspace default`。
  错误信息说的是"提案不存在"，实际是**查错了 workspace**。本次实测最容易踩的坑。
- **propose 返回 `proposal_id`，list 返回 `id`** —— 同一个东西两个字段名。
  拿 propose 的响应去 list 里找 `id` 会找不到。
- **`tokens.json` 是扁平结构**：`{"admin":…,"agent_standard":…,"read_only":…}`，
  值直接是令牌字符串。没有 `.token` 子字段。取错得空串 → 请求变成无令牌 → **401 不是
  403**，看着像权限测试通过，其实压根没测到。
- **`inspect` 的 `active_policies` / `pending_proposals` 是整数**，不是数组；
  数组是 `objects` 和 `pending_proposal_list`。按数组解析整数会炸。
- **`payload` 的结构随 `kind` 变**，schema 不统一。`policy` 的 payload 要能被
  `compile_checked` 编译——写了个编译不过的规则，批准会失败，这是**正确**行为不是 bug。
- **单调严格策略**：Company > Workspace > Personal 只紧不松，`deny > require > warn`。
  提一条比现有规则松的 policy 会被门禁拒。验证时先 `GET /v1/ontology/inspect`
  看现有规则，别盲提。
- **只有五种 kind 可批准**：`policy` / `alias` / `link` / `entity_merge` / `precondition`。
  其余 kind 提案能建，但批准时报 "requires LLM-assisted rule synthesis … not
  approvable yet"。
- **提案是写路径，经单写者 Actor 串行**。并发打多个提案时 seq 顺序才是可信的，
  不要假设响应到达顺序等于提交顺序。
- **`reason` 字段疑似没被持久化**：propose 时传了非空 `reason`，list 回显的是 `""`。
  未深究，别依赖它做断言。
- **ONT-7 的检测要求新旧指纹都非空**：连接器不提供 `account_fingerprint`（空串）时
  永远检测不到切换，维持原覆盖行为——`account_switched: false` 别误读成检测失效。
- **ONT-7 的守卫只覆盖安全属性**：`risk_level`（序 low<medium<high<critical）与
  `requires_confirmation`；`display_name`/schema/rule_fields/preconditions 等描述性
  字段照常刷新，别期望它们被保护。**新动作**（旧账号下不存在的动作名）按新账号
  属性原样写入——守卫只作用于既有动作。
- **ONT-7 跑完记得清**：`/v1/ontology/sync` 还会连带 `skills::revalidate`（翻版本
  标志，无新行）。测试工作区的 `world_objects` / `world_actions` / `world_links`
  三表行用完即删，别留在真库里。
- **ONT-5 推导只跨系统**：同 `system_id` 的对象对不推导；共享字段有 denylist
  （`id` 等通用名不参与）。fixture 用业务字段（`tax_id`）最稳。
- **ONT-5 幂等签名查的是 pending 提案**：批准/驳回后重跑会再推导（旧签名不在
  pending 里）——重复验证时别把第二次 count>0 当成幂等失效。