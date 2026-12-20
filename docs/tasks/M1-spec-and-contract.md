# M1 — Spec and contract governance / 规格与契约治理

## M1-01 Living SPEC in `docs/spec/` / 活规格迁入 docs/spec
- **Scope:** move `UNIVERSAL-COGNITIVE-MEMORY-SPEC.md` to `docs/spec/`; split into topic files if >1,000 lines `[VERIFY]`; fix known drift (rmcp 0.1 → 3.12, migrations 001 → 015, routes ~25 → ~117); reword host-named passages to "host example" (ADR-0001). Keep §0.1 (Brain Only, Never Hands) and §1.1 (locked stack).
- **Out of scope:** behaviour changes.
- **Acceptance:** no host name in normative text; drift list in `docs/spec/README.md` is empty or each item has an owner.
- **Tests:** M1-08 grep check.
- **Contract version:** —
- **Status:** todo
- 中文：SPEC 迁入 `docs/spec/`，修漂移，宿主点名措辞改为「宿主示例」。

## M1-02 PRD v1.1 / PRD v1.1
- **Scope:** move PRD to `docs/spec/`; reword host naming; align scope with what is built; mark enterprise closed-loop items with the milestone that delivers them.
- **Out of scope:** new product scope.
- **Acceptance:** every PRD requirement has a status and a task ID or "dropped".
- **Tests:** —
- **Contract version:** —
- **Status:** todo
- 中文：PRD 升 v1.1，每条需求有状态与任务 ID。

## M1-03 Deviation register C1–C23 / R1–R12 / 偏差登记册
- **Scope:** extract the register from `docs/reports/SPEC-PRD-AUDIT-REPORT.md` into `docs/spec/deviations.md`; each entry: ID, description, severity, owner task, status.
- **Out of scope:** fixing every deviation.
- **Acceptance:** all 35 items present; each maps to a task card or is explicitly accepted.
- **Tests:** —
- **Contract version:** —
- **Status:** todo
- 中文：把 C1–C23、R1–R12 抽成可执行清单，逐条挂任务。

## M1-04 OpenAPI for the public surface / 公开接口 OpenAPI
- **Scope:** generate or hand-write OpenAPI for REST (~117 routes vs ~25 in SPEC); classify each route `stable` / `experimental` / `internal`; only `stable` appear in `docs/contract/integration.md`.
- **Out of scope:** SDK generation (M3.5-03).
- **Acceptance:** OpenAPI file in repo; CI check that every registered route is classified.
- **Tests:** route-classification test.
- **Contract version:** v0.1 → v0.2
- **Status:** todo
- 中文：为 REST 出 OpenAPI，路由分稳定/实验/内部。

## M1-05 Finalise SSE events / SSE 事件定稿
- **Scope:** fix event names (dot vs underscore), payload schemas, ordering and reconnect semantics; document in contract.
- **Acceptance:** schema per event; contract test subscribes and asserts a propose→admit sequence.
- **Tests:** `tests/consumer-contract/` sequence.
- **Contract version:** v0.2
- **Status:** todo
- 中文：定稿事件名与 payload，并写契约测试。

## M1-06 Iron law → test mapping / 铁律→测试对照
- **Scope:** for each of the eight iron laws (SPEC §0.2) name at least one automated test; write tests where missing; fill the table in `AGENTS.md` A.5.
- **Acceptance:** no `TBD` left in the table; tests named exist and pass.
- **Tests:** the tests themselves.
- **Contract version:** —
- **Status:** todo
- 中文：每条铁律至少一个具名测试，并填 AGENTS.md 对照表。

## M1-07 Finalise migration strategy (ADR-0009) / 迁移策略定稿
- **Scope:** accept or amend ADR-0009; implement backup-before-migrate, `user_version` guards, migration test 001→latest on a populated fixture DB.
- **Out of scope:** rollback rehearsal (M4-02).
- **Acceptance:** ADR-0009 `Accepted`; migration test in CI; failure mid-migration restores the backup (tested).
- **Tests:** migration test.
- **Contract version:** —
- **Status:** todo — **must finish before any schema-changing task / 须在任何改 schema 任务之前完成**
- 中文：定稿 ADR-0009，实现迁移前备份、版本守卫、迁移测试。

## M1-08 CI doc checks / CI 文档检查
- **Scope:** CI jobs: (a) fail if a host application name appears under `crates/` or in normative spec text (allow-list: `docs/contract/`, `tests/consumer-contract/`, `adapters/`); (b) Markdown link check; (c) every ADR has a valid status.
- **Acceptance:** jobs run on PRs; a deliberate violation fails them.
- **Tests:** CI jobs.
- **Status:** todo
- 中文：CI 增加宿主名 grep、链接检查、ADR 状态检查。

## M1-09 JSONLogic variable naming convention / JSONLogic 变量命名约定
- **Scope:** define naming for variables available to redline rules (`action.*`, `entity.*`, `context.*` `[VERIFY]`); document in SPEC; validate on rule save.
- **Acceptance:** unknown variable names are rejected with a clear error; docs list all variables.
- **Tests:** rule validation tests.
- **Status:** todo
- 中文：定义红线规则可用变量命名并在保存时校验。

## M1-10 Thresholds and algorithm definitions / 阈值与算法定义
- **Scope:** write down every threshold (surprise, novelty, auto-admit confidence, decay rates, dedup similarity) with default, range, and where configured; define scoring formulas.
- **Acceptance:** `docs/spec/` table matches `config` defaults (test compares).
- **Tests:** config-default vs. doc test `[VERIFY]`.
- **Status:** todo
- 中文：列出全部阈值与算法定义，并测试与配置默认值一致。

## M1-11 Fixtures and e2e / fixture 与 e2e 沉淀
- **Scope:** turn the real-app run (`docs/reports/REAL-APP-REPORT.md`) and `adapters/selftest_mcp.py` into repeatable fixtures and e2e tests in CI.
- **Acceptance:** e2e runs in CI with a temp `COGMEM_HOME`.
- **Tests:** e2e suite.
- **Status:** todo
- 中文：把真实应用验证与 MCP 自检沉淀成可复跑的 e2e。

## M1-12 ADR convergence / ADR 收敛
- **Scope:** read scattered decision text (`EPISTEMIC-LAYER-PROPOSAL.md`, SPEC decision notes, `PARITY-PLAN.md`); for each, either write an ADR (Accepted / Rejected) or mark obsolete.
- **Acceptance:** proposals at repo root are either ADR-linked or archived to `docs/reports/`.
- **Status:** todo
- 中文：把散落的提案/决策文字收敛为 ADR 或归档。

## M1-13 Consumer-contract scaffold / 消费者契约测试脚手架
- **Scope:** create `tests/consumer-contract/` with a runner and one generic sequence (propose → admit → search → context pack → mute); add the host example sequence from contract §6 once its needs are available.
- **Acceptance:** runs in CI against a temp instance.
- **Tests:** the suite.
- **Contract version:** v0.1
- **Status:** todo
- 中文：建立 `tests/consumer-contract/` 与首个通用序列。
