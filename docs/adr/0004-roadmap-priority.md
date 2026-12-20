# ADR-0004: Roadmap priority — external users' closed loop first / 路线图优先级：外部用户闭环优先

- Status / 状态: Accepted
- Date / 日期: 2026-12-20
- Deciders / 决策人: project owner

## Context / 背景
EN: CogMem has external users who need a complete loop. A host application is refactoring in parallel and wants new capabilities.

中文：CogMem 已有外部用户，需要完整闭环；同时有宿主应用在并行重构，也需要新能力。

## Decision / 决定
EN:
1. Order: M0 stop-the-bleeding → M1 spec & contract governance → M2 guardrail closed loop → M3 general cognitive capabilities → M3.5 general memory core → M4 release.
2. Host applications follow. A host may switch to a CogMem capability only when the contract version that introduces it is released.
3. The exact order of M2 / M3 / M3.5 will be re-ranked after the owner names the 2–3 most urgent external-user needs. `[VERIFY]` (pending input)

中文：
1. 顺序：M0 止血 → M1 规格与契约治理 → M2 护栏闭环 → M3 通用认知能力 → M3.5 通用记忆核心 → M4 发布。
2. 宿主跟随：只有引入该能力的契约版本发布后，宿主才可切换使用。
3. M2 / M3 / M3.5 的具体顺序，待负责人给出外部用户最急的 2–3 项需求后重排。`[VERIFY]`（待输入）

## Consequences / 影响
EN: Hosts plan against contract versions, not against dates.
中文：宿主按契约版本而非日期规划。

## Alternatives considered / 备选方案
EN: Co-develop with the host on a shared schedule — rejected: couples CogMem to one consumer.
中文：与宿主共排期——否决：使 CogMem 耦合单一消费者。

## Verification / 验证方式
Roadmap status table updated at each milestone exit. / 每个里程碑出口更新路线图状态表。
