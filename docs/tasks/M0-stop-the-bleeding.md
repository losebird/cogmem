# M0 — Stop the bleeding / 止血

> Card format: see `docs/README.md` §4.4. English body + one-line Chinese summary. / 格式见 `docs/README.md` §4.4。

## M0-01 Land the documentation package / 落地文档包
- **Scope:** merge this package; move `SPEC-PRD-AUDIT-REPORT.md`, `VERIFICATION-REPORT.md`, `REAL-APP-REPORT.md`, `TEST-CASES.md`, `PARITY-PLAN.md` into `docs/reports/`; fix README stale numbers ("151 tests" → current count).
- **Out of scope:** rewriting SPEC/PRD (M1-01/M1-02).
- **Acceptance:** root has no report files; README test count matches `cargo test`; links resolve.
- **Tests:** none (docs link check arrives in M1-08).
- **Contract version:** —
- **Status:** done (reports moved to `docs/reports/`; README test counts updated; `EPISTEMIC-LAYER-PROPOSAL.md` stays at root until M1-12)
- 中文：合入文档包，报告移入 `docs/reports/`，修 README 过期数字。

## M0-02 Redact in `propose` and test every write entry / 修复 propose 脱敏并为全部写入口加架构测试
- **Scope:** make `handle_propose_memory` (`crates/cogmem-core/src/store/actor.rs`) redact before persistence; confirm MCP `memory_propose` (`crates/cogmem-server/src/mcp.rs`) shares the path; add the architecture test of ADR-0007 enumerating all write entries (observe, propose, ingest, chat, thread import, working-memory, CLI, parse-chain).
- **Out of scope:** new PII rules (M0-04).
- **Acceptance:** a proposal containing a phone number / key is stored redacted via REST, MCP and CLI; the architecture test fails when a new write entry skips redaction (demonstrated by a temporary negative case).
- **Tests:** `crates/cogmem-core/tests/` architecture test + server-level REST/MCP tests (names to be fixed in the PR).
- **Contract version:** v0.1 (this task is what makes the guarantee true).
- **Status:** todo
- 中文：修 `handle_propose_memory` 写前脱敏，并加覆盖全部写入口的架构测试。

## M0-03 Restore CI / 恢复 CI
- **Scope:** CI has been red since 2026-12-12: every job fails with 0 steps run, which the evaluation attributes to an account billing block, not to code (`[VERIFY]` in the Actions UI). Resolve billing/runner access first, then fix any real failures; required checks: build, `cargo test -p cogmem-core -p cogmem-server -p cogmem-cli`, `packages/ui-kit` build.
- **Out of scope:** adding new checks beyond those (M1-08).
- **Acceptance:** main branch CI green for 3 consecutive runs; branch protection requires it.
- **Tests:** CI itself.
- **Contract version:** —
- **Status:** todo
- 中文：CI 自 12-12 起所有 job 0 step 即失败，评估判断为账户 billing 阻断（需核实）；先解决 billing，再修真实失败，主分支连续 3 次绿。

## M0-04 Complete PII rules / 补全 PII 规则
- **Scope:** add rules for mainland phone numbers, ID card numbers (including trailing `X`), emails, bank card numbers with Luhn validation, cloud provider keys (AWS/Alibaba/Tencent/GCP and similar `[VERIFY]`).
- **Out of scope:** locale beyond the above; ML-based detection.
- **Acceptance:** each rule has positive and negative cases; Luhn-invalid digit strings are not masked; existing tests stay green.
- **Tests:** unit tests next to the redaction module.
- **Contract version:** v0.1
- **Status:** todo
- 中文：补手机号、身份证（含 X）、邮箱、Luhn 银行卡、云 Key，各有正反例。

## M0-05 Unify size and cold-start metrics / 统一体积与冷启动口径
- **Scope:** PRD says binary < 50 MB and cold start < 500 ms; SPEC says < 50 ms. Decide what each number measures (binary vs. with embeddings model; process start vs. first query), measure on a release build, write one definition into SPEC and PRD.
- **Out of scope:** optimisation work.
- **Acceptance:** one definition and one measured value (the self-reported 47.9 MiB only meets "<50 MB" in MiB, not in decimal MB) in `docs/spec/`; a script reproduces the measurement.
- **Tests:** measurement script in `scripts/`.
- **Contract version:** —
- **Status:** todo
- 中文：统一 PRD 与 SPEC 的体积/冷启动指标定义并实测。

## M0-06 MSVC platform matrix / msvc 平台矩阵
- **Scope:** document and CI-check Windows MSVC, Linux, macOS builds; record that `windows-gnu` breaks `fastembed` `[VERIFY]`; state Tauri desktop requirements (GTK on Linux).
- **Out of scope:** installers and signing (M4-03).
- **Acceptance:** a platform matrix table in `docs/spec/` and a CI job per supported target (desktop job may be build-only).
- **Tests:** CI jobs.
- **Contract version:** —
- **Status:** todo
- 中文：文档化并在 CI 中检查 Windows MSVC / Linux / macOS 构建。
