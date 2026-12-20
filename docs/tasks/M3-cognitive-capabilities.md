# M3 — General cognitive capabilities / 通用认知能力

> All tasks are domain-neutral (ADR-0005) and carry `sourceRef` (ADR-0003). Schema changes require ADR-0009 Accepted. / 均为领域中立；改 schema 需 ADR-0009 已接受。

## M3-01 Precedent / 先例
- **Scope:** store and retrieve precedents (situation, action, outcome, rationale) by scenario similarity; context pack includes relevant precedents.
- **Out of scope:** host-specific categories.
- **Acceptance:** retrieval returns precedents with scores and `sourceRef`; spec section and contract review with consumers before coding.
- **Tests:** unit + consumer-contract sequence.
- **Contract version:** v0.4
- **Status:** todo — blocked on M1-07
- 中文：按场景检索先例，上下文包带相关先例。

## M3-02 Decision records / 决策记录
- **Scope:** create/query/link decision records (question, options, choice, rationale), linked to memories and `EVOLVES` chains.
- **Acceptance:** superseding a decision keeps history queryable.
- **Contract version:** v0.4
- **Status:** todo — blocked on M1-07
- 中文：带理由的决策记录，可关联并保留历史。

## M3-03 `run_reasoning` / 推理
- **Scope:** define semantics in SPEC first (inputs, evidence selection, output with explanation and confidence, abstention); then implement.
- **Out of scope:** executing actions.
- **Acceptance:** output cites the memories used; low evidence yields abstention rather than a guess.
- **Contract version:** v0.5
- **Status:** todo — spec first
- 中文：先定义语义再实现；证据不足时弃答。

## M3-04 sourceRef / 外部引用
- **Scope:** add `sourceRef` `{scheme,id,label,uri}` to propose, storage, search and context-pack results (ADR-0003); multiple per memory; redact `label`; optional filter by scheme (open question in contract §7).
- **Acceptance:** round-trips unchanged; no network or filesystem access on `uri`.
- **Tests:** unit + consumer-contract.
- **Contract version:** v0.3
- **Status:** todo — blocked on M1-07
- 中文：sourceRef 全链路存储与回显，不解析不拉取。
