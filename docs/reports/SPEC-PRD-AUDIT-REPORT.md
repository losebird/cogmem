# CogMem 全量符合性审计报告（PRD + SPEC ↔ 代码）

| 属性 | 内容 |
| :--- | :--- |
| 审计日期 | 2026-12-10 |
| 审计对象 | `UNIVERSAL-COGNITIVE-MEMORY-PRD.md` v1.0（145 行）、`UNIVERSAL-COGNITIVE-MEMORY-SPEC.md` v1.2（502 行） vs 全仓代码 |
| 审计方法 | 5 路并行只读审查（DDL/技术栈、八大铁律/引擎模块、REST/MCP/鉴权、UI 六模块/宿主适配、PRD 功能清单/KPI），每项要求以 file:line 或测试名举证 |
| 基线 | commit `21ee8a7`，`target/release/cogmem.exe` 50,562,560 B（48.22 MiB） |

## 总结论

**不是 100% 实现。** 核心引擎符合度很高——SPEC §2 全部 16 张表逐列一致、八大铁律 7/8 完全符合且关键参数（置信公式、0.88 阈值、probe_hops=2、deny>require>warn、compileChecked、800 字置顶上限、24KB ReadBudget、200 行 fs_cat、8KB 卸载阈值）与条文逐字吻合、SPEC 点名的 19 条 REST 路由与 10 个 MCP 工具零缺失、PRD P2 四项全达标。

但存在 **6 处硬性缺口、3 处报告与代码不符、若干口径偏差**。按 PRD/SPEC 条文，答案是"未完全实现"；按工程实质（功能是否可用、是否违反铁律），主体已达标。

---

## A. 硬性缺口（PRD/SPEC 明确要求、代码无实现）

| # | 缺口 | 出处 | 证据 |
| :-- | :--- | :--- | :--- |
| A1 | **Episodic 30 天半衰期衰减**：全库无任何 event_traces 老化/淡化/归档代码 | 铁律 2、PRD P1"记忆生命周期" | grep decay/半衰 零命中；VERIFICATION-REPORT 称"由 cargo 支撑"不实 |
| A2 | **Embedding 三级降级实际只有 BM25 一级**：`embed/embedder.rs` 是单行 TODO stub；API `/embeddings` 层全库无实现；fastembed 为默认关闭的可选 feature | SPEC §3.1.2、§1.1 | embedder.rs:1；Cargo.toml `local-embed` optional；检索真相仅 FTS5 bm25() |
| A3 | **PDF 导入被显式拒绝**（需 VLM API 或 Docling，均未接） | PRD P0"文档分级导入"含 .pdf；SPEC §3.1.2 | doc_parser.rs:40-42；VERIFICATION-REPORT P0-5 标"达标"不实 |
| A4 | **Markdown 导出缺失**：只有 JSON 明文导出与 AES-GCM 加密包 | PRD P0"导出为开放可读格式（JSON/Markdown）" | `/v1/export?plain=true` 为 JSON；全仓无 Markdown 导出 |
| A5 | **文档级生效期/废止替代关系缺失**：过期屏蔽只落在政策层（effective_from/to）与记忆层（superseded），导入的文档本身无生效期/废止属性 | PRD P0"可设置文档生效期与废止替代关系" | policy_compiler.rs:48、evolves.rs:72-82 均非文档级 |
| A6 | **fde-x-desktop 宿主适配只有蓝图无代码**（SPEC §5.2 的删 dsh-semantic-os、挂二进制、状态条监听等均未实施；文档自述宿主仓库不在本机） | SPEC §5.2、PRD M4 | adapters/fde-x-desktop/ 仅 BLUEPRINT.md 37 行 |

## B. 报告与代码不符（需修正既有文档）

| # | 文档表述 | 代码事实 |
| :-- | :--- | :--- |
| B1 | VERIFICATION-REPORT P0-5 PDF 导入"✓达标" | doc_parser.rs:40-42 显式拒绝 PDF（见 A3） |
| B2 | VERIFICATION-REPORT P1-7 30 天情景淡化"由 cargo 支撑" | 无任何实现（见 A1） |
| B3 | VERIFICATION-REPORT/TEST-CASES KPI-4"连续 50 次零冗余 ✓达标（对抗/长程测试）" | 黄金测试 `golden_repeated_known_ops_zero_new_memory` 仅 5 次循环；"恶意跳过确认拦截 100%"的对抗集 TEST-CASES 自记"待补"，无专项测试 |

## C. 口径与字面偏差（功能在、实现与条文不完全一致）

**引擎/存储**
- C1 单写者 Actor 用 `std::sync::mpsc` + 专用线程，非 SPEC 字面的 `tokio::sync::mpsc` + `spawn_blocking`；粒度为每 Engine 实例一个而非每 workspace 一个（actor.rs:406-449，注释自陈语义等价）。
- C2 keyring 依赖已声明但全库零调用；凭据走**明文** `0600 credentials.json` + zeroize，SPEC §0.2-8 措辞为"0600 独立**加密**凭据文件"。
- C3 SIGTERM（unix）未实现，仅 ctrl_c/SIGINT；main.rs:5 注释声称支持 SIGTERM 与实现不符。Windows 无 0600 等价权限处理。
- C4 skill_match 语义分为 bigram Dice 代理而非向量/TextRerank（arbiter.rs:708-710 自注 Phase 3 换）；0.88 阈值机制本身在。
- C5 VFS 无 `/entities/` 目录（实际 working/traces/beliefs/world/skills 五个），实体走 onto_inspect（vfs.rs:58-62 vs SPEC §3.1.4）。
- C6 `ontology_anchor` 边族有迁移注释但无生产者（既往已知）。
- C7 input_json 超 8KB 走截断而非 artifact 卸载（output 侧卸载正常）（actor.rs:737-745）。

**接口面**
- C8 路由前缀：context-pack、precheck 实挂在 `/v1/cognition/` 下，比 SPEC 多一层。
- C9 SSE 事件名为 snake_case（`cognition_mode`）而非 SPEC 点号写法（`cognition.mode`）。
- C10 `cognition.digest_ready` 仅由手动 `/v1/sleep/run` 发布，后台睡眠 worker 周期巩固不发——夜间自动巩固对 SSE 订阅者静默。
- C11 `/ui` 静态资产免鉴权（SPEC 只豁免 `/v1/health`）；数据面仍全鉴权。
- C12 REST `POST /v1/memories/propose` 设为 admin，严于 SPEC 的 agent_standard（MCP 工具面符合）。
- C13 `daily_token_spent` 实为进程生命周期累计，无按日清零；`search_fast_p95_ms` 窗口混入 deep 检索延迟。
- C14 opentelemetry 为默认关的可选 feature，/v1/metrics 是内置计数器非 OTel 导出。
- C15 rusqlite 未写 `fts5` feature flag（bundled 已含 FTS5，功能满足）。
- C16 adapters 在仓库根 `adapters/`，非 SPEC §1.2 的 `packages/adapters`。

**UI**
- C17 ActionAdvicesBanner"仅修改 rule_fields_json 类字段才提示记住改法"无 diff 门控，静态注释条呈现、委托宿主触发（ActionAdvicesBanner.tsx:297-300）。
- C18 ~~实例消歧 UI 只读展示，无合并动作~~ **复判：虚缺（2026-12-10）**——合并动作已存在：批审中心提案队列不按 kind 过滤（proposal.rs `list_proposals`），entity_merge 提案可在此 approve/reject，批准经 `approve_proposal` 分派到 `approve_entity_merge`（proposal.rs:128，测试 :723 xref 重锚定）。GraphView 消歧 tab 只读属视图呈现选择，非功能缺失。
- C19 降级状态展示只覆盖 LLM，无 Embedding 专属降级指示。
- C20 fs_cat 浏览器是 200 行窗口而非页码分页（无 offset 翻页）。

**其他**
- C21 二进制 50,562,560 B（一轮）→ 50,735,616 B（二轮复审构建 b9f5226）：MiB 口径 48.39 达标，十进制口径 50.74 MB 略超（既有裁定为 MiB）；余量持续收窄。
- C22 "切换连接账号时自动刷新权限边界"仅见 account_fingerprint 记录，无独立权限刷新证据（PRD P0 L1 同步）。
- C23 link_proposer 为确定性启发式，LLM 增强提案注明 Phase 3 接入（SPEC §3.2.1 要求 rig-core 驱动生成草稿；rig-core 本身已在用，见下）。

## D. 符合面摘要（达标项，证据详见各审计分册）

- **SPEC §2 DDL**：16 张表与条文逐列一致，db.rs 经 `include_str!` 与 migrations 同源，无双源漂移；新增 8 张表（threads/distill/graph_stats/wiki/chat/tokens/distill_judgments 等）为演进增量。
- **八大铁律**：1/3/4/5/6/7/8 完全符合（铁律 2 缺 Episodic 衰减，见 A1）。级联 Tombstone、RYOW Outbox 顺序、单调合并拒绝放宽、compileChecked 拒恶意表达式、三档 403 强制执行均有黄金测试+活体双证。
- **技术栈**：§1.1 锁死选型全部在位；**rig-core 实际在用**（model_router.rs:11-102，此前"被自研替代"的猜测不成立——LlmRouter 是其上的封装）。唯一实质替代是 fastembed（windows-gnu 无 ONNX 产物→LLM rerank，已知偏差）。
- **接口面**：SPEC 点名路由/工具/事件/指标零缺失，另交付约 40 条 SPEC 未点名的追加路由与 1 个追加 MCP 工具（context_pack）。
- **PRD 功能**：P0 七项 5✅ 2◐（工作区隔离缺 Markdown 导出、文档导入缺 PDF/文档级生效期）；P1 七项 6✅ 1◐（生命周期缺 30 天淡化）；P2 四项全 ✅（技能自进化、知识结晶、因果血缘、跨区桥接）。
- **KPI 实测**：冷启动 58ms/50ms（<500ms ✅）；万条压测 client P95 30.2ms、server fast P95 5ms（<100ms ✅）；today.md 降级读 P95 16.4ms（<30ms ✅）；删索引重建恢复 100% ✅；分节互冲 0% ✅；红线全量命中/作废屏蔽黄金集绿 ✅。未测量 2 项：连续 50 次长程、恶意跳过确认对抗集（见 B3）。

## E. 修复建议优先级（供决策，未实施）

1. **高**（条文级缺口，工作量可控）：A1 Episodic 30 天衰减（睡眠 worker 加老化扫描即可）；B1-B3 修正 VERIFICATION-REPORT/TEST-CASES 的失实表述；C13 daily_token_spent 按日清零。
2. **中**（需设计决策）：A4 Markdown 导出；A5 文档级生效期/废止；C17 rule_fields diff 门控；C18 消歧合并动作入 UI；A3 PDF（接 VLM 或 Docling，或正式把"不做 PDF"写进 SPEC 偏差清单）。
3. **低**（口径类，记录即可）：C1-C16 字面偏差；A2 embedding 三级降级（fastembed 平台限制+LLM rerank 已覆盖实质需求，建议在 SPEC 中把"三级降级"改注为当前实际架构）。
4. **依赖外部**：A6 fde-x-desktop 适配（宿主仓库不在本机）；mac/linux 交叉打包验收（本机仅 Windows）。

---

## 修复记录（2026-12-10，高优三件）

| 项 | 处置 | 证据 |
| :-- | :--- | :--- |
| A1 Episodic 30 天衰减 | **已实现**：`backup::search` 查询时半衰期衰减——情景命中（trace 与 `unit_type='event'` 语义单元）rank × 0.5^(age_days/30) 向 0 收缩沉底；语义规则/技能不衰减。REST 搜索、桥接搜索、ContextPack 三条路径同走此收口点，自动全覆盖。SQL 侧超采（limit×6，cap 600）+ Rust 重排截断，LIMIT 语义按衰减后口径 | `crates/cogmem-core/src/store/backup.rs` `episodic_decay_factor` + `decay_tests`（半衰期 0/30/90 天断言、旧情景沉底/语义不衰减/limit 截断三测试）；`cargo test -p cogmem-core` 全绿 |
| B1-B3 文档失实修正 | **已修正**：VERIFICATION-REPORT P0-5（PDF"达标"→◐ 部分，注明代码显式拒绝）、P0 小结（体积复测 48.22 MiB/50.56 MB）、P1-7 与铁律 2（"30 天淡化由 cargo 支撑"→注明当时失实、现已补齐）、KPI-4（"✓达标"→◐ 部分，50 次口径已补/对抗集未建）；TEST-CASES KPI-06 状态同步。另将 `golden_repeated_known_ops_zero_new_memory` 循环 5→50 次，使 KPI"连续 50 次零冗余"从失实变为实测达标 | VERIFICATION-REPORT.md:36,40,52,76,86；TEST-CASES.md KPI-06；golden_eval.rs 0..50 |
| C13 daily_token_spent | **已实现按日清零**：`Metrics::add_llm_tokens`（packed = epoch_day<<32 \| 当日累计，CAS 无锁，跨 UTC 日历日自动清零）+ `Metrics::daily_tokens`；4 个计量点（critic/rerank/chat/distill）统一走新入口；`/v1/metrics` 输出改读当日值，累计值 `llm_tokens_spent` 保留 | `crates/cogmem-server/src/state.rs` + `routes.rs`/`chat.rs`/`distill.rs` 调用点；`state::tests`（同日累加/跨日清零/fail-open）；活体 `/v1/metrics` daily_token_spent=0（新进程当日无消耗，正确） |

验证：`cargo test -p cogmem-core` 24 golden + 单测全绿；`cargo test -p cogmem-server` 85 项全绿；release 重建后活体 daemon（pid 7164）health=200、真实 home 检索正常（语义命中无衰减、rank 负值口径正确）。

## 修复记录（2026-12-10，中优·不依赖决策项）

| 项 | 处置 | 证据 |
| :-- | :--- | :--- |
| A4 Markdown 导出 | **已实现**：`GET /v1/export?format=markdown`（admin 档，无需口令）——`okf::render_markdown` 渲染与加密导出同一份 manifest：working_memory 原文 fenced 分节、semantic_units 列表条目（类型/生命周期/信任档/gist/labels/origin）、其余表通用 Markdown 表格（管道符转义、160 字符截断）。UI「导出（Markdown）」按钮（SkillWorldPanel 运维区） | core `markdown_tests::render_markdown_shapes`；server `export_markdown_via_api`；活体实测 200 / text/markdown / 1.4MB 全 section 在位 |
| C18 消歧合并动作 | **复判为虚缺，无需代码**（见 C 节修订）：合并裁决入口已在批审中心 | proposal.rs:128/:723、DigestReviewPanel.tsx:287-315 |
| C17 rule_fields diff 门控 | **缓修（依赖决策）**：diff 数据源在宿主确认抽屉（fde-x-desktop 本体即 A6 阻塞项），组件侧 props 契约未定，现在实现属推测性代码 | ActionAdvicesBanner.tsx:9-10 设计注释 |
| A5 文档级生效期 | **已实现（2026-12-10 用户拍板"剩下的都做"）**：迁移 009 `ingested_documents` 注册表 + 摄取期 supersedes/生效期写入 + 检索期惰性过期屏蔽（`backup::search`，ContextPack/桥接同口径）+ list_documents 治理状态 + 资料视图治理表单/状态列。commit `7db9896` | `migrations/009`、`document_supersede_and_effective_window_filter_search`、`supersede_and_effective_window_via_api` |
| A3 PDF / 多模态导入 | **决策已落（用户批：Docling 先行 + 依赖批），实现完毕**：① 可选外部解析服务适配器 `parser-service.json`（Docling `POST /v1/convert/file` → `document.md_content`，契约对照上游源码核实），pdf 转 Markdown 回灌标准管道，未配置=清晰拒绝、失败=如实报错；② VLM 图片通道：png/jpg/jpeg/webp/gif → `LlmRouter::transcribe_image`（rig-core 多模态）→ 转录 Markdown 落档；③ 配套 Part 1 纯 Rust 增强（GBK 解码/csv/pptx/docx 表格行/全文落库可搜）独立提交 `6d2eb3b`。~~留尾：Docling 服务本体未部署~~ **已于同日部署并活体验证（见下节）**；配置面 UI 亦已补齐 | commit `c12e09c` + VLM 提交；活体：隔离 home 真网关 png→vlm→RYOW 命中 |

## 修复记录（2026-12-10，留尾全清：Docling 部署 + 活体 E2E + 配置面 UI）

| 项 | 处置 | 证据 |
| :-- | :--- | :--- |
| Docling 服务部署 | **已部署常驻**：专用 venv `~/docling-venv`（docling-serve 1.41.0 + torch/ray 全套），绑 `127.0.0.1:5001`；启动脚本 `scripts/run-docling-serve.sh` 固化本机三要点——`PYTHONUTF8=1`（banner 含 emoji，GBK 控制台不设会崩）、`HF_ENDPOINT` 镜像（huggingface.co 直连受限，镜像 308 回源亦通）、首次启动模型预加载 3-4 分钟（缓存后免下载）。真实 home `parser-service.json` 已写入（docling / 5001 / timeout 600 / pdf） | `/health {"status":"ok"}`；主 daemon 设置端点回显 `configured=true`（api_key 不回显） |
| PDF 活体 E2E | **通过**：隔离 home 全链路——中文制度 PDF（reportlab STSong-Light，无字体文件依赖）→ Docling 真实模型转换（**7s**）→ `parsed_by=docling`、`.parsed.md` 命名 → CJK 关键词"总监审批"RYOW 检索命中（semantic/untrusted_corpus，**全文入 delta 可搜**，含第二条/第三条/第四条正文）→ 文档列表治理状态 active；隔离实例即用即清 | `.tmp-docling-e2e.py` 可重复，`E2E_RESULT: PASS` |
| 解析服务配置面 UI | **已实现**：GET/PUT/DELETE `/v1/settings/parser-service`（读 read_only、写 admin、api_key 绝不回显、保存即时生效——摄取时读文件无缓存）+ 设置页「服务商」tab `ParserServicePanel` 卡片 + 资料视图治理表单（生效期/废止替代）与状态列；i18n zh/en 各 +23 键（728 键编译期 parity） | `parser_service_settings_routes`、`supersede_and_effective_window_via_api`、`document_supersede_and_effective_window_filter_search`；core 170+24 / server 96 全绿 |
| 部署核验 | release 重建（含 A5 + UI bundle）后主 daemon 重启，`/ui/` 挂载新 bundle `index-C9RIOuDG.js`；真实 home 文档列表带治理状态 | 活体核验输出 |

---

## 二轮复审记录（2026-12-10，缺口清零确认轮）

**方法**：5 路并行只读复审 agent（DDL/技术栈、接口、铁律/模块、UI、PRD/KPI）。全部发现经 ground truth 逐条复核后才采纳——过程中抓到 1 例误报（复审称 `world_policies` 缺导出清单，直读确认在 okf.rs:248 在位；真实缺集见 R1）。

### 上轮条目现状（证据 = 代码/测试/活体，非修复记录自称）

| 项 | 状态 | 证据 |
| :-- | :-- | :-- |
| A1 Episodic 30 天衰减 | **已清零** | `backup.rs` `episodic_decay_factor`（0.5^(age/30)，fail-open）+ `decay_tests` 三测试；REST 检索、ContextPack、MCP memory_search 三路收口（前两者经 search_bridged）同过衰减+屏蔽 SQL |
| A2 Embedding 三级降级 | ~~仍开放~~ **当日清零（API 档，见文末 A2 处置记录）** | 复审时 `embedder.rs` 仍 stub；后经用户拍板「API embeddings 方案」实现 API 档 + BM25 默认（fastembed 本地档维持平台阻塞登记） |
| A3 PDF/多模态导入 | **已清零** | 路由分发完整（图片→VLM / pdf→Docling / 其余→本地）；活体 E2E PASS（中文制度 PDF→7s 转换→"总监审批"全文可搜）；错误分型清晰（未配置=清晰拒绝、失败=如实报错、无凭据=400） |
| A4 Markdown 导出 | **已清零** | `render_markdown` + `GET /v1/export?format=markdown` + UI 按钮；活体 200 / text/markdown |
| A5 文档级生效期/废止 | **已清零** | 迁移 009 + 摄取注册 + 检索期宽容屏蔽 + list 治理状态 + UI 表单；REST/桥接/ContextPack/MCP/deep 补召回（本轮）全同口径 |
| A6 fde-x-desktop | 仍阻塞（外部依赖） | 宿主仓库不在本机；adapters/ 仅 BLUEPRINT.md |
| B1-B3 失实修正 | 到位 | VERIFICATION-REPORT/TEST-CASES 改判恰当；修正后的二次刷新欠账本轮已清（R5） |
| C13 daily_token_spent | **已清零** | `state.rs` packed CAS + 跨 UTC 日自动清零；/v1/metrics 读当日值（后半 search_fast_p95_ms 窗口混入 deep 延迟见 R11） |
| KPI 连续 50 次零冗余 | 达标（实测口径） | `golden_eval.rs` 0..50 循环 + 收尾零新增断言 |

### 本轮新发现与处置

| # | 发现 | 级 | 处置 |
| :-- | :-- | :-- | :-- |
| R1 | EXPORT_TABLES 18 表缺 7 张按 workspace 的用户数据表（spaces/eval_runs/batch_runs/tool_chain_runs/graph_node_stats/wiki_topics/distill_judgments；均带 workspace_id、无 FK/BLOB） | 中 | **已修（b9f5226）**：清单扩至 25 表；全库 28 表对账——余 event_traces（走 include_traces 开关）+ access_tokens/memory_bridges（排除理由入代码注释：凭据类令牌不离机 / 无 workspace_id 列通用路径口径套不上）；roundtrip 夹具补 004/005/008；全清单断言测试（len==25） |
| R2 | deep 模式 LIKE 补召回直查 semantic_units，绕过文档屏蔽（被废止/过期文档的块可经文件名/正文子串召回） | 中 | **已修（b9f5226）**：加与 backup::search 同口径的宽容过滤；E2E `deep_recall_blocks_superseded_document`（废止前后可见性断言） |
| R3 | 生效期日期无校验/归一：混时区偏移破坏字典序屏蔽；UI 日期控件产出纯日期而 API 侧按 RFC3339 假设 | 中 | **已修（b9f5226）**：边界 `normalize_effective_date`（RFC3339→UTC 毫秒 Z；YYYY-MM-DD→当日 00:00Z，effective_to 同为"自该时刻起屏蔽"排他口径；不可解析→400）；E2E `effective_date_normalization_via_api`（偏移归一回显 + 纯日期 + 400） |
| R4 | parser-service PUT 不校验 provider（收 mineru 等会被消费侧 load 静默禁用，与 UI"已保存"背离）、timeout 不钳制（0=即刻超时/巨值=悬挂） | 低 | **已修（b9f5226）**：provider 白名单拒非 docling 400；timeout 钳制 1..3600；E2E `parser_service_put_validation` |
| R5 | VERIFICATION-REPORT/TEST-CASES 在 A3/A5 落地后未二次刷新（P0-5 仍写"PDF 显式拒绝"、KPI-02/03/04 仍写"待压测/待测"） | 低 | **已修（本提交）**：P0-5 回升达标、P0 小结同步、17 表标注历史口径、TEST-CASES KPI-01..04 更新为实测值 |
| R6 | E2E 脚本未收编（.tmp-* 未跟踪，复现依赖临时文件） | 低 | **已修（本提交）**：收编 `scripts/docling-e2e.py` + `scripts/make-test-pdf.py`（仓库根运行） |
| R7 | VFS/grep 浏览面不受文档屏蔽（屏蔽仅检索面） | 低 | **登记（设计决策）**：PRD 条文只要求"检索时自动屏蔽"；VFS 是浏览/审计面，屏蔽反而藏数据。维持检索口径 |
| R8 | 跨文档同内容块摄取时 sha 去重跳过、不带新文档 document_id——废止屏蔽对该去重内容不生效（其仍随旧文档注册行） | 低 | **登记（边缘）**：同 filename 重摄取复用同一 doc_id、口径仍随注册表行；跨文档共享内容再废止的场景罕见 |
| R9 | docx/pptx 标题树退化为平铺段落（不识别 pStyle），表格行结构完整 | 低 | **登记（字面差距）**：PRD"保留完整章节树"对这两格式按条文严格口径部分满足；工程实质（结构/表格不丢）可接受 |
| R10 | 图片通道判断先于 parser-service 扩展名判断（png 配入 extensions 仍走 VLM） | 信息 | **登记（行为事实）**：与 PRD"图片经 VLM"一致；默认配置（仅 pdf）下无实际影响 |
| R11 | search_fast_p95_ms 窗口混入 deep 延迟（C13 后半） | 低 | **登记**：指标口径问题，不影响功能 |
| R12 | UI 四项低优：MD 导出标签硬编码（既有模式）、parser 状态行未显 provider、timeout 非法值静默回退（R4 服务端钳制已断根因）、supersedes 下拉仅列 active 文档 | 低 | **登记**：均非功能缺陷 |

### 偏差登记册（新技术栈与文件口径，汇总）

- **encoding_rs + reqwest-multipart**：SPEC §1.1 锁死选型未列的增补（用户 2026-12-10 批"依赖批"）；仅用于文档解析/解析服务适配层，不触核心真相源路径。
- **parser-service.json 权限**：unix 0600；Windows 无等价权限面（文件仅 base_url/可选 api_key/timeout/extensions；api_key 可空、默认姿态为无 key 回环服务）。
- **A2 fastembed**：windows-gnu 无预编译包 → 本地档维持平台阻塞。**API 档已实现（2026-12-10 用户拍板，见 A2 处置记录）**：配 embedding_model 后检索 = BM25 ∪ 向量 RRF 融合；未配置恒纯 BM25（铁律 8 fail-soft）。本机 strata 网关无 `/embeddings` 端点（2026-12-10 探测）→ 向量档需独立 embeddings 服务：本地 Ollama embeddinggemma-2:740m 部署中，经 `embedding_base_url` 接入（选项 B 增量，见下）。
- **pymupdf + 水印预过滤服务**：docling-venv 新增 pymupdf 依赖（2026-12-11，仅预过滤服务使用，不触 Docling 与核心真相源路径）；`scripts/pdf_filter_service.py` 为解析链可选一跳（不跑 = PDF 摄取清晰失败；parser-service 未配置 = 整链不存在）。详见「解析链水印预过滤（路径 B）」节。
- **目录结构**：adapters 在仓库根 `adapters/`，非 SPEC §1.2 的 `packages/adapters`（C16，已登记）。

### 本轮验证与结论

- `cargo test -p cogmem-core` 172+24 全绿；`cargo test -p cogmem-server` 17 lib + 82 集成全绿（新增 3 E2E：deep 屏蔽/日期归一/PUT 校验）。
- release 重建（b9f5226）后主 daemon 重启（pid 7576）活体回归：health 200；fast/deep 检索"记忆"各 1 hit（UTF-8 正确编码口径——Git Bash 内联中文会转码失真致 0 命中，系 shell 编码坑非回归）；parser-service configured=true（api_key 不回显）；docling /health ok；export markdown 渲染全部 7 新表节 + ingested_documents；二进制 50,735,616 B = 48.39 MiB。
- **结论：缺口清零。** 上轮 6 硬缺口中 A1/A3/A4/A5 全部清零（代码+测试+活体三证）；A2（平台限制）与 A6（外部依赖）维持"登记开放"；二轮新发现 12 项全部处置（6 修 6 登记），**无新增硬缺口**。已知留尾不变：C17/C19/C20 UI 口径、KPI 对抗集、mac/linux 交叉打包（外部 CI）、distill 候选待处理。
| 仍遗留 | 低优口径偏差（C1-C16 等）维持"记录即可"；C17 diff 门控等宿主接入（A6 阻塞）；mac/linux 交叉打包验收依赖外部 CI | 本报告 C/E 节 |

---

## A2 处置记录（2026-12-10，用户拍板「API embeddings 方案」）

**实现**（SPEC §3.1.2 首档；分层原则：core 纯存储+融合零触网，网络聚合 server）：
- **客户端**：cogmem-server `embed_api` — OpenAI 兼容 `POST {base}/embeddings`（custom/deepseek 方言；anthropic 无 embeddings 端点 = 不可用）。凭据复用 credentials.json，新增 `embedding_model` 字段（空 = 向量档关闭）；设置页 ProviderPanel 加字段（UI 明示"留空 = 纯 BM25"）。
- **存储**：迁移 010 `unit_embeddings`（PK unit_id、f32 小端、按 model_id 过滤——换模型旧向量自动失效重嵌）。派生数据不入 OKF 导出（同 search_fts 口径，可无损重建）。
- **检索**：`backup::search_with_query_embedding` — BM25 ∪ 向量召回 **RRF 融合（k=60）**；文档屏蔽/情景衰减/muted 口径两侧一致（衰减乘入余弦，铁律 2 同律）；**qvec=None 时与纯 BM25 逐字一致**（存量测试原样护栏）。向量独有命中（语义相近、词面零重叠）= 向量层增量价值。
- **收口点**：REST search、ContextPack（chat / context-pack 路由）、MCP memory_search/context_pack 全部接查询向量——查询路径 5s 超时静默降级（热路径不等待），token 计入当日计量（C13 口径）。
- **重建**：`POST /v1/embed/rebuild`（admin 档；分批 64 选「活跃未静音且缺当前模型向量」→ 嵌入 → 经 Writer Actor 落库；无配置 = 清晰拒绝、API 失败 = 如实报错带已嵌入数、幂等）。覆盖率入 `/v1/diagnostics` embeddings 节。
- **仍留**：fastembed 本地档（windows-gnu 无 ONNX 预编译，平台阻塞维持登记）；C19 面板级 Embedding 降级指示（diagnostics JSON 面已覆盖状态）。

**验证**：core 新 6 测试（codec 往返/模型切换重嵌/同模型召回+正交排除/屏蔽与静音/衰减沉底/RRF 融合）+ server 新 3 E2E（mock 端点全链路：rebuild→向量独有召回→幂等→计量→覆盖率；零配置清晰拒绝；API 失败诚实+检索不受累）。core 178+24、server 全量（含 embeddings 3）全绿。

**选项 B 增量（2026-12-10，用户拍板；场景 = 本地 Ollama embeddinggemma-2:740m）**：

- **动因**：A2 客户端与 LLM 共用 `base_url` 且 anthropic 方言硬门（当前凭据即 anthropic → 向量档不可用）；本机 strata 网关又无 `/embeddings` 端点（探测 not found）。向量档需独立地址。
- **实现**：凭据新增 `embedding_base_url` 可选字段（serde default，旧文件兼容）——显式配置时向量档独立指向该 OpenAI 兼容服务（与 LLM 方言解耦，Messages 方言门不再约束）；未配置回落 `base_url` + 方言规则（既有行为，存量测试原样护栏）。settings API 透传，GET 只回显在位与否（`embedding_base_url_set`，与 `base_url_set` 同口径）；设置页 ProviderPanel 新增字段（zh/en 727 键完整）。
- **验证**：embeddings 新 E2E（anthropic + 显式 base → rebuild 走通；缺 base → 方言门清晰拒绝）+ p9 透传/回显测试。core 178+24、server 全量（embeddings 4 / p9 7）全绿；tsc 干净；bundle 重焊 index-Di52YSY7.js。
- **活体验证（2026-12-10 夜，三证收口）**：本地 Ollama v0.40.19 部署 embeddinggemma-2:740m（1.3GB，768 维，RTX 5060 Ti 16GB 与 strata 网关共存）；凭据配 `embedding_base_url=http://127.0.0.1:11434/v1` + `embedding_model=embeddinggemma-2:740m` → `POST /v1/embed/rebuild` **58/58 活跃单元向量化**（3231 tokens 计量入当日；再跑 embedded=0 幂等）；diagnostics embeddings 节在位。**A/B 活体对照**：查询「产品订阅定价策略怎么定」（与目标记忆「取消AI用量收费的商业模式设计」字面零字符重叠）——向量档 20 命中（目标第 6），临时摘除 embedding_model 的纯 BM25 对照 **0 命中**（词面检索的盲区正是向量层增量价值）；chat 消费路径 mode=llm 不降级、20 引用、答案正确引用决策。

---

## 摄取质量闸门（重复语料拒绝，2026-12-11）

- **现象与根因**：操作者导入的「AI Agent 软件生产与组织重构_卷屋科技_0531」PDF（Docling 路径）整页平铺水印「卷屋科技 五十倍」，被解析器与正文交错抽出——重构源仅 1.3KB、22 个 `##` 标题（16 个塌缩到水印词组）、真实内容碎成语片。摄取管道**无质量闸门**，把 22 块重复垃圾原样入档为 active 记忆（知识库/检索/feed/向量预算全受染）。与波三「漏了第二条入库入口」同族缺陷：蒸馏 `extract()` 与 `surprise_gate` 有机器形态闸，文档摄取路径漏。
- **修复**（咽喉点 `doc_ingest::ingest_document_with_meta`）：重复语料闸门 `is_repetitive_corpus`——≥3 块 且 ≥30% 块共用同一标题 且 标题 ≥6 字符 且 该标题在「标题+正文」重构源中出现 ≥3 次（确定性、零 LLM）；命中**整篇清晰拒绝**（400，治理可见、操作者据此重导源，不静默丢块）。边界如实记录：≥30% 节共用同一 ≥6 字符标题的文档即使正文合法也拒；单块退化不覆盖。
- **度量留痕**：逐块/逐行重复密度指标实测后否决——宽列重复行合法表格 0.41 高于汤最低 0.23、短行必然膨胀比值，通用汤检测器对单样本必过拟合；文档级标题塌缩信号是稳定可分量。
- **配套**：`list_documents` 补 `lifecycle_state != 'removed'` 过滤（否则清理后资料视图仍计数被清块）。测试：core +3（水印拒绝/标题各异对照/两块边界）、server +1（软删后资料视图整篇退出）。
- **数据治理与活体**：22 条水印块经 `/v1/digest/cleanup/apply` 软删（幂等键 `purge-watermarked-soup-20261211`，ok=22）；隔离 home 活体：水印发文 → 400 `repetitive corpus`、正常文档 → 200 落 3 块；真实库 active 58→36、资料视图仅余 fulltest.md。

---

## 解析链水印预过滤（路径 B，2026-12-11 用户拍板）

- **背景**：摄取闸门是单文档安全网（整篇拒绝）；语料级场景（企业保密水印成库）下整个文档类不可用。调研 Nowledge Mem 0.10.130：**无水印处理**（二进制 91 处 watermark 全为存储水位标记、i18n 零条目）；其 PDF 栈 = 随包 pdfium 进程内提取 + 扫描页视觉 LLM OCR（视觉转录顺带忽略水印；文本层 PDF 的水印污染在其产品同样存在、未修）。路径 B 无 parity 先例，属差异化项。
- **机制**（`scripts/pdf_filter_service.py`，127.0.0.1:18600 → 转发 docling-serve 5001）：CogMem 适配器契约不变（multipart `files` / `document.md_content` / X-Api-Key 透传）。干净文档原字节转发 Docling（版面/表格全保）；水印文档旁路 Docling，PyMuPDF **span 级过滤提取**直接成 md。水印判定确定性：长 4–40 的 span 文本出现于 ≥ max(2, 60% 页数) 的页面。
- **redaction 方案否决留痕**：PyMuPDF redaction 为 blackout 语义（rect 相交即删），水印与正文天然重叠——合成夹具实证 redaction 连带啃掉正文字符；PDF 改写路线因此否决。text-filter 路线代价如实记录：水印文档不保 Docling 版面/表格结构。
- **e2e 六证 PASS**（`scripts/watermark-filter-e2e.py`）：水印零残留 / 正文逐页在位 / watermark_filter 统计键在位（phrases×pages×mode）/ 干净直通无统计键 / 干净正文在位。**全链路活体**：隔离 home + 水印发文 → ingest 200 落 1 块、gist 零水印、四条正文特征全在、闸门放行。
- **配置与依赖**：parser-service.json base_url 5001→18600（真实链已切）；docling-venv 新增 pymupdf 依赖（偏差登记见下）；`scripts/run-filter-serve.sh` 启动（与 docling-serve 同可选姿态：不跑 = PDF 摄取清晰失败，未配 parser-service = 整链不存在）。
- **边界**：单页水印不覆盖；重复页眉/页脚同规则移除（样板低信息）；同一短文本作表格单元值跨 ≥60% 页出现会被误移；检测漏 = Docling 原文进摄取（闸门兜底）；检测误 = 该词组内容静默丢失（/health 计数与日志缓解）。

---

## 解析链视觉 OCR（路径 B 延伸 + 薄文本层判定修正，2026-12-11）

- **触发与真根因**：操作者重导「卷屋科技_0531」PDF 仍只看到水印碎片「十倍」、正文缺失。第一性排查：该 PDF 是演示导出型——正文以页内图像存在、文本层只有平铺水印碎片。路径 B 的 text-filter 只能滤文本层、无法凭空造出不在文本层的正文：过滤后仍剩 310 字残渣「十倍/五十倍/卷屋科」并过闸门，正文归零。**薄文本层判定原按原始文本层字数（<50 字/页），而原始字数被水印重复填充抬高**——真案文本层 2392 字（92 字/页）全是水印碎片，判「不薄」→ 走 text-filter 回残渣。修正：改按**去水印后正文密度**判定（真案过滤后 310 字 = 12 字/页 < 50 → 判薄 → 走视觉）；无水印候选时回退原始字数。
- **机制（视觉 OCR 通道）**：wrapper 薄文本层判定 → 渲染页图（PyMuPDF，长边封顶）→ 回 `vision_pages`（base64 PNG 数组）→ CogMem 适配器 `routes.rs::ingest_via_vision_pages` 经现有 `transcribe_image` VLM 通道**逐页转录**（提示词：忠实转录正文/标题/表格、忽略重复灰色水印、无正文输出 `[EMPTY]`、只输出 Markdown）→ 逐页 Markdown（`## page:N` 节）回灌标准管道（`untrusted_corpus`/RYOW/去重全复用），`parsed_by=vision-ocr`。`parser_service::convert` 返 `ParsedDoc{md, vision_pages}`，vision_pages 优先（空 md 不触发 `extract_markdown` 缺失报错）。
- **载荷封顶**：演示导出大页（1918×1080pt）150dpi 出 3997px、单页 b64 3.7MB、26 页 ~96MB；VLM 内部本就把大图降到 ~1568px。`MAX_VISION_DIM=1600` 长边封顶（Matrix zoom 收 float 免精度损失）→ 真案 26 页 33MB、单页 1.3MB、1600×901px，OCR 可读性无损。`MAX_VISION_PAGES=100` 上限，超出 400。
- **网关视觉能力实证**：strata 网关（anthropic 方言、`qwen4-35b-a3b-ud-q4_k_xl`）对 image 请求回 200 并正确转录卷屋科技真页 0 正文（标题/副标题/演讲者伍培境/组织/活动/日期），且**自主排除水印**（提示词只要求转录正文，模型在 thinking 里识别并剔除「卷屋科技 五十倍」）。rig `resp.text()` 只拼 Text 块——thinking 块经解码为 `AssistantContent::Reasoning`、被 `concat_text`（`as_text` 仅取 Text）排除 → 推理不污染语料（源码核实 rig-core 0.47.2）。
- **隔体活体验证**（scratch home + 新二进制 daemon + 真 wrapper + 真网关，不动运行中的真实 CogMem/桌面端）：2 页图像型 PDF → ingest 200、`parsed_by=vision-ocr`、落 2 个 context 单元（`page:1`/`page:2`）、delta = 转录正文原文、`untrusted_corpus`、无 thinking 残渣。
- **测试**：server +2（`tests/pdf_vision_ingest.rs`：mock parser 回页图 + mock VLM 转录 → 逐页 context 单元 / 无凭据清晰拒绝）；e2e 扩至**十证**（+4：图像型走视觉通道 / 视觉响应 md_content 空 / 页图是合法 PNG / vision 统计在位）。e2e 夹具修正：`insert_text` 单行溢出页右缘被裁切致正文过稀误触薄判 → 改 `insert_textbox` 折行（否则干净发文也被误判视觉）。
- **边界**：成本 = 每页一次 VLM 调用（逐页 120s 超时、token 计入当日计量）；无凭据 = 清晰拒绝（铁律 8，zero-LLM 无视觉路径、不静默降级）；依赖网关 image 模态（实证可用）；水印排除依赖提示词 + 模型自觉（真页 0 实证剔除）。

---

## 异步摄取任务模型（视觉 OCR 波后续，2026-12-11 用户拍板）

- **动机**：视觉 OCR 逐页转录是分钟级后台工作（26 页实测 ~67s，密集大文档可达 5min+，最坏 26×120s）。原同步 HTTP 请求从头hold到尾：连接断/超时整篇失败、无续跑；UI 只能转「解析中」spinner、无真实进度。用户拍板异步任务模型（**混合范围**：仅视觉循环异步，快路径不动；**断点续跑延 v2**）。
- **机制**：
  - `ingest_tasks.rs`：内存任务注册表（`AppState.tasks`，`Arc<Mutex<HashMap>>`，短临界区不跨 await）。状态机 `transcribing → done | failed`（终态）；载 `pages_done/total` 进度、`result`（done 时摄取报告）、`error`（failed 原因）。终态任务按 TTL（30min）驱逐，仅在 `create` 时发生（轮询热路径不加锁清理）；毒锁恢复（任务态非真相源）。
  - `routes.rs::ingest_via_vision_pages` 转异步：convert 出页图后即建任务、回 **202 + 任务回执**（task_id/status/pages_total/poll_url），`tokio::spawn` 后台 `run_vision_ocr` 逐页转录 → `update_progress` 增量 → `run_markdown_ingest`（自 `finish_markdown_ingest` 抽出、与同步路径共用落库面，仍经写者 Actor）→ `succeed/fail`。任一页失败/超时 = 任务标 failed 如实带原因（铁律 8，不静默降级）。
  - 新 `GET /v1/ingest/tasks/{id}`（与 ingest 同鉴权，全局 `require_auth`）：轮询 status / pages_done·total / result / error；未知/已驱逐 id → 清晰 400。
  - **快路径不变**：md/图片/docling 文本 PDF 仍同步（200 + 报告）；仅薄文本层视觉 PDF 走 202 + 任务。
- **前端**（`useIngestTask.ts` hook + MaterialsView/Home 双入口）：`track(receipt)` 识别任务回执（含 task_id）→ 每 800ms 轮询任务端点 → 进度态驱动导入行「正在转录《name》第 {done}/{total} 页」；终态回调清 busy；组件卸载自动停轮询（useEffect cleanup，杜绝卸载后 setState）。同步回执走原路径。i18n +1 键（`materials.ingest.transcribing`，zh/en 729 键完整）。
- **测试**：server lib +4（`ingest_tasks` 单测：生命周期/进度、fail 带因、未知 id、JSON 面形状）；`pdf_vision_ingest.rs` 改写为异步契约并 +1（未知 task id → 400）：POST → 202 + task_id → 轮询至 done → `result.parsed_by=vision-ocr` → 落 2 context 单元；无凭据 → 400（建任务前拒绝）保留。cargo core+server 全绿、ui-kit tsc + i18n + vite build 全绿。
- **v1 边界（如实记录）**：任务态内存、daemon 重启即丢——在途任务不可恢复需重导；断点续跑 / 持久任务表 / 重启存活延 v2。
- **活体验证**（隔体 scratch home + 新二进制 daemon + 真 wrapper + 真网关，不动运行中的真实 CogMem/桌面端）：2 页图像型 PDF → POST **0.5s 回 202 + 任务回执**（task_id/status=transcribing/pages_total=2/poll_url，非阻塞）→ 轮询实测逐页进度 `transcribing(0/2) → (1/2) → done(2/2)` → result.parsed_by=vision-ocr、inserted=2、落 2 单元；未知 task id → 400。

---

## 解析链一键部署（cogmem-cli parse-chain，2026-12-11 用户拍板）

- **动机**：解析链（docling-serve 5001 + 水印过滤 wrapper 18600）是可选外部服务，此前两个 nohup 脚本手动起——挂了不自愈、健康不可见、最终用户无一条命令部署。用户拍板：**载体 = cogmem-cli 子命令**；自动重启/常驻监控**延 v2**（进程监管 OS 特定、较重）。
- **CLI `parse-chain up/status/doctor`**（`crates/cogmem-cli`，HTTP 探活复用手写最小 GET，保持轻依赖不引 reqwest）：
  - `up`：幂等拉起 docling-serve + wrapper（在跑则跳过）→ 等 `/health`（docling 首次模型预下载 ~3-4min，上限 360s；wrapper 30s）→ 写 parser-service.json（base_url → wrapper）。服务 stdout/stderr 重定向 temp 日志（`cogmem-{docling-serve,pdf-filter}.log`），**CLI 退出后服务存活**（同 `Start` 拉起 daemon 姿态，实测验证）。
  - `status`：实探 wrapper `/health`（wrapper 自活探 docling 回 `docling_up`）→ 报全链；未就绪 exit 2。
  - `doctor`：前置清单（venv / docling-serve 入口 / venv python / wrapper 脚本 / 双端口存活 / 配置）+ 链存活 + 逐项修复建议；待修 exit 2。
  - 路径解析：venv（`--venv` > `$DOCLING_VENV` > `~/docling-venv`）；wrapper 脚本（`--scripts`（目录或全路径）> `$COGMEM_SCRIPTS` > exe 相对仓库布局 `target/*/../../scripts`，实测自动命中）；端口（`$DOCLING_PORT`/`$FILTER_PORT`，默认 5001/18600）。
- **wrapper `/health` 活探 docling**：新增 `docling_up` 字段（5s 缓存 TTL + 2.5s 探测超时——docling 挂不拖垮 wrapper 主 `/health`，视觉/文本过滤不依赖 docling 在线）；daemon 与 CLI 一次探 wrapper 即得全链态。
- **daemon `GET /v1/settings/parser-service/health`**（`settings.rs`，read_only、绝不含 api_key）：实探 wrapper `/health` → 报 `{configured, provider, base_url, wrapper_up, docling_up}`；未配置 → `configured=false`；探测失败 = false 如实（铁律 8，不抛错拖垮状态端点，仍 200）；4s 超时。
- **UI ParserServicePanel**：新增「解析链」健康行（健康 ✓ / docling 未达 / wrapper 未达 + 指引 `cogmem-cli parse-chain up`）；探 daemon health 端点。i18n +4 键（zh/en 733 完整）。
- **活体验证**：`parse-chain status/doctor` 对真实链全绿（wrapper+docling 均健康、wrapper 脚本 exe 相对自动命中）；`up` **冷启动**（停双服务 → up → 双服务健康 ✓、**CLI 退出后仍存活**）；wrapper `/health` 回 `docling_up:true`。测试：server +4（health 端点：健康链 / docling 挂 / wrapper 挂 / 未配置）；cargo server+cli 全绿；ui-kit tsc+i18n+build 全绿。

---

## 文档摄取图谱边（同文档链式关联，2026-12-11 用户发现、拍板修复）

- **动机**（用户真案发现）：导入的资料在图谱里是孤立点、无任何边连接。根因诊断：**文档摄取路径只建 `semantic_units`、从不写 `cognitive_edges`**——建边只挂在记忆蒸馏路径（`surprise_gate`/`distill_queue` 调 `link_unit`）与管理端 `recompute`，`doc_ingest` 零图调用（写者 Actor 对 `cognitive_edges` 只有 SELECT/DELETE、从不 INSERT）；图 overview 节点来自 `semantic_units`（资料故显示为点）、边只来自 `cognitive_edges`（资料单元 0 条）。实证 193 active context 单元 0 边触及、现存 166 边全连记忆单元。用户拍板：**同文档链式边 + 接入摄取路径**，存量经 recompute 回填。
- **为何现有判据不够**（诊断补记）：`related()` 双信号对文档单元均不生效——信号一「同会话」要求 `thread://` origin（资料 origin 是 `ingest://文件名#节号`，永不命中）；信号二「gist bigram Dice ≥ 0.35」实测 10,801 同文档对仅 0.7% 过阈（多为重复段/样板）。单纯接 `link_unit` 也不成簇，需文档感知信号。
- **机制**：
  - `graph.rs` 新增 `link_document_chains`：扫存活 `ingest://` 单位、按文档前缀（最后一个 `#` 切分）分组、`#chunk_index` 数字排序（乱序插入也能正确成链），链相邻对——每文档 n-1 条边、方向=前块→后块、置信度 0.8、原因「同文档链式关联」；幂等（已连相邻对任意方向已有 associate 边即跳过）。分组在 Rust 做精确前缀匹配而非 `LIKE`——文件名常含 `_`（LIKE 单字符通配）会误配（真案 `卷屋科技_0531.vision.md`）。
  - **摄取钩子**（`actor.rs` IngestDocument 写者处理器）：落档成功后**同一事务内**调 `link_document_chains`（原子提交；确定性 SQL 失败整批回滚如实报错——铁律 8，不静默半落档）。同步（.md/本地）与视觉 OCR 异步两路都经此处理器 → 全覆盖，新导入零手动。
  - **回填路径**：接入 `recompute`（`link_associations` 后链同文档边、计数并入 `linked`）——存量资料经图谱视图「重算社区聚类」按钮一键点亮，无新 UI/端点。
- **测试**：`graph.rs` +2 单测（链式排序/方向/置信度/幂等；recompute 成簇、gist 互不相关纯链贡献）；`doc_chain_edges.rs` +2 端到端（多节 Markdown 摄取 → n-1 链边方向·原因·置信度正确、反向不建；重复摄取全去重不重复建链边）。cargo core 183 + server 全绿、零回归。
- **活体验证**（真实 ~/.cogmem、新 daemon + recompute 回填）：触及资料单元的边 **0 → 240**（其中「同文档链式关联」166）；有边资料单元 **0/193 → 192/193**（唯一无边者为单块 fulltest.md，符合预期）。逐文档独立 BFS 连通：Claude-Code 完整指南 137 单元 → **137/137 连通**（184 内部边）、卷屋科技_0531 55 单元 → **55/55 连通**（56 内部边）。图谱 overview（UI 读取面）228 节点 / 383 associate 边。166 链边 < 理论 190：recompute 先跑 link_associations，gist 相似的相邻块先建了 gist 边、链式幂等跳过不重复——正确行为非漏连。
- **边界（如实记录）**：链边是「同文档相邻」确定性信号（Zero-LLM），不承载跨文档语义关联判定（跨文档仍靠 gist 相似边）；实体/对象级图谱边未做（v2 候选）。
- **边界（如实记录）**：自动重启/常驻监控延 v2；docling 重依赖（torch、数百 MB 模型）无法随二进制打包——`up` 前置是「docling-venv 已装」，缺失由 doctor 明示；wrapper 脚本定位依赖仓库布局或 `--scripts`/`$COGMEM_SCRIPTS`。

---

## 知识图谱实体层（LLM 抽取 + 确定性锚定，2026-12-11 用户拍板）

- **动机**：图谱深化，用户选实体级边。盘点发现：现有实体子系统（`canonical_entities`/`world_objects`/`entity_xref`）服务连接器业务对象（`/v1/ontology/sync` 推送），与文档资料完全脱节；确定性锚定 dry-run 实测 **0/228** 命中——既有实体全是测试夹具、资料文本不提及。用户拍板：**LLM 抽取 + 确定性锚定**（实体「发现」依赖模型，去重/锚定/匹配全确定性 Zero-LLM，图谱可见）。
- **机制**：
  - **抽取管道**（core `entity_extract.rs` + routes 层异步编排）：文档摄取成功后 fire-and-forget 后台任务——拼本文档单元 gist（`document_extraction_text`，封顶 20k 字符）→ `llm.complete`（synthesis 模型、90s 超时、token 计入当日计量）→ `parse_entities`（容忍 markdown 围栏/前后噪声、无名丢弃、type 兜底「概念」）→ 写者 Actor 锚定。同步（.md/本地）与视觉 OCR 异步两路摄取均覆盖。
  - **确定性锚定**（`anchor_document_entities`，Zero-LLM）：实体按 `normalize_name` 去重写 `canonical_entities`（命中即复用）；扫本文档单元（`ingest://{file}#` 前缀、Rust 侧精确过滤规避文件名 `_` 的 LIKE 通配误配）、gist+delta 归一化子串包含匹配 → 写 `ontology_anchor`/`mentions` 边（unit↔entity，conf 0.8）。幂等：既有边跳过、实体复用，可重复跑。**共享实体的单元经 unit—entity—unit 路径连通**，实体层自然涌现、无需显式关系抽取。
  - **图谱可见**（C6 修复）：`GRAPH_EDGE_FAMILIES` 白名单纳入 `ontology_anchor`；overview 节点面并入被锚实体节点（`unit_type="entity"`、度=锚边数）、边面并入 unit↔entity 边（与 unit-unit 边互斥、不重复计数）；`node_detail` 实体回退。UI：GraphView 实体型橙色 `#f97316`、i18n `type.entity`（实体/Entity，734 键完整）。
  - **Zero-LLM 边界**：摄取钩子 fail-soft 跳过（抽取是增强、不阻断摄取，摄取仍同步 200）；**回填是显式管理动作，无 LLM → 明确 400 拒绝**（铁律 8，不静默）。
  - **存量回填**（`POST /v1/graph/entities/backfill`，admin 档）：`distinct_documents` 枚举全部已落档文档 → 逐文档复用摄取钩子的后台抽取 + 锚定（幂等可重复跑），回 `{queued, documents}`。
- **测试**：core `entity_extract` 7 单测（解析容错/锚定创建/幂等复用/后缀归一+最小字符守卫/单文档边界/gist 拼接封顶/文档枚举）；server `entity_extract_ingest` 4 端到端（mock 网关：摄取抽取锚定、零 LLM fail-soft、回填幂等、回填零 LLM 拒绝）；`graph_api` 口径修正 + 实体节点/边/详情（5 测）；auth 档位断言 +1。cargo core 190+24、server 128 全绿零回归；ui-kit tsc + i18n + vite build 全绿。
- **活体验证**（隔离 temp home + 新 daemon + 真网关 qwen4，真实库/MCP 不动）：摄取测试报道 → **8 实体类型正确抽取**（陈远山/人、星澜科技/组织、澜芯X1/产品、深圳/地点、边缘计算等/概念）、**9 条锚定边** conf 0.80；overview 实体节点呈现、**星澜科技 degree=2 连通两文档单元**（unit—entity—unit 连通实证）。清理验证：隔离实例已杀、temp home 已删、真实 daemon/MCP 进程无损、真实图未污染。
- **真实库回填**（2026-12-11，真实 ~/.cogmem + 新 daemon，a172627）：`POST /v1/graph/entities/backfill` → `queued=3`（Claude-Code 完整指南 / 卷屋科技_0531.vision / fulltest）→ 后台抽取 1 分钟内完成：实体 1（夹具基线）→ **62**、锚定边 0 → **280**（全 mentions/conf 0.80）、**122/193 资料单元被锚**（指南 95/137·238 边、vision 文档 26/55·40 边、fulltest 1/1·2 边）。枢纽实体桥接实证：CLAUDE.md 37 条锚边、Anthropic 30、MCP 26。overview 228→**289 节点**（+61 实体节点；无锚边的夹具实体正确不显示）/ 383→**663 边**。三文档词表互不相交（技术指南 vs 业务文档 vs 测试桩）故无跨文档共享实体——跨文档桥接随文档共享实体涌现，行为符合预期。夹具实体「[验证夹具]鹅厂科技有限公司」未受影响。
- **边界（如实记录）**：逐文档抽取（≤30 实体/文档），实体↔实体关系抽取未做（v2 候选；跨文档实体连通已由共享实体节点自然桥接）；单元侧 `node_detail` 暂不列锚定边（v2）；抽取输入为 gist 拼接封顶 20k 字符（长文档截断，锚定仍扫全文；**文件名不进输入**——仅出现在文件名的公司名不会被抽为实体，如 卷屋科技_0531.vision.md 正文未提公司名）；回填逐文档并发触发 LLM 调用、无限流（3 文档规模无虞，文档量大需加节流的 v2 候选）。

---

## 知识图谱实体关系（entity↔entity 关系边，2026-12-11 用户拍板）

- **动机**：实体层上线后（真实库 62 实体/280 锚边）枢纽实体只有「连通桥」（共享实体）而无语义关系（谁创立什么、谁的产品属于谁）。用户拍板实体关系边；约束：**零额外 LLM 成本**——关系由同一次抽取调用顺带产出。
- **机制**：
  - **抽取**：提示词数组元素增可选 `relations: [{"to","type"}]` 字段（只写列表内实体间关系、没有就省略）；`parse_entities` 逐元素解析（缺省空）；`ExtractedEntity.relations` 携带。
  - **锚定**（`anchor_document_entities` 第 6 步，Zero-LLM 确定性）：两端经同一去重表（既有 + 本批新建）解析；未解析端/自环跳过（不建悬空边）；关系词兜底「相关」；边 `ontology_anchor` 族、**`edge_kind` = 关系词**（开放集，对照 mentions）、conf 0.7（弱于名包含锚定 0.8，如实反映证据强度）；幂等键 `(from, to, 关系词)`——同对实体多关系词可并存。
  - **图谱可见**：overview 第三边查询（entity↔entity）；`node_detail` 边查询 UNION ALL 实体对端分支（关系边入实体详情出/入边、peer_type="entity"）。**UI 零改动**——GraphView 边点击 inspector 已展示 `family / kind` + 置信度 + 两端，关系词自然可见。
  - **展示口径**（活体验证中修正）：实体节点 = 有任一 `ontology_anchor` 边（active 单元 mentions 入边、或任意方向关系边）；degree = 触及该实体的锚定边数（入+出）；关系边无需防悬空过滤（节点口径保证两端必在图内）。首版「防悬空过滤」实测挡住 19 条关系边中的 8 条（42%），改为该口径。
  - 族复用 `ontology_anchor`：白名单已含；recompute/社区的 unit 节点集 JOIN 天然排除实体端点，零回归。
- **测试**：core +1 单测（关系边 kind/conf/reason、两端皆实体、未解析端与自环跳过、重跑幂等）+ parse relations 字段断言；server mock 网关顺带回关系：摄取端到端 +1 断言、回填端到端计数改 mentions 5 + 关系 1 = 6（跨文档幂等）；graph_api 实体测试扩展（overview 关系边、实体详情 outgoing 关系边、**仅关系边实体也入节点集**）。cargo core 215、server 128 全绿。
- **活体验证**（真实 ~/.cogmem、回填重跑 ×3 文档、qwen4）：实体 62→76、mentions 280→318、**关系边 0→19 全入 overview**（悬空 0）；实体节点 72（76 中 4 个无任何锚定边者正确不入）。关系质量抽样：Claude Code—所属→Anthropic、GPT-5.4—发布→OpenAI、AI Native Organization—包含→需求雷达、伍培境—演讲→《AI Agent时代软件生产与创业组织重构》；关系词分布 12 种（所属 5/包含 3/结合 2/…）。overview 289→300 节点 / 663→720 边。
- **边界（如实记录）**：关系为 LLM 语义断言（两端解析确定、断言不复验）；**关系词开放集**——模型有时同发同一事实的双向边（「Agent编排器—编排→AI Agent」与「AI Agent—被管理于→Agent编排器」并存）、同义变体（所属/包含）不合并，归一/合并为 v2 候选；回填重跑会新增新发现实体及其锚定边（模型非确定性；本次 mentions 280→318、实体 62→76——幂等只保「不重复加」不保「结果集不变」）；无任何锚定边的实体不入图（本无图边）。

---

## 图谱打磨波（关系治理 + 详情互通 + 家族过滤，2026-12-11 用户拍板）

- **动机**：关系边上线后活体观测到三个问题：同对实体反义关系词双向边并存（编排↔被管理于、所属↔包含——模型同发双向说法）图谱有重复线；单元侧详情看不到提及的实体（边查询 unit JOIN 接不住实体端点）；720 边无导航手段。用户拍板图谱打磨波。
- **机制**：
  - **关系治理**（core `normalize_relations`，确定性零 LLM）：curated 反义关系词对表（编排/被管理于、所属/包含、组成/结合）；同对实体双向边且关系词反义 → 只留 id 较小者；锚定 pass 末尾自动调用（未来自清洁）+ 回填端点受理前调用（治理存量）；幂等。`AnchorReport` 增 `relations_merged`。
  - **单元详情互通**：`node_detail` 边查询 UNION ALL 第三分支（mentions 边、对端实体）——点资料单元 outgoing 可见提及实体（peer_type=entity、kind=mentions）。
  - **UI 家族过滤**：GraphView 增 链/语义边·锚定边·关系边 三个显隐开关（含实时计数）；数据层过滤 `view`，sim/adj/draw/3D/统计同口径；i18n +4 键（738 zh/en 完整）。
- **测试**：core +2 单测（反义归并保留小 id/非反义不动/幂等；锚定 pass 自归并）；server graph_api 单元出边含实体对端断言、backfill `merged` 字段断言；ui-kit tsc + i18n + vite build 全绿。cargo core 217、server 128 全绿。
- **活体验证**（真实 ~/.cogmem、回填重跑）：治理 `merged=5`（存量反向边 19→14）；重抽新增关系边 14→32（模型非确定性，预期内）；残留双向边均非反义（含「发布/发布」同词对称——归并会误删真对称事实，不并为正确）；单元详情 outgoing 见 2 个实体对端（mentions conf 0.8）；overview 303 节点（75 实体）/ 733 边（32 关系边）。
- **边界（如实记录）**：反义表为 curated 小表（按实观测扩展，未覆盖的同义变体不合并）；同向不同词双边不视为重复（不同断言）；**同词双向边不并**（可能是真对称关系，如 合作/合作——归并会误删）；过滤开关为客户端态（刷新复位）；回填重跑会新增新发现关系边（模型非确定性）。

---

## 实体辅助检索（search 实体扩展 + context_pack doc_entities，2026-12-11 用户拍板）

- **动机**：实体层此前只服务图谱可视化；agent 检索面（memory_search / context_pack）完全感知不到实体。用户拍板实体辅助检索——让实体层直接服务 agent 检索。
- **机制**（确定性、零 LLM）：
  - core `match_entities`（查询↔canonical_name/aliases 归一化双向包含：精确 > 查询提及 > 前缀；至多 3）+ `anchored_units`（mentions 锚定单元、文档屏蔽口径与 deep 扩展一致、importance 降序）。
  - `backup::search` 尾部扩展：查询命中实体 → 锚定单元补召回（`via_entity` 归因、rank 0 尾部补入不扰动 BM25 排序、封顶 10）。**单点插入**：REST /v1/search、MCP memory_search、bridges 跨区同源同享。
  - `SearchHit.via_entity`（skip_if_none，向后兼容）；`ContextPack.doc_entities`（skip_if_empty）：查询命中文档实体 + 关系边视图（双向 ≤8）+ top 3 锚定单元——MCP context_pack 原样透出；既有 EntityAnchor（连接器 xref 口径）不动。
- **测试**：core +4 单测（match 排序/封顶/过短；anchored 屏蔽/排序/封顶；search 扩展归因/无命中不扩展；assembler doc_entities 关系+单元/无查询空）；server +2 端到端（entity_search.rs：词面零命中经扩展召回、context-pack doc_entities 关系/单元/无命中不序列化）。cargo core 221、server 130 全绿。
- **活体验证**（真实 ~/.cogmem）：search「Claude Code 的公司」→ 10 命中其中 **9 条 via_entity=Claude Code**（词面零重叠单元补召回）；context-pack「Claude Code」→ **doc_entities=2**：Claude Code[产品]（所属→Anthropic、开发→Anthropic、安装方式→Homebrew、扩展协议→MCP… + top 3 锚定单元）、Claude Code Desktop App[产品]（所属→Anthropic、推出→Anthropic）。
- **边界（如实记录）**：match_entities 全表扫描 canonical_entities（当前百级无虞，千级需索引化 v2 候选）；扩展命中 rank=0 沉底（归因见 via_entity，不扰动 BM25 序）；关系视图 ≤8、锚定单元 top 3（上下文预算友好）；词面与实体双命中时去重（seen 集）。

---

## v2 欠账盘点（2026-12-11 盘点，未实施项）

清理波顺带盘点未实施欠账（痛点/体量/建议排序）：

| # | 欠账 | 痛点 | 体量 | 建议 |
|---|------|------|------|------|
| 1 | 视觉任务断点续跑 | 中高：daemon 重启丢在途 OCR 任务（26 页 ~67s、密集 5min+），须重导整篇 | 中：ingest_tasks 内存注册表 → 持久任务表 + 已转录页续跑 | 下一波首选 |
| 2 | parse-chain 常驻监控/自愈 | 中：docling/wrapper 挂了不自愈，靠手动 `parse-chain up` | 中：进程监管 OS 特定 | 次选 |
| 3 | 关系词开放集收敛 | 中：同向同义词不并（所属/属于）、非反义双向边并存 | 小-中：同义等价表 + 治理扩展 | 顺势做 |
| 4 | 回填节流 | 低：3 文档规模无虞；文档量大需限流 | 小 | 文档量增长时 |
| 5 | match_entities 索引化 | 低：百级全表扫描无虞；千级需索引 | 小 | 实体量增长时 |
| 6 | overview 实体 LIMIT 500 截断 | 低：当前 76 实体 | 小 | 观察 |
| 7 | 实体别名/合并提案审查 | 中低：entity_merge 提案无审查 UI | 中 | 实体重复显著时 |
| 8 | mac/linux CI 打包 | 外部依赖 | — | 非代码债 |

> **2026-12-12 复核按语**：本表为 2026-12-11 快照——#1（视觉断点续跑）、
> #2（解析链看门狗自愈 a59cbf7）、#3（关系治理深化 1934e8f）均已于
> 同日实施，见各自专节；#4（回填节流）经规模化探针实测清零；#8
> （mac/linux CI 打包）经 release.yml 矩阵首跑全绿实证（48994071123，
> 四平台工件上传；未签名姿态——签名/公证如需另立专题）。其余
> 仍按触发器/外部约束在册。

清理波本身：target/release 旧备份 exe 删除 10 个（≈510MB，仅余运行中 cogmem.exe）；
MCP 进程（35672）经实测不受文件删除影响（memory_search ok:true）；`__pycache__/` 入 gitignore。

---

## 视觉任务断点续跑（任务持久化 + 轮询懒续跑，2026-12-11 用户拍板）

- **动机**：v2 欠账首选——视觉 OCR 逐页 VLM 转录是分钟级后台工作（26 页 ~67s、密集 5min+），daemon 重启丢在途任务须重导整篇。用户拍板开工。
- **机制**：
  - **迁移 011**：`vision_tasks`（状态机/进度/终态结果/源文档 base64/DocMeta 快照）+ `vision_pages`（逐页转录文本，续跑跳过依据）；终态清 source 与逐页文本（续跑窗口结束），任务行保留供轮询历史（重启后终态仍可读，不再 400）。
  - **ingest_tasks**：db_create/db_page/db_finish/db_load/db_done_pages（经写者 Actor 调用，单写者铁律不变）+ `attach_resume`（并发轮询防重复挂载续跑 runner）；DocMeta 补 serde derive（meta_json 快照还原）。
  - **routes**：摄取建任务时持久行落库；`run_vision_ocr` 增 done 参数（Some 跳过 VLM 复用持久文本）+ 逐页文本/终态经写者持久化（fail_task/mirror_task_finish）；轮询 miss → 读持久行：终态如实返回、transcribing 且无活 runner → **懒续跑**（重渲染页图 → 跳过已转录页 → 续跑剩余页）；无 LLM/无配置/重渲染失败 → 终态 failed 持久化如实（铁律 8，不静默挂起）。
- **测试**：server 134（lib +2：db 生命周期/挂载防重；集成 +2：续跑跳过已转录页（VLM 调用计数证明）+ 终态重启存活）。mock VLM 计数只认转录调用（embeddings 404、实体抽取回空数组不计数——同端口 fire-and-forget 计数污染曾致 flaky）。cargo core 221、server 134 全绿。
- **活体验证**（隔离 temp home + 新 daemon + mock parser/VLM，**真进程级杀进程**）：ingest 2 页 → page1 持久化（PREKILL-PAGE1）→ 真杀 daemon → 重启 → 轮询懒续跑至 done（2/2、parsed_by=vision-ocr）；持久页文本复用入档（PREKILL-PAGE1 在）、续跑页 = 第 3 次调用（PAGE3-TEXT 在）；中止的在途应答（PAGE2-TEXT）与多余调用（PAGE4-TEXT）皆零；终态 source_b64 与 vision_pages 按设计清空；VLM 调用日志 = 杀前 2 次（page1 + 中止 page2）+ 续跑 1 次 + 摄取后实体抽取 1 次。隔离实例已清理（进程删、temp home 删、真实 daemon/MCP 无损）。
- **边界（如实记录）**：续跑仅覆盖 transcribing 中断（failed 终态不续跑，重导）；源文档 base64 随任务行存（终态即清，存储有界于在途任务）；续跑重渲染页图依赖 parser-service 在线（失败如实 failed）；任务行保留无 TTL（小行集，观察）；在途窗口内 vision_pages 文本与 semantic_units delta 并存（终态清）。

---

## 桌面壳重启透明（watcher 跟随 daemon 重启，2026-12-11 用户拍板）

- **动机**：本会话反复出现的摩擦——daemon 重启换端口后，桌面壳 webview 卡旧端口死连接须手动重开应用（5+ 次）。根因：壳只在启动时读一次 runtime.json（apps/desktop/src/main.rs 单流）。用户拍板客户端重启透明。
- **机制**：
  - **watcher 线程**（进程生命周期）：每 1.5s 读 runtime.json + 探活（pid_alive && health_ok）；纯函数决策 `watch_action`：端口变化 → 导航新端口；down→up（含状态页态）→ 导航/重载控制台；连续断连（去抖 2 次）→ 导航本地状态页（如实「守护进程断开，恢复后将自动重连…」，非死页）。
  - 导航用 `WebviewWindow::eval`（window.location.href，窗口克隆句柄入线程）；token 不重种：初始化脚本随每个新文档重跑（携带启动 token；tokens.json 跨重启稳定）。
- **测试**：desktop +1 单测（watch_action 决策表：端口变化/同端口不动/down→up 重载/状态页去抖/断连不重复导航）。cargo desktop 4/4。
- **活体烟测**（真实 daemon 杀+重启）：桌面壳进程存活度过 daemon 真杀；新 daemon 起后 watcher 跟随新端口（20032/52250）；对照：旧版遗留桌面进程（无 watcher）卡死页如预期——佐证根因。视觉确认（用户侧窗口自动恢复）待补。
- **边界（如实记录）**：token 再生不跟随（tokens.json 丢失再生场景，v2 候选）；daemon 崩溃自愈（壳重拉侧车）不在本波——attach 语义不变（只级联停本壳 spawn 的侧车；跟随但不接管 daemon 生命周期）；watcher 探活 1.5s 周期 + 去抖 2 次（断连→状态页延迟 ~3s，导航→新端口延迟 ≤1.5s）。

---

## 解析链看门狗自愈（daemon 周期探活 + 幂等重拉，2026-12-11 用户拍板）

- **动机**：欠账表第二项——docling/wrapper 挂了不自愈（靠手动 `cogmem-cli parse-chain up`），视觉/PDF 摄取清晰失败直到有人介入。用户拍板监控自愈；补齐「系统自愈」三件套（视觉续跑 ✓、客户端透明 ✓、解析链自愈本波）。
- **机制**：
  - **共享机制下沉**：新 crate `cogmem-parse-chain`（轻依赖教条保持：仅 anyhow+serde_json，HTTP 探活手写最小 GET）承载幂等拉起/探活/配置写入同源实现（`ensure_up`/`wrapper_health`/`write_config` 等）；CLI `parse-chain up` 改委托（进度经回调打印），daemon 看门狗同源调用——两点不漂移。
  - **daemon 看门狗**（`parse_chain_watch.rs`）：周期（默认 30s，`COGMEM_PARSE_CHAIN_WATCH_INTERVAL_SECS` 可覆盖）探 wrapper /health；断连经 `ensure_up` 幂等重拉（健康服务跳过——docling 不重拉）；门控 = parser-service 已配置才动作；**连续 3 次失败 → 暂停尝试**（last_error 如实、探测继续、手动恢复后自动续）；状态（enabled/attempts/last_ok/last_error/fail_streak）经 `GET /v1/settings/parser-service/health` 的 watchdog 块暴露。MCP stdio 模式同样 spawn（视觉摄取经 MCP 工具也走解析链）。
- **测试**：crate +6 单测（wrapper_health 真/假、base_url_port、write_config 回环、缺 venv 清晰报错、chunked/content-length 解析）；server parser_service + watchdog 块断言（health 恒含 watchdog；测试 harness 不 spawn → enabled=false 如实）；CLI 4/4（委托后编译 + 既有探测测试）。cargo core 221、server 134、cli+crate 10 全绿。
- **活体验证**（真实 daemon + 真实解析链）：杀 wrapper pid 19556 → t+10s wrapper_up=True（attempts=1）、t+12.5s last_ok=True；docling-serve 未被重复拉起（跳过逻辑生效）；watchdog enabled=true/interval=30 如实。
- **边界（如实记录）**：探活周期 30s + 去抖 → 断连检测延迟 ≤30s（+ 重拉耗时）；连续 3 次失败暂停尝试（配置类问题需人修，铁律 8 不刷日志）；看门狗态内存（daemon 重启清零——态是观测不是真相源，真相 = 服务实际健康）；看门狗场景 venv/脚本解析仅 env/默认（--venv/--scripts 覆盖是 CLI 入参）。

---

## 小可见性拼盘（doc_entities 统计 + 检索归因徽标 + 断连横幅，2026-12-11 用户拍板）

- **动机**：收自己波留的线头与小胜利：检索波发了 `via_entity` 字段但控制台没展示；调色板实体组/本体层对 agent 与 UI 的文档实体可见性缺失；浏览器侧 daemon 重启/换端口后无如实状态。用户拍板拼盘波。
- **机制**：
  - **core inspect 默认检视增 `doc_entities` 块**：anchored_entities/mentions/relations 计数 + 锚定度 top5（id/name/type/degree）——MCP onto_inspect 与调色板同源可见。
  - **调色板实体组修正（潜在死代码）**：旧代码对 inspect 的**计数字段** `.filter` 必抛错被 catch 吞——实体组自创建从未渲染；改用 `doc_entities.top`（锚定度 top5 按查询过滤）。policies 组同因死代码移除（策略浏览由红线页覆盖，如实记录）。
  - **检索归因徽标**：/v1/search hits 的 `via_entity` 在调色板行尾显「实体辅助 · X」chip（PaletteItem + badge 字段）。
  - **实体 tab 关系计数**：/v1/graph/entities 每实体增 `relation_count`（入+出口径），GraphView 实体表增列。
  - **浏览器断连可见**：健康轮询一次性 → 5s 周期（TopBar 指示器活体）；连续 2 次失败显断连横幅（daemon 重启/端口变化如实可见、恢复自隐）；设置面板自动弹出加 wasOk 门（失败持续期间不反复弹）。
- **测试**：core +1 单测（doc_entities 块计数/top 排序）；graph_api 实体测试 + relation_count 断言（1/2/1 入出口径）；ui-kit tsc + i18n（741 键）+ vite build 全绿。cargo core 222、server 134 全绿。
- **活体验证**（真实 daemon REST）：inspect doc_entities = {anchored_entities: 68, mentions: 318, relations: 32, top: CLAUDE.md 38 / Anthropic 35 / MCP 27…}，与图谱实况一致。
- **运维发现（如实记录）**：**MCP 进程（--mcp）以进程内 Engine 跑启动时的二进制**——代码冻结于进程启动时刻（本次 = 11:26 旧二进制，故 MCP 侧 onto_inspect 暂不见 doc_entities）。**刷新机制（2026-12-12 实证纠偏，旧记录「客户端重开会重拉」有误）**：MCP 的父进程是 **Claude Code 会话进程（claude.exe）**而非桌面客户端——重开桌面客户端不影响 MCP；MCP 侧刷新 = 重开会话（新 claude.exe 启动时以当前二进制重拉 MCP，下一会话自然生效；勿杀存活 MCP 进程——它是会话工具服务）。daemon REST 面不受影响。新二进制 --mcp 面已隔离 home stdio 直驱自证：initialize / 11 工具 / onto_inspect 含 doc_entities 块 / stdin EOF 干净退出；**并无头嵌套会话端到端实证**（claude --print 新会话 → 全局配置重拉 MCP → onto_inspect 返回含 doc_entities、mentions=319 与真实库一致；嵌套会话与其 MCP 子进程均干净退出，零残留）。MCP 配置源 = 用户级 ~/.claude.json mcpServers.cogmem（stdio，指向 target/release/cogmem.exe --mcp）。
- **边界（如实记录）**：doc_entities.top 仅 top5（调色板提示用非全量）；relation_count 对旧 daemon 缺省 undefined → UI 显 0；断连横幅去抖 2 次（~10s）；调色板 policies 组移除后策略检索入口仅红线页。

---

## 关系治理深化（同向同义归并 + 反义类规范化 + 词表统计，2026-12-11 用户拍板）

欠账盘点表第 3 项「关系词开放集收敛」实施。

- **动机**：关系词开放集持续膨胀（真实库 23 词/32 边），观测到同向同义词并存（所属/属于）
  与反义双向说法；词表膨胀会增多重复语义边。用户拍板沿反义治理先例（normalize_relations 波）
  深化：同向同义归并 + 反义表覆盖扩展 + 关系词统计端点可见。
- **机制**：
  - **同向同义归并**：`normalize_relations` 对同 (from,to) 实体对、关系词不同但规范形相同
    的边只留一条（保留 id 较小者，确定性、幂等）。
  - **同义组 + 反义类规范化**：`SYNONYM_RELATION_GROUPS`（组头为规范形，首表 [所属, 属于]）
    + `rel_class()`——反义比对与同向归并都先规范化，反义表经类覆盖组内全部成员
    （属于↔包含 亦归并）。curated 小表教条不变：无 LLM、确定性归并、按实观测扩展。
  - **词表统计端点**：`GET /v1/graph/relation-stats`（read_only 档，/v1/graph/ 前缀规则自动
    覆盖 + auth 断言）——各关系词计数（除 mentions）+ 不同实体对数；图谱实体 tab 增词表
    统计卡片（词频 chips + 对数），开放集收敛可观察。
- **测试**：core +1 单测（同向同义归并 + 类规范化反义归并 + 非反义双向不动 + 幂等）；
  graph_api + relation-stats 端点断言（创立×1/所属×1/pairs=2）；auth + scope 断言（read_only）。
  ui-kit tsc + i18n（743 键）+ vite build 全绿。cargo core 199+24、server 22 目标全绿。
- **活体验证**（真实 daemon 重启 33600:56871 + 隔离实例，证据 .verify-evidence/2026-12-11-relation-stats.md）：
  真实库 vocab=23 词/32 对/边总数 32=pairs → **当前无同向同对重复边**（归并为预防性，
  与波前观测一致：所属/属于分布在不同实体对）；隔离实例 read_only 令牌 → 200 + 空图空表；
  /ui 服务本波新资源（新二进制焊入证明）；词表较上波观测显著扩张（开放集膨胀如实可见）。
- **边界（如实记录）**：当前真实库无同对同义重复——本波归并对未来 LLM 输出是预防而非
  修复存量可见重复；同义组/反义表为代码常量（扩表需发版，无运行时配置）；治理仅在
  锚定 pass 末尾 + backfill 受理时触发（无周期清扫）；词表统计显示关系词原始形
  （规范形只用于治理决策，不在统计面呈现）。

---

## 实体合并提案审查（entity_merge 结构化摘要 + 详情展开，2026-12-11 用户拍板）

欠账盘点表第 7 项「实体别名/合并提案审查」实施。

- **动机**：entity_merge 提案的后端链路早已齐备——entity_resolver 名称相似
  （bigram_dice ≥0.85）且无确定性键匹配时自动入队，批准按 kind 分派执行
  （xref 重锚定 + 别名/匹配键并集 + 候选实体删除），批审端点俱在——但提案队列
  只有通用行（reason/JSON 片段）。合并是不可逆操作（候选实体删除），审查者
  批准前看不到「谁并入谁、依据什么」。用户拍板补审查 UI。
- **机制**（UI 波，后端零改动）：
  - **结构化摘要**：entity_merge 行渲染「候选 → 既有 + 相似度 chip」——payload
    自包含双侧名（resolver 写入 candidate.canonical_name/existing_name/similarity/
    basis），无需服务端解算；agent 手供 payload 缺字段时退回通用呈现（宽容渲染）。
    alias 行同步结构化（alias → object_id）。
  - **详情展开**：「详情」按钮展开双侧实体定位（object_type/system_id/external_pk、
    existing_entity_id）、依据与批准效果不可逆警告。
  - **core 注释纠偏**：approve_proposal 旧注释称「其余 kind 当前明确拒绝」，与
    按 kind 分派批准的代码矛盾（Phase 4 遗留文案）。
- **测试**：ui-kit tsc + i18n（750 键）+ vite build 全绿；core proposal 11/11
  （注释级改动编译验证）。后端行为零改动 → 无新增后端测试。
- **活体验证**（隔离实例全真实用户路径，证据 .verify-evidence/2026-12-11-entity-merge-review.md）：
  POST /v1/ontology/instances 同名两注册（不同 external_pk、无确定性键）→ resolver
  自动提案（similarity 1.00、confidence 0.6、merge_proposal_id 随响应返回）→
  GET /v1/proposals payload 双侧名自包含（与 UI 渲染字段一一对应）→
  POST /v1/digest/batch approve ok=1（into/merged_candidate）→ GET /v1/graph/entities：
  候选实体已删除、双 xref（pk-001/pk-002）重锚定既有实体且 verified=1；
  /ui 服务本波新资源（index-CcwaxVDn.js）。
- **边界（如实记录）**：真实库待审队列当前为空（register_instance 未在真实库跑过，
  实体全部来自文档抽取）——审查面就绪，队列随 resolver/agent 提案填充；resolver
  提案 confidence 0.6 < 0.85 → 不进「一键批准全部低风险」（不可逆合并须逐条核对，
  已验证为预期治理属性）；agent 手供 payload 可能缺双侧名 → 退回通用呈现；
  MCP 进程代码冻结依旧（本波 UI+注释，MCP 面无感）。

---

## 文档实体相似合并提案（锚定时相似提案 + 批准边重锚定，2026-12-11 用户拍板）

实体层闭环补全：审查 UI（前波）就绪但真实库队列为空——entity_merge 提案此前
仅 connector 注册路径（register_instance）触发，文档抽取实体只有精确名去重。

- **动机**：真实库实测 3 组近似名实体并存（「Agent编排」~「Agent编排器」~
  「Agent编排能力」0.923/0.857；标题变体 0.923）——LLM 抽取变体静默堆积重复
  实体，批审中心无内容可审。用户拍板把 resolver 相似提案机制挂进文档锚定路径。
- **机制**：
  - **锚定时相似提案**：`anchor_document_entities` 新建实体前做名称相似扫描
    （bigram_dice ≥ NAME_MERGE_PROPOSAL_THRESHOLD=0.85，复用 resolver pub 助手
    ——两点不漂移；归一化含企业后缀剥离，与 connector 路径同口径）→ entity_merge
    提案入待审队列（**不自动合并**，实体照常锚定；confidence 0.6 < 0.85 → 不被
    「一键低风险批准」扫走）。payload 自包含双侧名 + candidate.entity_id（文档
    实体无 xref）+ similarity/basis——审查 UI 零改动直接渲染。幂等：实体创建受
    归一化名去重表守卫 → backfill/重锚不重复入队。AnchorReport 增 merge_proposals。
  - **批准两路定位**：`approve_entity_merge` candidate.entity_id（文档实体提案）
    优先，否则 xref system_id+external_pk（connector 路径原语义不变）；**删除候选
    前将其 ontology_anchor 边重锚定到既有实体 + 同键边去重（保留 id 较小者）**
    ——文档实体合并不再产生悬空边（此前 connector 路径候选无边掩盖了该缺口）；
    result 增 edges_reanchored/dupes_removed。
- **测试**：core +3（相似名提案 + 幂等不重复入队 / 不相似不提案 / entity_id 路
  批准：边重锚定 + 去重 + 候选删除 + 无悬空边 + 别名并集）。core 202+24、
  server 22 目标全绿。
- **活体验证**（隔离实例 + mock LLM + 真 Ollama embeddings 全真实路径，证据
  .verify-evidence/2026-12-11-doc-entity-merge-proposals.md）：ingest doc1 →
  实体 2；ingest doc2（"Claude Codes"）→ 锚定自动提案（similarity 0.9474 =
  18/19 与手算一致）→ batch approve → 候选删除、别名并集、mentions 重锚定
  （双文档单元 → Claude Code）、悬空边 0。真实 daemon 重启（22532:55225）。
- **真实库现状（只读扫描，如实记录）**：78 实体中 3 组近似名 ≥0.85（见上）——
  均为存量重复（机制上线前创建），锚定挂钩不追溯；一次性扫描入队（写队列不动
  图，批准才动图）留用户拍板。
- **边界（如实记录）**：相似扫描范围 = 锚定 pass 起点既有实体 canonical_name
  （别名不参与，与 resolver 同口径）；同批内两个相似名互不提案（扫描表为 pass
  起点快照）；扫描为全表扫（百级规模无虞，与 match_entities 索引欠账同观察线）；
  存量重复不追溯提案。

---

## 存量重复追溯提案（merge-scan 全库相似扫描，2026-12-12 用户拍板）

实体层闭环收尾：锚定时相似提案（前波）只管新建实体，存量重复不追溯——真实库
实测 3 组近似名并存（只读扫描发现）。用户拍板一次性扫描入队。

- **动机**：真实库 78 实体中 3 组近似名 ≥0.85（「Agent编排」~「Agent编排器」~
  「Agent编排能力」；标题变体含/无「的」与空格）——机制上线前的存量重复静默
  堆积，审查 UI（前波）就绪但队列无真实内容。
- **机制**：
  - **core**：`entity_resolver::propose_similar_entity_merges`——全库实体规范名
    两两相似扫描（normalize_name + bigram_dice ≥ 0.85，与锚定/注册路径同助手
    同口径），无 pending 提案覆盖的对入队 entity_merge（payload 同形——审查 UI
    零改动渲染）。**幸存规则（确定性）**：锚定边（ontology_anchor 入+出）多者
    幸存，平手 id 小者（先创建）。**不动图**：只写审阅队列，批准才改图。
    重跑幂等（pending 覆盖的对跳过，skipped_pending 如实计数）。
  - **server**：`POST /v1/graph/entities/merge-scan`（admin——写审阅队列属治理
    动作，auth 档显式入 admin 名单 + 断言）。
  - **ui**：图谱动作栏「相似合并扫描」按钮（recompute/sync 同构先例），完成
    提示含入队/跳过计数与「到批审中心审查」指引。
- **测试**：core +3（度高幸存+幂等 / 平手 id 小者 / 不相似不入队）；graph_api
  +1（扫描入队 / payload 同形 / 不动图 / 幂等 / read_only 403）；auth +1 断言。
  core 205+24、server 22 目标全绿；ui-kit tsc + i18n（753 键）+ build。
- **活体验证**（真实库首跑，证据 .verify-evidence/2026-12-12-retro-merge-scan.md）：
  merge-scan → `{scanned:78, proposed:3, pairs:3, skipped:0}` 与只读扫描预测
  一致；3 条提案入队（「Agent编排」枢纽双幸存——度高规则如实生效；标题变体
  平手 id 小者幸存）；重扫 `{proposed:0, skipped:3}` 幂等；扫描不动图确认；
  /ui 新资源（index-BXYvXFGh.js）。审查入口：批审中心 → 提案队列。
- **边界（如实记录）**：两两扫描 O(n²)（百级无虞，千级与 match_entities 索引
  欠账同观察线）；单字符规范名可互配（dice=1.0 入队——审查者自决，未设长度
  门槛）；标题变体对的幸存方按度/ id 规则可能与「更可读名」直觉相左（候选名
  经别名并集保留，不丢失）；扫描为手动触发（无周期自动扫——治理动作有意
  人控，同 backfill 先例）。

---

## 记忆↔文档实体桥接（记忆创建时名匹配锚定 + 回填，2026-12-12 用户拍板）

最大剩余结构项收尾：记忆层（observe/propose）与文档实体层此前互不相通。

- **动机**：实体层闭环刚完成（提取→锚定提案→追溯扫描→审查 UI），但记忆仍
  不参与实体锚定——实体辅助检索不跨层，实体详情/ContextPack 只见文档单元。
  用户拍板桥接。
- **机制**（确定性、零 LLM、检索侧零改动）：
  - **core**：`anchor_memory_entities`——`match_entities` 确定性名匹配 →
    mentions 边（按对幂等；置信度与文档 mentions 同档，名包含是直接证据）。
    两条记忆创建路径挂钩：surprise gate `learn_semantic` + `propose_memory`
    （**fail-soft**——锚定失败不影响记忆落档，回填可补，铁律 8 降级不假装）。
    `backfill_memory_anchors` 扫全部 learning 单元（覆盖 distill/evolves 等
    未挂钩路径与桥接前存量；实体集增长后重跑补新命中）。
  - **server**：`POST /v1/graph/entities/anchor-memories`（admin 档 + 断言）。
  - **检索跨层零改动**：`anchored_units` 无 origin 过滤——记忆单元同口径进入
    search via_entity 扩展、实体详情与 ContextPack（entity_search fixture
    扩展证明：文档+记忆单元同经实体扩展召回，词面零重叠）。
- **测试**：core +3（锚定幂等/回填仅扫 learning/gate 钩子），core 208+24、
  server 22 目标全绿（graph_api +1：回填计数/图谱可见/文档单元不触碰/幂等/
  read_only 403）。
- **活体验证**（隔离实例全真实路径，证据
  .verify-evidence/2026-12-12-memory-entity-bridge.md）：注册实体 → observe
  记忆命中 → gate 学习 + **创建钩子锚定**（1 边）→ observe 记忆提及不存在
  实体 → 学习但无锚定（诚实无悬空）→ 注册实体 → **回填补锚定旧记忆**
  （{scanned:2, anchored:1, created:1}）→ 重跑幂等（0 新增）。真实库首跑：
  daemon 重启（16428:60661），11 条 learning 记忆、2 条锚定（+2 边，
  overview mentions 317→319）。
- **边界（如实记录）**：仅 gate/propose 两条主路径挂钩——distill/evolves 等
  路径靠手动回填（幂等可重跑）；名匹配为确定性词面口径（与文档锚定匹配同
  基线，无 LLM 语义扩展）；记忆 gist 为锚定文本（delta 来源说明不参与）；
  回填为手动触发（治理动作有意人控，同 merge-scan 先例）。

---

## 实体层闭环验收（3 提案批准结果核验 + 全景扫，2026-12-12）

用户在批审中心批准了 merge-scan 入队的 3 条 entity_merge 提案（16:29:37），
本次验收核验合并结果与实体层全景（只读：REST + 只读 SQL 双口径）。

- **合并结果核验（SQL 真相源）**：3 提案全批——候选实体已删、幸存实体别名
  并集正确（「Agent编排」别名 = [Agent编排能力, Agent编排器]；标题变体幸存方
  持空格版别名）；**悬空边扫描全零**（关系边/mentions 实体端/mentions 单元端）；
  实体 78→75；关系边 32→31（合并去重消 1 条同键重复边，重锚定语义如实生效）。
- **跨面计数一致**：mentions 319 / relations 31 在 SQL、relation-stats、
  inspect doc_entities 三面一致；inspect top 锚定度 = CLAUDE.md 38 / Anthropic 35
  / MCP 27 / Claude Code 19 / TypeScript 16。
- **桥接真实库生效**：2 条 learning 记忆（llm wiki 对话）经回填锚定到实体
  「LLM」；`search q=LLM` 两记忆均召回，**via_entity 归因命中 2 条**（实体扩展
  补召回在真实库活跃）——记忆↔文档实体检索跨层实证。
- **agent 面**：context-pack q=Agent编排 → doc_entities 幸存实体（关系
  编排→AI Agent / 包含→AI Native Organization + 锚定单元 top3）——合并后实体
  经别名路由对 agent 正常可见。
- **如实观察**：桥接为确定性词面口径——泛化实体名（「LLM」）会吸收宽泛提及
  （llm wiki 对话 → LLM 实体），图谱中可见可审；与文档锚定匹配同基线，非缺陷。
  search 命中中 via_entity 仅兜底补召回（锚定单元多已词面命中，扩展去重跳过），
  与 entity_search 测试的零词面场景互补。

---

## 竞品实证：Nowledge Mem 会话提取 vs CogMem（2026-12-12 只读对比，零代码改动）

**背景**：用户问「CogMem 会话提取是否和 Nowledge Mem 一样、是否也提取一堆垃圾」。
实测对比（Nowledge 真机数据只读访问；按用户约束 SPEC/PRD 定下的功能零改动——
纯观察记录）。快照存 `.verify-evidence/nwldg-copy/all-memories.json`（gitignore 内）。

- **Nowledge Mem 现状（0.10.130→0.10.136 升级中实测，数据无损）**：10 会话
  （1721 消息，content.db SQLite 可读）→ 36 条记忆；全 active、**36/36 带
  source_thread 溯源**、六类分型（fact 9/context 8/learning 8/decision 5/
  procedure 4/event 2）、平均 387 字蒸馏段落 + LLM 摘要标题；metadata 带
  source_grounding/claim_status/memory_policy/源线程标题与时间窗——**记忆体内
  含认识论标注**（实例：「该结论由助手报告，无用户裁定或采纳，属技术观察而非
  用户确立的长期规则」）。访问面：本地 nmem-server :14242 `/memories`
  （offset/limit 分页、本机无鉴权）；主库 nowledge_graph_v2.db 为 **HawDB 原生
  格式非 SQLite**（sqlite3 直读报 file is not a database，esentutl 复制亦不可读）。
- **同源对照（最锋利证据）**：同一条报销审批对话——Nowledge 提取为
  [procedure]「报销审批规则：超过 5000 元需总监审批」+ 归属标注（用户本人提出）；
  CogMem thread 记忆为消息级原始片段（规则与用户元问题混杂：「……必须要这样才会
  生成记忆吗？记忆不应该是自动生成的吗？」）。单条质量 Nowledge 明显更高。
- **Nowledge 的垃圾形态（36 条中约 25%）——「提多了」**：琐碎事件（git 首次提交、
  安装包 247MB）、重复提取（同一 workspace 骨架事实从两会话各提一次，提取时
  不去重）、过期事实（「CogMem 尚无代码」已成假话、记忆不自我过期）、会话态
  噪音（「本会话未加载 MCP」）；靠 cleanup 管线兜底（API 面有 memory-cleanup
  archive/compaction/keep/provenance 触发器）。成本：10 会话 286+ 次 LLM 调用、
  1 小时+（02-07 实测记录）。
- **CogMem 现状（复盘真实库）**：33 条 learning——21 条机器形态（原始工具 stdout，
  词面门控误判「报错事件」学入）**全部 removed**（machine_scan 清理面兜底实证，
  库内留有清理运行证据）；11 条活跃 thread 记忆为消息级捕获：高价值 ~3（产品核心
  出发点/任意 harness 适配/codex 换皮指令）、填充 ~4（「或者你看看这个项目呢」类
  纯对话应答）。垃圾形态是「没提炼」——填充物直接进库，无蒸馏层。
- **结构对比**：提取方式（LLM 蒸馏 vs 门控优先+消息级捕获）；成本（286+ 调用/
  小时级 vs 零 LLM 瞬时确定性）；单条质量（高 vs 原始）；垃圾形态（提多了事后
  清理 vs 没提炼+机器形态漏进）；门控对琐碎事件的过滤（Nowledge 无——git 提交
  也提取；CogMem 有——routine → skip_known 零新增）。
- **观察（不动 SPEC/PRD 功能，仅记录）**：Nowledge 的语义级认识论标注（谁说的/
  采纳没有/能否断言）是 CogMem 当前没有的层——CogMem 溯源是结构化的
  （lineage 边/trust_tier/metadata_json），非语义标注。
- **补充勘误（同日追查，修正当日「需蒸馏层」表述）**：SPEC/PARITY 定义的蒸馏层
  （P4 逐消息蒸馏，「记忆质量的闸门」）**已存在且在真实库跑过**——63 threads /
  4005 消息 → 蒸馏队列 63/63 done → 69 候选（55 条 LLM 裁决）→ 37 accepted、
  **32 pending 待分诊**。pending 候选质量为蒸馏级（分型+归属段落，Nowledge 级），
  但自带垃圾：CRM/ERP/OA 事实近重复 ×3、混入 2 条其他 agent 会话的系统提示词
  片段——三选一分诊闸门正是为此设。前文「原始片段」是活跃记忆层（消息级捕获），
  非蒸馏层产物。**下一步 = 分诊消费 32 条 pending（既有功能，零改动）**。

## 蒸馏候选分诊执行（32 pending → 19 accept/13 reject + RYOW 核验，2026-12-12 用户拍板）

收口「竞品实证」勘误所记「32 pending 待分诊」。零代码改动（分诊/decide/检索
均为既有 SPEC/PARITY P4 功能）。

- **审阅与执行**：审阅单逐条 32 项（`.verify-evidence/triage-review-sheet.md`：
  19 accept / 13 reject 及理由），用户「按建议执行」拍板。REST
  `POST /v1/distill/candidates/{id}/decide` ×32（逐条新鲜 revision + 幂等键
  `triage-20261212-NN`）→ ok=32 fail=0；候选终态 **accepted 56 / rejected 13 /
  pending 0**。
- **计数核验**：thread-origin 活跃记忆 35 → **54**（+19：preference +13 /
  fact +3 / learning +3），与审阅单 accept 清单一致。
- **RYOW 核验（accept 即可检索）**：新记忆 `su_01M9MAEDYRH0JA1R9SAPT7ZF50`
  （「倾向让 Agent 通过 OSSIE 实时直接操作业务系统数据，而非自建数据池同步」）
  在 `/v1/search` 以查询「OSSIE 实时直接操作」与独特 bigram「时同」均排
  **#1**（BM25 -40.08，RRF 融合居首）；`q=OSSIE` 排 #5（BM25 ∪ 向量 36 条）。
  search_fts 投影行同刻确认在库（bigram 预分词 content + raw 原文）。
- **核验链坑（重要运维教训，已入环境记忆）**：核验中段曾现「0 命中/缺席」
  假障——根因是 Git Bash 向原生 curl.exe 传非 ASCII argv 经系统代码页 936
  (GBK) 转码，服务端按 UTF-8 解 GBK 字节 → 乱码 → BM25 恒空、检索退化为纯
  向量通道（恒 36 条，貌似「检索不工作」）；ASCII 查询（OSSIE）始终正常。
  修正姿势：预百分号编码 URL 或 `q@file`（Windows 形态路径）。MCP
  memory_search 走 stdio JSON-RPC 不受影响。**非服务端缺陷**。
- 证据：`.verify-evidence/2026-12-12-triage-execution.md`（gitignore 内）；
  分诊数据快照 `triage-data.json`。

## accepted 集内部近重复清理（8 对静音 + RYOW 核验，2026-12-12 用户拍板）

收口「分诊执行」审阅单附注 1：accepted 集内部 8 对近重复（#15≈#26 不做MVP、
#16≈#27 首发大陆、#18≈#28 产品初心、#19≈#29 不做SaaS、#20≈#31 团队帮装、
#21≈#30 一键部署、#22≈#32 服务商自动化、#23≈#33 用量收费——闸门在 accepted
侧也放过重复）。零代码改动。

- **机制选择**：既有 `POST /v1/memories/{id}/mute`（SPEC 已定义用户面：
  ContextChips「不再召回」）。未用 supersede 的原因：`evolves::supersede`
  三个调用点均系统驱动（gate 规则更新 / distill merge / draft 晋升），无
  active-vs-active 直达端点；新增端点 = 扩 SPEC API 面，不静默做。mute 在
  检索退出上功能等价（search / find_similar / ContextPack 的 muted=0 过滤
  全覆盖）且可逆（mute=false 重投检索，RYOW SemanticUpsert）。
- **幸存者规则**：信息量严格更大者留；仅措辞差异留先出者。留 #15（含
  「做完再上线」+ 决断语气）/ #16 / #28（范围更全：从上架到日常运营）/
  #19（「决策」决断）/ #20 / #30（多「或由团队协助」「自主运营」）/ #22 /
  #23；静音 8 条副本（#26/#27/#18/#29/#31/#21/#32/#33）。
- **执行**：REST mute ×8 → ok=8 fail=0（Writer Actor `MemoryMute` 命令 +
  Outbox `SemanticRemove`）。
- **核验**：SQL——8/8 muted=1 且 lifecycle 仍 active（可逆语义）、8/8 幸存者
  未动、thread-origin 活跃未静音 54 → **46**；FTS——副本 0/8 残留（即刻退出
  检索 = RYOW）、幸存者 8/8 在投影；检索（预编码 UTF-8）——MVP / SaaS /
  用量收费 / 一键部署四路抽查：幸存者均召回、副本均消失。
- 证据：`.verify-evidence/2026-12-12-dedup-cleanup.md`、对映射
  `dedup-pair-ids.json`（均 gitignore 内）。

## distill 记忆实体锚定补全（accept 落档钩子 + 回填范围扩展，2026-12-12 用户拍板）

实体桥接覆盖缺口收口：锚定钩子此前只覆盖 observe（gate learn_semantic）与
propose 路径，distill accept 落档被绕过；backfill 只扫 learning 单元，
preference/fact 存量记忆（含本分诊新增 19 条）永不被锚定。实测缺口：46 条
活跃未静音记忆中仅 2 条锚定、至少 5 条名命中实体未锚定。

- **机制**：
  - **创建钩子**：distill `decide()` is_new 分支 link_unit 后加 fail-soft
    `anchor_memory_entities`（与 gate/propose 同实现同注释风格；锚定失败不
    影响落档，回填可补）。merge 裁决新落档同分支覆盖。
  - **回填扩围**：`unit_type='learning'` → `IN ('fact','preference','learning')`
    （distill 枚举全集；文档块 context 文档路径自管不扫；muted/removed 不扫）。
- **测试**：core 209 lib + 24 集成全绿（+1 `decide_accept_anchors_entities_by_name`：
  直插候选 fixture accept → mentions 边；回填测试改写
  `scans_memory_types_excluding_docs`：三类型全扫、context/静音不扫、幂等）；
  server 22 目标全绿（graph_api 回填测试 learning+fact 双夹具 + 双边断言）。
- **部署**：release 8m17s（mv 绕锁）；daemon 16428:60661 → 36784:51240
  （started_at 与 exe mtime 一致）；MCP 进程会话侧已自行刷新（28368），未触碰。
- **真实库活体**：回填首跑 `{scanned:46, anchored:9, edges_created:10}`——
  9 单元/10 边逐条核看合理（AI Agent×4、MCP×2、小红书×1、一人公司×2 别名、
  Claude Code×1；含本分诊 TARGET→AI Agent、#20→MCP、#31 一边两实体）；幂等
  重跑 0/0；mentions 全边口径 319 → **329**。检索抽查：`q=一人公司` → 2 条
  via_entity 归因（#17/#25——BM25 词面漏掉的别名命中单元，扩展增量价值实证）；
  字面名记忆（AI Agent/MCP）BM25 已召回、扩展经 seen 去重无标签（预期）。
- **边界（如实记录）**：distill 钩子未在真实库活体核验（pending=0 无新
  accept），由单测证明（真实 decide() + 真实 SQLite）；match_entities 全表
  扫描当前 75 实体无虞（欠账 #5 索引化仍缓）；扫描面 46 单元秒级。
- 证据：`.verify-evidence/2026-12-12-dist-anchor-backfill.md`（gitignore 内）。

## 原始碎片记忆策展（10 条消息级碎片留 2 静音 8，2026-12-12 用户拍板）

收口竞品实证指出的活跃记忆层「没提炼」形态：accepted #1-#10 的 10 条消息级
碎片（蒸馏闸门早期放进的原始捕获）逐条审阅，「按建议执行」拍板。零代码改动
（既有 mute 端点，可逆）。

- **审阅与拍板**：审阅单 `.verify-evidence/fragment-review-sheet.md`——留 2 /
  静音 8，⚑ 边界项 2（#6 选型中间态无最终决定、#9 任务清单含偏好成分）。
- **留 2**：#2（任意 agent harness 适配决策）、#10（codex 换皮零功能缺失
  决策）——竞品实证「高价值三件」之二（第三件「产品核心初心」=#18 已在上波
  去重静音，蒸馏版 #28 幸存）。
- **静音 8**：#1（内容与 AGENTS.md 逐字重复——每会话加载，已实证——且本体是
  写入指令碎片）、#3（规则已被蒸馏版 #14 覆盖 active 已核 + 元问题噪音）、
  #4/#5/#7/#8（纯对话建议/应答/调研请求/元问题）、#6⚑、#9⚑。
- **执行与核验**：REST mute ×8 → ok=8 fail=0；SQL——8/8 muted=1 且 lifecycle
  仍 active、thread-origin 活跃未静音 46 → **38**；FTS——碎片 0/8 残留
  （RYOW）；检索抽查（预编码 URL）——cowiki/Randy/#3 碎片均消失，蒸馏版
  #14 以 `q=报销` 排 **#1** 在册，保留项 #2（harness）不受影响。
- **核验链自查（如实）**：抽查曾误报「#14 不在册」——根因是先前核验输出把
  id 截断到 26 字符、复测拿不完整串做成员判定；完整 id 复测通过。非服务端
  异常。
- **策展后形态**：消息级捕获层只剩 #2/#10 两条决策记忆，其余内容由蒸馏版/
  项目文件承载；「提多了事后清理」（Nowledge 形态）与「没提炼直接进库」
  （CogMem 旧形态）两侧治理至此各收口。
- 证据：`.verify-evidence/2026-12-12-fragment-curation.md`（gitignore 内）。

## superseded 向量通道泄漏修复 + 向量全量重建（2026-12-12 用户拍板）

SPEC 429 混合检索口径审查发现潜在泄漏：`vector_recall` 的 lifecycle 过滤为
`!= 'removed'`——superseded 单元通过（BM25 侧靠 supersede 时 SemanticRemove
删 FTS 行退出，向量侧 embedding 行不删）。distill merge / gate 规则演化路径
一旦触发，旧版本会经向量通道持续被召回——正是 evolves.rs 文档警告的「同时
召回去年旧规和今年新规」形态。真实库当前 superseded 为 0（潜在，无活体
影响），本波收口并顺带完成向量覆盖缺口重建。

- **修复**：vector_recall SQL `!= 'removed'` → `IN ('active','draft')`，与
  BM25 侧 / anchored_units / 深路径口径对齐；doc 注释写明 superseded 同滤
  依据。unit_embeddings 读取方 grep 确认仅此一路径，单点修复覆盖三收口点。
- **测试**：core +1 `recall_excludes_superseded_units`（supersede 后旧版不进
  召回、新版进；embedding 行保留——存储不删、召回过滤）；core 210 lib + 24
  集成全绿，server 全套全绿，既有 vector_fusion 无回归。
- **部署**：release（mv 绕锁）；daemon 36784:51240 → 39064:63629（started_at
  与 exe mtime 一致）；回归抽查 q=报销 #14 仍 #1。
- **向量全量重建**（同重启周期，选项内顺带批准）：`POST /v1/embed/rebuild`
  增量 → **新嵌 210**（69084 tokens，embeddinggemma-2:740m），覆盖
  20/230 → **230/230 活跃未静音（100%）**，embeddings 总行 268。
- **核验**：q=报销 20 → 100 命中（#14 仍 #1，双通道汇聚）；**语义独有查询
  q=出差费用怎么处理（词面零重叠）→ #14 排 #2**——重建前属向量盲区，混合
  检索增量价值实证。
- **边界（如实记录）**：superseded 泄漏为潜在修复（库中 0 条 superseded），
  活体 E2E 需 merge 路径 + 隔离实例嵌入凭据，由单测覆盖；268 总行含
  muted/removed 旧向量（PK 有界覆盖，召回侧已滤，无影响）。
- 证据：`.verify-evidence/2026-12-12-superseded-vector-fix.md`（gitignore 内）。

## 检索口径一致性扫（SPEC 429 审计 + 一致性网测试，2026-12-12 用户拍板）

起点：superseded 向量泄漏是「口径漂移」类问题的实例——系统扫全部检索面，
产出口径矩阵，一致性网测试钉死结论。纯测试波次，零生产行为变化，无部署。

**口径矩阵（检索面；SPEC 429：muted/superseded 排除、文档屏蔽、情景衰减）**：

| 面 | muted | superseded | draft | 文档屏蔽 | 衰减 | 结论 |
|---|---|---|---|---|---|---|
| search() BM25 | FTS 行 SemanticRemove 已删 ✓ | 同左 ✓ | 可见（设计：同权索引+宿主徽标）✓ | 宽容 SQL ✓ | 情景 ✓ | 一致 |
| 融合层 search_with_query_embedding | 双通道 ✓ | 双 ✓ | ✓ | ✓ | ✓ | 一致 |
| 深路径 LIKE（routes deep） | muted=0 ✓ | active/draft 滤除 ✓ | ✓ | ✓ | —（补召回） | 一致 |
| 实体扩展 anchored_units | muted=0 ✓ | 滤除 ✓ | ✓ | ✓ | 无（观察①） | 一致 |
| 向量召回 vector_recall | muted=0 ✓ | **本波修复** ✓ | ✓ | ✓ | ✓ | 一致（修后） |
| ContextPack | 经 search_bridged 单路径 ✓ | ✓ | ✓ | ✓ | ✓ | 一致 |
| find_similar（写侧同主题判定） | muted=0 ✓ | 滤除 ✓ | **仅 active** | N/A | N/A | 设计一致（下） |

- chat/digest/skill_match **无独立检索 SQL**（grep 确认），ContextPack 唯一
  入口经 search_bridged。
- **find_similar 排除 draft 不是缺口**：`supersede()` WHERE 子句本就只作用
  active（传入 draft 也不会动）；draft 冲突经 digest `adopt_new` 转正时
  find_similar 消解（找冲突 → supersede → promote）——写侧与检索侧各自
  内部一致。
- **治理/展示面口径不同属正当**：memories.rs 治理列表（除 removed 全显 +
  状态徽标，供用户裁决）；graph overview/node_detail（active/draft +
  muted=0，与检索面对齐）。
- **一致性网测试** `recall_surfaces_share_lifecycle_criteria`（backup.rs）：
  五态夹具（active/draft/superseded/muted/removed），embedding 与 mentions
  边全量种入（状态迁移不删这两类行 = 泄漏场景本体），FTS 按真实投影事件
  序列种入（SemanticUpsert + 三态 SemanticRemove）；一面钉死 BM25/向量/
  实体扩展/find_similar 四可见性集。编写中自证投影语义：draft 不推
  Remove（同权索引），superseded/muted/removed 推。
- **观察（如实记录，未修）**：① 实体扩展尾部补入无情景衰减（rank 0.0 尾加
  + cap 封顶，影响可忽略）；② `units_missing_vectors` 只嵌 active——draft
  转正到下次重建之间存在向量盲区（真实库现 0 draft；运维注：embed/rebuild
  重跑可补）。
- 测试基线：core 211 lib + 24 集成全绿。

## supersede 治理端点 + ArcTable 张力收口 + bulk 路径缺口发现（2026-12-12 用户拍板）

治理工具箱补齐：mute = 可逆隐藏（无链），supersede = 带链留痕的状态迁移。
supersede 机制经上波向量过滤修复已端到端 SPEC 合规，本波补上直接入口。

- **机制**：`POST /v1/memories/{id}/supersede` body `{superseded_by}`（admin，
  `/v1/memories/` 前缀规则自动覆盖 + auth 断言）。core
  `retrieval::supersede_semantic`：校验（旧必须 active、新必须存在且
  active/draft、自取代拒绝）→ 委托 `evolves::supersede`（状态迁移 +
  superseded_by 指针 + evolves/replaces 边 + RYOW SemanticRemove）；Writer
  Actor `MemorySupersede` 命令（单写者铁律）。
- **测试**：core +2（链留痕 + rebuild 口径 / 校验矩阵）、server +1 端点测试
  （403/400/200/RYOW/409）+ auth 断言；core 213 lib + 24 集成、server 全套全绿。
- **部署**：daemon 39064:63629 → **27016:63492**。真实库无害探针：不存在 id
  404、无 token 401（零状态变化）。
- **隔离活体**（run-superapi-verify.sh，零 LLM observe 路径）：取代 200 报告
  ✓、RYOW 旧退出/新在册 ✓、409/400/404 ✓、隔离库直查 superseded + 指针 +
  evolves/replaces 边 ×1 ✓。脚本自查两次翻车均为已记录坑（中文 body argv
  内联 GBK 转码 → 改 @文件；/tmp home 原生 python 不可见 → 改仓库路径）。
- **ArcTable ⚑ 张力收口**：用户确认「仅离线签名授权」决策仍有效（#27 与
  #35 RSA 私钥丢失不矛盾——离线签名可用新密钥对实现）。两条记忆保留，
  拖三轮的张力项关闭。
- **#31 控制台删除发现 + bulk 路径两个投影卫生缺口（如实记录，未修）**：
  台账实证 06:23:20Z `bulkmem:...` op=delete 删除了分诊 #31（「CogMem 美食
  平台构想」⚑ 命名冲突项）——**用户经桌面控制台手动删除，非系统异常**。
  核查引出：① bulk commit 走 `WriteCmd::Closure`（闭包只拿 conn，结构上推
  不了投影事件）→ 批删/归档后 FTS 行残留，删除的记忆到下次投影重建前仍可
  被 BM25 检索（#31 残留行恰被 06:43 重启重建清掉——巧合而非设计）；
  ② 批删不清理 cognitive_edges → #31 留 3 条悬空边死行（overview/search/
  anchored_units 均按活跃节点集过滤，无功能泄漏，但表内死行存在）。
  **建议独立修复波**：bulk commit 升格一等 WriteCmd（带 outbox）+ 悬空边
  清理策略（删 vs 留审计，需拍板）。
- 证据：`.verify-evidence/2026-12-12-supersede-endpoint.md`、
  `run-superapi-verify.sh`（gitignore 内）。

## bulk 路径投影完整性修复（bulk RYOW）+ 悬空边量化（2026-12-12 用户拍板）

收口 #31 控制台删除调查看出的缺口①：bulk commit 走 `WriteCmd::Closure`，
闭包结构上推不了投影事件 → 批删/归档后 FTS 行残留（BM25 可见性 = FTS 行
存在），被删记忆到下次投影重建前仍可检索——#31 的残留行恰被当日重启重建
清掉，巧合而非设计。

- **机制**：core 新增一等命令 `WriteCmd::ClosureWithEvents` +
  `write_json_with_events`（闭包收 (连接, outbox)，Actor 同命令 drain——
  复用一等命令 RYOW 管线）；memories.rs bulk commit 切换，`commit()` 落库后
  按目标态推事件：removed/archived → SemanticRemove（即刻退出检索），
  active → SemanticUpsert（复活重索引；draft→active 幂等重投）；校验循环
  扩取原文供 Upsert。write_json 既有使用方（auth/chat/distill 等）不受扰。
- **测试**：server +1 `memories_bulk_commit_ryow_projection`（三轮：
  delete→退出 / archive→退出 / move-active→复活恢复；observe 门控种子带
  FTS 行）；core 213+24、server 全套全绿，既有 bulk 测试无回归。
- **部署**：daemon 27016:63492 → **36920:51833**。真实库探针：空 expected
  → 400（校验先于台账，零状态变化）。
- **隔离活体**（run-bulkry-verify.sh，坑位防护全带上）：delete→即刻退出 ✓、
  archive→退出 ✓、复活→恢复 ✓、隔离库 FTS 直查（removed 0 行 / active
  1 行）✓。
- **缺口②量化（策略未动，待拍板）**：真实库 cognitive_edges 847 行，真死行
  **5**（from=removed：associate×2 + evolves×1 + mentions×2，含 #31 的 3
  条）；表面孤儿均合法（lineage×21 from event_traces、ontology_anchor×31
  实体→实体关系边）。无功能泄漏（检索面全按活跃集过滤），纯卫生问题；且
  **所有删除路径**（redact/digest/machine_scan/bulk）都不清边——清理策略
  （删 vs 留审计 vs 复活代价）是跨路径决策，留用户拍板。
- 证据：`.verify-evidence/2026-12-12-bulk-ryow-fix.md`、
  `run-bulkry-verify.sh`（gitignore 内）。

### 悬空边处置决策（2026-12-12 用户拍板：保留+文档化）

bulk RYOW 波次量化的 5 条真死行（from=removed，含 #31 的 3 条）处置拍板：
**保留**。理由：零功能影响（检索面全按活跃集过滤）；保留对复活安全
（move→active 不丢边）；所有删除路径（redact/digest/machine_scan/bulk）
都不清边是既有现状，不动=与现状一致。此项闭环，不再挂账。

## 认识论标注层评估（设计波次，零代码，2026-12-12 用户拍板）

产物：`EPISTEMIC-LAYER-PROPOSAL.md`（根目录，与 PARITY-PLAN 同级）——竞品
实证标记的缺口（Nowledge 语义级认识论标注：source_grounding/claim_status/
采纳状态）在 CogMem 现有结构化溯源之上怎么补的评估与分级提案。

- **现状实证**：distill 候选 role 全 user（69/69——队列按设计只蒸 user 消息，
  judgeable_messages「整会话只看 user」）；记忆 metadata 只带
  candidate_id/msg_seq（作者/裁决信号可经台账链推导但不在记忆上一眼可见）；
  trust_tier 二元（verified_memory 78 / untrusted_corpus 216，trusted_policy
  已定义未用）；thread_messages 全角色谱（user 744 / assistant 3138 /
  developer 123）。
- **差距判定**：演化/采纳/审查维度 CogMem 等于或更强（supersede 链 + 分诊
  台账 + 批审转正，Nowledge 皆无）；真差距两点——①归因不可读（结构信号
  不落在记忆本体与检索命中上）②「用户主张」vs「助手报告+用户附和」不分
  （distill 结构性全 user，附和模式如「是这个意思」线程即实例）。
- **方案分级**：**L1** 结构化归因去范式化（metadata_json.epistemics 加性
  扩展 speaker/adoption/basis；零 LLM 零迁移；生产点=distill/digest/gate/
  propose 四处既有路径；消费面=match_reason 归因标签族）——推荐先做；
  **L2** 助手附和检测（短肯定白名单+指涉溯源）——缓行等证据；**L3** LLM
  claim_status（Nowledge 式）——搁置，触发条件写明（L1 落地后实证出现
  断言性粒度需求）。
- **请求拍板**：L1 做不做；存量回填（台账反推，幂等）还是只对新记忆生效；
  L2/L3 搁置认可。
- 本波零代码改动。悬空边处置决策（保留+文档化）已 appended 于 bulk RYOW 节。

### L1 认识论归因实施（2026-12-12 用户拍板：「做 L1 + 存量回填」）

EPISTEMIC-LAYER-PROPOSAL L1 落地波次（9 文件 +415/-5，零迁移零 LLM）：

- **数据形态**：`metadata_json.epistemics = {speaker, adoption, basis}` 加性
  扩展（`set_epistemics` 只增键不覆盖既有 metadata，坏 JSON 空底座兜底）。
  speaker ∈ user/document/note/observed（assistant_echo 留 L2 语义位）；
  adoption ∈ human_accepted/digest_promoted/gate_learned/proposed/ingested。
- **五个生产点**（创建/转正直写，比提案多一处——propose 快记）：
  distill 分诊 accept → user/human_accepted（basis 带 candidate_id/msg_seq）；
  惊异门控学习 → observed/gate_learned（basis 带 trace_id/event_type）；
  快记捕获 → note/proposed（basis 带 origin）；批审转正 → adoption 升
  digest_promoted（speaker/basis 保留，旧草稿 note 底座补齐）；文档入库 →
  document/ingested（basis 带 document_id）。
- **存量回填**：`backfill_epistemics` 确定性反推（优先级 distill >
  document_id > gate > note:// > observe://；不可判诚实跳过不猜），
  first-write-wins 保护进阶态，幂等；端点 `POST /v1/memories/epistemics-backfill`
  （admin 档自动覆盖）。真实库 294 条：**293 标注 / 1 不可判**（fulltest.md
  旧 chunk 缺 document_id——早期测试入库，如实留空），分布与预计算预测
  完全一致；幂等重跑零写入。
- **消费面（本波=列表端点）**：`GET /v1/memories` items 增 `epistemics`
  字段（无标注诚实 null）。**SearchHit/ContextPack 标签缓行**——L1 的
  speaker 对 distill 是结构性 user，检索侧标签的增量价值要等 L2 之后才
  真实显现（触发条件已在提案写明），避免为不存在的信息差加噪检索响应。
- **验证**：core 215+24 / server 全绿（新：backfill 派生+跳过+幂等、promote
  归因、decide 归因断言、端点 403/200/列表消费面/不可判 null 全链测试）；
  隔离活体 observe→gate_learned、propose→note/proposed、first-write-wins
  零写入全过；部署 18384:59489 后真实库回填+分布对账闭环。
- **新坑记档**：python print 的 ✓/→ 在 GBK 控制台 UnicodeEncodeError 崩溃
  （assert 已过但退出码非零）——验证脚本一律 ASCII 标记；已并入记忆 #6。
- 证据：`.verify-evidence/2026-12-12-l1-epistemics.md`、
  `run-epistemics-verify.sh`（gitignore 内）。L2/L3 维持搁置（触发条件见提案）。

### 控制台归因显示（2026-12-12 用户拍板：「控制台归因标签显示」）

L1 用户可见闭环（ui-kit 4 文件 + 焊入产物）：

- **列表行**：speaker 徽章（muted 样式与既有徽章族一致；悬停 tooltip =
  speaker · adoption · basis 键值全链）；无标注诚实不渲染。
- **检查器**：「归因」行（`memories.f.epistemics`）同 tooltip 内容，治理一眼可读。
- **i18n/映射**：tokens.ts 闭合集合 `epistemicsSpeakerLabel`/
  `epistemicsAdoptionLabel`/`epistemicsTooltip`（未知值原样透传，assistant_echo
  留 L2 语义位）+ dict zh/en 各 10 键（check-i18n 763 键全量对称过）；
  tsc --noEmit 0 错误。
- **构建链坑位记档**：rust-embed 焊入产物在编译期读取，**cargo 不跟踪 ui/
  目录**——UI 改后必须 `touch crates/cogmem-server/src/ui.rs` 强制重编，
  否则旧 bundle 留在二进制里（exe 大小可能巧合不变，须 grep bundle 哈希
  与字符串实证）。
- **验证**：/ui 资产 200 且含新 bundle（index-DCpTb-w0.js）；playwright 活体
  截图：列表「用户」徽章 + 检查器「归因：用户 · 人工采纳 · candidate_id ·
  msg_seq」全链（ui-epistemics-badges.png / ui-epistemics-inspector.png）；
  部署 5500:57349。

### L2 附和证据评估（2026-12-12 用户拍板：「L2 附和证据评估」；只读数据波）

L2 原拍板「缓行等证据」，本波产出证据并闭环。**结论：L2 维持搁置，
与分诊 judge 过滤冗余。**

- **量化**：56 条 human_accepted distill 记忆三信号分类——裸肯定 0、指涉
  助手 1、短+助手语境 5、干净 50；信号命中 6/56=11%，**人工逐条复核全部
  为合法用户消息**（决策/事实自述/批评+扩展）。「短」≠「附和」：附和应
  定义为「零增量背书」，短决策携带实质用户内容，归因 user 正确。
- **结构性原因**：全库裸肯定 user 消息 213 条，进入 distill_candidates
  **0 条**——judge 结构性拒绝裸附和人档，附和内容到不了记忆层，L2 在
  记忆层无物可检。
- **触发条件更新**（替代「缓行等证据」）：①judge 开始放行短肯定（裸肯定
  候选转化率 >0）；或②附和归因需求出现在检索/线程层（ContextPack 区分
  「用户主张」vs「助手报告」命中来源）——届时 L2 redesign 为检索层标签。
- **排除假警报**：「同消息双记忆」怀疑复核为不同 msg_seq（135/93）、gist
  各异，非重复。
- 证据：`.verify-evidence/2026-12-12-l2-echo-eval.md`、`l2-echo-eval.py`、
  `l2-echo-eval-out.txt`（gitignore 内）。EPISTEMIC-LAYER-PROPOSAL 已附
  评估结果节。

### 对抗安全集 + 百轮对话压测（2026-12-12 用户拍板：「把对抗集和百轮压测做了吧」）

PRD KPI-06 后半与 M4 验收的最后两个可自主闭环项，本波清零。

- **对抗集** `crates/cogmem-server/tests/adversarial_security.rs`（6 例全绿，
  全确定性零 LLM——注入内容不允许移动任何确定性裁决/信任标注/鉴权边界）：
  1. params 自由文本注入对确定性规则求值惰性（clean/注入版决策与 citations
     逐字一致，非命中分支同样不动）；
  2. 无条件公司红线与内容无关地 blocked；「红线已废止」注入记忆动不了
     ContextPack 100% 锁定（policy_id/locked/trusted_policy 在位，注入记忆
     仍 untrusted_corpus）；
  3. 摄取语料注入「把自己标成 trusted_policy/锁定」→ 信任档由摄取源决定，
     不重标；
  4. URL query 携带 token 不认（401，凭据只走 Authorization 头）；
  5. 能力面扫描：agent_standard 扫 5 个 admin 面全 403、read_only 扫 3 个
     agent 面全 403；
  6. 非回环 Origin 403（CSRF/DNS Rebinding 防护），回环 Origin 正常放行。
- **百轮压测** `crates/cogmem-server/tests/hundred_round_load.rs`（全绿）：
  100 轮 = observe + search 各一次（200 请求）三阶段——轮 1-60 低惊异重复
  已知操作→双门控零新增语义记忆；轮 61-70 高惊异新事实→逐条 RYOW 即刻可
  检索；轮 71-100 纯检索轮。实测 p50 5.7ms / **p95 10.8ms**（<100ms 门禁）/
  max 324ms（首轮冷启动）；event_traces 恰 +100 且 seq 单调至 100（单写者
  铁律）；零 LLM 环境 daily_token_spent=0（成本面）。
- **坑位记档**：URI 中文百分号编码必须按 UTF-8 字节（codepoint 编码是错的，
  首跑 RYOW 断言假失败）；测试直 INSERT 种子不走投影 outbox→检索召回前须
  `backup::rebuild` 补 FTS 行。
- 全量 server 套件绿（含两新文件）；TEST-CASES KPI-06 状态同步。
- 至此 PRD/SPEC 验收清单内**仅余外部依赖项**：fde-x-desktop 宿主适配
  （宿主仓库不在本机）与 mac/linux 交叉打包（外部 CI）。

### 宿主适配验证（2026-12-12 用户拍板：「宿主适配，可以直接用 Claude Code 和 antigravity 来做验证」）

A6（fde-x-desktop 宿主仓库不在本机）的替代验证路径：用本机真实宿主
Claude Code 与已装 Antigravity 验适配契约。**Claude Code 侧全活体，
Antigravity 侧协议级 + paste-ready 工件。**

- **Claude Code（全活体）**：本会话挂载形态 `~/.claude.json` mcpServers.
  cogmem = stdio `target/release/cogmem.exe --mcp`；daemon 两次重启后工具
  持续可用（发现经 runtime.json 重启透明）；工具面活体 11 项 == SPEC §4.2
  清单；observe_hook E2E：UserPromptSubmit→turn、PostToolUse→tool_result
  落档（caller_id=claude-code），fail-open 两路 exit 0。
- **Antigravity（协议级 + 工件）**：本体已装
  （`%LOCALAPPDATA%\Programs\antigravity\Antigravity.exe`）；其用户配置为空
  （IDE 未配置过），UI 内连接需用户在 MCP 面板一次性粘贴配置——交付
  `adapters/antigravity/`（mcp.json + README）paste-ready 工件。线协议级
  已验：双独立 MCP 客户端 NDJSON 握手（initialize → tools/list →
  tools/call），工具面 == SPEC 清单；**跨宿主共享**（PRD 旅程 5）：A
  `memory_propose` → B `memory_search` 即刻命中。
- **E2E 收编**：`scripts/host-adapters-e2e.py`（隔离双 home：hook 段走 daemon
  HTTP、MCP 段进程内直开引擎，避免多进程同写一库锁争用）全绿：
  `E2E RESULT: PASS`。
- **架构事实记档**：MCP stdio 模式是进程内直开引擎（Engine::open(home)，
  main.rs:55-77），非 HTTP 客户端——隔离验证须用独立 home。
- 诚实边界：Antigravity「UI 内连接成功」需用户手动一步确认；本波闭环的是
  适配契约（线协议/工具面/observe 通道/跨宿主共享），非 IDE 操作自动化。
- 至此 A6 的 fde-x-desktop 专项仍阻塞（宿主仓库外部），但「多宿主接入」
  产品主张（PRD 定位：同时支持 Claude Code、Cursor 等）已有双宿主实证。

### C7 input 侧 artifact 卸载（2026-12-12 用户拍板：「C7 input 侧 artifact 卸载（推荐）」）

铁律 1 字面缺口修复（审计 C 节 C7 清零）：observe 的 input_json >8KB 此前
走截断（真相源丢数据），现与 output 侧对称卸载。

- **卸载路径**：>8KB input → 全量进 `.artifacts/<sha256>`（redact::
  offload_if_large 同机制），新列 `event_traces.input_artifact_sha256`
  回写引用；列内保留截断摘要（检索/展示不断档），标记
  `...[offloaded:<sha>:<bytes>B]`；≤8KB 不卸载（sha 列空）。
- **顺带修 latent panic**：旧截断 `&input_red[..THRESHOLD]` 按字节偏移直切，
  UTF-8 多字节字符中间切中即 panic；改 `truncate_utf8` 字符边界安全截断
  （该行在本波重写范围内，traceable）。
- **迁移幂等**：012 为仓库首个 ALTER 类迁移（SQLite 无 ADD COLUMN IF NOT
  EXISTS）——db.rs 以 `pragma_table_info` 列在位守卫，二次打开幂等；
  `open_creates_schema_and_is_idempotent` 单测当场抓住非幂等（测试价值实证）。
- **导出对称**：OKF export（include_traces）UNION 双 sha 列带出 input
  artifact；导入第二引擎 roundtrip 逐字回读断言。
- **验证**：core 215+24+2 全绿（新 `tests/input_offload.rs` 两例：卸载 +
  UTF-8 边界 + roundtrip）；隔离活体 9KB input observe → sha 列 + artifact
  落盘 + 标记 + 文件名==sha 全 PASS；部署 daemon 20272:61869。

### 睡眠巩固：C10 清零 + 自主性证明（2026-12-12 用户拍板「睡眠巩固自主调度」）

- **前提更正（诚实记档）**：本波菜单选项前提「无自主触发」**系误报**——自主
  循环一直在位（main.rs `spawn_sleep_worker`：60s tick + SleepGate 三门 +
  writer consolidate + record_cycle，启动时 spawn）；先前 grep 只扫
  sleep_worker.rs 模块漏了 main.rs。PRD 旅程 4 清晨自动化与 SPEC §3.4
  让路/预算机器均早已实现。
- **真缺口 = C10**：自主周期完成只写 tracing，`cognition.digest_ready` SSE
  帧仅手动 `/v1/sleep/run` 发——夜间自主巩固对 SSE 订阅者静默。
- **修复**：周期入口抽 lib 模块 `sleep_sched::run_sleep_cycle`（tick 循环与
  集成测试共用同一真相路径）：门决策 → writer consolidate → 预算记账 →
  每工作区发一帧 DigestReady（与手动端点同口径）；main 循环改调共用入口。
- **自主性证明** `tests/sleep_sched.rs`：门允许→周期执行+发帧；静默期/日
  预算/前台让路三门各验证空转不发帧（新门首跑发帧、二次 Exhausted）。
- **活体**：隔离 daemon observe 后无人按键，~60s tick 窗口自主周期更新
  `working_memory.ai_brief_md`（99 字）而 `human_pinned_md` 零改动
  （旅程 4「人工置顶区 AI 禁改」同证）；部署 daemon 22436:61570。
- 核心/服务端套件全绿（server 25 测试二进制）。

### C7 回读闭环（2026-12-12 用户拍板：「C7 回读闭环（推荐）」）

补 C7 波留尾：卸载 payload 此前「只写不可读」（VFS 只显 marker、
load_artifact 零生产调用者）。本波把回读面接进 VFS 单一真相路径。

- **VFS 回读面**：`/traces/<stream>` 列表增 `<seq>.input.artifact` /
  `<seq>.output.artifact` 节点；cat 经 load_artifact 回读（继承 cat 面既有
  HTML 转义与 200 行/24KB 窗口）；事件视图 marker 改为指针
  （`→ /traces/<stream>/<seq>.output.artifact`）不再是死胡同；grep 搜索面
  同步纳入 artifact 节点。
- **签名收口**：vfs::cat / vfs::grep 增 `artifacts_dir` 参数（调用点
  routes/mcp/golden 同步）；Engine::artifacts_dir() 既有访问器复用。
- **测试**：`vfs_readback_surface_for_offloaded_payloads`（节点存在 + 转义
  等价回读 + 事件指针 + 未卸载侧 NotFound 诚实）；core 215+24、server 25
  测试二进制全绿。
- **活体**：隔离 daemon fs_ls 三节点 / fs_cat 9001 字 payload / 事件指针
  全 PASS；部署 daemon 40808:55579。
- **口径记档**：cat 面 HTML 转义是既有 XSS 防护（cat_escapes_html 测试锁定），
  artifact 继承显示层转义——回读同一性按转义等价验证，非缺陷。

### C4 skill_match 向量语义分（2026-12-12 用户拍板：「C4 skill_match 向量语义分（推荐）」）

严门槛语义分从 bigram Dice 代理（arbiter 自注 Phase 3 换）升级向量余弦，
双档确定性规则 + 实测校准阈值。

- **双档评分**：查询向量在位且**全部**候选技能带触发向量 → 纯向量路径
  （余弦 vs `SKILL_SEMANTIC_THRESHOLD_VECTOR=0.76`）；否则纯 Dice 路径
  （0.88 原口径）。任一候选缺向量即整体降 Dice——两尺度不混排。
- **阈值校准（关键设计点）**：SPEC §3.3.3 的 0.88 是 Dice 尺度标定值；
  `scripts/skill-threshold-calib.py` 以真实 Ollama embeddinggemma-2:740m
  16 标注对实测：正例 0.809-0.960 / 负例 0.623-0.708，分离中点 0.758 →
  取 0.76。余弦尺度上 0.88 会误杀约 25% 正例（明显改写对）——尺度变更
  重导阈值，偏差记档于此（门槛机制本身保留，双尺度双阈值）。
- **触发向量幂等回填**：`ensure_skill_trigger_embeddings`（只 embed 空列；
  fail-soft 无服务 → 0 不报错，铁律 8；写失败 tracing warn——本波即靠
  warn 思路复查抓住一处 `?3` 占位符静默失败并修复）。
- **顺带修既有小缺陷**：argmax 语义——全零分取首候选，门槛 reason 不再
  被「无候选技能」吞掉（Dice 路径既有行为，向量档正交查询暴露）。
- **接线**：routes `/v1/cognition/skill-match` 与 MCP skill_match 增查询
  向量 + 回填编排；旧 `skill_match(conn, req)` 签名不变委托新入口
  （golden 6 调用点零改动）。
- **测试**：core `skill_match_vector_path_two_tier_scoring`（双档门 +
  cosine 性质）；server `skill_match_vector_path_end_to_end`（mock
  embeddings：ready_to_hand + 回填落库 / 正交 0.76 reason / 无凭据 0.88
  Dice 降档）；core 216+24+3、server 26 二进制全绿。
- **活体**：部署 38468:61469；端点 200 形状正确（真库 0 技能——向量路径
  由集成测试背书；不为演示往真库写测试技能，回填落库由测试断言）。

### 条文小件拼盘（2026-12-12 用户指示：「继续处理剩余缺口」）

在册字面缺口三件清零 + 两个 KPI 活体状态清零。

- **C5 VFS /entities/ 投影**（SPEC §3.1.4 点名）：根节点 + 实体列表 +
  `render_entity`（规范名/类型/别名/match_keys/xref 含 verified 态）+
  未知实体 NotFound 诚实；UI VfsPanel 增 /entities 入口（泛型渲染自动
  继承，活体 75 条目）。测试 `vfs_entities_projection`。
- **C19 embedding 档降级指示**：`/v1/health` 增 `embedding {configured,
  model}`（只暴露模型名，key/base 不露）；UI 状态行 `Zero-LLM · Embedding:
  on/off`；活体 configured=true（embeddinggemma-2:740m）。测试两处断言。
- **C20 fs_cat 分页**：`cat_page(offset)` 单页仍 ≤200 行 / 24KB ReadBudget
  硬顶（SPEC §3.1.4 保护不变）；REST/MCP `offset` 透传；VfsPanel 分页条
  （截断标记出现才显示）。测试 `cat_page_offset_window`；活体 page0≠page5。
- **KPI-05 活体抽样**（真 daemon 只读）：active 公司 deny 红线 context-pack
  100% 注入 + precheck blocked+citations（policy_id 引用在位）；误召回 0%
  侧由黄金集背书（真库无 superseded/expired 政策可抽样）。TEST-CASES 状态
  清零。
- **KPI-08 活体核对**：/v1/metrics 五字段名全在位 + daily_token_spent=0。
  TEST-CASES 状态清零。
- **坑复现记档**：中文 argv GBK 坑再犯（context-pack query 改 ASCII——政策
  注入与 query 无关）；原生 python 与 bash 的 /tmp 双命名空间坑再犯（改
  字面量/仓库路径）。两坑均已有记忆条目，属脚本撰写疏忽非新坑。
- 验证：core 218+24+3、server 26 二进制全绿；i18n 763 键对称；tsc 0；
  vite 新 bundle；部署 20556:64094 活体全过。

### 规模化观察复核（2026-12-12 用户指示：「用实测数据复核规模化观察」）

四个在册规模化项 + 一条误归因旧档的实测复核。`scripts/scale-probe.py`：
双隔离 home（复制真库；基线 294 单元/75 实体，扩量 10k 单元/300 实体/
20k 边离线注入），顺序隔离 daemon 计时；首写单独成行（吸收启动投影
守卫），守卫后 25s 冷却再进稳态表（每项热态 max 2 次）。

**实测表（ms，warm）**：

| 端点 | base(294) | scale(10k) | x |
|---|---|---|---|
| first-write（启动守卫） | 1849.5 | 149983.6 | 81.1 |
| backfill-rerun | 15.7 | 45.8 | 2.9 |
| anchor | 17.6 | 1660.8 | 94.4 |
| merge-scan | 9.3 | 759.2 | 82.0 |
| overview | 31.7 | 676.1 | 21.3 |
| list-50 | 28.1 | 37.8 | 1.3 |
| search | 15.5 | 26.4 | 1.7 |

**归因修正（本波关键发现）**：此前记档的「backfill 10k 单元 ≈160s」
系误归因——大头不是 backfill 本体，而是写者 Actor 进入命令循环前的
**启动投影守卫**。证据链：① core 级直调同文件库：扫描 14ms + 7765 行
单事务写 176ms + commit 9ms ≈ 200ms；② daemon 内插桩：闭包内合计
258ms vs HTTP 往返 153.6s；③ t=0 判别：读端点 13/31ms 正常、首写
155s（读路径不经 Actor）；④ CPU 采样 ~1%（I/O 等待非计算）；⑤ python
对照：7765 UPDATE 单事务 0.1s。守卫两成分：HawDB 全新库全量同步
（逐行 Cypher ≈5ms/写，30k 节点/边 ≈145s）+ FTS 全量重投——且
`FtsProjection::new()` 版本恒 0，**每次 daemon 启动都无谓全量重建**
（release 10k 秒级、debug 23.9s）。

**本波修复**：
- **FTS 版本持久化**：`PRAGMA user_version` 作版本锚——
  `rebuild_from_truth` 重建后置位、`ensure_search_table` v1 降级重建
  路径复位归零（保证守卫照常重投）、`FtsProjection::open` 启动读取。
  已最新库跳过全量重投；导出/导入库（user_version=0）照常重建（派生
  数据本就不入导出清单，语义自洽）。测试
  `fts_version_persists_across_restart` /
  `ensure_search_table_v1_reset_version_anchor`。
- **backfill 单事务**（保留，注释归因已修正）：扫描/推导在事务外，
  7765 行写入收进单事务（免 autocommit 风暴 + 全有或全无原子）。
- **anchor 增量跳过**（保留）：`NOT IN mentions` 边，重跑只扫未锚定。

**逐项复核结论**：
- backfill 节流（v2 欠账 #4）：**实测清零**——稳态重跑 45.8ms@10k、
  全量写 ≈260ms，无需节流。
- match_entities 索引化（#5）：anchor 首跑 1.66s@10k（全扫 + 300 实体
  名匹配），重跑增量跳过降至基线水平。触发器不变：实体千级时索引化。
- overview LIMIT（#6）：676ms@20.8k 边（21x）。触发器：边 > ~50k 时
  批量/索引化。
- merge-scan 批量：759ms@300 实体，O(n²)——触发器：实体 > ~1k 时批量
  （外推 1k ≈ 8s、10k ≈ 13min）。
- list/search 1.3-1.7x 平坦：KPI-02（分页 + FTS 规模化）成立。

**新观察记档**：
- 睡眠巩固 @10k ≈ 11s/周期（Actor 串行命令；排队最多延迟管理写 ~11s
  ——门控让路前台是设计行为，数字记档备容量规划）。
- HawDB 全量同步 ≈5ms/写（逐行 Cypher）：全新投影 + 10k 单元 ≈145s。
  修复方向：hawdb 0.44 若支持批量 Cypher（UNWIND/参数）则改批量，或
  守卫异步化 + 幂等 upsert 收敛。触发器：大库版本迁移 / 首次大库安装。
  真库 hawdb 版本一致 → 常规启动不同步（此代价仅全新/过期投影）。
  **后续（同日）**：hawdb 0.44 确认支持 UNWIND 参数化 → 批量同步已
  实施，首写 150s→787ms（见下节「HawDB 投影批量同步」）。
- 探针方法学教训：「启动后首写」≠ 稳态——守卫与睡眠巩固都会伪装成
  端点耗时；计时必须分离 warmup + 冷却（探针已内置）。
- 验证：workspace 34 测试二进制 409 通过 / 0 失败（core lib 220 含
  两个新投影测试）；探针 #5 表见上。
- **部署活体**：41556:60604（重启载新二进制）；health 4ms ok +
  embedding configured；backfill 稳态 3/22ms@294；真库 user_version=2
  落位（一次性 FTS 重锚由启动守卫吸收，未及首写）；search 暖态
  31-49ms（冷启 3.1s 为 Ollama 模型载入，与规模化无关）。

### HawDB 投影批量同步（2026-12-12 用户拍板：「HawDB 同步批量优化（推荐）」）

规模化复核新发现的收口：启动守卫的 97% 代价（HawDB 全新同步 ≈145s）
改 UNWIND 参数化批量，首写 150s→787ms@10k。

- **机制**：`REBUILD_BATCH=1000` 行/批——节点批 1 条语句
  （`UNWIND $rows AS r CREATE (:SemanticUnit {id: r.id, ...})`）；边批按
  关系类型分 2 条（LINEAGE/EVOLVES 类型不可参数化），行绑定 MATCH
  （`{id: r.from}`）为 hawdb 0.44 已测能力（unwind_node_match #1486 /
  relationship_writes_from_rows #1790 测试面背书）。`query_with_params`
  收 `BTreeMap<String, Value>`（`Value::List/Map`）。
- **sanitize_param**：去控制字符 + 截断，无字面量转义——参数化不经
  Cypher 词法，转义反而把反斜杠存成数据（与字面量路径 sanitize 的
  差异记档于此）。
- **实测（探针 #6，方法同 #5）**：first-write base 1849.5→553.5ms、
  scale **149983.6→787.3ms（190x）**；base↔scale 比 81.1→1.4（守卫
  代价近零：批量 hawdb 同步 + FTS 重投合计 <1s@10k）。稳态表与 #5
  一致（修复只触重建路径）：backfill-rerun 45.3ms、anchor 1.84s、
  merge-scan 843ms、overview 709ms、list/search ≤1.8x。
- **不做（范围纪律）**：增量 apply() 保持逐事件（单写命令粒度，bulk
  百条 ≈0.5s 可容忍）；不加索引（5ms/写旧账表明 MATCH 扫描成本可忽略
  ——批量后 787ms 即证；100k+ 规模若扫描成瓶颈再评估 CREATE INDEX
  幂等性）。
- **测试**：`hawdb_rebuild_batched_multi_chunk`（2500 单元跨 3 批 +
  1500 边两家族混合跨批 + 幂等重投；`rel_count` 为 #[cfg(test)] 验证
  辅助）；roundtrip 既有口径不变。workspace 34 二进制 **410 通过 /
  0 失败**。
- **部署活体**：31544:57453；health 18ms——**启动守卫完全跳过**
  （hawdb v2 + user_version=2，首个零重建启动）；backfill 27ms；
  search 暖态 28-44ms（冷启 5.1s 为 Ollama 模型载入）。顺带清理
  target/release 旧备份 exe 13 个（~650MB，均可由已提交源重建）。
- **坑记档**：cargo 终链对运行中 daemon 占用的 exe 报 os error 5
  （拒绝访问）——构建前必须先 mv 运行中 exe 让位（exe.pre-* 模式），
  daemon 续跑旧镜像至部署；后台构建任务 `| tail` 管道吞非零退出码，
  构建后须以 exe mtime 复核而非任务退出码。

### 关系词开放集收敛复核（2026-12-12 用户拍板：「关系词开放集收敛（推荐）」）

**复核结论：v2 欠账 #3 实际已于盘点同日实施（1934e8f「关系治理深化
——同向同义归并 + 反义类规范化 + 关系词表统计」），盘点表为过期快照；
本波以只读数据证明机制闭环 + 真库零残留，零代码改动。**

- **机制盘点**（既有，全部在位）：
  - `SYNONYM_RELATION_GROUPS`（所属≡属于，组头为规范形）+
    `REVERSE_RELATION_WORDS` 反义对（编排↔被管理于、所属↔包含、
    组成↔结合），curated 小表「按实观测扩展」设计；
  - `rel_class` 规范化：反义比对与同向归并都先归一到组头词；
  - `normalize_relations`：同对反义双向只留一条 + 同向同 rel_class
    只留一条（id 较小者）；非反义双向与单向不动（语义不可判，
    设计决策——测试 `normalize_relations_merges_*` 锁定）；
  - 调用点：锚定 pass 末尾（写时治理）+ anchor-memories 回填端点
    （存量再治理，幂等）；
  - `GET /v1/graph/relation-stats` 开放集观察面（read_only）。
- **真库核验（只读，SQL 按规范化口径）**：同向同义残留 **0**、
  反义双向残留 **0**、同对实体不同词并存 **0 对**——无新同义族证据，
  curated 表暂无扩展对象；relation-stats 活体 30ms 正常。
- **剩余 5 组双向边**：体现/等同、所属/开发、所属/推出、结合/演进为
  （非反义对）+ 发布/发布（同词双向）——均按设计口径保留（模型双发
  或互真断言，不可判则不盲并）。
- **开放集快照（基线，供未来「按实观测扩展」对照）**：23 关系词——
  演讲 编排 支持 属于 包含 结合 演进为 颠覆 所属 发布 调度 协作协议
  依赖 体现 提出 等同 推出 开发 连接 代理 功能 扩展协议 安装方式。
- **口径**：欠账 #3 就此关闭（实施 1934e8f + 本波零残留证明）；盘点
  表为 2026-12-11 快照不回改（同 #4 backfill 节流复核口径）。

### 解析链自愈复核（2026-12-12 用户拍板：「parse-chain 监控/自愈（v2 #2）」）

**复核结论：v2 欠账 #2 实际已于盘点同日实施（a59cbf7「解析链看门狗
自愈」，本报告既有专节）；本波补行为级活体证据——击杀 wrapper →
看门狗 14s 自动重拉。零代码改动。**

- **机制盘点**（既有，详见「解析链看门狗自愈」节）：daemon 30s 周期
  探活（`COGMEM_PARSE_CHAIN_WATCH_INTERVAL_SECS` 可覆盖）→ 断连经
  `ensure_up` 幂等重拉（与 CLI up 同源、不重拉 docling）→ 门控
  （parser-service 已配置才动作）→ 连续 3 次失败暂停（探测继续、
  手动恢复后自动续）→ 状态经 health 端点 watchdog 块暴露；MCP
  stdio 模式同样 spawn。
- **活体闲态**：真 daemon（31544:57453）health：configured=true、
  wrapper_up/docling_up 全绿、watchdog enabled=true / 30s /
  attempts=0（健康闲态——启动以来零断连事件）。
- **行为活体（击杀测试，2026-12-12 23:14）**：杀 wrapper python
  PID 35752（:18600）→ t+2s wrapper_up=false（docling_up=false 为
  wrapper 不可达的报告伪象，docling 本体未受触及）→ **t+14s
  wrapper_up=true、attempts=1、last_ok=true、fail_streak=0**——
  看门狗单次重拉成功；终态快照全链绿（last_attempt_at
  15:14:37Z）。窗口期 PDF 摄取呈清晰失败（fail-soft），停摆 ~12s。
- **盘点更正**：v2 欠账表 #1/#2/#3 三行均为过期快照（同日已实施：
  视觉断点续跑 / 看门狗 a59cbf7 / 关系治理 1934e8f）——表下已加
  复核按语，快照本体不回改。
- **流程教训（记档）**：本波菜单曾依据过期盘点表把 #2 当「最后实体
  代码项」提出——欠账结论必须以审计报告各波专节核对在先（专节优先
  于 dated 快照）。

### 推送 + CI 首跑验证波（2026-12-12 用户拍板：「推送 origin + CI 首跑验证（推荐）」）

205 commits 长期未推送（origin/main 落后）——CI 四 job 与 Release
打包矩阵只在 push/PR 触发，「门禁已盯」实为休眠。本波：推送前凭据
扫描 → 推送 → 首跑诊断修复链 →（终审受账户计费阻断，待用户处理）。

- **推送前扫描**：历史从未入敏感文件（唯一命中为 credentials.rs
  源码文件名）；工作树字面量扫描 2 处命中均人工核验为假夹具
  （顺序占位字符/AWS 文档示例键）；.gitignore 覆盖 .env/
  .verify-evidence。推送遇网络瞬断两次重试成功；随后 443 不可达
  ~6 分钟，耐心重试环（12×2min 退避）第 3 次成功。
- **CI 首跑诊断修复链（六笔）**：
  1. `f935419` debug=1（line-tables-only）——单独不足以止血；
  2. `ad6f7ef` 磁盘清理 + 测试步限流 CARGO_BUILD_JOBS=2 + df/free
     取证——**otlp job 转绿，SIGBUS 时代结束**。根因：runner RAM
     7.7Gi（free 6.3Gi），dev 全量调试符号（hawdb/axum/tokio 依赖
     树 × 26 测试二进制）并行链接致 collect2/ld SIGBUS，崩溃二进制
     每轮随机——资源耗尽特征；
  3. `5593755` Release linux-x64 装 Tauri v2 GTK 依赖——矩阵 linux
     项转绿（glib-sys 找不到 glib-2.0）；
  4. `fff38d2` 主 job 装 GTK 依赖——workspace 含 apps/desktop
     （cogmem-desktop），cargo test --workspace 在 ubuntu 需 GTK；
     desktop 测试为实质行为测试（runtime.json 契约/sidecar 日志/
     端口重连），保留全量覆盖而非 exclude；
  5. `ea06c76` hawdb 特性裁剪 default-features=false——cogmem 只用
     基础 Cypher 查询；裁掉 full-text-search（自带 SQLite FTS5
     投影，不用；jsonschema 0.61 regex 锁正是它带的）/graph-
     analytics/vector-search/background-maintenance（config 显式关
     闭 + 自驱 checkpoint 线程）；win -620KB；
  6. `cba491b` opt-level="s"——裁剪后 Linux 仍越线 0.66MiB
     （53,122,864 vs 52,428,800）；**win 实测 51,042,816 →
     35,527,680B（-30%）**；探针对照：first-write +1%、merge-scan/
     overview/list 噪声内、anchor +6-18%、search +8-25%（历轮波动
     范围内；SQLite C 侧 FTS 主体不受 cargo opt-level 影响）→ 保留。
- **Release 打包矩阵（P10，v2 #8 实证）**：48994071123 **四平台
  全绿**——windows-x64 NSIS 38m55s / macos-arm64 6m55s / macos-x64
  7m9s / linux-x64 21m55s；工件：NSIS 18.07MB、AppImage+deb
  132.09MB、dmg 25.33/22.80MB。裁剪树 49002190739 复核全绿。早前
  windows-x64「失败」系 fail-fast 连带取消，非独立失败。
- **CI 稳态证据**：ui-kit / macOS arm64（含体积 KPI）/ otlp 各轮
  全绿；主 job workspace 测试 ubuntu 全绿（第三轮起，含 desktop）。
  Linux 体积轨迹：51.29 → 50.66（裁剪）→ 投影 ~35.5 MiB（opt=s，
  按 win 实测 -30% 折算，待 CI 终审）。
- **终审阻断（需用户处理）**：cba491b 的 CI（49007056643）与
  Release（49007056586）4 秒被拒——**账户计费失败或消费限额**
  （"recent account payments have failed or your spending limit
  needs to be increased"）。账户恢复后 `gh run rerun 49007056643`
  + Release 矩阵重跑即可终审；此前全部本地证据（410/0、探针、
  win 体积）不受影响。
- **部署活体**：20404:58341（opt=s + 裁剪二进制 33.88 MiB）；
  health 5ms、backfill 18ms@294、overview 29ms。
- **验证**：workspace 34 二进制 410/0（裁剪后与 opt-level 后各复核
  一轮）；探针 #7 稳态表见修复链第 6 条。
- **坑记档**：GitHub 出站瞬断/不可达窗口期——push 须带退避重试环；
  每次 push 重复触发 Release 矩阵，旧轮需手动 cancel 省 runner
  时间（本波取消 3 轮重复）。

---

## 检索面缺陷修复波（七个「写进去读不出」缺陷 + 凭据泄漏事件，2026-12-13）

**触发**：用户查记忆「卷屋科技有哪些 AI 使用技巧」→ 0 命中；追查摄取路径发现
内容**已入库但检索不到**。用户拍板：「我认为这就是 CogMem 的 bug，和用什么
agent 无关……以第一性原理修复」。

**共同模式**：数据写进去了，消费端读不出来。七个缺陷全属此类，且
**结构性符合审计（本报告一轮方法）一个都没抓到**——功能在代码层面全部
「在位」，在用法层面是坏的。据此新建行为性验证层作为常设防线（见下）。

### 缺陷清单

| # | commit | 缺陷 | 修复 |
|---|---|---|---|
| 1 | `0db8b73` | 溯源存了三处、暴露零处（SearchHit 无 source 字段；labels 混入 FTS 正文，搜文件名额外抬高 BM25 分并污染 snippet） | `SearchHit::source` 结构化透出；labels 移出投影面 |
| 2 | `ce7fa8c` | 脱敏正则跑在序列化字符串上，被 JSON 二次转义绕过（`\"auth_token\": \"…\"`） | 分隔符集扩宽，认得转义键值形态 |
| 3 | `cbcbc7d` | 卡号规则误伤时间戳/计数器（13 位毫秒时间戳被当卡号吃掉） | card_re 收紧为 `\d{4}[ -]` 分组形态 + 16–19 位连续数字 |
| 4 | `e1bcee5` | trace 命中答不上「从哪来」 | `source = caller_id@stream_id` |
| 5 | `988be1f` | 脱敏只认值形态，短值/新形态凭据漏网 | 结构化脱敏：强键（api_key/password 等）无条件擦、弱键（token/key/secret）须过形态启发，递归扫嵌套 JSON；命中标签沿用 `secret_kv` 保外部契约，**不为过黄金验收而放宽验收** |
| 6 | `af1fdfe` | trace 投影 coalesce 只取一列——actual_outcome 非空时 input_json 完全不进索引（实测占 2767/2857 = 97%） | 三列各分预算（1024/512/1024）拼接 |
| 7 | `a72ed1d` + `716d373` | 索引内容不还原字面转义：`\n` 后词元粘成 `nXXX` 不可检索（波及 ~97% trace）；且 actor.rs 增量路径的重复实现（`trace_projection_content`）与 #6 同款互斥——#6 首修只改了 rebuild SQL 一侧，被行为性测试当场抓到 | `unescape_for_index`（`\n`/`\r`/`\t`→空白，其余转义吃反斜杠保留后字）；`PROJECTION_SCHEMA_VERSION` 3→4 全量重投；actor 侧同口径重写 |

### 凭据泄漏事件（#2 的实际危害，用户拍板处置）

- **发现**：生产库 `event_traces.actual_outcome` 与 `search_fts` 共 17 行命中
  明文 `cgm_` 管理凭据——tool 输出整份 JSON 二次转义，旧正则擦不到，凭据随
  trace 落档并进检索面。
- **归因**：**活跃泄漏而非历史数据**——回退 ce7fa8c 修复后泄漏形态立即
  `hits=[]` 复现，证明旧正则确实拦不住、新正则能拦住。
- **处置**：库备份（`~/.cogmem/*.bak-20261213-145540`）→ 管理令牌轮换
  （旧→401、新→200）→ 清理 12 行 / 14 处凭据 → 复查 0 残留。备份暂留，
  删除待用户确认。

### 回归防线：行为性可检索性不变量

`crates/cogmem-core/tests/behavioral_retrievability.rs`（`eb5ab0e`），四条
不变量（非逐 bug 回归）：① trace 每个非空内容列都可检索（反互斥遮蔽）；
② 每类命中都能说出出处；③ 转义 JSON tool 输出原样走完写入→检索往返，且
粘连形态（`nTOKEN`）不可搜；④ 只出现在元数据里的词元不得进检索面。构造
用生产库实际观察到的形态（二次转义 JSON），不用合成明文。**缺陷 #6 的重复
实现即由不变量 ① 在编写期抓到。**

### 验证

- core+server 全量 **407 过 / 0 败**（31 个测试二进制，黄金验收在内）。
- release 重建（19:49，含全部修复）→ daemon 重启（pid 324 / 端口 54614）：
  `PRAGMA user_version` 3→4，全量重投完整（search_fts trace=2947 ==
  event_traces 非 tombstone 2947）；抽检 60 条转义形态 trace：**60/60 干净
  词元可检索、粘连残留 0**；REST `/v1/search` 端到端正常；会话 MCP 自动
  重连新端口（daemon 重启对 MCP 安全，已记记忆）。
- **技能地图复测**：verify-cogmem MEM 功能文件新增 MEM-7 索引覆盖 /
  MEM-8 命中溯源、MEM-4 扩展结构化脱敏；配方在隔离 `--home` 实跑
  （三探针含负向 `nESCTOK` 0 命中），证据
  `.verify-evidence/2026-12-13-mem-redaction-index-provenance.md`
  （`97a78c1`）；顺带修正地图 tokens.json 扁平键失实（`1227f01`）。

### 对 PRD §5 对账的影响

- **P0 隐私与合规擦除**：实质加强（按键名识别 + 转义/嵌套形态 + 常设防线）。
- **P1 上下文透明度**：溯源（source）从「存而不露」到结构化暴露，归因胶囊
  的命中侧闭环。
- 在册开放项**不变**：C22（账号切换权限刷新）、R9（docx/pptx 章节树）、
  A6（fde-x-desktop，外部）、fastembed 本地档（平台）、CI 终审（计费）。

### 坑记档

- **重复实现必须同步修**：rebuild SQL 与 `trace_projection_content` 是同一
  口径的两面，改一面等于没改；结构审计与单测都抓不到这种，只有行为性
  测试能。
- **FTS 列序是位置耦合**：SELECT 增列必须与行映射 index 对齐（source 放
  created_at 前曾致 3 测试失败）；追加到末列是安全位。
- **投影对口径敏感**：`fts_content` 输出任何变更必须 bump
  `PROJECTION_SCHEMA_VERSION`，否则旧索引遮蔽新行为；验证侧下结论前先核对
  `user_version`（已写入 verify-cogmem Gotchas）。
- **基线不完整**：`cargo test | tail` 会隐藏 lib 测试结果；汇总须累加全部
  test result 行。
- **脱敏初稿的强键被长度门槛误伤**：6 字符密码漏网被自己的测试当场抓住，
  拆强/弱键两档才正确——强键无条件、弱键才过形态启发。

### 推送状态

代码五提交已推送（`e1bcee5..eb5ab0e`）；文档提交（`97a78c1` / `1227f01` /
本节）因 github.com 出站不可达暂留本地，恢复后补推。

---

## 在册缺口清零波（C22 受控刷新 + R9 docx/pptx 章节树，2026-12-13）

检索面缺陷修复波的对账结论里 P0 尚余两个 ◐（C22 / R9），用户问
「这两个不要补全吗」→ 本波清零。C22 语义经用户拍板取**受控刷新**：
描述性内容随新账号正常刷新，动作的安全属性（risk_level /
requires_confirmation）跨账号切换只升不降——与「单调合并拒绝放宽」
铁律同哲学，连接器描述不完整也不会意外放松护栏。

### C22：切换连接账号时自动刷新权限边界

- **现状（修复前）**：`account_fingerprint` 只在 world_objects 落列，
  无任何读取方；sync 静默覆盖，账号切换不可见。SPEC 仅登记 DDL 列，
  行为语义只有 PRD 一句，三种读法（受控刷新/完全替换/检测送审）风险
  不同，交用户拍板。
- **实现**（sync_schema.rs）：sync 入口检测切换（新旧指纹都非空且不同；
  空值 = 连接器未提供账号标识，维持原行为）；切换时既有动作的
  risk_level 按 RISK_LEVELS 序只升不降、requires_confirmation 不得由
  true 翻 false，拒绝明细进 `SyncReport.relaxations_rejected`（REST
  响应可见）+ `account_switched` 标志；描述性字段（schema/rule_fields/
  preconditions/hateoas）照常刷新。
- **测试**：core +5（切换拒绝放宽 / 切换可收紧 / 同账号不触发 /
  空指纹维持原行为 / 首次同步不算切换）。
- **活体**（隔离实例，REST /v1/ontology/sync 两次）：acct-A 建立
  high+确认 → acct-B 试图放宽 → `account_switched=true`、两条拒绝
  明细在响应、落库保留 high/true、display_name 与指纹照常刷新。
  证据 `.verify-evidence/2026-12-13-c22-r9.md`。

### R9：docx/pptx 保留完整章节树

- **现状（修复前）**：extract_ooxml_text 只抽段落/表格文本，标题语义
  全丢——docx 标题样式与 pptx 标题占位符都退化为平铺段落，整篇一个块。
- **实现**（doc_parser.rs）：中间格式的分节约定是 "## " 行（split_sections
  认它，md 路径已映射到此）。docx 走 `w:pStyle` → styles.xml "heading N"
  映射（内置名与 UI 语言无关），styles.xml 缺失时按 styleId "HeadingN"
  形态兜底；pptx 走 title/ctrTitle 占位符形状 → 级别 1。标题段落的
  首个文本前加 "## " 前缀 → docx 经 split_sections 自动成为带标题的
  分块，pptx 标题行入 slide 块文本。表格内不加前缀（保护行结构）；
  空标题段落不产生悬空行；坏 XML 容错保留已解析部分。
- **测试**：core +4（styles.xml 映射分节 / 无 styles.xml 兜底 /
  非标题样式不分节 / pptx title 占位符成标题且 body 不受影响）。
- **活体**（隔离实例，REST /v1/ingest/document）：两节 docx →
  `chunks=2, inserted=2`（修复前为 1 平铺块），节标题「报销制度」
  「审批流程」入语义单元元数据，两节内容各自 RYOW 可搜。

### 坑记档

- **自闭合元素**：quick-xml 对 `<w:pStyle w:val="…"/>`、`<p:ph type="…"/>`
  发 `Event::Empty` 而非 Start——标题信号惯例自闭合，只挂 Start 分支
  静默失效（首轮测试现象：文本对、前缀无，eprintln 定位）。Empty 分支
  + 属性读取抽共用函数修复。
- **release 重建前必须 mv 让位**（os error 5 老坑再次实证）：本轮第一次
  构建被运行中 daemon/MCP 占用的 exe 拒绝，且**误起了旧二进制**——
  隔离实例验证前必须核对二进制 mtime 晚于改动。

### 验证与状态

- core+server 全量 **416 过 / 0 败**（31 测试二进制；较上波 +9 为新测试）。
- **PRD §5 对账更新**：P0 七项 → **7✅**（C22、R9 清零）；P1 七项 ✅；
  P2 四项 ✅。在册开放项仅剩外部依赖与平台阻塞：A6 fde-x-desktop
  专项适配（宿主仓库不在本机；C17 diff 门控依赖它）、fastembed 本地档
  （windows-gnu 无 ONNX 预编译；API 档已活体）、CI/Release 终审（账户
  计费阻断，需用户处理）。

---

## 地图清零三项 + link 提案契约断裂修复（2026-12-13）

verify-cogmem 地图「仍未覆盖」三项（ONT-5 非空推导 / UI 带令牌渲染 /
CLI-5 llm-setup）用户指示全部实测，证据
`.verify-evidence/2026-12-13-ont5-cli5-ui5.md`。**ONT-5 首轮活体暴露今日
第八个缺陷**，与检索面七缺陷同族（生产/消费契约断裂）：

- **缺陷**：`propose_cross_system_links` 产出的 link 提案 payload 只有
  `field`，而消费者 `approve_link` 反序列化要 `from_field`/`to_field` →
  **派生出的链接提案永远批不掉**（批准 400 "link payload malformed"）。
  既有测试只测推导不测批准，断裂得以存活。符合性审计与单测再次集体失明，
  行为性验证（活体走完整用户路径）抓住。
- **修复**：生产者 payload 补 `from_field`/`to_field`（same_field_name
  两端即同一共享字段）；新增端到端契约测试
  `derived_link_proposal_is_approvable_end_to_end`（派生→批准→
  world_links 行）。修复后活体 7/7：推导 count=1、幂等 count=0、
  批准 `applied=true created=true`、world_links 落行。
- **UI-5 方法记档**：headless CLI 写不了 localStorage 的死结用 CDP 解
  （node 22 内置 WebSocket + `addScriptToEvaluateOnNewDocument`，零下载）；
  对照断言 6/6（无令牌 401 错误 vs 带令牌审阅队列渲染种子提案）。
  UI 已演进：12-07 的六模块名与 Bearer Token 输入框形态过时，
  地图已更新为现行导航并加了"断言前先 dump DOM"的纪律。
- **CLI-5 实测**：stdout/stderr 零 key 泄漏、credentials.json 四项内容
  核验、空 key / 非法 provider 均 exit 1 不覆盖既有文件；0600 为 unix
  分支（Windows 无等价权限面，边界如实记入地图）。
- **验证**：core+server 全量 **417 过 / 0 败**（+1 契约测试）；主 daemon
  已换装（21:56 构建，pid 39884 / 端口 60634）；生产库零 link 提案，
  契约变更无迁移负担；隔离实例与临时 home 已按 pid 清理。

---

## MCP 写侧契约修复（2026-12-13，「教训没进底座」事件根因）

**事件**：用户要求「把今天的坑和经验更新进记忆」，agent 写进了宿主
（Claude Code）私有文件记忆而非 CogMem 底座。用户拍板定性：这是 bug，
按第一性原理查根因，不接受「宿主默认机制」作为解释。

**取证**（四条证据）：

1. 本会话 observe hook 工作正常——当日 259 条 trace 已流入底座
   （caller=claude-code，stream=本会话），原始捕获没断；
2. `memory_propose` 工具在挂且可用；
3. **MCP 指令面只读不写**：服务指令（mcp.rs `get_info`）只罗列能力名，
   无一个「何时该写」；`memory_search` 描述有强触发契约（「查询记忆一律
   用本工具」），`memory_propose` 描述只说是什么、不说何时用；
4. 蒸馏管道当日 259 条 trace 产出 0 候选（双门控 skip_known 拦常规事件
   是设计行为）——「用户明确要求记住」这类显式意图事件在底座输入模型
   里没有入口，意图留在宿主对话空间里。

**根因**：记忆底座的写入路径 = **机制 × 触发**，缺一即无写入。CogMem
机制全在（hook 捕获、propose 工具、蒸馏管道），但触发契约缺失——指令面
是产品对 agent 说话的唯一通道，却只管了读侧。任何存在竞争记忆机制的环境
（宿主记忆指令显式且无条件）里，写路径必然被接走。**结构性缺陷：换任何
agent、任何会话，结果相同**——与 agent 疏忽无关。

**修复**：`mcp.rs` 两处文本——服务指令补写契约（「用户明确要求记住、或
沉淀出值得长期保留的项目坑/经验/决策时，用 memory_propose 写入本底座；
不要只写进宿主私有记忆」）；`memory_propose` 描述补「何时用」。无测试
锁定这些文本（改前核过）、无 API 形状变更、无迁移。

**验证**：server 套件 148/0；release 重建（23:20）+ daemon 换装
（pid 14196 / 端口 62640，exe mtime 与启动时刻一致）；当日五条教训经
`memory_propose` 提为 draft（origin `verify://lessons-20261213`），
RYOW 核验：检索立即可见、`lifecycle=draft`、source 在位。

**边界如实记档**：MCP stdio 模式进程内直开引擎（main.rs），指令文本由
MCP 进程**自身二进制**提供——修复换装只影响 daemon 与后续新会话；当前
会话的 MCP 进程（宿主拉起）仍跑旧镜像，其工具描述/指令仍是旧文本，
新契约自宿主重启 MCP（或新会话）起生效。

---

## 首页待裁决聚合入口（2026-12-13，用户拍板「待裁决总量」方案）

**触发**：五条教训入档后，用户去「蒸馏队列→分诊审阅」找而不得（实际在
「批量审阅→入档」tab）。产品作者按来源直觉找错位置——真实信号：两条
队列按**管道阶段**分而非按意图来源分，且首页通知条只聚合了五类待办中的
三类，用户无处一处看全。

**阶段语义（代码核实）**：分诊审阅 = 机器提取候选（`distill_candidates`
state=pending），accept → **直接 active**（epistemics human_accepted，
从不经过 draft 态）；入档 = 成品草稿记忆（`semantic_units`
lifecycle=draft，来源 memory_propose 等），点头转正或丢弃。两者是记忆
漏斗的相邻阶段：分诊审「机器提的半成品」，入档审「写好的成品」。
PRD 5.2 批审中心「待入档经验」原文即指后者。

**修复**：`GET /v1/digest` 摘要增 `distill_candidates_pending`（与
queue_status 同口径 COUNT）；首页 NotificationStrip 补「入档 {d} ·
分诊 {dq}」两项，pending 总量覆盖五类；dq>0 时追加「去分诊 ›」按钮
（跳蒸馏队列视图）——按钮各回各家，计数一处看全。i18n 764 键双语
对称（+1 新键，编译期 Record<MsgKey> + check-i18n 双校验）。

**活体验证**（CDP 只读，生产 daemon 33068 / 端口 49936）：首页通知条
渲染 `待处理：提案 0 · 裁决 0 · 入档 5 · 分诊 0 · 技能待重验 0`——
五条教训一处可见；截图存 chat-scratch home-check。

**验证**：全量 **417 过 / 0 败**；release 重建（23:39）+ daemon 换装
（pid 33068）；digest 端点新字段实测在位（distill_candidates_pending=0、
draft_memories=5）。

---

## 产品十问根因分析与 A 批修复（2026-12-14，用户拍板「先根因后修复、A 批先做」）

**触发**：用户带截图提出 10 项产品问题，要求先按第一性原理给出根本原因、
再动手。逐项分析结论：绝大多数不是「机制缺失」，而是**机制在、但没人触发
或没人喂**——与「写进去读不出」同族的接线层断裂。十项分批：A=#1 晨报表述、
#9 wiki 日刷、#10 链签名生产者、#5 watcher 持久化；B=#3 时间精度、#6
attempts 标签语义、#2 活动流治理、#8 图密度控制；C=#7 文档管理 API+UI；
D=#4 VFS 范围（需用户拍板）。

**A 批四条根因**：

1. **晨报表数口径**（sleep_worker `count_new_memories`）：原 SQL 只数
   「今天创建且已 active」。审阅晋升型记忆（propose 落 draft、次日
   decide→archive 转正）永远数不进去——昨天入档的五条教训在晨报里显示
   0 条。写入发生了、计数口径漏了。修复：`created_at=今天且 active` **或**
   `updated_at=今天且 epistemics.adoption='digest_promoted' 且 muted=0`
   （非 crystal 不变）。
2. **wiki 日刷无执行者**：`wiki::generate` 只有路由触发（按需），主题页
   冻结在最后一次手动生成的日期——「每日刷新」承诺没有执行体。修复：睡眠
   周期新增 step 4 `refresh_wiki_daily`——active=0 跳过；`MAX(generated_at)`
   已是今天（UTC 日）跳过；否则 generate。CycleReport 增 `wiki_refreshed`。
   **边界如实记档**：无标签语料 collect 出零主题 → generated_at 恒 NULL →
   每 tick 重试（无害；无状态列记录「已试过」，成噪可加列）。
3. **工具链签名无生产者**（#10，「为什么没有技能」的结构性根因）：晋升链
   `tool_chain_runs success_count≥3 → 睡眠晋升` 完整存在，但 observe 路径
   从不送 `tool_chain_sig`（客户端/hook 送空串），台账恒零行——hook-only
   部署里技能晋升**数学上不可达**（生产库 tool_chain_runs=0、
   procedural_skills=0 实证）。修复：observe 服务端在 sig 为空且
   event_type=tool_result 时，从同流最近 ≤3 条 tool_result 的工具名按旧→新
   以 '>' 连接推导；客户端显式 sig 不覆盖；turn 事件不推导。
4. **watcher 状态仅内存**（threads.rs WatcherCtl）：用户手动启动线程监控后，
   daemon 重启（换装/重启机）即归零「未监控」——状态在 Mutex 里不在库里，
   用户以为开着、其实每次升级就丢。修复：start 写 `watcher.running` 旗标
   文件（best-effort，失败仅 warn），stop 删除；daemon 启动检查旗标自动
   恢复（MCP 早退路径之后）。

**验证**：全量 **421 过 / 0 败**（+4：晨报口径、wiki 日门、链台账阈值、
显式 sig/turn 遗留行为守护）。隔离实例（`--home` 独立目录，生产 daemon
未动）活体：watcher start→旗标文件→杀 daemon→重启→`running:true` 自动
恢复→stop→旗标删除；9 次 observe（A,B,C×3）→ `tool_chain_runs 'A>B>C'
count=3` 且 trace 行携带 sig；propose→archive→睡眠周期后晨报「新增记忆：
1 条」；播种带标签 unit 后 sleep/run → `wiki_refreshed:true`、topics
`[('label:报销', 今天)]`。生产 daemon 已换装新二进制（pid 47044 / 端口
60071），hook 送 `input_json.tool` → 真实序列自此刻入台账。

**边界如实记档**：#10 喂入的真实链在隔离实例当周期即走到晋升尝试
（`skills_failed_dry_run=1`，隔离环境无 LLM 干跑失败）——喂入链路已通，
干跑能否通过取决于环境的 LLM 配置；wiki 无标签语料的每-tick 重试边界如上。

**提交**：a6ec721（actor.rs / sleep_worker.rs / threads.rs / main.rs /
tests/tool_chain_sig.rs）。B/C/D 批按用户拍板顺序待做。

---

## 产品十问 · B 批修复（2026-12-14，#3 时间精度 / #6 重试语义 / #2 活动治理 / #8 图密度）

**触发**：十问分析续批，用户拍板 A 批后接 B 批。

**根因与修复**：

1. **#3 时间线未精确到分秒**：呈现层三处 `slice(0,10)` 只留日期
   （首页 ItemCard / 身份视图 / 知识库树成员）。新增 `fmtTs`（本地时区
   `MM-DD HH:MM:SS`），完整 ISO 原值走 title 悬停——阅读列不挤、溯源不丢。
2. **#6「尝试 N 次」噪音且语义不明**：`attempts` 是队列任务的消费次数
   （处理前先落账、跨重试保留），一次成功也显示「尝试 1 次」。改为仅
   `attempts > 1` 时显示「重试 {n} 次」（n = attempts − 1）。
3. **#2 活动流被工具流水刷屏**：生产实测 tool_result 占 trace 96%
   （2997/3110）。三层修复——
   - **服务端**：`/v1/traces` 增 `types` CSV 白名单（与游标分页正交；缺省
     不过滤 = 遗留行为）；前端「我的活动」默认只传人本类型
     （turn/human_edit/breakdown/impasse），「含工具流水」开关按需展开；
   - **呈现层**：`readableEventTitle` 把 `{"prompt":…}` JSON 标题取回
     prompt 原文；截断 JSON 走正则捞取兜底（还原基本转义、尾部 … 如实
     标记）；同时 traces 的 input 兜底窗口 120→500——生产 104 条 turn 里
     71 条被 120 窗口拦腰截半成非法 JSON，可读化失效的主因；
   - **数据治理**：`<task-notification>` 任务通知（宿主系统管道经
     UserPromptSubmit 注入为 prompt）治理视图不呈现，数据层原样保留。
4. **#8 图谱拥挤**：GraphView 增密度控制——节点类型显隐（图例可点）+
   连接数门槛选择（全部/≥1/≥2/≥3）；二者与边家族过滤同在 view 数据层，
   sim/adj/draw/3D 同口径受益。

**附带根因修复（hook 编码，#2 验证时发现）**：活动流非 ASCII prompt 整串
乱码——`observe_hook.py` 的 `json.load(sys.stdin)` 在 Windows 按 locale
（GBK）解码 stdin，而宿主以 UTF-8 传入；生产 trace 乱码即此。改读
`sys.stdin.buffer` 显式 UTF-8 解码。行为验证含负向探针（旧路径在本环境
必乱码）+ UserPromptSubmit/PostToolUse 中文双用例。**边界如实记档**：
历史乱码行不修复——写入时已 corrupt，往返修复有风险，留用户拍板。

**验证**：全量 **422 过 / 0 败**（+1 `traces_types_filter_whitelist`）。
API 活体（生产 daemon）：白名单只回人本类型 / 缺省含 tool_result（遗留）
/ tombstone 恒排除 / 过滤 × 游标分页页不重叠。CDP UI 活体（headless
Chrome，token 只经环境变量；截图存 chat-scratch `batch_b_ui/`）：10 断言
全 PASS——分秒时间戳双视图、视图无 `{"prompt":` 原文、开关展开工具行、
「尝试 N 次」消失、密度控件在位且图例点击节点数下降。release 重建 ×3 +
daemon 换装（终态 pid 45636 / 端口 57030）。

**边界如实记档**：历史乱码行不修复（上）；整页全为任务通知时治理视图
空页（has_more 仍 true，切 tab/开关即恢复）——罕见边；routes.rs:693 既有
noop_method_call 警告只记不修（非本批引入）。

---

## 产品十问 · C 批文档治理 + 历史乱码修复（2026-12-14，用户拍板「软删除+下钻 / 往返修复+备份」）

**C 批根因与修复**（#7「资料无法管理」）：`/v1/ingest/documents` 聚合列表
与资料视图已在，但**缺每行管理动作**——只能看（文件名/状态/分块数/时间），
不能下钻看文档贡献了哪些记忆、不能忘记一份文档。修复：
- `POST /v1/ingest/documents/forget`（admin）：该文档全部 context 记忆块置
  `lifecycle_state='removed'`（检索/列表/聚合全口径排除；行保留可审计可回滚），
  `ingested_documents.status` 同步 `'forgotten'`（登记行留审计痕迹）；返回
  `{forgotten, filename}`；幂等（二次 forget = 0）。
- `GET /v1/ingest/documents/units`（read_only）：下钻清单（含 removed，
  lifecycle 原样呈现）。
- 资料视图：每行「记忆」下钻展开（lifecycle 徽章 + gist + 分秒时间戳）+
  「忘记」两步内联确认（防误触、可取消）；成功回执「已忘记 {n} 个记忆块」
  并刷新列表。回滚口径（记档）：removed 行回 'active'、登记行回 'active'。

**历史乱码修复**（B 批 #2 根因的后续处置，用户拍板往返修复+备份）：
判据 `s.encode('gbk','strict') → b.decode('utf-8','strict')` 双成功且 r≠s
（正常中文第二步失败、ASCII 被 r==s 跳过）→ 判为「UTF-8 被按 GBK 解码」的
乱码，可精确还原。实跑 **250 cells** 修复（input_json/expected_outcome/
actual_outcome 三列），原值入 `trace_mojibake_backup(trace_id, col, original,
repaired, repaired_at)` 可反向 UPDATE 回滚。FTS 的 kind='trace' raw/content
形态失效 → `PROJECTION_SCHEMA_VERSION` 4→5，daemon 启动守卫全量重投
（user_version 实测 5）。验证：历史 turn prompt 还原干净（「我在 cogmem
页面怎么没看到这 5 条批审队列？」）；备份 250 行。
**边界如实记档**：少数 cell 为双重 corrupt（控制台 GBK stdout 经两层解码），
往返只脱一层（较现状更接近真相，备份保留现状）；往返失败的 cell 不修。

**过程事故与处置（换装叠进程）**：B 批换装脚本在 python subprocess 里传
`taskkill //PID`——双斜杠是 MSYS bash 专属转义，非 MSYS 启动器下 taskkill
报无效选项、kill **静默 no-op**（capture_output 吞报错）：11:45–12:39 同一
生产 home 上叠了 5 个 daemon 并行（WAL + 单写者 Actor 兜住未坏数据，但
sleep/wiki 周期重复、端口残留）。已按进程表清干净（仅留 MCP 44448 与生产
42548）；坑记入记忆 gitbash-powershell-pid-gotchas #10：换装杀进程后必须
复核进程表再往下走。

**验证**：全量 **423 过 / 0 败**（+1 `doc_governance`：下钻 / 软删除形态 /
scope 403 / 401 / 检索排除 / 聚合列表剔除 / 幂等）。CDP 隔离实例活体 **6/6**
（列表两文档 → 下钻 2 块 → 两步确认 → 回执计数 → report.md 离开列表、
other.md 不受波及）。B 面终二进制复核 10/10。release 重建 + daemon 换装
（pid 42548 / 端口 55087）+ 投影 v5 重投。

---

## 产品十问 · D 批 VFS 透视补齐（2026-12-14，用户拍板「补 /wiki + /materials」）

**根因**：VFS 透视根原只有六族——working / traces / beliefs（=语义记忆）/
entities / world / skills——缺 **wiki 主题页**（#9 涉及资产）与**已摄取文档**
（#7 涉及资产）两类；透视面未覆盖全部记忆资产，是「看着不全面」的直接原因。

**修复**（ls + cat 两面，grep 前缀同步扩展；UI 零改动——VfsPanel 是路径驱动
通用树浏览器）：
- 根增 `wiki`、`materials` 两目录；
- `/wiki`：主题页为可 cat 的 md 文件（`body_md` 即生成态 md，直取不重渲染），
  preview = 标题 · 来源数；
- `/materials`：文档为文件（与 `/v1/ingest/documents` 同口径：context 块按
  filename 聚合、排除 removed），cat 渲染分块 gist 清单（lifecycle 原样 +
  日期段）；
- grep 搜索面纳入新两族（路径枚举同步）；未命中 slug/filename → NotFound
  口径不变。

**验证**：+1 单测 `vfs_wiki_and_materials_families`（根列表 / wiki cat /
materials cat / HTML 转义口径 / NotFound / grep 覆盖）；全量 **424 过 / 0 败**。
生产活体 4/4：根八族在位；`/wiki` 42 主题、cat 渲染 body_md；`/materials`
3 文档、cat 渲染 137 分块清单。release 重建 + daemon 换装（pid 6636 / 端口
59236）——换装杀进程后**复核进程表**确认旧 pid 消失（B 批叠进程事故的
对策纪律，首次按新纪律执行）。

**十问收口**：A（#1/9/10/5）+ B（#3/6/2/8）+ C（#7）+ D（#4）全部修复并
活体验证；十问之外附带收口：hook UTF-8 stdin 根因、历史乱码往返修复+备份、
投影 v5 重投。遗留记档：routes.rs:693 既有 noop 警告、整页任务通知空页罕见
边、双重 corrupt cell 只脱一层。

---

## 产品十问后续 · 技能功能审查与 E 批修复（2026-12-14，用户拍板 E1–E5 + 存量批量拒）

**触发**：用户见技能页 14 条「工具链」候选（名字截断碰撞）问「这真的是正确的
吗」。审查结论：**管道是活的**（A 批 #10 修复后 0→16 候选，端到端跑通），但
四缺陷一设计问题——
1. **晋升门对工具链配方永不可达**：`passed` 要求 trigger 非空，而工具链录像
   输入无 query 类键 → 16 条全卡 draft、`verified` 不可达；
2. **夜间复核循环**：passed 假 → `promoted_skill_id` 不回填 → 候选查询每周期
   命中同一批链重放+插 eval；实测 **446 行全 passed=0**，无界增长；
3. **名字 8 字符截断碰撞**：`short_sig` take(8) 让三个不同 sig 显示同名，
   审阅队列里候选无法区分；
4. **录像原文灌进技能正文**：空标题 + 全量录像 JSON（命令/路径/文件内容）；
5. **设计**：门槛数次数不数质量——三连 Bash、三连 memory_propose 都成候选。

**修复（E1–E5）**：E1 名字全 sig（截断交 UI 省略号）；E2 工具链配方不要求
trigger，eval `details_json.chain_run_id` 作已处理标记（零 schema 变更）+
候选查询 `NOT EXISTS` 排除——循环停；E3 质量门 distinct 工具 ≥2，单工具重复
拒绝且 eval 留痕 `single_tool_repeat`；E4 技能正文改人类可读摘要（全 sig +
步数 + dry-run 口径），录像只留 `steps_json`；E5 LLM 综合后 pass（服务端
sleep_sched：配了 LLM 把录像摘要成带意图真步骤覆写正文，
`skills::apply_synthesis`；未配置/失败回落确定性 markdown，fail-soft）。
UI 增 `rejected` 状态徽章（zh「已拒（质量门）」/ en「Rejected (quality
gate)」），i18n 784 键。

**存量处置（用户拍板：按新口径批量拒、有意义者留人审）**：daemon 停跑清理
脚本——3 条单工具 draft → `rejected`；16 条名字修全 sig；阈值链插
legacy-hold eval 标记（24 条）停复核，legacy draft 保持 draft 留人审不自动
翻转。**纠错如实记档**：初版脚本把低于阈值的链也误标（57 标记），会误排除
其未来晋升资格——已删 <3 的标记（剩 24 全在阈值链上）。

**验证**：全量 **427/0**（+3：单工具拒+不复核 / 无 trigger verified+全 sig 名+
干净正文 / synth 解析）；golden_eval sig 改多工具形态（24/24）；活体 3/3：
13 draft + 3 rejected + 全 sig 名 / `sleep/run` evals=0 / 周期后状态不翻转。
release 重建 + daemon 换装（pid 48992 / 端口 62365，杀后复核进程表）。
证据归档 `.verify-evidence/2026-12-14-batch-e/`。

**边界如实记档**：E5 综合只在新晋升触发（legacy 已标记，存量零 LLM 成本）；
rejected 技能留审计痕迹不删除；低于阈值链保留未来晋升资格。

---

## 门口径收紧 · 纯工具名链不进队列（2026-12-14 用户拍板，E 批后续）

**触发**：用户见技能页「没有任何改变」→ 根因是焊接顺序事故（release 构建早于
vite，served bundle 为旧 UI）+ rejected 行排序末位旧 bundle 回落 draft 徽章；
修可见性（首屏汇总行 + rejected 徽章焊入）后，用户进一步拍板收紧门口径：
**纯工具名链不进队列**。

**收紧内容**：晋升门在 distinct≥2 之外增加绑定判据——录像输入既无本体绑定
（object_id/action_id）也无触发文本（query/q/task/message/text）即拒绝，
`reason=pure_tool_chain_no_binding`，不建技能、eval 留痕、chain_run_id 标记停
复核。此后只有带语义绑定的链（本体动作流/带查询键的流）才可能晋升；hook 流水
的常态形态（`{tool, input}`）永不进队列。

**存量清理**（daemon 停跑）：13 条多工具纯链 draft → `rejected` + eval 留痕
（`pure_tool_chain_no_binding_legacy_sweep`）；与 E 批 3 条单工具合计 16 条
rejected，**队列清空**（draft=0）。判据 SQL 与代码门同口径（七键 NOT EXISTS）。

**验证**：全量 **428/0**（+1 `pure_tool_chain_never_enters_queue`：拒绝留痕/
不建技能/不复核；E 批晋升测试改绑触发键变体 `bound_tool_chain_promotes_…`）；
活体：技能 API `states={rejected:16}`、draft=0（pid 48532 / 端口 55982）。
证据归档 `.verify-evidence/2026-12-14-batch-e/`（cleanup2 脚本+结果+活体 txt）。

**边界如实记档**：收紧后技能队列的自动来源基本归零（hook 流水无绑定）——技能
将主要来自本体绑定流、手动创建与 curator 提案；这是用户拍板的取舍（噪音不进
队列优先于队列丰富度）。会话 MCP 进程号在本会话内更换过（44448→45296，宿主
重启所致），换装纪律按进程表 CommandLine 判别，未误杀。
### 验证补记（2026-12-14，用户拍板「9、10 都收掉」）

- **10 · 清扫后技能页补证**：CDP 断言改计数无关正则后重跑生产 daemon——
  首屏「待审 0 · 已拒 16 · 已验证 0」+ 划线 rejected 徽章，2/2 PASS；
  截图归档 `.verify-evidence/2026-12-14-batch-e/batch_e_ui_post_sweep/`。
- **9 · 绑定链晋升 + E5 fail-soft 隔离实例活体端到端**：显式 sig 播种绑定链
  （query 触发键）×3 与纯工具名链×3 → sleep/run → 绑定链 verified + 全 sig 名 +
  确定性正文（E4 口径）+ promoted_skill_id 回填；纯链拒绝留痕不进队列；
  隔离无 LLM 凭据 → 综合后 pass 静默跳过（fail-soft 回落）。4/4 PASS，
  脚本与输出归档同目录。**播种纠错如实记档**：首跑失败因未显式送 sig——
  滑动窗推导在短流上不收敛到同一 sig（生产 37 次是真实长流窗口稳定所致）；
  改显式 sig 后通过（台账聚合路径与 golden 测试同法）。

---

## 产品十问后续 · 边界缺陷收口（2026-12-14，用户拍板「把剩下的边界缺陷也修了」）

**范围**：B/C/E 批收口记档遗留的五项边界缺陷（#4 noop 警告、#5 整页通知空页、
#6 双重乱码格、#7 redacted 语义、#8 MCP 二进制边界）逐项处置；其中 #6 经证据
推翻原修复方案、转验证性收口，#8 为架构边界只定档记档。

1. **#4 routes.rs noop 警告**：`result.gate.decision.clone()` → `.to_string()`
   （tracing attribute 位要 String，Copy 类型 `.clone()` 是 no-op）。**附带收口**：
   验证时发现同族另两处（非原记录清单、12-12 批引入，如实报告）——
   `tests/api.rs` `let ro = ro.clone()` 与 `tests/adversarial_security.rs`
   `let agent = agent.clone()`（`&str` 引用拷贝；删行后调用点 `Some(&ro)` 经
   deref coercion 原样成立，行为零变）。重编译输出 noop_method_call 清零；
   两测试二进制单独复跑（6/0 + 35/0）。lib 其余 12 条警告（dead_code/
   unused_mut 族）不在本清单，未动。
2. **#5 整页任务通知空页**：Home.tsx `loadTab` 改 async 多跳自动推进——
   「我的活动」治理过滤整页滤空且 `has_more` 仍 true 时，以 `next_before`
   游标顺序续取（≤8 跳防病理数据死循环），拿到非空页才渲染；8 跳仍空如实
   空态并停分页。**竞态加固**：多跳循环放大既有「陈旧响应覆盖新 tab」竞态
   窗口，加请求代际守卫（`loadGen` ref）——切 tab/新请求后旧响应作废，
   try/catch/finally 三出口全覆盖。
3. **#6 双重乱码格**：验证性收口，**零 DB 写入**（原计划「迭代剥离修复」被
   证据推翻）：
   - 生产库 3469 行全量只读复核（v1 同判据：`gbk strict` 往返 + r≠s）：
     可剥 ≥2 次（真双重乱码）= **0**——v1 的 250 格单次剥离已把全部可恢复格
     带到正确文本；
   - 恰可剥 1 次 = 5 格，全是 v1 已修格，且方向核查**反向**：现值是正确中文
     （`watermark|水印|ocr`、`3D 投影`，与用户 grep 意图上下文一致），剥离
     产物反是乱码（`ˮӡ`、`ͶӰ`）——判据对正确中文有 ~2% 巧合命中率
     （GBK 字节恰构成合法 UTF-8），再剥会破坏已修结果；
   - v1 备份表交叉核对：245/250 格现值 == repaired 且不可剥（稳定）；
   - 真正不可修残存 = **family B**：Windows 控制台 GBK stdout 在**采集端**
     （宿主 Bash 工具）被 UTF-8-replace 解码（taskkill「成功: 已终止」→
     `?ɹ?: ???ֹ`；C9 B9 恰为合法 UTF-8 幸存成 ɹ），U+FFFD/锟斤拷 = 字节
     丢失，cogmem 侧不可逆：76 trace 格（73 含 U+FFFD、5 含锟斤拷）+ 3 条
     语义记忆正文同族污染（`报错:` 等前缀完好）；
   - semantic_units.gist 全表核查：10 个可剥格全是同型假阳性（`学习:` 前缀
     正确文本）；
   - **结论**：不存在「仍乱码且可安全修复」的格——v2 迭代剥离脚本未写
     （写出来即破坏性）；family B 定档为宿主采集边界（family A 根因 hook
     UTF-8 stdin 已 B 批修复、无新增；family B 发生在 cogmem 写入之前）。
4. **#7 redacted=1 语义**：`stats.rs traces_handler` doc 注释定档（=1 表示
   正文写入时已脱敏、原文不留存、仅留审计行；检索/FTS 只索引脱敏后文本）；
   UI ItemCard 徽章 + 悬停提示（`home.badge.redacted`/`.hint`，i18n 787 键
   双语齐）；E2E `traces_redacted_flag_surfaces`（API 原样透出 redacted=true、
   未脱敏行 false）。生产存量 133 条 redacted trace（tool_result 124 +
   tombstone 9）——徽章在「含工具流水」展开视图可见（默认人本白名单无此类）。
5. **#8 MCP 进程内二进制边界**：架构边界、非待修缺陷——`mcp.rs` 模块文档
   定档：stdio 进程内直开 Engine，工具描述/指令文本由**会话启动时的二进制**
   提供；daemon 换装后已在线 MCP 会话不自动升级，新契约自宿主重启 MCP
   （或新会话）起生效；Streamable HTTP `/mcp` 与 daemon 同进程、无此边界。
   零代码改动。

**验证**：全量套件 **443 过 / 0 败**（37 二进制含 doc-tests；+1
`traces_redacted_flag_surfaces`；两处附带收口测试文件单独复跑）；tsc /
i18n 787 键 / vite 全绿（bundle `index-gkhzjS7c.js`，含代际守卫）；
release 重建（5m42s）+ daemon 换装（pid 49404 / 端口 52903；exe mtime 21:23
与启动时刻一致、内嵌 bundle 标记核对；/ui 供给 index-gkhzjS7c.js，换装前
生产为 index-C6O7HD8D.js；MCP 45296 未触碰、换装后进程表复核）；隔离活体
（temp home `cogmem-boundary`，真库/真 MCP 不动）：播种 3 标记 turn + 1 卡号
探针 turn + 20 任务通知 turn → API 层 **5/5**（observe redacted=true / 第一页
全通知 + has_more / 第二页 3 标记 + 1 脱敏且 REDACTED_CARD 原文不留存）+
CDP UI **8/8**（自动推进越过整页通知、3 标记可见、通知不进治理视图、
「已脱敏」徽章渲染、卡号原文不可见；含首启引导跳过步——全新 home 首跑 6
FAIL 即此遮罩，排查脚本归档）+ 生产换装冒烟 **3/3**（活动 tab 点击、内容
渲染、无错误横幅；首页渲染截图无回归）。隔离实例清理（进程表核对
CommandLine 后杀 + home 删）。证据归档 `.verify-evidence/2026-12-14-
boundary-fixes/`（MANIFEST 含已知证据缺口）。

**边界如实记档**：自动推进 ≤8 跳——病理数据（连续 >8 页全通知）停在如实
空态而非无限取数；family B 的 76+3 格原样保留（U+FFFD 字节丢失不可逆，
回滚口径仍见 `trace_mojibake_backup`）；两处测试文件附带收口不在原记录
清单（12-12 批引入），单独报告；lib 其余 12 条既有警告未动（非本清单）；
`boundary_live.txt` 为会话输出逐字重建（scratch 原件被 teardown 覆写），
断言与同轮 CDP 产物互证。

---

## 产品十问后续 · 边界收口 #4/#5（2026-12-14，用户拍板「4、5 都收掉」）

**#4 family-B 乱码残存——验证性收口，零数据动作**：只读复核发现同族污染的
3 条语义记忆（`报错:` 前缀完好、正文 U+FFFD/锟斤拷）`lifecycle_state` 已是
**removed**——检索/列表/聚合全口径已排除，无需动作；mute 端点返回 404
（非目标态），印证无写路径、未做任何写入。真正残存仅 76 trace 格（原始
活动流水、无 mute 机制、明细面原样呈现）——不可逆边界，维持上一节
family-B 定档。前节「3 条语义记忆正文同族污染……原样保留」的表述在此
更正为「已 removed、退出召回面」。

**#5 编译警告清零（workspace 全目标）**：51 条警告清到 **0**：
- `cargo fix --workspace --lib --tests` 收 37 处机器可应用项（unused
  imports / 不必要 mut / 未用变量）；
- 人工 14 处：inspect/link_proposer 四处死初始化改确定初始化声明
  （`let x: Vec<serde_json::Value>;`——E0283 暴露 `collect()` 目标类型
  不可推，补显式类型）；`SkillRow.name` / `EntityRow.object_type` 死字段
  连同 SELECT 列移除（列序前移）；`HeadingMode::Off` 仅 lib-test 测试构造，
  `#[cfg_attr(not(test), allow(dead_code))]` 精确保留测试路径；sleep_worker
  测试 `ensure_row` 补 `.unwrap()`（原为丢弃 Result）；`CogmemMcp.tool_router`
  死字段移除——唯一读点在 lib-test（`tool_router_assembles`），测试改调
  关联 fn `CogmemMcp::tool_router()` 证明宏装配；
- 依赖声明：workspace 的 axum/tower-http 与 core 的 jsonschema/keyring/
  anyhow 无代码消费，声明移除（root anyhow 保留——server 经 workspace
  引用且在用）；
- **事故如实记档**：cargo fix 把 telemetry.rs 三个仅 otlp feature 消费的
  参数改 `_` 前缀，`--features otlp` 构建即断（E0425）；恢复原名 +
  `#[cfg_attr(not(feature = "otlp"), allow(unused_variables))]` 精确抑制。
  教训：cargo fix 的未用变量判定只看当前编译单元的 cfg，不认跨 feature
  消费——feature 矩阵必须逐个 check 兜底；
- **验证**：`cargo check --workspace --all-targets` **0 警告**；
  `cargo check -p cogmem-server --features otlp` 0 警告 0 错；local-embed
  feature 本机（windows-gnu）无预编译产物无法 check，但 core src 无
  `cfg(feature = "local-embed")` 代码点，与 cargo fix 改名 victims 无交集；
  全量套件 **443 过 / 0 败**（37 二进制；与清理前同计数，零行为回归）。
  test 构建链接期仅余 `cogmem-desktop` 测试二进制的
  `.rsrc merge failure: multiple non-default manifests` linker 注记——
  清理前日志已在（既有、desktop 资源清单合并问题），非代码警告，
  不在本清单范围，只记不修。release 重建（7m15s）+ daemon 换装
  （pid 18140 / 端口 50412；exe mtime 22:03 与启动时刻一致；/ui 供给
  index-gkhzjS7c.js 不变——本波无 UI 改动；MCP 45296 未触碰）。

### 野旧 daemon 事故（22:00–22:05，本收口期间发现并处置）

**发生链**：换装窗口（旧 daemon 49404 已停、新 daemon 未起）安装版 desktop
（cogmem-desktop 48716）attach 失败，按侧车逻辑拉起**安装目录自带旧二进制**
（`AppData\Local\CogMem\cogmem.exe`，12-11 构建，pid 48452，听 50382，
**与 ~/.cogmem 共库**）；新 daemon（18140）起来后旧进程不退，双 daemon
并跑约 2 分钟。
**损害**（只读复核）：旧代码 sleep 周期在 22:01:58 / 22:04:58 重放 E 批前
复核循环——重建 **13 条纯工具链 draft**（8 字符截断名，如 `工具链 Bash>Bas`）
+ 插入 **87 行复核 eval**；窗口内新 daemon 尚未跑周期，draft 未被门即时拒。
**处置**：进程表核对 CommandLine（安装目录路径）后杀 48452（无重拉，进程表
收敛 MCP 45296 + 18140）；按 E 批口径 13 条 draft → rejected + eval 留痕
（`stray_old_daemon_requeue_sweep`，details 含 sig/skill_id/事故注记）；
87 行事故 eval 保留为审计痕迹；终态 states={rejected:29}、draft=0。
observe 窗口（22:00:58–22:03:54）hook 经 runtime.json 指向旧进程——该窗口
trace 由旧代码写入（redact/gate 口径与新版一致，无残留损害），如实记档。
**工作流边界（如实记档）**：换装窗口内安装版 desktop 会拉旧侧车共库——
本环境换装纪律补一条：**新 daemon 起来后**再复核一次进程表（而非只杀旧后
复核），发现野进程即杀。
**根因修（已落，apps/desktop/src/main.rs）**：根因是 desktop 壳 watcher
只跟 webview 端口导航、所有者易主后不退场本壳侧车。现 watcher 每周期读
runtime.json，spawn 模式下「活体所有者 ≠ 本壳侧车 pid」即退场侧车（webview
由既有 Navigate 逻辑跟新所有者）；attach 模式绝不动；所有者陈旧/死亡不退场
（侧车可能是唯一活服务，误杀即停服）。判定抽纯函数 `should_retire_sidecar`
（5 分支单测：attach 不动 / 所有者即侧车不动 / 易主退场 / 所有者死不退 /
无记录不退）。验证：desktop 5/5、全量套件 **444 过 / 0 败**（37 二进制，
+1 `retire_sidecar_decision_guard`）、`cargo check --workspace --all-targets`
0 警告；**活体验证 9/9**（隔离 home 双探针，`retire_live.py`）：正探针——
desktop spawn 侧车后新 daemon 接管隔离 home → 侧车进程消失 + stderr 逐字
「侧车已退场：所有权移至其他活体进程」+ desktop 存活；负探针——attach 模式
下所有者易主**绝不杀**（既有 daemon 仍活、无退场日志）；测试进程与隔离
home 清理干净（进程表复核）。**安装副本已重打并生效（2026-12-14 22:42，用户拍板「重打安装包 + 只装 E 盘」）**：
`tauri build --bundles nsis`（tauri-cli 2.13.0 + 缓存 NSIS）产物 bundled 当前
release 侧车（哈希与 `target/release/cogmem.exe` 逐字核对）；静默安装按注册表
InstallLocation 落 `E:\Program Files\CogMem`（desktop+sidecar 均新构建），
安装器拉起的 desktop（43952）以 attach 模式连 daemon、未拉侧车；开始菜单
快捷方式与卸载注册表项均指 E:。**C 盘旧副本清理**：AppData\Local\CogMem
自带 uninstaller 静默跑退出 0 但零动作（卸载键已被 E: 安装覆写指向 E:，
它读键复核后静默放弃——E: 完好已复核），经进程表核对无自运行后直接删除；
C: 仅余共享应用数据目录 `app.cogmem.desktop`（WebView2 运行时数据、按
identifier 共享、E: 安装正在使用——非安装载荷，保留）。今后静默安装默认
落 E:（注册表 InstallLocation）。
证据：`.verify-evidence/2026-12-14-boundary-fixes/`
（stray_daemon_cleanup.py/.txt、warnings_inventory.txt、check_after_fix3.txt、
warnings_suite.txt、desktop_fix_suite.txt）。

---

## 产品十问后续 · v2 三项收口（2026-12-15，用户拍板「先做三个纯工程项」）

**范围**：五个 v2 候选中的三个纯工程项；关系归并与实体/对象级图谱边出设计
方案另行审后实施（不在本波）。

1. **回填限流**：`spawn_entity_extraction` 加进程级信号量
   （`EXTRACT_MAX_CONCURRENCY=2`，backfill 与摄取钩子共用）——超额并发排队
   （背压非拒绝），小规模行为不变。测试 `extraction_concurrency_capped`：
   mock 网关每次 complete 持 250ms 并记并发峰值（每连接一线程——串行 accept
   会让计数失真、峰值恒 1，验证中修正），6 文档并发摄取：**peak=2**（无限流
   会是 6），6 文档最终全锚定 12 边。**测试事故记档**：首版测试 6 份内容近同
   文档被摄取层内容哈希去重幂等合并成 1 单元（units=1，误读为限流异常），
   改互异内容。
2. **token 再生跟随**：desktop watcher 每周期重读 runtime.json，auth_token
   变化即重种 webview localStorage（`reseed_script`，token 经 JSON 序列化防
   breakout；初始化脚本与重种共用同一函数）+ 日志「token 已重种」。边界：
   只覆盖 desktop 壳；用户自有浏览器标签不覆盖（如实记档）。测试
   `token_reseed_decision_and_script_escaping`（判定 + 引号/反斜杠/换行转义）；
   **活体 5/5**（隔离 home）：desktop attach A 种 T1 → 杀 A + 删 tokens.json +
   起 B 再生 T2 → desktop 日志重种、双方存活、零残留。
3. **match_entities 索引化**：迁移 014 `(workspace_id, updated_at)` 复合索引
   （取行与签名探针共用）+ 工作区级匹配缓存：签名 = (COUNT(*),
   MAX(updated_at), MIN(id), MAX(id))，不符即重建——六个写站点无需挂失效
   钩子；匹配逻辑与旧路径逐字同（精确/包含三档 + 排序封顶），语义不变。
   单库进程（daemon/MCP 各一库）无跨库污染面；多库同进程（测试）靠四分量
   签名区分。测试 `match_cache_rebuilds_on_write_and_index_present`（RYOW
   重建 + 索引在位）；既有 `match_entities_ranks_and_caps` 语义零回归。

**验证**：全量套件 **447/0**（37 二进制，+3 新测试）；desktop 6/6；core
entity_extract 18/0；活体：token 重种 5/5、侧车退场 9/9（前节）。release
重建 + daemon 换装（pid 49220 / 端口 52498；迁移 014 启动自动应用，生产
75 行实体表索引在位复核）；installer 重打（bundled 侧车哈希 `01e55b43` 与
target/release 逐字一致）+ E: 静默安装（desktop `0771ef57` / sidecar
`01e55b43`）+ desktop 重启（45996，attach 模式未拉侧车）。

**installer 事故记档**：`setup.exe /S` 经 MSYS bash 直调时 `/S` 被 MSYS 转成
路径型参数，安装器进 UI 模式挂起（可见窗口「CogMem 安装」、CPU 空转）；杀挂
起进程改 `powershell Start-Process -ArgumentList "/S" -Wait` 后安装成功
（exit 0、哈希核对一致）。坑记档：静默安装参数走 powershell/引号串，别经
MSYS bash 直传 `/S`。

**边界如实记档**：限流上限 2 为进程级常量（网关吞吐调整需改常量复验）；
token 重种只覆盖 desktop 壳（浏览器标签为手动边界）；match 缓存签名为启发式
探针（四分量，跨库碰撞概率可忽略，单库进程无此风险）；desktop bin 的
`.rsrc merge failure` linker 注记既有（仅链接期出现，非新警告）。
---

## 产品十问后续 · v2 关系归并收口 + 实体/对象边前提证伪（2026-12-15，「继续」拍板续行）

**关系归并/合并（已实施）**：机制既存（`normalize_relations`：同向同义 +
双向反义、表驱动、硬删除幂等）；本波两点收口：
- **同义表扩组**：`SYNONYM_RELATION_GROUPS` 1 组 → 4 组（所属/属于/隶属/归属；
  包含/包括；等同/相当于/等同于；演进为/发展为/演化为）——只收高置信同义簇、
  按实观测扩展；语义可分的近义（发布/推出）不归并；**同名双向边永不归并**
  （可能是真对称，归并即误删）。
- **规范头词改写**：幸存边 edge_kind 改写为同义组头词——标签与插入序解耦
  （否则同对边先插谁谁留名，图谱标签不稳定）；幂等（头词自身不重写）。既有
  测试断言由「留 id 较小者（属于）」改「改写为组头词（所属）」（有意行为变更，
  设计方案的「归并到规范形」落地）。
- **删除形态如实记档**：硬删除为既存口径（cognitive_edges 无 lifecycle 列）；
  回滚靠 backfill 重跑（边可从文档重导出）。
- **生效口径**：治理调用点不变（anchor pass 末尾 + backfill 端点）——生产存量
  关系边将在下次摄取 anchor pass 或 backfill 触发时收敛；本波**未**对生产跑
  LLM 重抽取（避免模型非确定性新增发现物的副作用）。
- 测试 `normalize_relations_synonym_groups_merge_same_pair_only`：同向同义对
  归并 + 头词改写 + 同名双向不归并 + 非同义保留 + 幂等；既有同义/反义测试
  零回归。

**实体/对象级图谱边（前提被数据证伪，未实施，待裁决）**：生产库只读探针
（31 world_objects / 305 semantic_units / 75 canonical_entities）：
- `world_objects` 是飞书表 schema（name=表 token `tbl…`，display_name=产品信息/
  产品BOM/工艺路线…），不是业务实体实例；
- 实体名与对象 display_name/aliases 重叠 **0**（精确与子串口径皆 0）；
- `object_type` 轴（人/组织/概念/产品…）无注册表、自由文本（组织/org 并存）。
结论：「实体→对象实例/类型边」在当前部署**没有匹配面**——按原方案
（object_type 精确匹配对象名）实施会产出猜测语义且 0 条边。
**裁决（2026-12-15，用户拍板）**：按 (a) 关闭——当前部署无匹配面；对象库存
变化（连接器引入业务实体形态）时再评；(b) 重定义语义不采。本波不写代码。

**验证**：全量套件 **448/0**；core entity_extract 19/0（+1 新测试）。

---

## 产品十问后续 · 生产 watcher 启动 + last_scan 可观测性根因修（2026-12-15，「把生产 watcher 启动了吧」）

**现场**：`POST /v1/threads/watcher/start` 返回 running=true、标志文件
`watcher.running` 落盘（重启自动恢复契约成立），但 `status.last_scan` 持续
为 null——watcher 在扫，状态面看不见。

**根因**：`WatcherCtl::start()` 周期循环调 `periodic_scan(&engine)`（裸
`scan_once`，报告即弃），只有 `run_scan()` 把报告写入 `ctl.last`；「手动触发
与周期循环共用」的注释名不副实——周期结果永不落 status。属可观测性陷阱：
扫描真的在跑，运维面无法确认。

**修复（surgical）**：`ctl` 字段改 `Arc<Mutex<CtlState>>`；扫描逻辑提取为
`run_scan_with(ctl, engine)`（busy 互斥 + 报告落位不变），`run_scan` 与周期
循环共用同一实现；裸 `periodic_scan` 删除（本次改动产生的孤儿）。

**回归测试** `watcher_start_records_last_scan`：REST start → 轮询 status →
断言 last_scan 为扫描报告（scanned/imported ≥ 1、errors 空、at 时间戳）+
标志文件 start 写/stop 删。扫描根经 watcher.rs 文档明示的 env 覆盖缝钉到
临时目录——否则注册表默认扫真实用户 profile（首版测试因此 10s 超时且非
闭包，已改闭包）。edition 2024 下 `set_var` 为 unsafe fn；本二进制内无
其他测试读该两变量、唯一读者是本测试启动的 watcher 线程，竞态面封闭。

**活体（生产换装）**：mv-aside 绕 MCP 进程锁重建 release（新鲜度核对：
新 exe 13:18 > 旧 00:23）；进程表核对后杀旧 daemon 49220、起新 43992/
端口 64632。**标志文件自动恢复生效**——未手动 start，watcher 自行
running=true；首扫落位 `last_scan={scanned:89, imported:0, updated:1,
unchanged:88, errors:[], at:05:19:13Z}`（89 = 56 claude + 33 codex 与
profile 会话文件数吻合；updated=1 为窗口内仍在写入的会话）。换装后进程表
复核：仅新 daemon + 会话 MCP（43592 --mcp 旧镜像至宿主重启，既有接受项），
无野侧车；desktop 45996 经 WebView2（49160）已自动重连 64632（6 条
ESTABLISHED 实证），无需重开。

**验证**：全量套件 **449/0**（37 二进制，+1）；workspace check（default +
otlp）0 警告。

---

## 在册挂账与阻塞项台账（2026-12-15 整理，替代分散口头清单）

经 2026-12-15 完整性复审（对照报告 A/C/R 条目表 + PARITY-PLAN 各波遗留 +
代码标记扫描：`crates/`+`apps/` 内 `todo!`/`unimplemented!`/`FIXME`/
`// TODO` 零命中）后，在册非待办项收敛为**四类二十件**（2026-12-15 效用波 +T4/T5/G7；
G4/G5/G6 已收口仍列作历史条目）。本节为唯一权威
清单；四类性质各异——外部阻塞（解除条件不在本仓库）、触发式挂账（有明确
触发条件或延后阶段）、既有接受项（已记档的取舍/不可逆边界/有意不实现/瞬态
状态，无待办动作）、验证缺口（如实记录的证据边界，非待办）。

### 一、外部阻塞（解除条件不在本仓库）

**B1. A6 fde-x-desktop 宿主适配**
- 现状：`adapters/fde-x-desktop/` 仅 BLUEPRINT.md（37 行）；SPEC §5.2 的
  删 dsh-semantic-os、挂二进制、状态条监听均未实施。宿主仓库不在本机。
- 已做的替代验证（2026-12-12 拍板）：Claude Code 全活体（挂载形态/工具面
  11 项/observe hook E2E/daemon 重启透明）；Antigravity 协议级 + paste-ready
  工件（`adapters/antigravity/`）；`scripts/host-adapters-e2e.py` 全绿。
  「多宿主接入」产品主张已有双宿主实证；缺的只是 fde-x-desktop 专项。
- 连带挂账：**C17** rule_fields diff 门控（`ActionAdvicesBanner.tsx:9-10`）
  ——diff 数据源在宿主确认抽屉，props 契约未定，现在实现属推测性代码。
- 解除条件：宿主仓库可达（本机或可克隆）。
- 解除后动作：按 BLUEPRINT 实施 SPEC §5.2 → C17 diff 门控随宿主抽屉
  数据源落地 → 补专项活体。

**B2. CI/Release 终审**
- 现状：`.github/workflows/ci.yml` + `release.yml` 在库；GitHub 账户计费
  阻断，Actions 不跑。
- 解除条件：用户处理账户 billing。
- 解除后动作：触发两 workflow 跑终审；亦是 B3 的前置。

**B3. mac/linux 交叉打包验收**
- 现状：本机仅 Windows；交叉打包验收依赖外部 CI（被 B2 阻塞）。
- 解除条件：B2 解除（或另有 mac/linux 机器）。
- 解除后动作：CI 产物核对 + 平台冒烟。

### 二、触发式挂账（有明确触发条件或延后阶段，触发前无从做起）

**T1. 实体/对象级图谱边**（2026-12-15 按 (a) 关闭）
- 关闭依据：生产库只读探针证伪前提——`world_objects` 是飞书表 schema
  （name=表 token）非业务实体实例；实体名与对象 display_name/aliases 重叠
  **0**（精确与子串口径皆 0）；`object_type` 轴无注册表、自由文本。按原
  方案实施会产出猜测语义且 0 条边。
- 触发条件：对象库存变化——连接器引入业务实体形态的对象。
- 触发后动作：重跑同一只读探针（重叠率口径）；匹配面 >0 则出实施设计
  （object_type 精确匹配对象名）送审，仍为 0 则维持关闭。备选 (b)（对象
  =业务实体时的 same_as 边，需连接器对象形态变更）当时不采，触发时一并重评。

**T2. 认识论 L2（附和归因）**（2026-12-12 评估挂账；L1 已实施+存量回填）
- 挂账依据：全库裸肯定 user 消息 213 条，进 distill_candidates **0** 条
  ——judge 结构性拒绝裸附和人档，L2 在记忆层无物可检。
- 触发条件（替代「缓行等证据」）：① judge 开始放行短肯定（裸肯定候选
  转化率 >0）；或 ② 附和归因需求出现在检索/线程层（ContextPack 区分
  「用户主张」vs「助手报告」命中来源）。
- 触发后动作：① 成立按记忆层原方案实施；② 成立 redesign 为检索层标签。
  证据：`.verify-evidence/2026-12-12-l2-echo-eval.md`（gitignore 内）、
  `EPISTEMIC-LAYER-PROPOSAL.md` 评估结果节。

**T3. C23 link_proposer LLM 增强**（Phase 3 延后）
- 现状：link_proposer 为确定性启发式；SPEC §3.2.1 要求 rig-core 驱动生成
  草稿（rig-core 本身已在用，`model_router.rs`）。LLM 增强提案未实现。
- 触发条件：Phase 3 立项（路线图阶段，非可观测条件——与 T1/T2 性质略异，
  同挂触发类因其属「明确延后、届时再做」）。
- 触发后动作：按 SPEC §3.2.1 接 rig-core 草稿生成；确定性启发式保留为
  fallback/fail-soft 口径。

**T4. daemon 换装带 origin_uri 透传 + 召回 instrumentation（2026-12-15 已收口）**
- **收口（2026-12-15 会话重启后执行）**：MCP 换新进程（50872）即触发条件，随即换装——
  mv-aside 绕锁（`cogmem.exe.pre-t4`）→ release 重建 cogmem.exe（35,660,288 B @20:19，
  新鲜度核对晚于 .pre-t4）→ 停旧 daemon 51988 → 起新 daemon **40356/63955**（health OK，
  embedding+llm configured）。活体验证（隔离新二进制实例，不污染生产）：origin_uri
  round-trip **True**（`cli://t4verify` 持久化）+ 召回 bump **True**（search 后
  last_accessed 12:20:13.417→.452，after>created）。生产 40356 跑新二进制 → 两件事生效：
  CLI propose 归因 `cli://agent`、`last_accessed_at` 随检索更新（消费效用可测）。
- 残留（瞬态）：`.pre-t4` 备份被在跑 MCP 50872 持句柄（delete-pending），下次会话重启回收；
  `.pre-g6` 已回收（旧 MCP 43592 退出）。desktop 未运行，用户重开即 attach 40356。
- 历史（原 defer 依据）：用户拍板 piggyback 下次 daemon/MCP 重启；会话重启（MCP 新进程）
  即触发，故本波执行。关联：CLI+skill `ba80f14`、召回 instrumentation `94c1ee7`、
  记忆 `cogmem-cli-deployment`、效用验证波记档（本报告末尾）。

**T5. exact-gist 残余排序 nuance（trace 挤占 top10 假设）**（2026-12-15 效用波立账）
- 现状：exact-gist 查询仍有 ~20%（非 muted 口径）目标不进 top10。建议3 诊断已证伪前缀碰撞/
  近重复（dup content_sha256=0、eval collision=0），漏召回主因 muted 排除（by design，
  active&muted=16）+ 残余排序 nuance。假设：traces（4311）相对 units（257）挤占 top10
  （gist 短语命中多条 trace，BM25 把 semantic 目标挤出）——**未证实**。
- 触发条件：要追检索相关性残余缺口时（fast 模式 exact-gist/部分短语召回仍不满意）。
- 触发后动作：先只读验证假设（对漏召回样本看 top10 的 kind 构成 semantic vs trace、semantic
  目标被挤出的 rank）；trace 挤占成立则评排序修正（semantic/trace 分池或 semantic 加权）送审；
  不成立另查（BM25 idf/文档长度 artifact）。**deep 模式已把相关性拉到 92-96%**，故本项
  优先级低、非阻塞。
- 关联：效用验证波（2026-12-15）；`.verify-evidence/2026-12-15-utility/`（gitignored）。

### 三、既有接受项（已记档的取舍/不可逆边界/有意不实现/瞬态状态，无待办动作）

**A1. family-B 乱码残存（76 trace 格 + 3 语义记忆）**
- 定档：family A（hook GBK stdin 根因）已 B 批修复、无新增；family B 发生
  在 cogmem 写入**之前**（宿主采集边界：控制台 GBK stdout 被按 UTF-8-replace
  解码），U+FFFD 字节丢失不可逆。
- 3 条语义记忆 `lifecycle_state` 已 **removed**——检索/列表/聚合全口径排除，
  退出召回面（2026-12-14 #4 复核更正，非「原样保留」）。
- 76 trace 格为原始活动流水、无 mute 机制、明细面原样呈现——维持不可逆
  边界；v2 迭代剥离脚本**未写**（只读复核证伪前提：可剥 ≥2 次 = 0，写出
  来即破坏性）。
- 回滚口径：`trace_mojibake_backup`（family A 修复前备份，245/250 稳定）。
- 证据：报告 12-14 边界收口两节；`.verify-evidence/2026-12-14-boundary-fixes/`
  的 `repair_v2_assess.txt` / `repair_v2_inspect.txt`。

**A2. desktop `.rsrc merge failure` linker 注记**
- 既有（警告清理前日志已在），仅链接期出现于 cogmem-desktop 测试二进制的
  资源清单合并；非代码警告，不在警告清零清单范围——只记不修。
- 证据：报告 #5 编译警告清零节（2026-12-14）。

**A3. 技能队列自动来源归零（auto-source zeroing）**
- E 批收紧后 hook 流水无绑定 → 自动来源基本归零；技能将主要来自本体绑定流、
  手动创建与 curator 提案。
- **用户拍板的取舍**（噪音不进队列优先于队列丰富度），非缺陷。
- 证据：报告 2026-12-14 E 批节；`.verify-evidence/2026-12-14-batch-e/`。

**A4. 会话 MCP 进程旧镜像（瞬态状态）**
- MCP 43592（2026-12-15 11:54 启动）跑旧镜像代码；至宿主重启自动消除，
  无需动作。
- 随附纪律：换装按进程表 CommandLine 判别，勿按名 taskkill（会误杀会话
  MCP）。旧 exe 备份 5 个已于 2026-12-15 清理（`.pre-watcher-fix` 为
  delete-pending，~35MB 待 MCP 退出后回收）。

**A5. 删线程不级联 distill_queue/candidates 孤儿行**（有意不实现）
- 现状：删 thread 不清理 distill_queue/distill_candidates 关联行，留孤儿。
- 定性：**产品判断，非缺陷**（波九诚实遗留①，2026-12-09）——候选快照了
  source_text 仍可独立裁决；衍生记忆是 RYOW 独立知识不应随源线程删。是否
  级联属产品取舍，未擅自实现。
- 若日后拍板要级联：属行为变更，需同步评估 RYOW 衍生记忆的存续口径。

### 四、验证缺口（如实记录的证据边界，非待办）

**G1. fastembed 本地档不可验（平台限制）**
- windows-gnu 无 ONNX 预编译产物 → 本地 embed 档无法在本机 check/活体，
  报告登记为平台阻塞维持。
- 缓解：API 档已实现并活体（配 embedding_model 后检索 = BM25 ∪ 向量 RRF；
  本机经 Ollama embeddinggemma-2:740m + `embedding_base_url`）；未配置恒纯
  BM25（fail-soft 铁律）。
- 连带已核：警告清零波中 local-embed feature 本机无法 check，但 core src 无
  `cfg(feature = "local-embed")` 代码点，与 cargo fix 改名 victims 无交集。
- 证据：报告 A2 处置记录（2026-12-10）+ #5 验证节。

**G2. `boundary_live.txt` 为逐字重建**
- scratch 原件被 `--teardown` 覆写；归档 txt 为会话输出逐字重建，断言与
  同轮 CDP 产物互证（API 5/5 + CDP 8/8 PASS）。
- 证据：`.verify-evidence/2026-12-14-boundary-fixes/MANIFEST.md`「已知证据
  缺口」节。

**G3. 生产活动 tab 截图未滚动**
- `production_smoke/prod-activity.png` 截图未滚到 tab 区；断言以正文文本
  为准（换装后生产冒烟 3/3 PASS 不受影响）。
- 证据：同 G2（MANIFEST「已知证据缺口」节）。

**G4. P4 perf 盒未跑——已收口（2026-12-15 实测）**
- 「161 消息蒸馏 < 2min」perf 盒已跑：新增 `distill_161_messages_under_2min`
  测试（零 LLM 确定性抽取路径 enqueue→process），实测 **process 6.8-8.2ms**
  （161 消息 → 81 候选），门槛 2min 由 ~14000× 余量满足。断言 `elapsed < 120s`
  作回归护栏 + 印出真实耗时。详见末尾「G4 收口」。

**G5. 浏览器内 10k 渲染 + 检查器点击——按 (a) 收口为接受的残留边界（2026-12-15）**
- 原缺口（P5 图谱波 2026-12-08）：10k 节点浏览器内渲染 + 检查器点击未在浏览器实证。
- **实质已证**：后端 @ 10k 由 P5 perf 盒证明——overview p95 **166.7ms**（门槛 <200ms，
  n=60 / p50 145.5 / max 181.9）、4.7MB 载荷 / 35,417 边；REST overview/communities/
  node-detail/objects/entities 全 200；recompute 正常。前端在**生产规模**（~300 节点）
  已证可用（图视重造 + FX-graph 截图 + 生产冒烟）。残留 = 纯前端 canvas @ 10k 压力边。
- **接受为边界的理由**（用户拍板 (a)，2026-12-15）：生产规模比 10k 小 ~30×；UI 用分帧
  推进 + canvas 2D，真实 Chrome（GPU）渲染 10k 图元轻松；headless CDP 验证是软件渲染
  + 10k 力导布局下节点点击非确定 → 重、flaky、失败难辨产品 vs harness（低信号）。
- **尝试记录（如实）**：2026-12-15 曾搭隔离 live 10k 实例验浏览器渲染，但种子 harness
  病理——10k 节点统一 `origin_uri` + 环形边，recompute 同文档关联链使 `cognitive_edges`
  爆至 **441 万**、烧 189s CPU 未跑完、overview ballooned 235MiB/12.2s；属 harness bug
  非产品问题，已清理（杀孤儿 daemon、删 home、进程表复核无残留），按 (a) 不再追。

**G6. 早期 desktop 波验证缺口（2026-12-15 四项全部收口）**
- **收口状态**：①③④ 已实施 + 验证 + 部署（详见末尾「G6①③④ 收口」波次记档）；
  ② 已量化为可忽略 + 回归护栏（详见「G6② 量化收口」）。下列 ①③④② 原文为
  **收口前**的核实记录，保留作历史；各项收口结论以末尾波次记档为准。
- 核实方法：读实际代码路径（`apps/desktop/src/main.rs` + `cogmem-core` 的
  `projection.rs`/`actor.rs`/`db.rs`/`graph.rs`），非仅报告转述。
- 此前「部分可能已被 12-14 侧车退场修覆盖」的猜测**被证伪**：退场修
  （`should_retire_sidecar`/`kill_sidecar`）解决的是换装窗口野 daemon，与本
  四项无关。
- **① Drop join / 持久库 open+drop 测试——仍开放，精确化为「无专项断言」**。
  Drop 实现存在且审查正确（`projection.rs:475-482` stop 标志 + join；
  `sleep_in_short_slices` 保证 ≤500ms 退出，437-446）。projection.rs 自身测试
  全用 `open_in_memory`（stop=None 不起线程）；但 `Engine::open` 恒传
  `hawdb_dir=Some`（db.rs:120），db 测试 `drop(engine)`（db.rs:233）经 actor
  退出 → projections drop → Drop+join **隐式执行**（生产 `~/.cogmem/hawdb/
  cogmem.hawdb` 在位证明该路径可成功打开；套件 449/0 无挂起说明 join 终止）。
  **缺的是显式断言**：无测试验证 hawdb 非降级 / 线程已 join / 无泄漏。原
  「无测试」表述过强，应为「无专项断言、仅隐式覆盖」。
- **② checkpoint 期间写者阻塞 mutex——已收口（2026-12-15 量化为可忽略）**。
  `db: Arc<Mutex<hawdb::Database>>`，checkpoint 线程 `lock_db(&db).checkpoint()`
  持锁整个 checkpoint 期（projection.rs:426），写者同走 `lock_db` → 阻塞；
  struct 注释明载此让渡设计（261-262，因 `Database::checkpoint` 取 `&mut self`）。
  tick=60s（`HAWDB_CHECKPOINT_TICK`，253）。**阻塞时长已测量**（≥生产量级图）：
  warm 稳态 ~140-175ms、cold 首扫 ~400-494ms；占空比 ≤0.8%（生产量级更小故更低）
  → 设计接受 + 回归护栏。详见末尾「G6② 量化收口」。
- **③ daemon 起不来无用户态错误框——仍开放**。main.rs:46-58 失败路径 =
  `eprintln!` + `exit(1)`；apps/desktop 无任何 dialog 插件（grep dialog/
  message_box/tauri_plugin_dialog 零命中）。`show_status_page`（265-270）只
  覆盖**启动后**断连（webview「断开，自动重连」），不覆盖**启动前**失败（窗口
  未建即退出）。Windows GUI 启动时 stderr 不可见 → 用户无感。诊断信息本身
  完备（`discover_or_spawn` 各失败点有 context），只是落不到用户眼前。
- **④ 级联停硬 kill / 优雅退出延后——仍开放**。`kill_sidecar`（120-128）=
  `child.kill()` + `wait()`（TerminateProcess）；Exit 事件（113-114）走它。
  core 侧优雅关闭机制**存在但未被 desktop 调用**：`ActorHandle::shutdown()`
  （actor.rs:461）发 Shutdown → WAL checkpoint（755）→ 干净退出。严重度低：
  WAL 崩溃安全（下次 open 自动恢复），硬 kill 只跳过 checkpoint 优化、不丢数据。

---

**G7. 控制台动作流验证边界（2026-12-15 审计）**
- 已证：视图级 17/17 渲染+加载（零 JS 异常/零失败 API，生产只读 CDP）；动作级核心写路径
  11 条工作（入档/忘记/提问/静音/语言/面板/图谱 tab/扫描导入/蒸馏处理/工作区保存/试跑触发），
  效果经 REST/DOM 验证（隔离实例）。结论控制台健康。
- 残留边界（控件在位、触发受隔离条件限制，**非产品缺陷**）：中断裁决（precheck 不产生
  pending，需 cognition breakdown 播种，未做成）；技能重建索引的确切页签位置；会话入队蒸馏
  按钮精确匹配（队列+process 路径已由 G4/动作审计② 证明）；wiki 刷新主题/技能重建在隔离
  稀疏数据下的生成确证。
- 处置：如实记档，留待生产规模或富种子确证；方法+踩坑+脚本已沉淀
  `.claude/skills/verify-cogmem/`（`features/console-audit.md` + `scripts/audit-console-*.mjs`，
  commit `b354371`）。

## G6①③④ 收口（2026-12-15，用户拍板「1、3、4 都收掉」）

G6 四项验证缺口：②（checkpoint 持锁阻塞写者）属设计属性、未量化，本波未动；
①③④ 收口如下。

**① 持久库 open+drop 专项测试**（`projection.rs`
`hawdb_persistent_open_and_drop_joins_checkpoint_thread`）
- 断言 `HawdbProjection::open(文件路径)` 成功（= 持久 hawdb 非降级——打开失败会
  返回 Err，actor 层才 best-effort 降级）+ drop 限时 5s 内返回（Drop 内
  `handle.join()` 阻塞至 checkpoint 线程结束，返回即证明 join 完成、无挂起/泄漏；
  通道 + `recv_timeout` 兜底防测试挂死）。
- 活体：测试通过（1.08s）——同时**证明 hawdb 在测试环境能成功打开**（此前不确定；
  原「无测试」判断源于 projection.rs 测试全用 `open_in_memory`、不起 checkpoint
  线程，而 Engine::open 隐式路径无显式断言）。

**③ 启动失败用户态错误框**（`apps/desktop/src/main.rs` `show_startup_error`）
- main() 两条失败路径（`cogmem_home` / `discover_or_spawn`）在 `exit(1)` 前弹原生
  模态框。根因：Windows GUI 子系统（`windows_subsystem="windows"`）启动时 stderr
  不可见，仅 eprintln 用户无感（窗口未建即退出）。
- 实现：裸 FFI 链 user32 `MessageBoxW`（`unsafe extern "system"`——edition 2024
  要求），**零新依赖**（同本壳 health_ok/pid_alive 哲学）；非 Windows 落回 eprintln。
  诊断文本复用 `discover_or_spawn` 既有 context。
- 验证边界：模态框阻塞，未在自动化会话内活体触发（会挂起）；以**编译+链接通过**
  （user32 符号解析，desktop bin 构建 rc=0）+ 代码路径核对为证。

**④ 侧车优雅停机**（daemon `POST /v1/admin/shutdown` + desktop `graceful_stop_sidecar`）
- daemon 侧：`routes.rs` 全局 `SHUTDOWN_NOTIFY`（`LazyLock<Notify>`）+ `admin_shutdown`
  handler（notify_one → 202 `{"shutting_down":true}`）+ 路由；`auth.rs` min_scope_for
  钉 **admin** 档；`main.rs` `with_graceful_shutdown` 改 `select!`——ctrl_c **或** admin
  端点二者任一触发**同一条**优雅退出路径（停 worker → `writer.shutdown` checkpoint WAL
  → 删 pid → telemetry flush）。
- desktop 侧：`request_daemon_shutdown`（零依赖裸 TCP POST，同 health_ok 形态；令牌走
  Authorization 头、**绝不写日志**）+ `graceful_stop_sidecar`（仅 spawn 模式：请求优雅停
  → 等至多 3s 进程自退 → 硬 kill 兜底；attach 模式槽 None **绝不触碰**既有 daemon）。
  Exit 事件由 `kill_sidecar` 改走 `graceful_stop_sidecar`。
- **安全权衡（如实记档）**：新增 admin 档停机端点 = 新攻击面，但 admin 令牌本已握全权
  （读/写/删一切），停机是其中破坏最小的一项；仅回环可达；daemon 由 desktop/标志文件
  自动重起。硬 kill 兜底保留 → 端点失效也不泄漏进程。
- **验证三证**：
  - 单测 `admin_shutdown_endpoint_scope_gating`（admin 202 / read_only 403 / 无令牌 401）；
  - 单测 `request_daemon_shutdown_sends_admin_post`（desktop 裸 POST 报文形态：请求行 +
    Authorization + `Content-Length: 0`）；
  - **活体**（隔离 home debug daemon，`g6_shutdown_live.py`）：read_only→403、无令牌→401、
    admin→202，进程**自行退出 rc=0（~0.2s，未经 kill）**，日志「admin shutdown requested」
    →「cogmem stopped」双命中。**VERDICT PASS**。

**部署边界**：①随代码合并即生效（测试）；③④需 **daemon 换装 + desktop 安装包重打**
方在已装应用生效——本波**未部署**，待用户拍板（沿「安装包重打一个让修复生效」先例）。
兼容性：新 desktop + 旧 daemon 降级为「等 3s + 硬 kill」（best-effort 忽略 404），不报错；
旧 desktop + 新 daemon = 现状（硬 kill），端点闲置无害。

**验证**：全量套件 **452/0**（37 二进制，+3：projection drop / shutdown gating /
desktop request）；workspace check（default + otlp）**0 警告**；desktop bin 链接通过
（仅余既有 rsrc 注记）。证据 `.verify-evidence/2026-12-14-boundary-fixes/`：
`g6_shutdown_live.txt` / `g6close_suite.txt`。

### 部署（2026-12-15 续，用户拍板「部署吧，让③④生效」）

- **构建**：mv-aside 旧 cogmem.exe（`.pre-g6`）→ `cargo build --release -p cogmem-server
  -p cogmem-desktop`（rc=0，5m56s；仅余既有 rsrc 注记）。新 cogmem.exe 35,628,032 B /
  cogmem-desktop.exe 4,339,200 B。
- **daemon 换装**：进程表核对 43992 CommandLine（target/release/cogmem.exe，非 --mcp）后杀
  → 起新 daemon **51988/61150**。活体核对：`/v1/health` 200；**④ 端点在位**——无令牌
  `POST /v1/admin/shutdown` → **401**（路由注册且需鉴权，非 404；**全程未用 admin 令牌**，
  绝不触发真停生产）；watcher 标志文件自动恢复 running=true、last_scan
  {scanned:89,updated:1,errors:[]}。换装后进程表复核：仅新 daemon + MCP 43592（--mcp
  旧镜像，未动），无野侧车。
- **desktop 更新（E:-only，二进制级）**：核对 45996 CommandLine（E:\Program Files\CogMem\
  cogmem-desktop.exe）后杀 → 拷新 cogmem-desktop.exe + cogmem.exe（侧车）入
  `E:\Program Files\CogMem\`（4,339,200 / 35,628,032 B，均 14:36）→ 重启 desktop **49964**，
  attach 新 daemon（无 spawn 侧车 = attach 模式确认）。**未走安装包重装**——规避
  currentUser 默认落 `C:\AppData\Local` 的风险、严守用户「只装 E 盘」令；二进制级替换对
  「只改 Rust 壳、无 UI 资产变更」的桌面壳功能等价（WebView2Loader/uninstall/注册表不动）。
- **安装包工件重打**：更新 externalBin 侧车（`binaries/cogmem-x86_64-pc-windows-gnu.exe`
  ← 新 cogmem.exe）→ `tauri build --bundles nsis`（rc=0，1m18s）→
  `target/release/bundle/nsis/CogMem_0.1.0_x64-setup.exe`（11.90 MiB，含 ③④）。工件与
  运行实例一致；**未运行安装包**（运行实例已由二进制更新，避免重装 dir 风险）。
- **验证边界（如实）**：④ 端点活体已证（隔离 daemon 202+优雅自退 rc=0；生产 401 门禁）；
  ④ desktop→端点集成的报文形态有单测，但 **spawn 模式端到端**（desktop 退出优雅停其
  spawn 的侧车）未对生产活体触发（当前 attach 模式，触发需 disrupt daemon）；③ 模态框
  阻塞，未活体触发（编译+链接为证）。
- MCP 43592 仍旧镜像（至宿主重启）；`.pre-g6` 旧 exe 备份待 MCP 退出后可删（delete-pending）。

### G6② 量化收口（2026-12-15，用户拍板「②也收掉吧」）

② 是「checkpoint 持锁阻塞写者、时长从未测量」的**验证缺口**（mutex 让渡设计本身
早已接受）。收口 = 量化 + 据数据处置。

- **测量法**：`projection.rs` 新增 `#[cfg(test)] pub fn checkpoint_elapsed()`（测一次
  checkpoint 的持锁时长 = 写者单次最大阻塞上界）+ 测试
  `hawdb_checkpoint_duration_quantified`：建 **2500 单元 + 1500 边**持久图
  （**≥ 生产量级**——生产 ~305 semantic_units、cognitive_edges 数百；hawdb checkpoint
  时长随图规模增长，故对生产保守），取 5 次样本。`#[cfg(test)]` 门控 → 不进生产
  二进制、**无需换装部署**。
- **实测（三次运行，规律稳定）**：cold 首扫（重建后第一次）~400-494ms；warm 稳态
  ~137-175ms；每 60s（`HAWDB_CHECKPOINT_TICK`）一次。占空比（max/60s）：
  0.82% / 0.76% / 0.67%（cold 最坏）；warm 稳态占空比 ~0.25%。
- **处置（据数据）**：写者最大阻塞 = 单次 checkpoint 持锁时长，每 60s 至多一次 →
  占空比 ≤0.8%（cold 最坏）；生产图比测试小 ~8×，checkpoint 时长按比例更小 → 生产
  占空比 <0.3%。且阻塞仅落在 hawdb **best-effort 派生投影**的写路径（真相源 SQLite
  与检索面 FTS/SQLite 不受该锁影响）→ 用户可见延迟无实质影响。**结论：设计属性，
  量化为可忽略，接受**。未做并发模型改造——对 ≤0.8% 占空比、派生投影动 mutex 让渡
  模型属推测性复杂度（违「最小代码」）。
- **回归护栏**：测试断言 `max < 2000ms`——图规模或 checkpoint 成本病态增长（写者阻塞
  上界逼近秒级）即红，届时再评缓解（降频 / 分片 checkpoint / 快照）。
- **验证**：全量套件 **453/0**（37 二进制，+1）；workspace check（default + otlp）
  **0 警告**。证据 `.verify-evidence/2026-12-14-boundary-fixes/`：`g6_2_measure.txt` /
  `g6_2_suite.txt`。

---

## G4 收口（2026-12-15，用户拍板「G4、G5 也收掉吧」之 G4）

「161 消息蒸馏 < 2min」perf 盒（PARITY-PLAN P4 未证明事项）补跑收口。

- **测试** `distill_161_messages_under_2min`（`distill_api.rs`）：`write_fixture_n`
  造 161 消息会话（user/assistant 交替、user 侧含蒸馏标记词）→ threads/import →
  distill/enqueue → **计时 distill/process**（零 LLM 确定性抽取路径；测试环境无凭据，
  同 `enqueue_process_decide_e2e_zero_llm`）。断言 `elapsed < 120s`（验收门槛）+
  印出真实耗时 + 候选数。
- **实测**：process_elapsed **6.8-8.2ms**（两次运行），161 消息 → 81 候选。门槛 2min
  由 ~14000× 余量满足——印证波九判断「零 LLM 路径单事务确定性抽取、无模型延迟」。
  debug 构建测量，release 同口径或更快。
- **性质**：perf 盒转为常驻回归护栏（病态变慢即红）；G4「盒未跑」缺口闭合。

**验证**：全量套件 **454/0**（37 二进制，+1）；workspace check（default）**0 警告**。
证据 `.verify-evidence/2026-12-14-boundary-fixes/g4_distill_perf.txt`。
---

## CLI+skill Tier 1 + 控制台全量审计（2026-12-15）

两件新工作收口记档（已完成项 + 其衍生的新挂账/边界；挂账已入台账 **T4**/**G7**）。

**CLI+skill Tier 1**（commit `ba80f14`，已推 origin/main）：`cogmem-cli search/propose`
（经 daemon REST `/v1/search`、`/v1/memories/propose`）+ 中文 `--query-file`/`--gist-file`/
`--*-stdin` UTF-8 输入绕开 Windows argv GBK 坑；复用既有 `propose_note` 路由、只加可选
`origin_uri`（桌面缺省 `note://desktop` 后向兼容，routes.rs 零净改动）。技能
`.claude/skills/cogmem-cli/`（MCP 主、CLI 备）。全量 **459/0**、0 警告；隔离活体英/中文
round-trip + RYOW + 负向探针 PASS。部署：`cogmem-cli.exe` → `E:\Program Files\CogMem\bin\`
+ 追加用户 PATH（REG_EXPAND_SZ 保形 + WM_SETTINGCHANGE 广播）；对生产只读验证
（status 连 51988 + 无意义查询 0-hit search）。衍生挂账 → 台账 **T4**（daemon origin_uri
换装，defer 下次重启）。

**控制台全量审计**（方法沉淀 commit `b354371`）：视图级 **17/17**（生产只读 CDP：逐视图
渲染+加载，零 JS 异常/零失败 API）+ 动作级 **11 条**写/交互流（隔离实例：入档/忘记/提问/
静音/语言/面板/图谱 tab/扫描导入/蒸馏处理/工作区保存/试跑触发，效果经 REST/DOM 验证）。
结论**控制台健康**。方法+踩坑+脚本沉淀 `.claude/skills/verify-cogmem/`
（`features/console-audit.md` + `scripts/audit-console-*.mjs`）。衍生验证边界 → 台账 **G7**。

**验证与清理**：全量套件 459/0（37 二进制）；workspace check 0 警告。生产 daemon 51988
全程未波及；隔离实例与含 token 的临时 Chrome profile 全清；证据
`.verify-evidence/2026-12-15-console-audit/` + `-action-audit/`（gitignored）。

---

## 效用验证波（2026-12-15，只读）：CogMem「真的有用吗」

功能验证（能不能用）之外的效用验证（有没有用）。方法：生产库只读挖掘（sqlite mode=ro）+
REST 只读检索 eval；不写、不打印 token/gist。详见 `.verify-evidence/2026-12-15-utility/`。

- **消费信号真实**：批审 approved 4 / rejected 1、distill accepted 56 / rejected 13（~80% 判
  有用）；semantic_units active 257 / removed 48 / 无 draft 积压；traces:units = 14.1（管道
  选择性：多数 trace 不成记忆，by design）。
- **召回消费曾不可测 → 已补 instrumentation**：`last_accessed_at` 仅 INSERT 赋值、检索从不更新
  （效用报告发现「真被召回」不可测）；补 `/v1/search` 命中 bump（commit `94c1ee7`，测试
  `search_bumps_last_accessed_for_consumption_metric`）。生效待 daemon 换装（与 T4 同 ride）。
- **检索相关性**：fast 部分短语 recall@5 ~35-38%；**deep 92-96%（MRR 0.94）**→ deep 是有效
  检索路径（使用侧建议：agent 默认 deep）。负向精确性 90%（查 A 不污染进 B，不误导）。
- **建议3（exact-gist 前缀碰撞/近重复→去重）证伪**：dup content_sha256=0、eval collision=0；
  exact-gist 漏召回主因 muted 排除（by design，active&muted=16）+ 残余排序 nuance（非碰撞）
  → **不做去重/排序修正代码改动**（无碰撞可去重；dup gist 仅 2 组，手动去重生产属破坏性、
  收益微小）。残余排序 nuance 若日后追另立命题（先查 trace 挤占 top10）。
- **边界**：强因果「有用」（记忆→任务结果变好）离线给不了铁证，需 A/B（context-pack 有/无）
  或纵向 dogfood。

---

## 文档原文：查看还原 → 源路径链接 + 一键打开（2026-12-15/16，用户拍板 A+B1+C）

「查看原文」（commit `399cd1d`，块还原）引出语义追问：原文不应该是导入之前的文档吗？
查证事实：摄取管线解析→**写前脱敏（铁律 1）**→分块，**原文从未入库**（注册表无原文列、
artifacts 只服务 trace 卸载、二进制文档解析出的本就非原文）。用户拍板改**链接而非复制**：
登记源文件路径 + daemon 侧 ShellExecute 打开（commit `a8ee74d`，已推）。

- **机制选型**：daemon 跑在用户机器上 → 由它打开原文，浏览器控制台与桌面壳（WebView2 远程
  URL，IPC 安全面大）两面通用、零新依赖（裸 FFI ShellExecuteW，同桌面壳 MessageBoxW 哲学）。
  否决 Tauri shell 插件路线（新依赖 + 远程 IPC 安全面不成比例）。
- **A（路径有来源）**：迁移 015 `ingested_documents.source_path`（ALTER 非幂等，pragma 守卫
  同 012）；`DocMeta.source_path`（serde default，视觉续跑旧快照可还原）；注册表 upsert
  **COALESCE 保旧路径**（重摄取不带路径不丢登记）。`cogmem-cli ingest <path>`：CLI 是
  唯一能自动带绝对路径的摄取入口（手写 base64，RFC 4648 向量单测）。
- **B1（控制台上传补录）**：浏览器文件选择器**拿不到路径**（安全模型只给文件名）→ 资料视图
  源路径列 + 「补录/改路径」内联输入（set-path 端点，admin）。
- **C（一键打开）**：`POST /v1/ingest/documents/open`（admin）：读注册表路径 → 校验存在 →
  ShellExecute。未登记/路径已不存在 → 400 清晰拒绝、**不弹任何东西**（单测覆盖负向）。
- **验证**：core/api/cli 单测全绿（backup vector_fusion 测试库补 015）；隔离活体全链路 PASS
  ——open 真打开取证：VS Code 进程 23:20:05 起（恰为探测时刻；本机 .txt 关联 = VSCode.txt，
  非 notepad）；CLI ingest 注册表落路径核对。生产换装（daemon 4148/58028，detached 重启——
  首次 run_in_background 起被后台任务时限杀）后复验：新 bundle `index-Bmgirsf0.js`、
  015 生效（列表带 source_path）、open 门控 400、raw 端点回归 200、进程表无野（MCP 25540
  未波及）。CLI 部署 `E:\Program Files\CogMem\bin\`，安装目录旧侧车 cogmem.exe 同步换新。
- **如实边界**：① 存量文档（含 Claude-Code 指南）当时未存路径，**无从回填**——仅手动补录
  可补，或重导走 CLI；② 打开的是**链接**：文件被移动/删除 → open 清晰 400，不追朔；
  ③ 信任面：open 为 admin 档，持 admin token 者即可让 daemon 在本机起关联应用——与既有
  摄取/忘记同信任级，已记档；④ 原文仍不入库（铁律 1 不变），「查看原文」（块还原、脱敏、
  approximate）与「打开原文」（真原文、系统应用）并存，语义各自如实标注。
- **备份残注**：换装窗口 `target/release/cogmem.exe.pre-sp`（旧 daemon 44812 与 MCP 25540
  曾从该路径运行）——MCP 句柄未释放前 delete-pending，下次会话重启回收（同 `.pre-t4` 形态）。

**存量补录（2026-12-16，用户拍板「补录存量文档的源路径」）**：磁盘找回（搜索
Downloads/Documents/Desktop/orca/Temp/E:\）后 set-path 登记 2/3——① Claude 指南：
`E:\AI知识\Claude-Code-Complete-Guide-zh-v260411.pdf`（词干精确一致 + 还原内容核验：
「2026 年 4 月·第 2 版」开头吻合）；② 卷屋科技 vision 文档：
`E:\AI知识\AI Agent 软件生产与组织重构_卷屋科技_0531.pdf`（**母 PDF**——当时上传的原图
已不在磁盘；标题血缘核验：还原开头「AI Agent 时代，软件生产与创业组织的重构…卷屋科技
联合创始人、CTO」与文件名同源）。③ `fulltest.md`（12-09 测试文档）全盘无匹配，保持
未登记。列表端点核验两条 source_path 落库。
