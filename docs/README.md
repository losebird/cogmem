# CogMem Documentation Index / CogMem 文档索引

> **English is normative; 中文 is a faithful translation.** If they differ, English wins and the Chinese must be fixed in the same commit.
> 英文为准，中文为对照译文；不一致时以英文为准，并须在同一次提交中修正。

## 1. Authority order / 权威来源顺序

| Rank | Document | Role / 作用 |
|---|---|---|
| 1 | `AGENTS.md` | Rules for every contributor and agent / 所有贡献者与 agent 的规则 |
| 2 | `docs/adr/*` | Decisions. An accepted ADR overrides older prose / 决策；已接受的 ADR 优先于旧文字 |
| 3 | `docs/contract/integration.md` | Public surface and versions hosts may rely on / 宿主可依赖的公开接口与版本 |
| 4 | `docs/spec/*` (living SPEC/PRD; migration pending, see `docs/spec/README.md`) | Behaviour and product scope / 行为与产品范围 |
| 5 | `docs/roadmap.md` + `docs/tasks/*` | What we do next, in what order / 下一步做什么、顺序 |
| 6 | `docs/reports/*` | Dated baselines. **Never a specification** / 带日期的基线，**不是规格** |

Notion pages (roadmap, contract, evaluation) were drafts. **The repository is the source of truth** once these files are merged. / Notion 页面只是草稿，文件合入后**以仓库为准**。

## 2. Reading order / 阅读顺序

`AGENTS.md` → `docs/README.md` → relevant ADRs → your task card → contract (if you touch a public endpoint, MCP tool, event or schema).

## 3. Layout / 目录

```
AGENTS.md
docs/
  README.md            this file
  roadmap.md           milestones M0–M4 (incl. M3.5) and status
  adr/                 one decision per file, numbered
  tasks/               task cards, one file per milestone
  contract/            integration.md — host-facing contract
  spec/                living SPEC / PRD (see spec/README.md)
  reports/             dated audits and verification reports
```

## 4. Conventions / 约定

### 4.1 `[VERIFY]` marker / `[VERIFY]` 标记

Any statement that is inferred, remembered or not checked against code or a primary source **must** carry `[VERIFY]`. Remove the marker only in the same commit that adds the evidence (test name, file path, or link). Unmarked statements are claims that were checked.
凡推断、记忆所得或未对照代码/一手来源核对的陈述，**必须**标 `[VERIFY]`；只有在同一次提交补上证据（测试名、文件路径、链接）时才能移除。未标记的陈述视为已核对。

### 4.2 Bilingual rule / 双语规则

- ADR, README, contract, roadmap: full EN + 中文, paired per paragraph or section. / 整篇双语。
- Task cards: English body plus a one-line Chinese summary (`中文：…`). / 任务卡：英文正文 + 一行中文摘要。
- Code, identifiers, endpoints, test names stay in English. / 代码、标识符、接口、测试名保持英文。

### 4.3 ADR rules / ADR 规则

- Copy `docs/adr/0000-template.md`. Statuses: `Proposed` → `Accepted` → (`Superseded by ADR-NNNN`). / 复制模板；状态流转如上。
- Never edit an accepted ADR's decision; supersede it with a new ADR. / 不改已接受 ADR 的决定，用新 ADR 取代。
- A `Proposed` ADR needs a human decision; agents must not implement it. / `Proposed` 需人工拍板，agent 不得先行实现。

### 4.4 Task card format / 任务卡格式

Each card in `docs/tasks/` has: **ID**, **Scope**, **Out of scope**, **Acceptance**, **Tests** (where they live), **Contract version** (prerequisite, if any), **Status** (`todo` / `doing` / `done` / `blocked`).

### 4.5 Definition of done / 完成标准

A task is done only when: acceptance items hold; tests named in the card exist and pass; no application name appears in core or spec text (ADR-0001); any public-surface change is reflected in `docs/contract/integration.md` in the same PR; `cargo test -p cogmem-core -p cogmem-server -p cogmem-cli` is green; CI is green.
任务完成需同时满足：验收项成立；卡中所列测试存在且通过；核心与规格正文不出现应用名（ADR-0001）；公开接口变更同步更新契约；测试与 CI 全绿。

## 5. ADR index / ADR 索引

| ADR | Title | Status |
|---|---|---|
| 0001 | General-purpose substrate, bound to no application / 通用底座，不绑定应用 | Accepted |
| 0002 | Applications integrate only via public REST/MCP; contract first / 仅经公开接口接入，契约先行 | Accepted |
| 0003 | External business content: summary + sourceRef only / 外部业务内容只存摘要 + sourceRef | Accepted |
| 0004 | Roadmap priority: external-user closed loop first / 路线图优先级：外部用户闭环优先 | Accepted |
| 0005 | Precedent / decision / reasoning as general capabilities / 先例、决策、推理为通用能力 | Accepted |
| 0006 | Specs live with code; audit report is a baseline / 规格随代码走，审计报告为基线 | Accepted |
| 0007 | Redact on every write entry + architecture test / 所有写入口脱敏 + 架构测试 | Accepted |
| 0008 | Validity windows / TTL vs. Iron Law 2 / 有效窗口与铁律 2 | **Proposed** |
| 0009 | Migration strategy (pragma guard, rollback) / 迁移策略 | **Proposed** |

## 6. Open items needing a human / 待人工决定

- The 2–3 most urgent needs of existing external users (reorders M2 / M3 / M3.5). / 现有外部用户最急的 2–3 项需求（用于重排 M2/M3/M3.5）。
- ADR-0008, ADR-0009.
