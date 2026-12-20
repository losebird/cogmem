# ADR-0009: Migration strategy (pragma guard, rollback) / 迁移策略（pragma 守卫、回滚）

- Status / 状态: **Proposed** — must be finalised before the next schema change / 下一次 schema 变更前必须定稿
- Date / 日期: 2026-12-20
- Deciders / 决策人: project owner (pending)

## Context / 背景
EN: Migrations 001–015 exist. M3 and M3.5 add tables and columns (sourceRef, precedents, decisions, identities, validity). The evaluation flagged a missing story for pragma guards (idempotent re-run), failure mid-migration, and downgrade. `[VERIFY]`

中文：现有迁移 001–015。M3 与 M3.5 将新增表和列（sourceRef、先例、决策、身份、有效期）。评估指出缺少 pragma 守卫（可重复执行）、迁移中途失败、降级的方案。`[VERIFY]`

## Proposal / 提案
EN:
1. Before applying, copy the DB file to `<db>.bak-<version>`; on failure restore it automatically.
2. Each migration is idempotent or guarded by `PRAGMA user_version`.
3. No destructive column drops within a minor contract version.
4. A downgrade is "restore the backup", documented and rehearsed (task M4-02).
5. A migration test runs 001→latest on a fixture DB with data, and asserts row counts and recall results.

中文：
1. 应用迁移前复制数据库为 `<db>.bak-<version>`；失败时自动还原。
2. 每个迁移可重复执行，或由 `PRAGMA user_version` 守卫。
3. 契约小版本内不得删除列。
4. 降级即「还原备份」，需成文并演练（M4-02）。
5. 迁移测试：在带数据的 fixture 库上从 001 迁到最新，断言行数与召回结果。

## Consequences / 影响
EN: Tasks M1-07 (finalise) and M4-02 (rehearsal). No schema-changing task in M3/M3.5 may start before this is Accepted.
中文：任务 M1-07（定稿）与 M4-02（演练）。本 ADR 接受前，M3/M3.5 中任何改 schema 的任务不得开工。
