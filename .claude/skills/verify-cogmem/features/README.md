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

| ID | 功能 | 文件 | 实测状态 |
|---|---|---|---|
| MEM | 记忆写入与检索（RYOW、双门控） | [memory-capture.md](memory-capture.md) | 已跑通（含持久性；2026-12-13 复测脱敏/索引覆盖/溯源，增补 MEM-9 文档章节树；2026-12-14 增补 MEM-10 链签名推导） |
| ONT | 本体提案与批准 | [ontology-proposals.md](ontology-proposals.md) | 已跑通（2026-12-13 增补 ONT-7 受控刷新；ONT-5 非空推导闭环并修复契约断裂） |
| PRE | 行动预检与 Impasse 仲裁 | [precheck-impasse.md](precheck-impasse.md) | 已跑通（PRE-1~7） |
| CLI | 守护进程发现与降级召回 | [cli-runtime.md](cli-runtime.md) | 已跑通（含降级；2026-12-13 增补 CLI-5 llm-setup 含错误路径；2026-12-14 增补 CLI-6 watcher 持久化） |
| UI | `/ui` 控制台 | [console-ui.md](console-ui.md) | 已跑通（外壳 + 带令牌数据渲染 + B/C 批治理面，CDP 方法） |
| SL | 睡眠巩固（晨报口径 / wiki 日刷 / 晋升质量门 / LLM 综合） | [sleep-consolidation.md](sleep-consolidation.md) | 已跑通（2026-12-14 A 批 #1/#9 + E 批 SL-3/SL-4） |

全部五个功能于 2026-12-07 在隔离 `--home` 上实测，证据见
`.verify-evidence/2026-12-07-observe-ryow.md` 与
`.verify-evidence/2026-12-07-ont-pre-cli-ui.md`。
MEM 于 2026-12-13 复测：当日修复的检索/脱敏缺陷落地为三条新可观察行为——
MEM-7 索引覆盖、MEM-8 命中溯源、MEM-4 扩展结构化脱敏，证据见
`.verify-evidence/2026-12-13-mem-redaction-index-provenance.md`；
对应不变量另有常设回归防线 `crates/cogmem-core/tests/behavioral_retrievability.rs`。
2026-12-14 B/C/D 批与 A 批换装的验证产物归档于
`.verify-evidence/2026-12-14-batch-bcd/`（截图、脚本副本、断言清单；令牌不入证据）。
同日 C22/R9 缺口清零波增补 ONT-7（账号切换受控刷新）与 MEM-9（docx/pptx
章节树），配方在隔离实例实测，证据见 `.verify-evidence/2026-12-13-c22-r9.md`。

**2026-12-13 地图清零**：原「仍未覆盖」三项（ONT-5 非空推导、UI 带令牌
数据渲染、CLI-5 llm-setup）全部实测闭环，证据见
`.verify-evidence/2026-12-13-ont5-cli5-ui5.md`；ONT-5 验证过程中发现并修复
link 提案生产/消费契约断裂（payload 缺 from_field/to_field，批准 400）。
五个功能文件现无已知未测子项——UI 结构随波次演进，断言前先 dump DOM 看现状。

**清理纪律（血泪）**：绝不用 `taskkill //IM cogmem.exe` 按进程名清理。宿主会话挂载的
`cogmem.exe --mcp` 就是这么被误杀的——它不监听端口、不写 `runtime.json`，按名字清理
会连带打死宿主正在用的 MCP 会话。只杀本次启动、记在 `runtime.json` 里的 pid。