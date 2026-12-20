# M2 — Guardrail closed loop / 业务护栏闭环

> Order of M2/M3/M3.5 is provisional until external-user priorities are known (ADR-0004). / M2/M3/M3.5 顺序待外部用户优先级确认。

## M2-01 Institutional documents → redline drafts / 制度文档→红线草稿
- **Scope:** ingest policy documents and propose redline rules as **drafts** (never active without human review) with source excerpts.
- **Out of scope:** auto-activation.
- **Acceptance:** a policy doc yields reviewable drafts; each draft shows its source passage; activation needs an explicit human action.
- **Tests:** e2e on a sample policy doc.
- **Status:** todo
- 中文：制度文档生成红线**草稿**，人工审核后才生效。

## M2-02 Alias suggestion producer / 别名建议生产者
- **Scope:** produce alias suggestions for entities (same-entity candidates) into the review queue; consumption side already exists `[VERIFY]`.
- **Acceptance:** suggestions appear with evidence; accepting merges aliases; rejecting is remembered.
- **Tests:** unit + e2e.
- **Status:** todo
- 中文：为实体生成别名建议进入审核队列。

## M2-03 Promote `auto_rule_from_impasse` / `auto_rule_from_impasse` 转正
- **Scope:** move the experimental rule-from-impasse path to a documented, tested, reviewable feature; output is a draft rule.
- **Acceptance:** listed in OpenAPI as `stable` or explicitly kept experimental; tests cover generation and review.
- **Status:** todo
- 中文：把 impasse 自动生成规则转为正式功能，产物为草稿。

## M2-04 Company-level redline trust chain / 公司级红线信任链
- **Scope:** define who can author, sign and activate company-level redlines versus workspace-level; precedence rules; audit entries.
- **Acceptance:** a workspace rule cannot weaken a company-level rule (tested).
- **Contract version:** v0.3 (with workspace mapping)
- **Status:** todo
- 中文：公司级与工作区级红线的作者、签署、生效与优先级规则。

## M2-05 Real skill dry-run / 技能 dry-run 真实化
- **Scope:** make skill `dry-run` evaluate actual rules and return what would be blocked/advised, without side effects.
- **Acceptance:** dry-run result equals live precheck result on the same input (test).
- **Status:** todo
- 中文：dry-run 返回真实评估结果且无副作用。

## M2-06 OpenAPI connector + instance provisioning / OpenAPI 连接器与实例供给
- **Scope:** connector that reads an OpenAPI description to propose entity types and actions into the ontology as drafts; per-instance provisioning flow `[VERIFY]` (scope to be re-confirmed when started).
- **Out of scope:** executing any API call (Brain Only, Never Hands).
- **Acceptance:** an OpenAPI file yields ontology drafts; no outbound calls are made by CogMem.
- **Status:** todo
- 中文：由 OpenAPI 生成本体草稿，CogMem 不发起任何外呼。

## M2-07 `workspace_id` rules / workspace_id 规则
- **Scope:** replace the hard-coded `default` workspace with explicit `workspace_id` handling: creation, isolation, token scoping, mapping from external ids.
- **Acceptance:** cross-workspace reads are impossible without an explicit token scope (tested); migration handles existing data (needs ADR-0009 Accepted).
- **Contract version:** v0.3
- **Status:** todo — blocked on M1-07
- 中文：取代写死的 `default`，实现工作区隔离与映射。
