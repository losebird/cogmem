# ADR-0002: Applications integrate only via public REST/MCP; contract first / 应用仅经公开 REST/MCP 接入，契约先行

- Status / 状态: Accepted
- Date / 日期: 2026-12-20
- Deciders / 决策人: project owner

## Context / 背景
EN: Hosts need stable surfaces and version guarantees. Today the REST surface (about 117 routes) far exceeds the SPEC's about 25, and there is no declared list of what is stable.

中文：宿主需要稳定的接口与版本保证。目前 REST 路由约 117 条，远多于 SPEC 的约 25 条，也没有声明哪些是稳定的。

## Decision / 决定
EN:
1. Hosts use only the REST/MCP surface listed in `docs/contract/integration.md`. No direct DB access, no internal crates.
2. Any change to a listed endpoint, MCP tool, SSE event, or schema field **starts** with a contract edit and a version bump, then code.
3. Capabilities are versioned (`v0.x`). A host states the minimum contract version it needs; CogMem does not ship a breaking change without a deprecation window.
4. Consumer-contract tests under `tests/consumer-contract/` run in CogMem's CI and pin the promised behaviour.

中文：
1. 宿主只使用 `docs/contract/integration.md` 列出的 REST/MCP 接口；不得直连数据库，不得依赖内部 crate。
2. 对已列出的接口、MCP 工具、SSE 事件、schema 字段的任何变更，**先**改契约并升版本，再改代码。
3. 能力带版本（`v0.x`）。宿主声明所需最低契约版本；CogMem 不得在无弃用窗口的情况下发布破坏性变更。
4. `tests/consumer-contract/` 下的消费者契约测试在 CogMem CI 中运行，固定承诺的行为。

## Consequences / 影响
EN: Requires an OpenAPI document (M1-04) and a stable/experimental split.
中文：需要 OpenAPI 文档（M1-04）以及稳定/实验接口的划分。

## Alternatives considered / 备选方案
EN: Informal compatibility — rejected: no way to know what breaks hosts.
中文：非正式兼容——否决：无法知道什么会破坏宿主。

## Verification / 验证方式
Consumer-contract tests; PR checklist item "public surface changed → contract changed". / 消费者契约测试；PR 清单项。
