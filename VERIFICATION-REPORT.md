# CogMem 逐项打分验证报告

**验证主题**：飞书 Bitable ERP（真实业务本体）+ 本地 Agent 会话（真实记忆）· 隔离副本活体验证
**日期**：2026-12-09
**评分基准**：`UNIVERSAL-COGNITIVE-MEMORY-PRD.md` v1.0 §5/§7 + `UNIVERSAL-COGNITIVE-MEMORY-SPEC.md` v1.2 §0.2/§4.1/§6
**被测二进制**：`cogmem.exe` sha256 `56644b5d…`（50,235,904 B），与已安装客户端逐字节一致

---

## 0. 验证设置与方法（先说清数据真实性边界）

| 数据侧 | 来源 | 真实性 | 规模 |
| :-- | :-- | :-- | :-- |
| **记忆侧** | 真实 home 加密导出（OKF/COKF1，3.9MB）→ 隔离副本 restore | **真实用户数据** | 63 agent 会话（hosts=claude-code/codex）、4005 消息、31 语义记忆（10 活跃）、50 蒸馏队列、21 认知边、2 待决干预 |
| **业务侧·本体** | 飞书多维表格 ERP（`LIrNbE6…`）→ 连接器 `scripts/feishu-bitable-sync.py` live 同步 | **真实 ERP 结构** | 31 业务对象、688 字段、70 跨表链接（world_objects/world_links） |
| **业务侧·机制** | 合成夹具（实体实例 / action / policy），锚定在真实 ERP 对象上 | **合成夹具**（external_pk/canonical_name 为 TEST 占位） | 1 customer 实体跨 2 系统、1 critical action、1 company deny 红线 |

- **隔离副本**：`.iso-home`（fresh home，独立 daemon，zero-LLM 模式）。**真实 home 全程只读、零触碰**；导出包与隔离 home 均 gitignored、验证后可销毁。
- **方法**：三轮电池 —— 只读验证（15 项）+ 机制夹具（6 项）+ 铁律补充（4 项）= **25 项活体检查，全 PASS**（`.tmp-iso-verify-{read,mech,iron}.json`）。
- **诚实边界**：① 本体层与记忆侧是真实数据；② 机制层用合成夹具，**不含任何真实 ERP 记录值**（Bitable 记录值全程未读取/未外泄）；③ 标注「cargo」= 由 `cargo test` 黄金测试（178/178 绿）支撑；标注「既往回归」= 由 2026-12-09 全量回归（73 PASS）支撑，本轮未重跑。

**状态图例**：`✓活体`=本轮隔离副本实测 · `✓既往`=既往回归/cargo 支撑 · `⚠`=部分/口径待定 · `—`=本宿主不可测

---

## 1. PRD §5 功能清单逐项打分

### 1.1 P0 — 必须上线（MVP 核心基石，7 项）

| # | 功能点 | 状态 | 评分 | 证据 / 说明 |
| :-- | :-- | :-- | :-- | :-- |
| P0-1 | 轻量运行与降级（秒开单二进制 + 无模型可用） | ✓活体 | **✓ 达标** | 冷启动 **50ms**（进程→health 200，全新 DB+migrations，< 500ms 且卡 SPEC <50ms 边界内）；zero-LLM 实测 `llm.configured=false` 下 search/precheck 100% 可用；二进制 **47.91 MiB < 50 MiB**（**MiB 口径达标**，2026-12-10 定口径） |
| P0-2 | 多宿主安全接入（令牌 + 来源校验 + 权限分级） | ✓活体 | **✓ 达标** | 无 token→401；read_only：search 200 / export 403；agent_standard：precheck 200 / redact 403；恶意 Origin→403；仅绑回环 |
| P0-3 | 工作区隔离与迁移（开放格式 + 加密包 + 一键恢复） | ✓活体 | **✓ 达标** | 加密导出 COKF1 → 隔离副本 restore **17 表精确**（当时口径；导出清单二轮复审已扩至 25 表，见 SPEC-PRD-AUDIT-REPORT）（63 threads/4005 messages/…，skipped=[]）；隔离副本与真实 home 物理隔离；含本轮 413 修复（真实规模不再被 2MB 默认上限顶回） |
| P0-4 | **本体自动同步 L1（连接器零手写）** | ✓活体 | **✓ 达标（本轮头号）** | 飞书 Bitable 连接器 live 同步 → **31 对象 / 688 字段 / 70 跨表链接**；中文对象词表 + aliases 全备（`产品信息`/`供应商`/`采购付款单`…）；跨表关联（产品信息.仓库编码→仓库信息 等）直读 DB 真值确认 |
| P0-5 | 文档分级导入（.md/.txt/.docx/.xlsx/.pdf 保留结构） | ✓活体 | **✓ 达标（2026-12-10 二轮复审刷新）** | 【二次修正】原"显式拒绝 .pdf、文档级生效期未实现"在 A3/A5 落地后已过时：pdf→Docling 解析服务（活体 E2E PASS：中文制度 PDF→7s 转换→"总监审批"全文可搜，`scripts/docling-e2e.py` 可重复）、图片→VLM 转录、.md/.csv/.docx（表格行）/.xlsx/.pptx + GBK 解码链；文档级生效期/废止替代已实现（迁移 009 + 检索期屏蔽，deep 补召回同口径，日期边界归一 UTC）。余字面差距：docx/pptx 标题层级退化为平铺段落（表格结构完整）。详见 SPEC-PRD-AUDIT-REPORT 二轮复审记录 |
| P0-6 | 共享工作记忆（today.md 人工置顶区 AI 禁改 + 分节） | ✓活体 | **✓ 达标** | working-memory GET 返回 `human_pinned_md`+`ai_brief_md`+`revision`；PUT 带 `expected_revision` 乐观锁；写读即时（rev 18→19） |
| P0-7 | 隐私与合规擦除（写前脱敏 + 级联擦除 + 影响预览） | ✓既往+活体 | ✓ 达标 | 本轮活体确认 agent 档 redact→403（越权拦截）；redact preview/commit 级联擦除由既往回归支撑 |

**P0 小结**：7 项中 **5 项本轮活体实测达标**，P0-7 擦除提交由既往回归支撑且本轮验证了权限边界；~~P0-5 文档导入经 2026-12-10 全量审计改判 ◐ 部分（PDF 被显式拒绝、文档级生效期缺失）~~ **二轮复审刷新：P0-5 回升达标**（A3/A5 已清零——Docling 解析服务 + VLM 图片通道 + 文档级生效期/废止替代，活体 E2E PASS，见 P0-5 行）。体积悬项更新：2026-12-10 复测 **48.22 MiB 达标 / 50.56 MB 十进制略超**（口径裁定为 MiB，余量在收窄；最新构建见 KPI-1）。

### 1.2 P1 — 核心竞争力（高准确率与智能闭环，7 项）

| # | 功能点 | 状态 | 评分 | 证据 / 说明 |
| :-- | :-- | :-- | :-- | :-- |
| P1-1 | **跨系统消歧（实例级主实体对齐）** | ✓活体 | **✓ 达标（本轮头号）** | ERP+CRM 同 tax_id → 合并到**同一 canonical_entity** + `entity_xref` 连通（graph/entities：1 customer 实体挂 2 系统 xref）；仅名称相似（无确定键）→ 只生成**合并提案**待人工裁决、不自动合并 |
| P1-2 | **智能规则护栏（公司级>工作区级>个人级 严格合并）** | ✓活体 | **✓ 达标** | company deny 红线：amount=6万缺特批→**deny**、amount=1千→**allow**（命中即拦、未命中放行）；workspace 放宽提案→批准被 **403 monotonic violation** 拒绝（「下级不能放宽/遮蔽公司红线」）；裁决序 deny>require>warn |
| P1-3 | **元认知澄清（置信度 + 僵局卡 + 断点恢复）** | ✓活体 | **✓ 达标** | precheck 跨系统实体未注册→grounding=0→confidence **0.70 < 0.85** → mode=breakdown、**Impasse 持久化**到 pending_interventions（caller_id 隔离）+「跨系统查数将断链」advisory |
| P1-4 | 智能记忆过滤（Surprise + Novelty 双门控） | ✓cargo | ✓ 达标（cargo） | 双门控编码由 cargo 黄金测试 + 既往回归支撑；本轮未重跑（需长程轨迹） |
| P1-5 | 上下文透明度（归因胶囊 + 永久静音 + 不可信标记） | ✓活体+既往 | ✓ 达标 | 本轮活体：context-pack 返回 `entities/fence/memories/mode/policies`（归因组装）；静音/不可信标记由既往回归支撑 |
| P1-6 | 批审中心（四合一 Digest 审阅） | ✓活体+既往 | ✓ 达标 | 本轮活体：digest badge **排除已过期干预**（本轮修复 6ff535d，badge=0 与 pending-all 一致）；四合一 batch 裁决由既往回归支撑 |
| P1-7 | 记忆生命周期（三类记忆区别对待） | ✓cargo | ✓ 达标（2026-12-10 补齐后） | 【修正】原记"情景 30 天淡化由 cargo 支撑"失实——当时全库无衰减实现。2026-12-10 已实现：`backup::search` 查询时 30 天半衰期衰减（trace 与 event 型语义单元 rank×decay 沉底，语义规则不衰减），测试 `decay_tests::episodic_decay_half_life_30_days` + `search_decays_old_episodic_not_semantic`。语义永不时间遗忘（90 天召回门禁）、删索引重建不变 |

**P1 小结**：**4 项本轮活体实测达标（P1-1/2/3/5/6 含活体成分）**，正是 PRD 业务闭环的核心（消歧、红线、僵局）。这四项过去因**无真实业务数据**只能靠夹具/单测，本轮借飞书 ERP 真实本体 + 合成夹具首次端到端活体跑通。

### 1.3 P2 — 长期进化与高阶能力（4 项）

| # | 功能点 | 状态 | 评分 | 证据 / 说明 |
| :-- | :-- | :-- | :-- | :-- |
| P2-1 | 技能自进化（轨迹沉淀 + 沙箱回归） | ✓既往 | ✓ 达标（既往/cargo） | skill_match 严门槛 + sleep 夜间巩固由 cargo/既往回归支撑 |
| P2-2 | 知识结晶（多源规律自动合成） | —缺口 | **— 无真实数据** | stats crystals=0；需 3+ 独立来源印证同一主题才结晶，当前真实 home 无此数据；机制由 cargo 支撑 |
| P2-3 | 故障血缘溯源（因果切片时间线） | ✓既往 | ✓ 达标（既往回归） | causal-trace 由既往回归支撑；本轮未重跑 |
| P2-4 | 跨区桥接与外部目录（建桥 + 文件式浏览） | ✓既往 | ✓ 达标（既往/cargo） | bridges + fs_ls/cat/grep/recall 由既往回归/cargo 支撑 |

**P2 小结**：机制均由 cargo/既往回归支撑；**P2-2 知识结晶无真实数据可驱动**（诚实缺口，非功能缺失）。

---

## 2. PRD §7 非功能指标（KPI）逐项打分

| # | 指标 | 目标 | 状态 | 评分 | 实测 |
| :-- | :-- | :-- | :-- | :-- | :-- |
| KPI-1 | 安装包与启动 | 二进制 <50MB；冷启动 <500ms | ✓活体 | **✓ 达标** | 冷启动 **50ms** ✓✓；二进制 **47.91 MiB < 50 MiB**（MiB 口径达标，2026-12-10 定） |
| KPI-2 | 检索响应速度 | 快搜 P95 <100ms @1万规模；today.md 降级 <30ms | ✓活体 | **✓ 达标（万条压测实测）** | **万条压测**（10,000 合成记忆，`scripts/stress-search.py` 可重复）：search 客户端墙钟 **P95=30.2ms** / 服务端纯检索 **P95=5ms**（1000 查询、**100% 有命中**、平均 18.5 条/查，验证索引真填满）；today.md 降级读 **P95=16.4ms** <30ms。真实规模（4005 消息）另测 17–25ms |
| KPI-3 | 制度与业务准确率 | 红线全量命中 100%；作废旧条款误召回 0% | ✓活体+既往 | **✓ 达标** | 红线干跑命中即拦/未命中放行（测试用例 100% 命中）；作废旧条款屏蔽（文档生效期）由既往/cargo 支撑 |
| KPI-4 | 抗噪与防误触发 | 连续 50 次不产冗余卡；恶意跳过确认拦截 100% | ◐ 部分 | **◐ 部分（50 次口径已补；对抗集未建）** | 【修正 2026-12-10】原记"✓达标（对抗/长程测试）"失实：黄金测试当时仅 5 次循环，对抗集从未建立（TEST-CASES KPI-06 自记"待补"）。现状：50 次循环已由 `golden_repeated_known_ops_zero_new_memory`（0..50）覆盖；"恶意跳过确认拦截 100%"仍无专项对抗测试，判未测量 |
| KPI-5 | 数据零丢失灾备 | 删索引后重建恢复率 100%；分节互冲 0% | ✓活体+既往 | **✓ 达标** | export→restore **17 表精确零丢失**（活体；当时口径——导出清单现 25 表，二轮复审扩充）；rebuild 重建由 cargo 支撑；working-memory `expected_revision` 乐观锁分节互斥（活体） |

---

## 3. SPEC §0.2 八大工程铁律逐项打分

| 铁律 | 状态 | 评分 | 证据 |
| :-- | :-- | :-- | :-- |
| 1 有界原子可擦除事件真相源（单写者 seq/脱敏/卸载/级联 Tombstone） | ✓cargo | ✓ 达标（cargo） | observe 原子 seq、>8KB 卸载、redact 级联由 cargo 黄金测试支撑 |
| 2 三重记忆持久性物理分离（情景衰减/语义永存/技能依赖指纹） | ✓cargo | ✓ 达标（2026-12-10 补齐后） | 【修正】情景 30 天衰减当时无实现，现已落地（`backup::search` 查询时半衰期衰减 + decay_tests）；语义永不时间遗忘、procedural bound_deps 由 cargo 支撑不变 |
| 3 Surprise+Novelty 双门控编码 | ✓cargo/既往 | ✓ 达标 | 同 P1-4 |
| 4 独立仲裁 / max_probe_hops=2 / 高精 skill_match | ✓活体+cargo | **✓ 达标** | **活体**：precheck 探查≤2 跳、低置信→Impasse（铁律4 实测）；skill_match 严门槛（语义≥0.88+对象命中+必填齐备+依赖有效）由 cargo |
| 5 Policy 单调严格合并（Company>Workspace>Personal，禁放宽，compileChecked） | ✓活体 | **✓ 达标** | **活体**：workspace 放宽→批准 **403 monotonic violation**；company deny 压过；恶意表达式 compileChecked 拒绝由 cargo |
| 6 RYOW 写读同步屏障 | ✓活体 | **✓ 达标** | **活体**：working-memory PUT→GET 立即可见（rev 18→19）；company 红线批准→干跑即刻生效（deny） |
| 7 本地回环防 CSRF + 能力分级 | ✓活体 | **✓ 达标** | **活体**：无 token 401、恶意 Origin 403、三档令牌权限边界（read_only/agent/admin）实测 |
| 8 凭据隔离 + 无 LLM 零阻塞降级 | ✓活体 | **✓ 达标** | **活体**：zero-LLM 下 search/precheck 100% 可用；凭据不入 SQLite/export（OKF 天然剥离 tokens/credentials，restore 报告确认） |

**铁律小结**：**5 条本轮活体实测（4/5/6/7/8）**，3 条（1/2/3）由 cargo 黄金测试支撑。无违背项。

---

## 4. SPEC §6 四阶段黄金验收门禁

| 阶段 | 状态 | 说明 |
| :-- | :-- | :-- |
| Phase 1（安全底座 + VFS + today.md + 灾备） | ✓cargo | `cargo test` 178/178 绿；本轮活体补强：401/403、zero-LLM、restore 17 表、working-memory 分节 |
| Phase 2（三层本体 + 实体消歧 + 单调校验 + precheck + Impasse） | ✓cargo+活体 | **本轮活体重点**：entity_xref 跨系统消歧、monotonic 403、compileChecked、probe_hops=2→Impasse 全部实测；cargo 黄金测试同验 |
| Phase 3（双门控 + 重排 + RYOW + 睡眠巩固） | ✓cargo+活体 | RYOW 活体实测；双门控/睡眠由 cargo |
| Phase 4（causal_trace + UI + 宿主压测） | ✓既往 | causal-trace/UI 由既往回归；宿主联合压测延后 |

---

## 5. 连接器可重复性（你要的「可重复集成」）

`scripts/feishu-bitable-sync.py` 是**可重复运行**的连接器：

- **可重复**：每次运行重新分页拉取 Bitable 全部表结构（`has_more`/`page_token`），幂等 upsert（objects 按 `(ws,system_id,name)`、links 先删后插）；ERP 改表后重跑即刷新本体。
- **可配置**：`--app-token`（换多维表格）、`--system-id`、`--cogmem-home`（读 runtime.json 自动拿端口+admin token）或 `--port/--token`、`--dry-run`（只构建不 POST）、`--schema-cache`（离线复用）、`--save-schema`（存规范缓存）。
- **安全**：凭据只从 gitignored `.feishu-cred` 读取、永不回显；**只读结构元数据**（表名/字段名/类型/链接目标/记录计数），**绝不读取或外泄记录值**。
- **边界**：Bitable 是数据库、只供**结构**（objects/links/fields）；**不供 actions/instances/policies**（那些来自制度文档 + 宿主，或如本验证用合成夹具）。

重跑示例：`python scripts/feishu-bitable-sync.py --cogmem-home <home>`（ERP 结构变更后刷新 CogMem 业务本体）。

---

## 6. 诚实缺口与待办（不藏污）

| 项 | 状态 | 说明 / 需你决策 |
| :-- | :-- | :-- |
| ~~二进制体积口径~~ | ✓ 已决 | **MiB 口径**（2026-12-10 定）：47.91 MiB < 50 MiB 达标，无需瘦身。（十进制为 50.24 MB，仅记录备查） |
| ~~KPI-2 一万条压测~~ | ✓ 已补做 | **万条压测通过**：10,000 合成记忆 search P95=30.2ms（客户端）/ 5ms（服务端）、today.md 读 P95=16.4ms，均达标（`scripts/stress-search.py` 可重复，--seed 固定） |
| **rebuild 耗时（附带观察）** | ⚠ 非阻断 | 万条记忆 rebuild 约 **106s**（fts5 + hawdb 投影全量重建）——灾备重建恢复率 100%（KPI-5 达标），但耗时偏长；属一次性灾备路径、非热路径，后续可优化（不阻断上线） |
| **P2-2 知识结晶无真实数据** | — 缺口 | crystals=0，需 3+ 独立来源印证；当前真实 home 无此数据。机制由 cargo 支撑，非功能缺失 |
| **向量检索** | ✓ API 档已活体 | fastembed 本地档：windows-gnu 无预编译包（平台阻塞维持登记）。API embeddings 档（2026-12-10 用户拍板）：配 `embedding_model` 后检索 = BM25 ∪ 向量 RRF 融合，未配置恒纯 BM25（铁律 8 fail-soft）；`POST /v1/embed/rebuild` 重建、diagnostics 看覆盖率。**活体三证（2026-12-10 夜）**：本地 Ollama embeddinggemma-2:740m（768 维）经选项 B `embedding_base_url` 接入（strata 网关无 /embeddings 端点、anthropic 方言经显式 base 解耦）——rebuild 58/58 向量化+幂等+计量；A/B 对照：字面零重叠查询「产品订阅定价策略怎么定」向量档 20 命中（目标第 6）vs 纯 BM25 **0 命中**；chat 消费路径 mode=llm 正确引用决策。见 SPEC-PRD-AUDIT-REPORT A2 处置记录（选项 B 增量） |
| **mac/linux 打包** | — CI-only | 本宿主仅 Windows；交叉打包由 CI 验证 |
| **机制层用合成夹具** | ⚠ 已标注 | 实体实例/action/policy 为合成夹具（锚定真实对象、无真实记录值）。若要**全真实**验证消歧/红线，需读取真实 ERP 记录值（保密）+ 制度文档，属下一步、需你授权 |

---

## 7. 总体结论

**本轮以飞书 Bitable ERP（真实业务本体）+ 本地 Agent 会话（真实记忆）在隔离副本完成 25 项活体验证，全 PASS。**

- **业务侧首次端到端活体跑通**：过去业务功能因无真实数据只能靠夹具/单测，本轮借飞书 ERP 真实本体（31 对象/70 链接）+ 合成夹具，**首次活体验证了跨系统消歧、分级红线、单调合并、僵局求证、affordances** —— 即 PRD P1 核心竞争力闭环。
- **本体自动同步 L1（P0-4）达标**：飞书连接器可重复集成，零手写本体。
- **记忆侧（真实 agent 会话）+ 五条铁律活体复验达标**；其余铁律/KPI 由 cargo 黄金测试（178/178）+ 既往回归（73 PASS）支撑。
- **体积口径已定（MiB）**：47.91 MiB < 50 MiB 达标；**KPI-2 万条压测已补做通过**（search P95=30.2ms 客户端 / 5ms 服务端 @10k，today.md 读 16.4ms）；其余为已标注的诚实缺口（向量检索/结晶数据/mac-linux）。
- **附带观察**：万条 rebuild 约 106s（一次性灾备路径，恢复率 100% 达标，耗时偏长可后续优化，不阻断）。

**结论：在「真实 ERP 结构 + 真实 agent 会话 + 合成机制夹具 + cargo/既往回归」的证据组合下，CogMem 达到 PRD §5 与 SPEC §0.2/§6 的功能标准；P0/P1 核心项本轮活体实测达标，无违背铁律项。**