# Living Specification / 活规格

> **English is normative; 中文 is a faithful translation.** 英文为准，中文为对照译文。

## Status / 现状

EN: The product requirements (`UNIVERSAL-COGNITIVE-MEMORY-PRD.md`, v1.0) and the specification (`UNIVERSAL-COGNITIVE-MEMORY-SPEC.md`, v1.2) still sit at the repository root. Per ADR-0006 they move here (tasks M1-01, M1-02) and become living documents: a PR that changes behaviour updates the spec.

中文：产品需求（`UNIVERSAL-COGNITIVE-MEMORY-PRD.md`，v1.0）与规格（`UNIVERSAL-COGNITIVE-MEMORY-SPEC.md`，v1.2）目前仍在仓库根目录。按 ADR-0006 迁到此处（M1-01、M1-02），作为活文档维护：改变行为的 PR 必须同步更新规格。

## Migration checklist / 迁移清单

- [ ] `git mv UNIVERSAL-COGNITIVE-MEMORY-SPEC.md docs/spec/SPEC.md` (M1-01)
- [ ] `git mv UNIVERSAL-COGNITIVE-MEMORY-PRD.md docs/spec/PRD.md` (M1-02)
- [ ] `git mv EPISTEMIC-LAYER-PROPOSAL.md` → ADR or `docs/reports/` (M1-12)
- [ ] Create `docs/spec/deviations.md` from the audit report, C1–C23 and R1–R12 (M1-03)
- [ ] Reword host-named passages to "host example" (ADR-0001)

## Provisions that stay in force / 继续有效的条款

EN:
- **SPEC §0.1 — Brain Only, Never Hands.** CogMem advises; the host executes. No task may add outbound execution of host actions.
- **SPEC §0.2 — the eight iron laws.** Mapped to tests in `AGENTS.md` A.5 (task M1-06).
- **SPEC §1.1 — locked technology stack.** Changing it needs an ADR.

中文：
- **SPEC §0.1 — Brain Only, Never Hands。** CogMem 只做顾问，执行由宿主负责；任何任务不得新增对宿主动作的外呼执行。
- **SPEC §0.2 — 八大铁律。** 在 `AGENTS.md` A.5 中映射到测试（M1-06）。
- **SPEC §1.1 — 锁定技术栈。** 变更须走 ADR。

## Known drift (as of 2026-12-20) / 已知漂移

| Item / 项 | SPEC / PRD / README says | Code reality / 代码实际 | Fix in |
|---|---|---|---|
| MCP library / MCP 库 | rmcp 0.1 | rmcp 3.12 | M1-01 |
| Migrations / 迁移 | 001 | 001–015 | M1-01 |
| REST routes / 路由数 | about 25 | about 117 | M1-04 |
| Test count / 测试数 | README: 151 | 455+ | M0-01 |
| Binary size / 体积 | PRD < 50 MB, later MiB | self-reported 47.9 MiB | M0-05 |
| Cold start / 冷启动 | PRD < 500 ms; SPEC §0.1 < 50 ms | about 105 ms (debug build, evaluation) | M0-05 |
| Workspace isolation / 工作区隔离 | "physical isolation" | logical `workspace_id` column; hooks default to `default` | M2-07 |
| Skill dry-run / 技能干跑 | regression replay | structural validation only | M2-05 |
| SSE event names / 事件名 | SPEC names | differ from code | M1-05 |
| Product focus / 产品主线 | enterprise guardrail (PRD) | developer cross-tool memory (most of the code) | M1-02 |

EN: The last row needs an owner decision recorded in PRD v1.1: which line is the v1 main line, and the boundary and deferral of the other. Until then ADR-0004 gives only the order of work. `[VERIFY]` (owner input pending)

中文：最后一行需负责人决定并记入 PRD v1.1：v1 主线是哪一条，另一条的边界与延后理由。在此之前 ADR-0004 只规定工作顺序。`[VERIFY]`（待负责人输入）

## Platform matrix (to be completed in M0-06) / 平台矩阵

| Target | Status |
|---|---|
| Linux (x86_64) | tests pass (455 at 2026-12-20); desktop shell needs GTK |
| Windows MSVC | `[VERIFY]` |
| Windows GNU | unsupported — breaks `fastembed` `[VERIFY]` |
| macOS | `[VERIFY]` |
