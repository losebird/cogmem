# CogMem 验证地图

本目录是 CogMem 用户可见行为的**维护中的**验证来源。驱动应用前先读这个索引，再用对应的
功能文件作为配方。**一个证明只跑了某个便利入口，而地图里还列着别的功能时，这个证明不完整。**

## 基线前提

- 用隔离 `--home` 启动：`./target/release/cogmem.exe --home "$VHOME" --port 0`（见 SKILL.md 的 Launch）。
- `VHOME` 每次运行都新建，不共享状态，**绝不**用 `~/.cogmem`。
- 等就绪：stderr 出现 `cogmem listening` **且** `$VHOME/runtime.json` 落盘。
- 从 `runtime.json` 取 `port` 与 `auth_token`（admin 档，等同凭据，不回显）。
- 跑 `cogmem-cli --home "$VHOME" status`，确认 `pid` 与 `runtime.json` 一致——证明在驱动自己的实例。
- 写请求的 body 一律走文件（`--data-binary @file`），不内联中文。

## 驱动约定

- 每条配方从基线状态开始，除非其 Preconditions 另有说明。
- 命令与 flag 逐字照抄，不要改写。
- `workspace_id` 每条配方用自己的前缀（`ws-verify-*`），避免跨配方串味。
- 变更类配方跑完不要复原数据——`$VHOME` 整个会随 Cleanup 删除。
- 清理不删证据（`.verify-evidence/`）。

## 证明与跳过报告

- 捕获用户动作与结果两侧，不只贴最终响应。写路径要贴写入返回的 `id`/`seq`，再贴检索侧
  出现的同一 `ref_id`。
- API 证明含：命令、状态码、响应 body（令牌脱敏）。
- CLI 证明含：命令、stdout、stderr、退出码。
- 副作用证明含：只读的第二次视图（重开实例后仍可检索、文件已落盘、行已插入）。
- 门控决策如实记录。`gate.decision: skip_known` 对常规重复事件是**正确**行为，不是失败。
- 记录每次证据用的功能 ID 与入口。
- 走不通的路径要报告：贴出尝试的命令与未满足的前提。**不要**把跳过的入口当作经别的路径验证过了。

## 功能入口契约

每个功能文件以 H1 标题开头，一段描述用户可见行为，然后是且仅是这四个 H2：

1. `Sub-features` — 短 ID，每个行为一行。
2. `How to get to it (user POV)` — 列出全部用户入口。
3. `Driving it with curl + cogmem-cli` — 以 `Preconditions:` 开头，用带标签的 bullet 把
   每个用户动作配上确切命令与可观察结果。
4. `Gotchas` — 会浪费或作废一次验证运行的陷阱。

## 功能索引

| ID | 功能 | 文件 |
|---|---|---|
| MEM | 记忆写入与检索（RYOW、双门控） | [memory-capture.md](memory-capture.md) |
| ONT | 本体提案与批准 | [ontology-proposals.md](ontology-proposals.md) |
| PRE | 行动预检与 Impasse 仲裁 | [precheck-impasse.md](precheck-impasse.md) |
| CLI | 守护进程发现与降级召回 | [cli-runtime.md](cli-runtime.md) |
| UI | `/ui` 控制台 | [console-ui.md](console-ui.md) |

后四个文件尚未逐条实测跑通（本次只端到端验证了 MEM）。它们的配方取自源码里真实的请求
结构，但**第一次驱动某个未验证功能时，先确认它真的能跑通，再把结论写回本文件**。