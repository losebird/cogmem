# ADR-0006: Specs live with code; the audit report is a baseline / 规格随代码走，审计报告为基线

- Status / 状态: Accepted
- Date / 日期: 2026-12-20
- Deciders / 决策人: project owner

## Context / 背景
EN: SPEC/PRD and reports sit at repo root; the audit report is 2,631 lines. Known drift: rmcp 0.1 in SPEC vs 3.12 in code, migrations 001 vs 015, about 25 vs about 117 routes, README "151 tests" vs 455+.

中文：SPEC/PRD 与各报告都放在仓库根；审计报告长达 2631 行。已知漂移：SPEC 写 rmcp 0.1、代码为 3.12；迁移 001 vs 015；路由约 25 vs 约 117；README「151 项测试」vs 455+。

## Decision / 决定
EN:
1. SPEC/PRD move to `docs/spec/` and are maintained as living documents; a PR that changes behaviour updates the spec.
2. Dated reports move to `docs/reports/` and are never edited after publication except to add a pointer to the superseding report.
3. The deviation register (C1–C23, R1–R12) is extracted from the audit report into an actionable list (task M1-03).
4. SPEC §0.1 (*Brain Only, Never Hands*) and §1.1 (locked tech stack) remain in force.

中文：
1. SPEC/PRD 迁到 `docs/spec/`，作为活文档维护；改变行为的 PR 必须同步改规格。
2. 带日期的报告迁到 `docs/reports/`，发布后不再修改，仅可补充指向后续报告的链接。
3. 偏差登记册（C1–C23、R1–R12）从审计报告中抽出成可执行清单（M1-03）。
4. SPEC §0.1（*Brain Only, Never Hands*）与 §1.1（锁定技术栈）继续有效。

## Consequences / 影响
EN: Repo root keeps only README/AGENTS/LICENSE-type files.
中文：仓库根只保留 README、AGENTS 等入口文件。

## Alternatives considered / 备选方案
EN: Leave at root — rejected: no signal which file is authoritative.
中文：留在根目录——否决：无法分辨哪份有效。

## Verification / 验证方式
Docs link check in CI (task M1-08). / CI 文档链接检查（M1-08）。
