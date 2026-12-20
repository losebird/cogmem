# ADR-0001: CogMem is a general-purpose substrate, bound to no application / CogMem 是通用底座，不绑定任何应用

- Status / 状态: Accepted
- Date / 日期: 2026-12-20
- Deciders / 决策人: project owner

## Context / 背景
EN: CogMem already has external users. Some current SPEC/PRD text and `adapters/fde-x-desktop/BLUEPRINT.md` name one host application, which makes the substrate look application-specific and risks application logic leaking into core.

中文：CogMem 已有外部用户。现有 SPEC/PRD 的部分文字及 `adapters/fde-x-desktop/BLUEPRINT.md` 点名了某个宿主应用，使底座看起来像应用专用，并有应用逻辑渗入核心的风险。

## Decision / 决定
EN:
1. CogMem is a general memory substrate. No application name or application-specific logic appears in `crates/*` or in normative spec text.
2. Hosts appear only as **examples** in `docs/contract/integration.md` (consumer examples) and in `tests/consumer-contract/`.
3. Existing wording that names a host as a requirement must be reworded to "host example". `adapters/fde-x-desktop/BLUEPRINT.md` moves to the contract's consumer example section.
4. When CogMem and any single host conflict, CogMem's generality wins (see ADR-0004).

中文：
1. CogMem 是通用记忆底座。`crates/*` 与规格正文中不得出现应用名或应用专属逻辑。
2. 宿主只能作为**示例**出现在 `docs/contract/integration.md`（消费者示例）与 `tests/consumer-contract/`。
3. 现有把宿主写成需求的措辞改为「宿主示例」；`adapters/fde-x-desktop/BLUEPRINT.md` 迁入契约的消费者示例章节。
4. CogMem 与单一宿主冲突时，以 CogMem 的通用性为准（见 ADR-0004）。

## Consequences / 影响
EN: A rewording pass over SPEC/PRD (task M1-01/M1-02); a CI grep check that fails if a host name appears in `crates/` (task M1-08). Host-specific adapters live outside core.

中文：需对 SPEC/PRD 做一次措辞修订（M1-01/M1-02）；CI 增加 grep 检查，`crates/` 出现宿主名即失败（M1-08）。宿主专属适配器放在核心之外。

## Alternatives considered / 备选方案
EN: Keep the host as a first-class design target — rejected: blocks other users and couples release cadence.
中文：把该宿主作为一等设计目标——否决：阻碍其他用户，并耦合发布节奏。

## Verification / 验证方式
CI grep check; review rule in `AGENTS.md` A.x non-negotiables. / CI grep 检查；AGENTS.md 不可协商规则。
