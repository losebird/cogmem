# ADR-0003: External business content is stored as summary + sourceRef only / 外部业务内容只存摘要 + sourceRef

- Status / 状态: Accepted
- Date / 日期: 2026-12-20
- Deciders / 决策人: project owner

## Context / 背景
EN: Hosts hold business records (documents, tasks, messages). Copying originals into CogMem enlarges the privacy surface and duplicates truth.

中文：宿主持有业务记录（文档、任务、消息）。把原文复制进 CogMem 会扩大隐私面并造成真相重复。

## Decision / 决定
EN:
1. For content owned by a host, CogMem stores a redacted **summary** and a **sourceRef** `{scheme, id, label, uri}`.
2. CogMem **stores and echoes** `sourceRef`. It never parses it, never fetches the original, never follows `uri`.
3. Reading the original back is the caller's job (the host resolves `scheme:id`).
4. `scheme` is an opaque string namespace chosen by the host; CogMem imposes no registry.

中文：
1. 对宿主拥有的内容，CogMem 只存脱敏后的**摘要**与 **sourceRef** `{scheme, id, label, uri}`。
2. CogMem 只**存储并回显** `sourceRef`；不解析、不拉取原文、不跟随 `uri`。
3. 回读原文由调用方负责（宿主解析 `scheme:id`）。
4. `scheme` 是宿主自定的不透明命名空间，CogMem 不设注册表。

## Consequences / 影响
EN: Schema field for sourceRef on memory/precedent/decision records (task M3-04); redaction still applies to the summary and `label`.
中文：记忆/先例/决策记录需增加 sourceRef 字段（M3-04）；摘要与 `label` 仍须脱敏。

## Alternatives considered / 备选方案
EN: Store originals with encryption — rejected: larger blast radius, still duplicates truth.
中文：加密存原文——否决：爆炸半径更大，仍重复真相。

## Verification / 验证方式
Tests: sourceRef round-trips unchanged; no network or filesystem access when `uri` is present. / 测试：sourceRef 原样往返；存在 `uri` 时无网络与文件访问。
