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

1. **知识图谱断连**：cognitive_edges 写入点只有 `lineage`(trace→unit)/`evolves`(unit→unit 取代)/`crystal`(结晶源)，**不存在 unit↔unit 语义关联边的构建器**；图视图白名单(lineage/evolves/crystal)且两端 active → 真实 21 条边全被排除（20 lineage 的 trace 不是节点、1 evolves 连到 removed）→ **0 边**。UI 图谱面板直接显示「11 节点·0 边·0 社区」。属设计缺口（关联边从未被生成），非数据损坏。
2. **蒸馏积压 50 条未消费**：`sleep/run` 只做巩固（brief/crystals/skills/decay），**不消费 distill_queue**；积压要靠 distill consume→candidates→approve 独立管道。"记忆少"= 双门控抗噪（设计）+ 蒸馏积压（可跑）。
3. **知识库稀**：结晶需 3+ 独立来源互证（未触发→0）；wiki_topics=1。设计门槛 + 摄取不足。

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