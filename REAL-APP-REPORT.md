# 真实应用 + 全量测试报告（真实 home · 2026-12-10）

**对象**：真实在跑的 CogMem（daemon 63385、真实 home 真实数据），非隔离副本。UI + API 双面。
**授权边界**：真实 home 写已授权（observe 走专用测试流 redact 擦净；业务夹具[验证夹具]标记、接受留下）；真实 today.md 不覆盖。

## 结果汇总

| 轮次 | 结果 |
| :-- | :-- |
| 真实应用 API（real-app-test） | **18 PASS + 1 WARN**（WARN=observe→search 读侧用无意义 marker 搜派生 gist，测试设计缺陷；写侧 RYOW + 策略 RYOW 已证） |
| 全量 P1/P2/P3/P5（full-volume-test） | **9 PASS / 2 WARN / 1 SKIP** |
| KPI 万条压测 | search P95 **30.2ms** 客户端 / **5ms** 服务端 @10k；today.md 读 16.4ms |
| P4 控制台 UI | 主控制台真实 stats（10 记忆/1 关键词/0 结晶/1 wiki）+「已连接」；图谱面板真实图 **11 节点·0 边·0 社区** + 业务对象谱系/3D 投影 tab；快照全导航在位 |

**全量分项**：
- **P2 资料**：摄取 .md → 200（chunks/inserted/unit_ids，章节+表格保留）；文档列表 1 文档 ✓
- **P3 AI**：助手对话 → 200 真答 300 字（degraded=False）；技能目录 0；skill-match ✓；context-pack ✓
- **P5 系统**：只读端点 **18/19 → 200**（唯一非 200 = /v1/events，SSE 流）；MCP /mcp 挂载 ✓
- **P1 数据质量**：见下方真发现

## 真发现（数据质量，非测试 bug）

1. **知识图谱断连**：cognitive_edges 写入点只有 `lineage`(trace→unit)/`evolves`(unit→unit 取代)/`crystal`(结晶源)，**不存在 unit↔unit 语义关联边的构建器**；图视图白名单(lineage/evolves/crystal)且两端 active → 真实 21 条边全被排除（20 lineage 的 trace 不是节点、1 evolves 连到 removed）→ **0 边**。UI 图谱面板直接显示「11 节点·0 边·0 社区」。属设计缺口（关联边从未被生成），非数据损坏。→ **已修复，见下方修复记录**
2. ~~**蒸馏积压 50 条未消费**~~ → **改判：测量伪影，非产品 bug**（见修复记录·#2）
3. **知识库稀**：结晶需 3+ 独立来源互证（未触发→0）；wiki_topics=1。设计门槛 + 摄取不足。

## 修复记录（2026-12-10 第二轮）

### #1 图谱断连 → 已修复（associate 关联边）

- **实现**：新边家族 `associate`(kind=related)，unit↔unit 语义关联。信号 = 同会话蒸馏（origin 同 `thread://`）或 gist bigram Dice ≥ 0.35（与 evolves 同口径、低于 0.85 取代线）。`store/graph.rs` 新增 `link_unit`（写入时链接：surprise 门控学习路径 + 蒸馏裁决 accept/merge 路径，supersede 之后不留悬边）与 `link_associations`（全量幂等回填）；`GRAPH_EDGE_FAMILIES` 加 associate；`recompute` 作业先回填再聚类（UI「重算」按钮一键点亮历史图，报告新增 `linked` 字段）。redact commit 级联清理 associate 边（隐私优先，先于血缘边删除执行）。
- **验证**：单测 5 个新增（链接双信号/回填幂等/recompute 点亮/redact 级联/同会话裁决链接）全过；隔离 home 活体 9/9 PASS（`.verify-evidence/2026-12-10-assoc-graph-verify.json`，scripts/verify-assoc-graph.py）：observe×2 → 无需 recompute 即见 associate 边；redact commit → 边 3→1 无悬边；recompute 幂等。
- **真实 home**：新二进制重启 daemon 后 recompute → **11 节点 · 12 边（全 associate）· 3 社区**（2+5+2，与三个会话组完全一致；2 孤立节点如实未聚类）。
- **注意**：AppData 安装副本（cogmem.exe 2026-12-09）未含此修复，重新打包/安装后才生效；当前在跑 daemon 为仓库 release 构建。

## 第三轮（2026-12-10）：LLM Critic 蒸馏（issue #4 最后一块）

**背景**：「63 会话为何只有 11 条记忆」漏斗实测——78% 消息是 assistant/工具输出（不入蒸馏）、user 消息 40% 过短 27% 机器形态 32% 无标记词；词表方案对开集问题（"值不值得记"）本质失效。操作者决策：**语义判断取代词表**，高置信自动入库、低置信进裁决。

**实现**（词表降级为 fallback，Zero-LLM 铁律 8 不动）：
- `cognition/llm.rs`：`distill_prompt`/`parse_distill`/`judge_distill`（reflex 模型批量判定，与 critique/rerank 同构：纯函数可单测、超时 fail-soft、token 计量）
- `distill_queue.rs`：`judgeable_messages`（与词表路径同过滤口径）、`ingest_verdicts`（候选落档 + 判定留痕 + **confidence ≥ 0.9 复用 decide(accept) 自动入库**：RYOW/去重/关联边链接）、`requeue_done`（再蒸馏）
- 迁移 008：`distill_judgments` 判定留痕表（judge/model/reason，审计）；候选列表增 judge 字段
- 编排（`distill.rs::llm_process_next` + worker）：一项一策——显式单条仅该项走词表；无可判消息空判定置 done；**仅 LLM 本身不可用才整批回落词表**（首版把"无可判消息"误当不可用，导致首轮大量回落，已修）
- 新增 `POST /v1/distill/requeue`（admin，done→queued 限量）

**测试**：新增 5 用例（parse 容错/越界/机器形态 gist、judgeable 口径、自动入库+留裁决+去重+skipped+requeue），core 158 + golden 24 + server 全量绿。

**真实 home 推广**（63 线程 = 50 requeue + 13 补覆盖缺口，全部 mode=llm 零回落）：
- LLM 候选 55：**27 自动入库**（≥0.9）+ 28 进人工裁决（pending，含跨会话同主题近重复——分诊 merge/reject 是设计内流程）
- **记忆 11 → 38**；图谱 38 节点 · 144 边（全 associate）· 5 社区；RYOW 即验（q=OSSIE 命中新记忆）
- token 消耗 24,201（本地网关 127.0.0.1:18500）；worker 让路口径正常（前台活跃时队列保持 queued）

### #2 蒸馏"积压 50" → 改判为测量伪影

复核真相源：队列 50 条**全部 done**（2026-12-08 17:21–17:25 由 3s tick 蒸馏 worker 消费完毕，queued=0/failed=0）；10 个候选**全部 accepted**（2026-12-09 裁决）。"积压"是 full-volume-test 把 items 列表（最近 200 项、含全部状态）当积压计数所致。`sleep/run` 不消费队列是设计（消费归 3s worker + 手动「立即处理」），非缺陷。已修 `scripts/full-volume-test.py`：积压口径改用 `counts.queued` 权威计数。"记忆少"的正解 = 双门控抗噪（设计）：1388 traces/4005 messages → 10 条高价值记忆。

## 真实 home 留下物（已授权）

- canonical_entities：[验证夹具]鹅厂科技/腾讯科技（跨系统 xref）
- world_actions：采购付款单.realtest_approve_payment（critical）
- world_policies：[验证夹具]禁止跳过特批过审（company deny 生效）
- 待审项：1 提案（workspace 放宽，批准被 403 拒后 pending）+ 1 中断卡片（precheck impasse）
- observe 测试流：已 redact 擦净（tombstone）

## 遗留 / 待办

- **P4 逐面板**：click-by-text 选择器不稳定，仅 2 面板视觉验证 + 全导航在位 + 已连接；数据层已由 P5 端点覆盖

## 已完成收尾（2026-12-10）

- **token 轮换** ✓：三档 token 全部重新生成；旧 daemon 按 pid 停、新 daemon 起（port 53292）；新 token 200 / 旧 token 401 验证通过；桌面客户端已重启重连
- **待审项清理** ✓：workspace 放宽提案已 reject、precheck impasse 已 resolve；pending-all=0、digest pending=0
- **脚本提交** ✓：real-app-test.py / full-volume-test.py / 本报告 / .gitignore 已入库