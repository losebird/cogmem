# ADR-0005: Precedent, decision and reasoning are general capabilities inside CogMem / 先例、决策、推理为 CogMem 内的通用能力

- Status / 状态: Accepted
- Date / 日期: 2026-12-20
- Deciders / 决策人: project owner

## Context / 背景
EN: Hosts need to recall past precedents, record decisions with rationale, and run reasoning over memory (`run_reasoning`). These could be built host-side, but every host would rebuild them.

中文：宿主需要回忆先例、记录带理由的决策、并在记忆上做推理（`run_reasoning`）。可由宿主自建，但每个宿主都要重复造。

## Decision / 决定
EN: Build them in CogMem as domain-neutral capabilities (milestone M3): precedent store/recall, decision records with rationale and `EVOLVES` linkage, `run_reasoning` with explainable output, all carrying `sourceRef` (ADR-0003). No host vocabulary in the model.

中文：在 CogMem 内以领域中立的方式实现（里程碑 M3）：先例存取与召回、带理由并可 `EVOLVES` 关联的决策记录、输出可解释的 `run_reasoning`，均带 `sourceRef`（ADR-0003）；模型中不出现宿主词汇。

## Consequences / 影响
EN: Schema additions need ADR-0009 (migration strategy) first. Released as contract versions v0.4 / v0.5 `[VERIFY]`.
中文：schema 新增需先定 ADR-0009（迁移策略）；以契约版本 v0.4 / v0.5 发布 `[VERIFY]`。

## Alternatives considered / 备选方案
EN: Host-side implementation — rejected: duplicated work, inconsistent semantics.
中文：宿主侧实现——否决：重复建设，语义不一致。

## Verification / 验证方式
Consumer-contract tests for each capability. / 每项能力均有消费者契约测试。
