# AGENTS.md

> Bilingual / 中英双语。**English is normative; 中文 is a faithful translation. If they differ, English wins and the Chinese must be fixed in the same commit.**
> 英文为准，中文为对照译文；两者不一致时以英文为准，并须在同一次提交中修正中文。

## Part A — Project-specific instructions / 项目专属约定

### A.1 What this project is / 项目定位

**EN.** CogMem is a **general-purpose memory substrate for AI agents** (memory, light ontology, guardrail advisor). It is **not** bound to any single application. Applications integrate **only** through the public REST / MCP surface described in `docs/contract/`. The core boundary law stays: *Brain Only, Never Hands* — CogMem advises; the host executes.

**中文.** CogMem 是**面向 AI agent 的通用记忆底座**（记忆、轻量本体、护栏顾问），**不绑定任何单一应用**。应用**只能**通过 `docs/contract/` 中描述的公开 REST / MCP 接口接入。核心边界铁律不变：*Brain Only, Never Hands*——CogMem 只做顾问，执行由宿主负责。

### A.2 Read before you start / 开工前先读（按顺序）

1. This file / 本文件
2. `docs/README.md` — index and which document is authoritative / 文档索引与权威来源
3. Relevant ADRs in `docs/adr/` / 相关 ADR
4. The task card in `docs/tasks/` you were assigned / 分配给你的任务卡
5. `docs/contract/integration.md` if you touch any public endpoint, MCP tool, event or schema / 涉及公开接口时读契约

Do **not** use `docs/reports/*` as a specification. Reports are dated baselines. / `docs/reports/*` 是带日期的基线，不是规格。

### A.3 Build and test / 构建与测试

```bash
cargo build --release
cargo test -p cogmem-core -p cogmem-server -p cogmem-cli      # baseline at 2026-12-20: 455 passed, 0 failed (Linux)
cd packages/ui-kit && npm install && npm run build            # rebuild before cargo build when the console changes
python adapters/selftest_mcp.py                               # MCP self-check
```

- `apps/desktop` (Tauri) needs GTK on Linux and is not part of the baseline above. / `apps/desktop` 在 Linux 需 GTK，不在上述基线内。
- Windows: use the MSVC target; the `windows-gnu` target breaks `fastembed`. [VERIFY] / Windows 用 MSVC 目标。
- Data dir: `~/.cogmem` (override with `COGMEM_HOME`). Use a temp `COGMEM_HOME` in tests and live checks. / 测试与活体验证务必使用临时 `COGMEM_HOME`。

### A.4 Module map / 模块地图

| Path | Responsibility / 职责 |
|---|---|
| `crates/cogmem-core` | Truth store (`store/`, incl. `actor.rs` single-writer), memory, cognition (precheck, arbiter, distill), ontology, embedding, config / 真相源、记忆、认知、本体、嵌入、配置 |
| `crates/cogmem-server` | axum REST + SSE + MCP (`routes.rs`, `mcp.rs`, `memories.rs`, `redline.rs`, `digest.rs`, `distill.rs`, `graph.rs`, `auth.rs`, …) / REST、SSE、MCP 服务 |
| `crates/cogmem-cli` | CLI (`status`, `recall`, `search`, `propose`, `ingest`, `parse-chain`, `llm-setup`) / 命令行 |
| `crates/cogmem-parse-chain` | Document parsing chain / 文档解析链 |
| `packages/ui-kit` | React console, embedded via `rust-embed` / 内嵌控制台 |
| `apps/desktop` | Tauri shell / 桌面壳 |
| `adapters/` | Host adapters (scripts today; see roadmap M3.5-04) / 宿主适配器 |
| `migrations/` | SQLite migrations `001`–`015` / 数据库迁移 |

### A.5 Iron laws and their tests / 八大铁律与对应测试

The full text lives in the SPEC §0.2. Every law **must** map to at least one named automated test. The mapping column is currently empty; filling it is task `M1-06`. Until then, treat a change that could affect a law as **stop-and-ask**.

铁律全文见 SPEC §0.2。每条铁律**必须**对应至少一个具名自动化测试；目前对照列为空，补齐见任务 `M1-06`。在此之前，任何可能影响铁律的改动都按“必须停下来问人”处理。

| # | Law (short) / 铁律（简） | Enforcing test(s) / 对应测试 |
|---|---|---|
| 1 | Bounded, atomic, erasable event source; pre-write redaction; cascade tombstone / 有界原子可擦除事件源，写前脱敏 | TBD (M0-02, M1-06) |
| 2 | Triple persistence: episodic decays, semantic never time-forgotten (only `EVOLVES`/superseded), procedural tracks deps / 三重记忆持久性 | TBD |
| 3 | Surprise + Novelty dual gate / 双门控编码 | TBD |
| 4 | Independent arbiter, `max_probe_hops = 2`, strict `skill_match` / 独立仲裁与严格技能匹配 | TBD |
| 5 | Monotonic restrictiveness of policies; no `eval`; `compileChecked` / 策略单调严格合并 | TBD |
| 6 | Read-your-own-writes barrier / RYOW 同步屏障 | TBD |
| 7 | Loopback CSRF protection and capability tiers (`read_only` < `agent_standard` < `admin`) / 回环防 CSRF 与能力分级 | TBD |
| 8 | Credential isolation; Zero-LLM graceful degradation / 凭据隔离与零 LLM 降级 | TBD |

### A.6 Non-negotiable rules / 不可协商的规则

1. **Every write path redacts before persisting** (observe, propose, ingest, chat, thread import, working-memory). A new write path without an automated redaction test is a defect. / **所有写入口落库前必须脱敏**；新增写入口没有脱敏自动化测试即缺陷。
2. **No application-specific names** (hosts, products, internal projects) in `crates/`, `docs/spec/`, `docs/contract/` normative text, or API names. They may appear only in the *Consumer examples* section of the contract and in `tests/consumer-contract/`. / 核心代码、规格、契约正文与 API 命名中**不得出现具体应用名**；只允许出现在契约的“消费者示例”与 `tests/consumer-contract/`。
3. **Public surface changes go through the contract**: update OpenAPI / MCP schema, bump the contract version, add or update a contract test, and write a changelog entry in the same commit. / **公开接口变更必须走契约流程**：同一次提交内更新 OpenAPI / MCP schema、契约版本、契约测试和变更日志。
4. **Store summaries, never external raw business content.** External originals are referenced via `sourceRef` (see ADR-0003). / 外部业务原文不入库，只存摘要并通过 `sourceRef` 引用。
5. **Locked stack** (SPEC §1.1) cannot be replaced silently. Propose an ADR first. / 锁定技术栈不得擅自替换，先写 ADR。
6. **No secrets** in code, tests, fixtures, logs or docs. / 代码、测试、夹具、日志、文档中不得出现密钥。

### A.7 Definition of done / 完成标准

A change is done only when **all** hold / 以下全部满足才算完成：

- [ ] `cargo test -p cogmem-core -p cogmem-server -p cogmem-cli` passes; new behavior has tests. / 测试通过，新行为有测试
- [ ] CI is green (see `M0-03`). / CI 为绿
- [ ] Docs updated in the same commit: spec, contract, task card status, and an ADR if a decision was made. / 同次提交更新文档，有决策则写 ADR
- [ ] No unmarked assumptions: anything unverified carries `[VERIFY]` (see `docs/README.md`). / 未验证的推断都标 `[VERIFY]`
- [ ] Iron-law impact stated in the PR description. / PR 描述写明对铁律的影响

### A.8 Stop and ask a human / 必须停下来问人的情形

- Any change to an iron law, or a decision that needs an ADR with status *Proposed*. / 触及铁律，或需要状态为 *Proposed* 的 ADR
- Schema migration before the migration policy (`M1-07`) is accepted. / 迁移策略定稿前的 schema 迁移
- A breaking change to a public endpoint or MCP tool. / 公开接口的破坏性变更
- A `[VERIFY]` item you cannot verify from code or a live run. / 无法通过代码或活体运行验证的 `[VERIFY]` 项
- Work that needs host-specific code inside CogMem. / 需要在 CogMem 内写宿主专用代码
- Task cards that conflict with each other or with an ADR. / 任务卡之间或与 ADR 冲突

---

## Part B — General behavioral guidelines / 通用行为准则

Spend time on thinking; you do not need to use the commentary channel to report progress to me.

Behavioral guidelines to reduce common LLM coding mistakes. Merge with project-specific instructions as needed.

**Tradeoff:** These guidelines bias toward caution over speed. For trivial tasks, use judgment.

## 1. Think Before Coding

**Don't assume. Don't hide confusion. Surface tradeoffs.**

Before implementing:
- State your assumptions explicitly. If uncertain, ask.
- If multiple interpretations exist, present them - don't pick silently.
- If a simpler approach exists, say so. Push back when warranted.
- If something is unclear, stop. Name what's confusing. Ask.

## 2. Simplicity First

**Minimum code that solves the problem. Nothing speculative.**

- No features beyond what was asked.
- No abstractions for single-use code.
- No "flexibility" or "configurability" that wasn't requested.
- No error handling for impossible scenarios.
- If you write 200 lines and it could be 50, rewrite it.

Ask yourself: "Would a senior engineer say this is overcomplicated?" If yes, simplify.

## 3. Surgical Changes

**Touch only what you must. Clean up only your own mess.**

When editing existing code:
- Don't "improve" adjacent code, comments, or formatting.
- Don't refactor things that aren't broken.
- Match existing style, even if you'd do it differently.
- If you notice unrelated dead code, mention it - don't delete it.

When your changes create orphans:
- Remove imports/variables/functions that YOUR changes made unused.
- Don't remove pre-existing dead code unless asked.

The test: Every changed line should trace directly to the user's request.

## 4. Goal-Driven Execution

**Define success criteria. Loop until verified.**

Transform tasks into verifiable goals:
- "Add validation" → "Write tests for invalid inputs, then make them pass"
- "Fix the bug" → "Write a test that reproduces it, then make it pass"
- "Refactor X" → "Ensure tests pass before and after"

For multi-step tasks, state a brief plan:
```
1. [Step] → verify: [check]
2. [Step] → verify: [check]
3. [Step] → verify: [check]
```

Strong success criteria let you loop independently. Weak criteria ("make it work") require constant clarification.

---

**These guidelines are working if:** fewer unnecessary changes in diffs, fewer rewrites due to overcomplication, and clarifying questions come before implementation rather than after mistakes.