# ADR-0007: Redact on every write entry, enforced by an architecture test / 所有写入口脱敏，并以架构测试强制

- Status / 状态: Accepted
- Date / 日期: 2026-12-20
- Deciders / 决策人: project owner

## Context / 背景
EN: The 2026-12-20 evaluation found `handle_propose_memory` in `crates/cogmem-core/src/store/actor.rs` does not redact before write, violating Iron Law 1. The MCP path (`crates/cogmem-server/src/mcp.rs`) shares this code path. PII rules also lack phone numbers, ID cards (with `X`), emails, Luhn-valid bank cards and cloud keys. `[VERIFY]` (re-check at fix time)

中文：2026-12-20 评估发现 `crates/cogmem-core/src/store/actor.rs` 中的 `handle_propose_memory` 写入前不脱敏，违反铁律 1；MCP 路径（`crates/cogmem-server/src/mcp.rs`）共用该代码路径。PII 规则也缺手机号、身份证（含 `X`）、邮箱、通过 Luhn 校验的银行卡、云厂商 Key。`[VERIFY]`（修复时复核）

## Decision / 决定
EN:
1. Every function that writes text to the store passes through the single redaction entry point before persistence.
2. An architecture test enumerates all write entries (REST, MCP, CLI, ingest, parse-chain, actor handlers) and fails if one reaches the store without redaction.
3. The PII rule set is extended as listed above, with positive and negative tests per rule.

中文：
1. 所有把文本写入存储的函数，必须在持久化前经过唯一的脱敏入口。
2. 架构测试枚举全部写入口（REST、MCP、CLI、ingest、parse-chain、actor handler），任何未脱敏即到达存储的路径都使测试失败。
3. 按上述清单补全 PII 规则，每条规则有正反例测试。

## Consequences / 影响
EN: Tasks M0-02 (fix + architecture test) and M0-04 (rules). New write entries must register in the test.
中文：对应任务 M0-02（修复 + 架构测试）与 M0-04（规则）。新增写入口必须登记到该测试。

## Alternatives considered / 备选方案
EN: Redact at the store layer only — acceptable as defence in depth, but not a substitute for the test.
中文：仅在存储层脱敏——可作纵深防御，但不能替代该测试。

## Verification / 验证方式
`architecture::all_write_entries_redact` (name to be fixed in M0-02) `[VERIFY]`.
