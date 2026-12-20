# M4 — Release and dependability / 发布与可依赖性

## M4-01 Version compatibility policy / 版本兼容策略
- **Scope:** implement and test the contract versioning rules (contract §1): deprecation headers, `/v1/version` or equivalent reporting contract version `[VERIFY]`, changelog per release.
- **Acceptance:** a client can read the server's contract version; deprecated endpoints emit a warning.
- **Status:** todo
- 中文：落实契约版本规则，服务端可报告契约版本。

## M4-02 Migration and rollback rehearsal / 迁移回滚演练
- **Scope:** rehearse upgrade and "restore backup" downgrade across the last N versions on populated data; document the runbook (ADR-0009).
- **Acceptance:** rehearsal script in CI or release checklist; runbook in `docs/`.
- **Status:** todo
- 中文：在带数据的库上演练升级与回滚。

## M4-03 Signed updates / 签名更新
- **Scope:** signed release artifacts and, for the desktop shell, signed updater payloads `[VERIFY]`.
- **Acceptance:** unsigned artifacts are rejected by the updater.
- **Status:** todo
- 中文：发布物与桌面更新包签名。

## M4-04 Multi-account home model / 多账号 home 模型
- **Scope:** define how multiple OS users or accounts get separate `COGMEM_HOME` data, tokens and ports; no cross-account reads.
- **Acceptance:** two accounts on one machine are isolated (tested).
- **Status:** todo
- 中文：多账号各自独立的 home、令牌、端口。

## M4-05 External-user documentation / 外部用户文档
- **Scope:** install, quickstart, token tiers, integration guide (derived from contract), SDK reference, FAQ, upgrade guide.
- **Acceptance:** a new user completes quickstart following only the docs (reviewed by someone who did not write them).
- **Status:** todo
- 中文：安装、快速上手、令牌、集成、SDK、升级文档。
