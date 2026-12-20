# Reports / 报告

> Dated baselines, **not specifications** (ADR-0006). Do not edit after publication, except to add a pointer to a superseding report. / 带日期的基线，**不是规格**；发布后不再修改，仅可补充指向后续报告的链接。

## Files in this folder / 本目录文件（已迁入，`EPISTEMIC-LAYER-PROPOSAL.md` 除外，仍在根目录待 M1-12 处理）

| File | What it is / 内容 |
|---|---|
| `SPEC-PRD-AUDIT-REPORT.md` | Self-audit log, 2,631 lines; source of deviations C1–C23, R1–R12 and many owner decisions / 自审流水，2631 行；偏差登记与大量拍板决策来源 |
| `VERIFICATION-REPORT.md` | Verification run / 验证报告 |
| `REAL-APP-REPORT.md` | Real-application run (depends on the author's machine; to become fixtures, M1-11) / 真实应用验证 |
| `TEST-CASES.md` | Test case list / 测试用例清单 |
| `PARITY-PLAN.md` | Plan to match a personal-memory product; one cause of the product-focus drift / 对标个人记忆产品的计划，是产品主线漂移的原因之一 |
| `EPISTEMIC-LAYER-PROPOSAL.md` | Proposal; to become an ADR or be archived (M1-12) / 提案，转 ADR 或归档 |

## Evaluation summary — 2026-12-20 / 评估摘要

Subject: `losebird/cogmem` at commit `e532310` (2026-12-16; 306 commits, development 12-07 → 12-16). Method: read PRD v1.0, SPEC v1.2 and the reports; spot-checked code; built and ran tests on Linux; ran the daemon for a smoke test.
对象：`losebird/cogmem`，提交 `e532310`（2026-12-16，共 306 次提交，开发跨度 12-07 → 12-16）。方法：通读 PRD、SPEC 与报告，抽查代码，Linux 上编译并跑测试，起 daemon 冒烟。

### Findings / 结论

| # | EN | 中文 | Task |
|---|---|---|---|
| 1 | Engineering is largely done: about 85–90 % of SPEC; about 55–65 % of the PRD's enterprise closed loop `[VERIFY]` (estimate) | SPEC 工程面约 85–90%；PRD 企业闭环约 55–65%（估计） | roadmap |
| 2 | Independent run: `cargo test -p cogmem-core -p cogmem-server -p cogmem-cli` → 455 passed, 0 failed; MCP self-check 6/6; redline deny / monotonic-merge rejection / compileChecked / 3-tier 403 reproduced live | 独立验证：455 通过；MCP 自检 6/6；红线 deny、单调合并拒绝放宽、compileChecked、三档权限 403 均活体复现 | — |
| 3 | **Defect:** `memory_propose` (REST + MCP) writes without redaction; an API key and a card number were stored and returned by search in plaintext. Violates Iron Law 1. Cause: `actor.rs::handle_propose_memory` inserts the gist without calling redact | **缺陷：** `memory_propose` 写入未脱敏，API Key 与银行卡号明文入库并可被检索；违反铁律 1 | M0-02, ADR-0007 |
| 4 | PII rules miss phone numbers, ID cards (with `X`), emails; bank cards need Luhn; cloud keys | PII 规则缺手机号、身份证（含 X）、邮箱；银行卡需 Luhn；云 Key | M0-04 |
| 5 | CI: since 2026-12-12 every job fails with 0 steps (attributed to a billing block) | 12-12 起所有 job 0 step 失败（判断为 billing 阻断） | M0-03 |
| 6 | Doc drift: SPEC pins rmcp 0.1 (code 3.12), migration 001 (code 015), about 25 routes (code 117); README says 151 tests (455+) | 文档漂移：rmcp、迁移、路由数、测试数 | M1-01 |
| 7 | Real decisions live only in the 2,631-line audit log; no trustworthy current spec | 真实决策只在 2631 行审计流水中，没有可信的当前规格 | ADR-0006, M1-03 |
| 8 | Product focus split: PRD targets enterprise front-line staff; most work went to a personal developer-memory product | 产品主线分裂：PRD 面向企业一线员工，多数工作投入开发者个人记忆 | M1-02 |
| 9 | Missing executable contracts: OpenAPI, connector contract, JSONLogic variable naming, SSE payloads | 缺可执行契约：OpenAPI、连接器、JSONLogic 变量命名、SSE payload | M1-04, M1-05, M1-09, M2-06 |
| 10 | Algorithms and thresholds undefined (det, grounding, conflict, Surprise, Novelty; 0.85 / 0.88 / 0.6) | 算法与阈值缺定义 | M1-10 |
| 11 | Flows with no spec: policy doc → redline draft; alias suggestions; `auto_rule_from_impasse` (approval forbidden in code); skill dry-run (structural only); company-level redline trust chain; `workspace_id` generation | 无规格的流程 | M2-01…M2-07 |
| 12 | Acceptance must be measurable: unify units (MB vs MiB; 500 ms vs 50 ms); define evaluation sets; fix platform matrix (msvc) | 验收需可测、口径统一 | M0-05, M0-06 |
| 13 | `AGENTS.md` was generic; "live verification" depended on the author's machine | AGENTS.md 过于通用；活体验证依赖作者本机 | AGENTS.md, M1-11 |
| 14 | Engineering specs missing: migration strategy (non-idempotent ALTER), API/MCP compatibility, signing and auto-update, multi-account home | 工程规格缺失：迁移策略、兼容、签名更新、多账号 home | ADR-0009, M4 |

### Completion by PRD module (condensed) / PRD 模块完成度（精简）

Done / 完成: single-binary and zero-LLM fallback, multi-host token auth, document ingest, shared working memory (`today.md`), tiered strict-merge redlines, dual-gate encoding, context chips and mute, memory lifecycle, knowledge crystallisation.
Partial / 部分: workspace isolation (logical), ontology sync (one Feishu Bitable script), pre-write redaction (propose gap), cross-system disambiguation (host must push instances), impasse cards, batch review (no automatic producers), skill sandbox (structural only).
Missing / 缺失: journey 1 (policy doc → redline drafts + alias suggestions), first host integration, CI.
