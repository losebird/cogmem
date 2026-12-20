# CogMem Roadmap / CogMem 路线图

> **English is normative; 中文 is a faithful translation.** 英文为准，中文为对照译文。
> Baseline: 2026-12-20 evaluation (455 tests passing; SPEC engineering surface about 85–90 % done, PRD enterprise closed loop about 55–65 %; CI red since 2026-12-12). `[VERIFY]` figures are estimates from that evaluation. / 基线：2026-12-20 评估（455 测试通过；SPEC 工程面约 85–90%，PRD 企业闭环约 55–65%；CI 自 12-12 起全红）。

## Principles / 原则

EN:
1. CogMem is a general substrate (ADR-0001). External users' closed loop comes first; hosts follow (ADR-0004).
2. Contract before code for anything public (ADR-0002).
3. Fix what violates an iron law before building anything new (M0).
4. Every claim is backed by a test or marked `[VERIFY]`.
5. No schema-changing task starts before ADR-0009 is Accepted.

中文：
1. CogMem 是通用底座（ADR-0001）；外部用户闭环优先，宿主跟随（ADR-0004）。
2. 凡公开的东西，先契约后代码（ADR-0002）。
3. 先修违反铁律的问题，再建新能力（M0）。
4. 每个结论有测试支撑，否则标 `[VERIFY]`。
5. ADR-0009 接受前，不得开始改 schema 的任务。

## Status table / 状态表

| Milestone / 里程碑 | Goal / 目标 | Task file | Contract version | Status |
|---|---|---|---|---|
| M0 | Stop the bleeding: redaction hole, red CI, PII rules, metrics, platform matrix / 止血 | `tasks/M0-stop-the-bleeding.md` | v0.1 guaranteed | todo — **start now / 立即开始** |
| M1 | Spec and contract governance, migration strategy, iron-law tests / 规格与契约治理 | `tasks/M1-spec-and-contract.md` | v0.1 → v0.2 | todo |
| M2 | Guardrail closed loop (business guardrails) / 业务护栏闭环 | `tasks/M2-guardrail-loop.md` | v0.3 (workspace) | todo |
| M3 | General cognitive capabilities: precedent, decision, reasoning, sourceRef / 通用认知能力 | `tasks/M3-cognitive-capabilities.md` | v0.3 – v0.5 | todo |
| M3.5 | General memory core: benchmarks, temporal semantics, SDK, host adapter spec, identity, governance, ops / 通用记忆核心 | `tasks/M3.5-memory-core.md` | v0.5 – v0.6 (tentative) | todo |
| M4 | Release and dependability / 发布与可依赖性 | `tasks/M4-release.md` | v1.0 candidate | todo |

## Sequencing notes / 排序说明

EN:
- **M0 starts immediately** and blocks everything else; its tasks are independent and can run in parallel.
- **Benchmarks (M3.5-01) start right after M1**, not after M3: they give an objective measure for every later change.
- **Migration strategy (M1-07, ADR-0009) is pulled to the end of M1** because M3 and M3.5 add schema.
- The order of M2 / M3 / M3.5 is **provisional** until the owner names the 2–3 most urgent external-user needs (ADR-0004).
- M3.5-02 and M3.5-06 are blocked on ADR-0008.

中文：
- **M0 立即开始**，并阻塞其余工作；其任务相互独立，可并行。
- **评测基准（M3.5-01）在 M1 之后立即开始**，不等 M3：它为后续所有改动提供客观度量。
- **迁移策略（M1-07，ADR-0009）提前到 M1 末**，因为 M3 与 M3.5 会改 schema。
- M2 / M3 / M3.5 的顺序在负责人给出外部用户最急的 2–3 项需求前为**暂定**（ADR-0004）。
- M3.5-02 与 M3.5-06 取决于 ADR-0008。

## Milestone exits / 里程碑出口

| Milestone | Exit criteria / 出口条件 |
|---|---|
| M0 | CI green on main; all write entries redact (architecture test); PII rules extended; metrics unified; MSVC build documented |
| M1 | Living spec in `docs/spec/`; OpenAPI published; each iron law maps to a named test; ADR-0009 Accepted; consumer-contract scaffold in CI |
| M2 | Closed loop works end to end for an external user: institutional docs → redline drafts → human review → active guardrail → precheck blocks |
| M3 | Precedent / decision / reasoning / sourceRef released with consumer-contract tests |
| M3.5 | Benchmarks published and tracked; SDKs released; seven items done or explicitly dropped by ADR |
| M4 | Version-compat policy and rollback rehearsal done; signed updates; external-user docs complete |
