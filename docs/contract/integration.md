# CogMem Integration Contract / CogMem 集成契约

> **English is normative; 中文 is a faithful translation.** 英文为准，中文为对照译文。
>
> Status / 状态: **Draft v0.1** (2026-12-20). The "Status" column comes from the 2026-12-20 repository evaluation; items marked `[VERIFY]` must be verified against code during M1 (task M1-04). / 「状态」列来自 2026-12-20 的仓库评估，标 `[VERIFY]` 的在 M1（M1-04）对照代码核实。

This is the **only** interface agreement between CogMem and any host application, and CogMem's public integration doc. Host-internal designs are out of scope; hosts appear only in §6 as consumer examples (ADR-0001, ADR-0002).
本文是 CogMem 与任何宿主应用之间**唯一**的接口约定，也是 CogMem 的公开集成文档。宿主内部方案不在此文，宿主只在 §6 作为消费者示例出现。

## 1. Conventions and versioning / 约定与版本规则

EN:
- Two public surfaces only: REST (`/v1/*`) and MCP tools. Applications have no other entry point.
- Contract versions are `vMAJOR.MINOR`. A minor version only adds capability and never breaks; a major version may break and ships migration notes. Deprecated items stay for at least one minor cycle.
- Each capability states the contract version that first provides it; a consumer declares the minimum version it needs.
- Permissions use CogMem's three-tier Bearer tokens; consumers use the lowest tier that works.

中文：
- 对外接口只有两类：REST（`/v1/*`）与 MCP 工具；应用没有其他入口。
- 契约版本为 `v主.次`。次版本只新增能力、不破坏；主版本可破坏并附迁移说明。弃用项至少保留一个次版本周期。
- 每项能力标注首次提供它的契约版本；消费者声明自己要求的最低版本。
- 权限沿用 CogMem 三档 Bearer 令牌；消费者使用能完成任务的最低档。

## 2. Capabilities / 能力清单

"Status" says whether CogMem has it today. "Target" is the planned contract version, subject to roadmap changes.
「状态」说明 CogMem 当前是否具备；「目标版本」是计划交付的契约版本，随路线图调整。

| Capability / 能力 | Interface / 接口 | Status / 状态 | Target / 目标 |
|---|---|---|---|
| Propose memory / 写入记忆提案 | `POST /v1/memories/propose`, MCP `memory_propose` | Exists, **redaction missing (fixed in M0-02)** / 有，**缺脱敏（M0-02 修复）** | v0.1 (guaranteed redaction from here / 起保证脱敏) |
| Review and admit proposals / 提案审核入档 | `/v1/digest/drafts/{id}/decide` and batch endpoints | Exists; default proposal state and review rules `[VERIFY]` / 有；默认状态与审核规则待核对 | v0.1 |
| Search / 检索 | `/v1/search`, MCP `memory_search` | Exists / 有 | v0.1 |
| Context pack / 上下文包 | `/v1/cognition/context-pack`, MCP `context_pack` | Exists / 有 | v0.1 |
| Action precheck / 动作预检 | `/v1/cognition/precheck`, MCP `precheck_action` | Exists / 有 | v0.1 |
| Causal trace / 因果追溯 | `/v1/cognition/causal-trace` | Exists / 有 | v0.1 |
| Mute / supersede / 静音、取代 | `/v1/memories/{id}/mute`, `/supersede` | Exists / 有 | v0.1 |
| Entities / ontology / 实体、本体 | `/v1/graph/*`, `/v1/ontology/*`, MCP `onto_*` | Exists / 有 | v0.1 |
| Event subscription / 事件订阅 | `/v1/events` (SSE), `/v1/events/poll` | Exists; event names and payloads to be finalised (M1-05) / 有；事件名与 payload 待定稿 | v0.2 |
| Import / export / 导入导出 | `/v1/export`, `/v1/ingest/*` | Exists / 有 | v0.1 |
| External reference `sourceRef` / 外部引用 | Carried on propose and on search results / 随 propose 与检索结果携带 | No (M3-04) / 无 | v0.3 |
| Workspace mapping / 工作区映射 | External id ↔ CogMem workspace / 外部标识 ↔ CogMem workspace | Today only `default` (M2-07) / 现仅 `default` | v0.3 |
| Precedent / 先例 | Retrieve precedents by scenario / 按场景检索先例 | No (M3-01) / 无 | v0.4 |
| Decision / 决策 | Create, query, link decision records / 决策记录创建、查询、关联 | Partial foundation (M3-02) / 部分底座 | v0.4 |
| Reasoning / 推理 | `run_reasoning`, semantics defined in M3 / 语义待 M3 定义 | No (M3-03) / 无 | v0.5 |

### 2.1 Planned general memory core capabilities (roadmap M3.5) / 规划中的通用记忆核心能力

Not finalised. **Version numbers are tentative; do not depend on these before they are finalised.** / 尚未定稿，版本号为暂定，定稿前请勿依赖。

| Capability / 能力 | Interface shape (tentative) / 接口形态（暂定） | Version (tentative) / 暂定版本 |
|---|---|---|
| Item validity and supersession / 条目有效期与取代 | Write and search carry valid-from / valid-to; supersession links are queryable (**blocked on ADR-0008**) / 写入与检索带生效/失效时间；取代关系可查（**取决于 ADR-0008**） | v0.6 |
| As-of query / as-of 查询 | Search and context pack accept an "as of time T" parameter / 检索与上下文包支持「截至某时刻」参数 | v0.6 |
| Abstention / 弃答 | Search results explicitly mark "insufficient evidence" / 检索结果明确标识「无足够证据」 | v0.6 |
| Subject dimension / 主体维度 | `user` / `agent` / `session` parameters and visibility / 参数与可见性 | v0.5 |
| Recall explanation / 召回解释 | Results carry "why recalled" and a trace id / 结果附「为什么召回」与 trace id | v0.6 |
| Webhook | Event push, same source as SSE / 事件推送，与 SSE 同源 | v0.6 |
| Official SDKs / 官方 SDK | Python / TypeScript clients released with contract versions / 随契约版本发布 | from v0.2 / 从 v0.2 起 |

## 3. External reference `sourceRef` (draft) / 外部引用 sourceRef（草案）

Purpose: consumers put only a **summary** into CogMem while keeping a path back to the original (ADR-0003). / 目的：消费者只把**摘要**放进 CogMem，同时保留回到原文的路径（ADR-0003）。

```json
{
  "scheme": "acme-crm",
  "id": "order/8842",
  "label": "Purchase order 8842",
  "uri": "acme://order/8842"
}
```

EN:
- `scheme` is named by the consumer as a namespace; `id` is unique within the scheme.
- CogMem **stores, indexes `label`, and echoes**. It never parses `uri` and never fetches the original.
- Search and context-pack results return `sourceRef`; the consumer uses it for "jump to original".
- One memory may carry several `sourceRef`s.
- `label` is user-visible text and is redacted like any other written text.

中文：
- `scheme` 由消费者自行命名，作为命名空间；`id` 在 scheme 内唯一。
- CogMem **只存储、索引 `label`、回显**；不解析 `uri`，不拉取原文。
- 检索与上下文包的结果带回 `sourceRef`，消费者据此提供「跳回原文」。
- 一条记忆可带多个 `sourceRef`。
- `label` 是用户可见文本，与其他写入文本一样脱敏。

## 4. Obligations / 双方义务

**CogMem guarantees / CogMem 保证**
- Every write entry (observe, propose, ingest, chat, thread import, working-memory) redacts before persistence, backed by an architecture test (ADR-0007). / 所有写入口写入前脱敏，并有架构测试兜底。
- Public-surface changes follow §1 and ship with a changelog. / 公开接口变更遵守 §1 并附变更日志。
- Tiered permissions: a low-tier token cannot write beyond its tier or call high-tier endpoints. / 低档令牌不能越权写入或调用高档接口。

**Consumers promise / 消费者承诺**
- Submit summaries only, never business originals; reading originals back is the consumer's job. / 只提交摘要，不提交业务原文；回读原文由自己负责。
- Use the lowest necessary token tier; do not depend on behaviour not in this contract. / 使用最低必要的令牌档位；不依赖未写入契约的行为。
- Declare the minimum contract version; run the contract tests before upgrading a major version. / 声明所需最低契约版本；升级主版本前跑契约测试。

## 5. Consumer contract tests / 外部消费者契约测试

EN:
- Live in `tests/consumer-contract/` in this repository and run in CI.
- Each reference consumer contributes typical call sequences, e.g. propose a summary → review and admit → search → context pack → mute.
- If a CogMem change breaks any sequence, CI fails: fix it, or follow the major-version process and write migration notes.

中文：
- 位于本仓库 `tests/consumer-contract/`，由 CI 运行。
- 每个参考消费者贡献一组典型调用序列，例如：写摘要提案 → 审核入档 → 检索 → 上下文包 → 静音。
- CogMem 的变更若破坏任何序列，CI 失败：要么修复，要么按主版本流程升版本并写迁移说明。

## 6. Consumer example: fde-x-desktop / 消费者示例：fde-x-desktop

> Informational only. This is **not** a design input to CogMem; it is a sample for contract tests and compatibility checks (ADR-0001). / 仅供参考，**不是** CogMem 的设计输入，只作契约测试样本与兼容性检查。

**How it uses CogMem / 使用方式**
- Event-driven writes: when a business posting completes, an app record changes, a task completes or a briefing is generated, it proposes a summary with `sourceRef` (schemes such as `biz`, `app`, `task`, `briefing`, `session`). / 事件驱动写入：业务过账完成、应用记录变更、任务完成、早报生成时，写入带 `sourceRef` 的摘要提案。
- A human confirms in the consumer UI; this maps to CogMem's proposal review. / 由人在消费者界面确认，对应 CogMem 的提案审核。
- Before "hand to AI" it fetches a context pack (hits, related precedents, decision brief) and adds its own app-side parts. / 「交给 AI」前取上下文包，并自行补充应用内部分。
- Its memory canvas (explore, analyse, decide, import/export, ontology, admin) needs CogMem's search, graph, ontology and batch-review endpoints. / 其记忆画布需要检索、图谱、本体、批审接口。
- Each consumer workspace maps to one CogMem workspace. / 消费者的每个工作区对应一个 CogMem workspace。

**Needs, in dependency order / 诉求（按依赖顺序）**

| Need / 诉求 | Contract capability / 依赖能力 | Min version / 最低版本 |
|---|---|---|
| Write summaries with guaranteed redaction / 写入摘要并保证脱敏 | Propose memory | v0.1 |
| Dual-write and compare before switching / 切换前双写与对比 | Search, context pack | v0.1 |
| Summaries carry original references / 摘要带回原文引用 | sourceRef | v0.3 |
| One-to-one workspaces / 工作区一一对应 | Workspace mapping | v0.3 |
| Replace its own precedent / decision / reasoning / 取代自有先例、决策、推理 | Precedent, decision, reasoning | v0.4 / v0.5 |

The consumer switches its read path only after the contract version meets the table **and** the contract tests pass. / 消费者仅在契约版本达标且契约测试通过后才切换读路径。

## 7. Open items / 待办与待确认

- Default state of a proposal and the boundary of "auto-admit when confidence is high": must be written into this contract so consumers can decide whether to add their own human confirmation. / 提案的默认状态与「置信度达标自动入档」的边界，须写入契约。
- Event names: dot or underscore style — finalise (M1-05). / 事件名使用点号还是下划线，需定稿。
- Should search filter by `sourceRef.scheme`? / 检索是否支持按 scheme 过滤。
- Interface shape of precedent / decision / reasoning: review once with consumers during M3 spec. / 先例、决策、推理的接口形态，在 M3 规格阶段与消费者评审一次。
