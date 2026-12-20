# CogMem × Nowledge Mem 功能对齐与全平台客户端计划

**目标**：以 Nowledge Mem 0.10.130 的逆向产物（`E:\Download\rea-webdist-analysis.json`、680 个 i18n 命名空间、328 条路由、48 张真机截图）作为功能规格书，独立实现 CogMem 缺失的功能/UI/UX，最终交付可安装的全平台桌面客户端。**不复制对方代码，不隐匿来源；功能与交互对齐，实现全部自写。**

许可边界：对方代码许可证未确认（搜索无结果）。本计划所有 PR 只写 CogMem 自己的代码；若日后确认对方开源且许可宽松，复用须带署名，另行立项。

## 差距地图（Nowledge 有 → CogMem 现状 → 落点 PR）

| Nowledge Mem 能力 | CogMem 现状（SPEC v1.2） | 落点 |
|---|---|---|
| 可安装桌面客户端（Tauri+WebView2） | 仅 daemon + 内嵌 `/ui` 控制台 + fde-x-desktop 适配器 | P0、P10 |
| 应用壳：侧边栏/顶 tab/命令面板/密度/主题/i18n | ui-kit 六模块，无应用壳 | P1 |
| 记忆列表/详情/搜索/筛选/排序/批量（带 preview）/静音 | search+mute REST 有，无列表/批量 UX | P2 |
| 会话 threads：导入/导出/分享/watcher/转录/minimap | 仅 observe() 摄取，无 thread 模型 | P3 |
| 蒸馏队列/分诊/逐条蒸馏/后台面板 | triage_distill+sleep_worker 在内核，无用户面 | P4 |
| 知识图谱：2D/3D/总览/探索/边检查器/社区/重要度 | HawDB 图在内核，无可视化/社区检测 | P5 |
| Wiki 生成/摘要/导出 + 知识树浏览 | VFS 浏览有，无 wiki/树集合 | P6 |
| AI 对话助手（AI Now）+ 建议 + 工具条 | context-pack 有，无对话面 | P7 |
| 技能：列表/ builder/curator/outcome/eval | skill 存储+dry-run 在内核，无 UX | P8 |
| 全局搜索 Ctrl+K | 无 | P1 |
| onboarding 向导/实验室隔离/诊断恢复 UX | rebuild/restore 有，无向导与恢复面 | P9 |
| 设置：服务商验证/取模型/预算/模型健康 | model_router 有，设置 UX 半 | P9 |
| 首页 feed/活动日历/journal/简报 | today.md+ai_brief 有，无 feed UI | P9（并入） |

**明确不做（初版范围外，理由）**：团队/SSO/成员目录（本地-first 铁律 0.1，企业特性另立项）；云隧道/远程访问/QR 连接（违反铁律 7 本地回环）；Nowledge Bridge 跨 Agent 消息箱（新协议面，另立项）；GitHub/Notion/Obsidian 等连接器套件（仅保留 MCP 与 ontology/sync）；移动端分享收件箱。

**保留的 CogMem 差异化（不因对齐而削弱）**：单调严格规则合并 + `compileChecked`、precheck/Impasse 顾问、entity_xref 消歧、级联擦除、RYOW、三重持久性分离、Surprise+Novelty 双门控、skill dry-run 晋升、OKF 加密导出。

## 依赖图

```
P0 ─┬─ P1 ─┬─ P2 ──────── P7
    │      ├─ P3 ─ P4     │
    │      ├─ P5 ─ P6     │
    │      ├─ P8          │
    │      └─ P9          │
    └────────────────── P10（需 P0,P1,P2,P9）
```

P0、P1 为脚手架与壳，先落。P2/P3/P5/P8 互不依赖，可并行。P4 等 P3，P6 等 P5，P7 等 P2，P9 等 P1，P10 收尾。

## PR 清单（落地顺序）

### P0 客户端壳脚手架：Tauri 侧车托管 daemon
**Why**：目标是可安装全平台客户端；先把 daemon 生命周期与 webview 加载这条主干打通，后续所有 UI PR 才有宿主。
- 依赖：无（从 trunk 分支）
- 文件：`apps/desktop/`（新）、`Cargo.toml`（workspace member）、`scripts/build-desktop.sh`
- 变更：Tauri v2 应用 crate，启动时 spawn `cogmem` 侧车、读 `~/.cogmem/runtime.json` 拿端口与 token、webview 加载 `http://127.0.0.1:<port>/ui`；退出时级联停止侧车
- 结果：Windows 本机 `cargo tauri dev` 起窗，内嵌控制台加载
- 验证：
  - [x] unit：runtime.json 解析与端口探测测试（`cargo test -p cogmem-desktop` 2 passed，父会话复跑）
  - [x] live：P0-desktop.png / P0-desktop-spawn.png 读回确认；attach 与 spawn 两条路径均起窗加载 /ui；级联停 ≤1s 且只杀自spawn侧车
  - [x] perf：attach 155–247ms、release spawn 468ms，< 500ms 门禁 PASS；trunk 基线即「无壳直接起 daemon」不适用，改用门禁本身
- 已知缺口（记录不阻塞）：daemon 起不来时无用户态错误对话框（仅 stderr+exit 1）；级联停为硬 kill，优雅退出延后；debug 构建 cogmem.exe ~60s hawdb-checkpoint 栈溢出已修（commit：关 BackgroundMaintenance capability + 自驱 16MB 栈 checkpoint 线程 + Drop join）；遗留缺口：Drop join 仅代码审查验证、持久库 open+drop 路径无测试、checkpoint 期间写者阻塞于 mutex
- 状态：已 commit（apps/、Cargo.toml、Cargo.lock、scripts/build-desktop.sh）

### P1 应用壳与设计系统
**Why**：Nowledge 的导航骨架（侧边栏/顶 tab/命令面板/密度/i18n）是其 UX 的承载结构；先立壳，功能才有位置。
- 依赖：P0
- 文件：`packages/ui-kit/**`
- 变更：侧边栏（知识/AI 分组）、顶 tab、Ctrl+K 命令面板、主题与密度、zh/en i18n 骨架、空态组件
- 结果：空数据下完整应用壳渲染
- 验证：
  - [x] unit：i18n key 完整性测试（`npm run test`：65 keys zh/en complete，父会话复跑通过）
  - [x] live：截图 P1-shell / P1-palette / P1-module-skills / P1-dark-empty；持久化 reload 后 dark+compact 保持（p1-ui-check.cjs）
  - [x] perf：FCP 中位 56ms、DCL 22ms（p1-perf.cjs 3 次中位，谓词 <1000ms PASS）。trunk 基线未单独测：旧控制台产物已被 P1 重建覆盖，改为记录 build gzip 61KB 作对照
- 评审门控：是（交互变更）——待操作者审阅 P1 diff 与截图后合并

### P1b 设计语言统一 + 首页对齐（操作者反馈插单）
**Why**：操作者对比 Nowledge 后指出首页过薄、且旧控制台模块以调试暗色塞进浅色壳（技能页最明显）。壳合格但内容区视觉语言分裂，后续 PR 会在错误语言上继续盖楼。
- 依赖：P1；P2/P7/P8 的内容页改在 P1b 的设计语言上做
- 文件：`packages/ui-kit/**`、`crates/cogmem-server`（仅新增 stats/calendar 两个只读 REST）、重建 embed 产物
- 变更：(a) 六个存量模块与工作台视图全部改用设计 token 重绘（浅/暗双主题），去掉硬编码调试配色；(b) 首页对齐 Nowledge 结构：大标题、统计磁贴（记忆/关键词/悟晶/wiki 主题）、活动日历网格、通知行、时间线 tab+搜索、底部提问条（P7 前禁用态并如实标注）；(c) 内容区设计原语：卡片/分区头/tab/主 CTA/通知条
- 结果：技能页与工作台在两种主题下均为产品级视觉；首页结构对齐参考图
- 验证：
  - [x] unit：i18n 95 keys zh/en 绿（父会话复跑）；`cargo test -p cogmem-server` 28 passed 含 stats/activity 只读端点测试
  - [x] live：P1b-home-light/dark、P1b-skills-light/dark、P1b-workspace-light 读回确认；暗色调试控制台消失；首页结构与 08-home.png 对照成立
  - [x] perf：FCP 中位 72ms、DCL 23ms（p1-perf.cjs，<1000ms PASS）
- 评审门控：是（交互与视觉变更）——待操作者审阅 P1b 截图后与 P1 一并合并

### P2 记忆视图
**Why**：记忆是一等公民；列表/搜索/批量是用户最高频路径。
- 依赖：P1
- 文件：`packages/ui-kit/**`、`crates/cogmem-server`（memories list/filter/bulk REST）、`crates/cogmem-core`
- 变更：全部/活跃/已归档 tab、搜索、筛选排序、批量移动/删除（先 preview 再执行）、静音、详情抽屉
- 结果：seed 数据下记忆可浏览可批量操作
- 验证：
  - [x] unit：`cargo test -p cogmem-server` 30+7 绿（worktree 复跑）：401/403、过滤器、preview 缺标、move commit、replay 幂等、409 stale revision、delete
  - [x] live：P2-list/filters/bulk-preview/inspector/chips 五张读回；公司级锁徽章与侧栏 digest 徽标可见
  - [x] perf：memories list p95 37ms @ 10k 行（n=60，max 65ms），< 100ms PASS
- 评审门控：是——操作者已口头合并（2026-12-08）；合并 commit a9274e6；分支即 GitHub PR #10
- 遗留：逐记忆公司锁待 context-pack 暴露 scope_tier（core 归 P3 并发期后补）；bulk move 语义=active↔archived，delete 为软删

### P3 会话 threads 模型与导入
**Why**：Nowledge 的 watcher+导入是其数据入口；CogMem 只有 observe()，没有会话资产。
- 依赖：P1
- 文件：`crates/cogmem-core`（thread 模型+watcher）、`crates/cogmem-server`（threads REST）、`packages/ui-kit/**`
- 变更：扫描本地 AI 工具会话目录（Claude Code/Codex）、watcher 增量同步、转录视图、导入/导出
- 结果：导入真实会话fixture，转录渲染，导出 roundtrip 一致
- 验证：
  - [x] unit：`cargo test` 97/24/7/28/3 绿（worktree）；合并后主树复跑 97/24/7/30/3 绿；`scan_incremental_dedup` 与 `export_roundtrip_transcript_sha256_stable` 在内
  - [x] live：P3-threads-light / P3-thread-transcript 读回，结果 chips 可见；watcher start→scan→stop 仅触及 fixture 根；导出 `transcript_sha256` 跨引擎相等
  - [x] perf：1000 消息导入 ~62ms（5 次单跑 62/62/62/63/63），< 5s 盒 PASS；trunk 无 thread 模型故无基线，已记录
- 评审门控：是——操作者已口头合并（2026-12-08）；合并 commit f52761a；分支即 GitHub PR #11
- 遗留：结果 chips 的 skills/crystals/preferences 连接约定（`origin_uri='thread://<id>'`）待 P4 蒸馏写入，fresh 导入诚实显示 0；无 UI 文件导入按钮（REST 已覆盖）；host 身份为适配器注册的自由字符串

### P4 蒸馏队列与分诊 UX
**Why**：内核已有 triage_distill/sleep_worker，缺用户面队列与分诊审阅；这是记忆质量的闸门。
- 依赖：P3
- 文件：`crates/cogmem-server`、`packages/ui-kit/**`、`crates/cogmem-core`（队列状态暴露）
- 变更：蒸馏队列面板、分诊三选一、逐消息蒸馏、后台进度、SSE 推送
- 结果：seed 会话触发蒸馏，队列消费后产出记忆
- 验证：
  - [x] unit：`cargo test` core 106+24 / server 7+30+4+3 绿（worktree 复跑；ff 合并故等价于 main）；状态机测试含去重/重排队/让路/重试/幂等 replay/409/400；`accepted_memory_carries_thread_origin_and_chips_join` 在内
  - [x] live：P4-queue-panel / P4-triage-review / P4-triage-decided 读回；零 LLM 诚实排队态；活体裁决待分诊 3→2 + toast
  - [ ] perf：161 消息 < 2min 盒未跑——零 LLM 路径为单事务确定性抽取、无模型延迟，活体 6 消息亚秒；列入未证明事项
- 评审门控：否；已快进合并 b951c67（2026-12-08）
- 遗留：进度为轮询 2.5s 非 SSE；OKF 导出未含 distill_queue 与 threads 表（P3 先例）；删线程不留级联（孤儿记忆/队列行）；perf 盒未跑

### P5 知识图谱可视化
**Why**：图是 Nowledge 的核心卖点；HawDB 图已在内核，缺可视化与社区检测。
- 依赖：P1（后端部分可与 P1 并行）
- 文件：`crates/cogmem-core`（community detect/importance 作业）、`crates/cogmem-server`（graph REST）、`packages/ui-kit/**`
- 变更：2D canvas 视图（总览/探索）、边检查器、社区检测作业、重要度；3D 留 P5b 可选
- 结果：seed 图渲染节点簇，检查器可读边
- 验证：
  - [x] unit：community detect 纯函数测试（clique/isolated/chain、重要度单调归一、recompute 幂等；另加 REST 黄金测试：401/403 能力分级、重算→总览→社区→详情、空子 tab、同步触发器）
  - [ ] live：seed 10k 节点渲染 + 点击检查器（REST 活体已过：隔离 --home daemon 上 overview/communities/node-detail/objects/entities 全 200、重算 3 社区×7、401/403 由黄金测试证明；**浏览器内 10k 渲染未证**——Playwright chromium 下载卡死，代理停手时未完成）
  - [x] perf：overview p95 166.7ms @ 10k 节点（n=60，p50 145.5，max 181.9，35,417 边，4.7MB 载荷），门槛 <200ms；trunk 基线 N/A（trunk 无图端点，同 P3 先例）。余量 ~17%，瓶颈在载荷序列化/传输而非检测作业（离线），节点数增长时优先 revisited
- 评审门控：否
- 合并：45b84aa（2026-12-08）。实现走 SQLite 真相源 + `graph_node_stats` 派生表（重算作业经写者 Actor，全量 DELETE+INSERT 幂等）；社区检测为确定性标签传播，重要度为度中心性归一 [0.1,1.0]。迁移 004_graph_stats 避让 003_distill。REST 面：overview/communities/node/{id}/objects/entities + recompute（admin）/sync-connectors（read_only 聚合）。UI：2D canvas（社区质心+黄金角螺旋布局、类型着色、悬停邻接高亮、选中 dim focus/context）、节点/边检查器、子 tab 词表与消歧、重算/同步动作。
- 口径更新（2026-12-08，d2087d3/0cb2515 + 图谱重造 b3ac1c1）：图视边口径改为单一常量 `GRAPH_EDGE_FAMILIES = 'lineage','evolves','crystal'`，recompute/overview/node_detail 三处共用（node_detail 原本无家族过滤，现与 overview 对齐且对端须 active/draft 非静音）；HawDB 投影保持 Phase-1 lineage/evolves 不动。理由：生产路径里 crystal 是唯一两端点都存活的家族（lineage 的 from 是 trace 事件、evolves 旧端点被 SemanticRemove）；活体证据 observe×3→0 边、sleep/run 结晶→4 节点 3 边 1 社区。UI 同时重造为力导向+社区凸包+缩放平移+图例（FX-graph-* 截图）
- 遗留：浏览器内 10k 渲染+检查器点击未证（perf 盒已过，见上）；3D 图谱留 P5b；sync-connectors 仅刷新结构清单计数（CogMem 连接器为推送式，无拉取通道）；代理 scratch 目录 E:/Download/p5-verify、p5-perf、p5-live 待清理（对应 worktree 已于 2026-12-08 全删）

### P6 Wiki 生成与知识树
**Why**：Nowledge 把图整理成主题页；CogMem 的 crystals/ontology 可直接喂给同一生成器。
- 依赖：P5
- 文件：`crates/cogmem-core`（wiki 生成）、`crates/cogmem-server`、`packages/ui-kit/**`
- 变更：wiki 主题页生成/摘要/导出、知识树集合浏览（按日期/标签/类型）
- 结果：seed 数据生成 wiki 页并可导出
- 验证：
  - [x] unit：生成器确定性测试（core wiki：四类源覆盖 + 重跑内容一致；server wiki_api：401/403 能力分级、generate→list→detail→export→tree、空工作区如实降级）
  - [x] live：seed（threads import→distill accept→sleep/run 结晶→ontology sync）→ 4 主题生成 → WikiView 主题页/详情/知识树/成员四张 P6-* 截图读回 → md 导出读回
  - [ ] perf：不适用（离线作业）
- 评审门控：否
- 实现：迁移 005_wiki_topics（wiki_topics 派生表，generate 全量 DELETE+INSERT 幂等，零 LLM）；core store::wiki 四类主题源（label/crystal/community/object）+ render_markdown；server /v1/wiki（generate admin，余 read_only）+ /v1/wiki/tree 按类型/标签/日期集合；stats.wiki_topics 改读真实计数；UI WikiView（主题页/知识树双 tab + 导出按钮），wiki 移出 PLACEHOLDER_VIEWS。
- 遗留：community 主题需先重算社区聚类（未重算如实无此主题）；结晶主题标题含多行 gist（UI 列表截断显示）；generate 不发 SSE（与 P5 recompute 先例一致）。

### P7 对话助手（AI Now 对齐）
**Why**：对话面是记忆的消费入口；context-pack 已备，缺聊天壳与建议条。
- 依赖：P2
- 文件：`crates/cogmem-server`（chat 端点 over context-pack）、`packages/ui-kit/**`
- 变更：聊天界面、记忆引用标注、建议 chips、零 LLM 降级提示
- 结果：提问返回带记忆引用的回答；无 Key 时降级到 today.md
- 验证：
  - [x] unit：context-pack 注入完整性测试（chat_api：401、read_only 可问、空消息 400、降级路径 policies_injected == 2 + today_md 存在）
  - [x] live：seed 记忆后提问命中引用（隔离 --home daemon；P7-chat-degraded.png 降级横幅+引用 chips、P7-chat-deeplink.png chip 深链打开记忆 inspector）
  - [ ] perf：首 token p95 < 2s（有 LLM）——环境无凭据未证
- 评审门控：是——操作者已口头合并（2026-12-08）；合并 commit 6b09abf（零冲突）
- 实现注记：`POST /v1/chat` 经 context_assembler 组装（policies 100% + BM25 命中），有模型走 LlmRouter::complete（60s 超时、计 token），无模型/失败/超时返回 degraded + citations + today_md 不伪造回答；对话不持久化；suggestion chips 静态 i18n；remote_llm.json 不存在，用既有 credentials.json → AppState.llm 通道

### P8 技能 UX
**Why**：内核有 skill 存储/dry-run/晋升，缺 builder/curator/outcome 面。
- 依赖：P1
- 文件：`crates/cogmem-server`（skills REST）、`packages/ui-kit/**`
- 变更：技能列表/详情、手动创建、curator 提案审阅、outcome 记录、依赖失效提示
- 结果：UI 创建技能并看到 dry-run 记录
- 验证：
  - [x] unit：主树合并后复跑 core 111+24 / server 7+30+4+5+3 绿；skills_api 覆盖 401、read-only 403、create→dry-run→verified→outcome tally、propose 幂等、approve replay、reject→approve 409、依赖版本翻 needs_reverify
  - [x] live：P8-list/detail/proposals/after-approve 读回；UI 表单建技能→drawer 跑 dry-run→徽章 verified；队列批准 curator 提案；needs_reverify 警示条可见
  - [x] perf：不适用（P8 无性能门禁）
- 评审门控：否；已合并 fae3eae（2026-12-08，零冲突）
- 遗留：lazy revalidate 不发 skill.invalidated SSE（仅 ontology sync 发）；UI 无编辑表单与 deprecated 动作（仅渲染）；无 trace 的技能 dry-run 为静态依赖/触发检查（mode:static，如实标注）

### P9 onboarding/设置/实验室/诊断/首页
**Why**：Nowledge 的首启向导与恢复 UX 是其工程成熟度体现；CogMem 的 rebuild/restore/降级状态需要用户面。
- 依赖：P1
- 文件：`packages/ui-kit/**`、`crates/cogmem-server`（settings/labs/diagnostics REST）
- 变更：首启向导、服务商配置（验证/取模型）、实验室开关隔离、存储诊断与恢复入口、首页 feed/活动日历/简报、**红线规则实时试跑器**（precheck 零 LLM 试跑面）、**制度文档替代链列表**（active/superseded + 已提取红线数 + 自动屏蔽说明）
- 结果：全新 profile 走完 onboarding 进入主界面
- 验证：
  - [x] unit：labs 开关隔离测试（labs.rs 3 单测：缺失/损坏=全关、未知 id 拒绝；p9_api 另证 feed/briefing 未开启时为 null、未知 lab 400）
  - [x] live：fresh profile e2e onboarding（fresh --home daemon + headless Edge；ISOLATION_OK=true；截图 P9-onboarding-*/home-isolation/settings-*/redline-tester，labs 关=首页恰为 P1b 原样）
  - [x] perf：不适用
- 评审门控：是——操作者已口头合并（2026-12-08）；合并 commit 43c8dd0（auth/routes/dict 并集解冲，ui 资产合并后重建）
- 实现注记：红线试跑器不调 /v1/cognition/precheck（避免持久化 Impasse 与 LLM critic），走 policy_eval::evaluate_verbose 同一真相路径保持零 LLM；替代链读 world_policies 按 doc_uri 分组，但产品路径暂无写 superseded 的地方（superseded 行为仅单测证明）；保存凭据需重启 daemon 生效（state.llm 启动时构建）；validate/models happy path 无真实凭据未测

### P10 全平台打包
**Why**：最终交付物是可安装客户端。
- 依赖：P0、P1、P2、P9
- 文件：`apps/desktop/` bundler 配置、CI workflow
- 变更：NSIS（win-x64）、dmg（mac arm64/x64）、AppImage+deb（linux x64）；图标/元数据；侧车二进制随包分发
- 结果：Windows 本机安装→启动→主界面截图
- 验证：
  - [x] unit：不适用（无内核改动）；desktop 壳 `cargo test -p cogmem-desktop` 2/2、`cargo check` 绿；core/server 复跑全绿
  - [x] live：NSIS 静装 %LOCALAPPDATA%\CogMem（侧车 cogmem.exe 与主程序同目录）→隔离 COGMEM_HOME 启动→截图 P10-installed-onboarding / P10-installed-home 读回真实 UI；导入→蒸馏 smoke SMOKE_OK（6 消息 imported→enqueue queued→process done，队列行 queued→done，3 候选待分诊）
  - [x] perf：安装包 16,794,357 B = 16.0 MiB < 150MB；trunk 基线 N/A（trunk 无安装包产物，P10 首次打包，同 P3/P5 先例）
- 评审门控：否
- 遗留：mac/linux 打包仅 CI 可证（release.yml 矩阵上传 workflow artifact，本机无两平台运行时）；macOS x64 dmg 在 arm64 runner 交叉编译（bundler 标 experimental）；WebView2 用默认 downloadBootstrapper（Win11 自带）；tauri-cli 每次 tauri build 会重写 apps/desktop/Cargo.toml（`features = []` 规范化），随本包提交；externalBin 使干净 checkout 的 cargo test/CI 构建失败，已修 9222c4f（build.rs 缺侧车时生成 0 字节占位 + cargo:warning；main.rs 探测跳过 0 字节候选；release 腿仍先 stage 真二进制）

## parity 后修复波（2026-12-08 操作者真机测试反馈，七条）

| # | 反馈 | 处置 | 合并/提交 |
|---|---|---|---|
| 1 | 打开应用拉起终端窗口 | 侧车 spawn 加 CREATE_NO_WINDOW + 日志落 `<home>/daemon.log`（5MB 轮转）；负对照实验证明 | b3f0fa2 |
| 2 | 服务商只能选两种 | 新增 custom（OpenAI 兼容）：必填 base URL + 双模型名 + 显示名，复用 rig-core OPENAI dialect | b3f0fa2 |
| 3 | 还要手填服务地址 | 全自动连接（runtime.json 发现）；手填面板降为失败时才露出的高级覆盖 + 恢复自动连接 | b3f0fa2 |
| 4 | 首页活动看不懂且溢出 | 机器形态内容折叠"原始内容"+钳行+overflow-wrap（展示层，不动存量数据） | d08dfef |
| 5 | 图谱丑 | 力导向重造（社区凸包/节点缩放/曲线边/图例/缩放平移/focus dim，无新依赖）+ 边口径纳入 crystal 家族并三处统一 | b3ac1c1、d2087d3 |
| 6 | wiki 内容看不懂且乱码 | 生成器 sanitize（机器形态 gist 折人话/围栏块），渲染器补围栏解析 | d08dfef |
| 7 | 七视图不知怎么用 | 逐个审计：六 SHIPPED 补首跑引导卡（点名真实数据生产者），身份如实 STUB | aeead9c |

- 顺带结构修复：rust-embed 不发 rerun-if-changed 致 ui/ 产物变化不重编译 cogmem-server（嵌入包静默过期）→ cogmem-server/build.rs 监听 ui/，f82ddbd，touch 验证触发重编译
- 波内遗留：批量审阅"低风险清理"后端已接（04ba513，见波二）；入档/矛盾三选一仍无后端；身份视图无后端（crystals 现可在记忆按 type 过滤浏览）；引导卡跨视图跳转是文字点名非按钮（侧栏一次点击可达）；五视图硬编码 zh 按钮标签未 i18n；/favicon.ico 在 auth 门后 401（既存cosmetic）；图谱 10k 客户端布局未实测
- 验证基线：每合并后 cargo test 全绿（14–15 套件）、tsc 干净、i18n 466 键 zh/en 完整、内嵌资产合并后重建（8689e1e，344kB/gzip 100.7kB）

## parity 后修复波二（2026-12-08 夜操作者二轮真机测试，十一条）

根因诊断：home 库被管道污染——会话导入→蒸馏把工具 stdout 原文抽成记忆（机器形态 gist 聚不了类 → sleep 结晶 0 → 图谱 0 边）；操作员点 Dry-run 沙箱回放有效但数据撑不起结晶。原型 ai_studio_code.html（96KB，微信文件）被操作员指定为本波权威设计规格（界面/交互/功能清单/视觉语言），独立实现不拷代码不引依赖。

- 管道质量（已合并 04ba513，三提交 c87f0f0/c566fe2/04ba513）：`textshape.rs` 共享机器形态检测（wiki sanitize 同源因子化）；`extract()` 唯一咽喉点过滤机器形态消息（显式单条蒸馏同样受控）；crystallize_scan 加共享主题标签聚类（bigram Dice ≥0.5 OR 标签重叠 ≥2，排除 auto: 来源标签）；cleanup REST：GET /v1/digest/machine-scan（read_only+）、POST /v1/digest/cleanup/apply（admin，mute 可逆 / delete 软删，idempotency_key 重放收敛，≤500 ids，batch_runs 审计）
- 原型改造一（已合并 cdaeb57）：助手会话历史（迁移 006_chat_sessions，GET/DELETE sessions，切换视图与 daemon 重启存活）、批量审阅四队列自动加载 + 入档/矛盾三选一最小后端（digest_review.rs，WriteCmd::DigestDecide RYOW）+ 清理面板接并行契约、行动建议双样例一键裁决（advisory 1.00 / breakdown 0.70+impasse 跳转）、中断卡片全量视图（/v1/cognition/pending-all）+ 选项必选 + remember 规则提案
- 原型改造二（已合并 3f56100）：技能创建流程收尾（创建后开详情、来源徽章、配方类型选择器、提案 tab 跳转）、上下文用途卡 + 组装预览（制度锁 chip/记忆 chip 跳过静音/实体锚点）、工作区分节（置顶焦点乐观锁 PUT/独立 AI brief/traces/beliefs/VFS）+ viewCache 模块缓存修"每次打开重新加载"（复开 0 请求 CDP 证明）+ 修 /v1/fs/ls 解包崩溃
- 合并修复记录（cdaeb57）：两代理独立创建的 digest.rs 手工整合为单 router（machine-scan/cleanup + drafts/decide）；actor.rs DigestCleanup 变体/方法/match 臂尾补齐；auth.rs 测试闭括号；lib.rs 重复 mod、routes.rs 重复 merge 去重；dict.ts 孤儿 impasse.guide.body 补键并删旧定义
- 波二遗留：存量污染行靠 cleanup 面板人工选 id 清理（不做自动迁移）；P2 memories/bulk/commit 不发投影事件（既存，cleanup 未复制该缺口）；批量审阅"一键批准全部低风险"与混合列表 pills 未做（队列异源，TabRow 为诚实形态）；技能因果血缘切片/历史沙箱回归表未做（需 event_id 与评测列表端点）；验证基线：cargo test 12 套件绿、tsc 干净、i18n 574 键、资产重建 1a05d2c（376kB/gzip 108kB）

## parity 后修复波三（2026-12-09 操作者三轮：机器形态内容复发）

现象：首页 feed 与 wiki Raw sources 再现工具 stdout 转储（操作者截图）。根因：波二闸门只封了蒸馏咽喉点 `extract()`，漏了第二条入库入口——`surprise_gate` auto:learn 从工具事件蒸馏记忆不过机器形态闸，stdout 里的报错词（测试输出的「0 failed」）误触报错门 0.7，把转储学成 active 记忆（labels auto:learn/tool_result）；泄漏持续发生（scan 13 → 19 条增量均为清理后新学）。feed 直显 event_traces 原文放大了观感。

- 修复（2f63def）：`surprise_gate` gist 机器形态 → skip_known 零新增（与蒸馏闸门/wiki 净化同 textshape 口径）；`home-extras` feed 阅读列过滤机器形态事件转储；单测 `machine_shaped_stdout_with_error_words_not_learned`
- 数据治理：19 条机器形态 active 记忆经 /v1/digest/cleanup/apply delete（幂等键 purge-machine-20261209a）；/v1/wiki/generate 重建至 0 主题；活体验证 observe 机器形态+报错词 → skip_known、active=0、machine-scan=0
- 波三遗留：10 条人形态蒸馏候选仍待操作者裁决（蒸馏队列）；首页 feed 暂空（人形态记忆积累后自然恢复）；1 条 superseded 机器形态残行隐藏库内（不在任何阅读面）；线程标题仍可能含会话系统标记（导入侧，未动）

## parity 后修复波四（2026-12-09 操作者三轮测试，四条）

现象与根因：①蒸馏队列「立即处理」点了像没反应——手动触发也过让路门（recent_activity 让路），且队列空时无诚实反馈；②Ctrl+K 只匹配页面/命令，从不查记忆内容；③wiki 条目单行挤排版 + 标题/章节/类型标签英文（中文环境）；④工作区 traces/beliefs chip 展示会话 uuid 与 su_ id，用户看不出内容。

- 后端：vfs::ls 加 preview（beliefs 取 gist 摘录、traces 取「计数·最近日期」）；`process_queued_manual` 手动不过让路门（让路只约束后台 worker，distill_api 测试改写新契约）；wiki 生成器条目改粗体 gist + 缩进元信息两行
- UI：palette 远端记忆检索组（/v1/search 防抖）；wiki 展示层本地化（slug/章节/计数/type token 闭合集合映射，存储层不动）+ Md 渲染器粗体/缩进；unit_type 全系统映射（tokens.ts）；工作区 chip 人读预览（悬停原 id）；蒸馏空队列诚实反馈；i18n 592 键
- 验证：cargo 全绿（含改写测试）、tsc 干净、i18n 592 键、资产重建 index-CAXOWkrS.js；NSIS 重打包静装活体：beliefs/traces preview 有人读文本、手动 process yielded=null、wiki 重生成新两行形态
- 波四遗留：wiki 存储层仍英文 token（展示层映射，切 locale 不需重生成）；palette 记忆命中跳记忆页而非精确定位单条；mac/linux 打包仍仅 CI

## parity 后修复波五（2026-12-09 原型逐屏对账，代理审计 ai_studio_code.html 全清单交叉）

对账结论：FX/FX2 七处重做之外仍有约十块屏级元素未补（皮肤按"只借交互不借皮肤"决议不在表内）。缺口表与分批：

- 波五（完成 2026-12-09）：资料/身份死占位→真实视图（5a：MaterialsView+IdentityView+GET /v1/ingest/documents）；待审中心一键批准全部低风险（置信度 ≥0.85 走 /v1/digest/batch）+tab 队列计数（5b）；会话档案接入端过滤/扫描增量/结果 chips/行内提炼经代码核对已在位（免做）；
- 波六（完成 2026-12-09）：首页 omni 捕获条三模式（记一笔 POST /v1/memories/propose 落 draft 进批审/问知识库跳助手/导入文档 base64 摄取）+试一问 chip+简报可行动按钮+feed 点击跳转（6a）；技能「评测与血缘」tab：eval_runs 历史表+causal-trace 切片卡+GET /v1/skills/evals（6b）；图三子 tab/社区凸包/着色/悬停/重算/同步经代码核对已在位（P5）免做；
- 波七（完成 2026-12-09，范围以代码核对收窄）：级联擦除卡（preview→commit 两步）+palette 主实体组+Enter/方向键 IME 守卫；核对免做：导入恢复/索引重建/跨区桥接（设置诊断与技能运维 tab 已在位）、工作区切换（TopBar 字段）、记忆级别/归档/静音按钮（MemoriesView 已在位）；核对不做（无后端路由，不做假 UI）：令牌颁发/吊销（tokens.json 守护本地单令牌）、快搜/深度模式切换（/v1/search 无模式参数）、记忆页 VFS 子 tab（VFS 浏览已在 workspace 面，不重复造）；palette 红线组同因无列表路由不做。
- 波八（完成 2026-12-09，遗留项第一批）：导入标题净化（双适配器跳过机器形态首条用户消息+summary 同口径+单测 title_skips_machine_shaped_first_user）；palette 制度红线组（inspect active_policies 过滤跳红线试跑）；palette 记忆命中精确定位（setMemInspector 跳记忆页开检查器）；遗留全部收口（2026-12-09 第五批）：令牌颁发/吊销（007 迁移 access_tokens + 颁发/列表/吊销/lookup + auth 中间件 DB 查验 + 设置安全 tab；活体：read_only 令牌读记忆 ok、越权 403、吊销后 401）；记忆金库 VFS 子 tab（VfsPanel 复用 fs ls/cat + 人读预览）；3D 图谱 P5b 软件投影子 tab（graph3d 斐波那契球面+拖拽旋转+深度表达，无 WebGL 依赖）；mac/linux 打包 release.yml 矩阵结构正确但本机无 runner 且 GitHub 保持本地，仅 CI 可证——诚实遗留。深度模式已收口（2026-12-09 第四批）：/v1/search mode=fast|deep；deep = 标签/gist 子串召回扩展 + LLM 重排（凭据缺失零 LLM 降级 degraded=true）；palette 快搜/深度推理切换 + 降级提示；活体 fast/deep 均 200，deep 走通 LLM 重排（degraded=false）。
- 波八第二批（2026-12-09）：POST /v1/threads/retitles（admin）存量标题治理——机器形态标题从 thread_messages 首条非机器形态 user 消息重选；活体 50 线程 updated 14 / skipped 49。收口（2026-12-09 第三批）：MARKUP_PREFIXES 补 <recommended_plugins>/<system-reminder>/<user-prompt；retitles 回退链 user→任意角色（LIMIT 500）→project 名→保留原标题；活体二轮 updated 41 / skipped 22，角括号标题 21→3（余 3 条全消息无人话且 project 空，诚实跳过）。
- 验证基线（5a）：cargo server 全绿、tsc 干净、i18n 609 键、活体 health/ui 200、GET /v1/ingest/documents 空态诚实。

## 遗留收口波九（2026-12-09，导出完整性）

- 现象与根因：OKF 导出/恢复漏掉按 workspace 的用户数据表——会话档案（threads/thread_messages）、蒸馏状态（distill_queue/distill_candidates）、助手历史（chat_sessions）不在 EXPORT_TABLES，「换电脑一键恢复」（PRD-P0-03）不完整。
- 修复：五表纳入 EXPORT_TABLES。均带 workspace_id 列、无 FK/触发器、无 BLOB 列，故走通用导出/恢复路径即安全 roundtrip（restore 先按 workspace_id 删后插，顺序无关）。新增单测 `export_restore_roundtrip_includes_threads_distill_chat`（合成五表行→export→import 到新库→逐字读回校验）。
- 验证：cargo test core 147 绿（+1 新测）、golden_eval 24 绿、server 全绿；活体（新二进制隔离 daemon，不动真实客户端）：导入线程→POST /v1/export?plain=1→manifest 含五表且 threads=1/thread_messages=2/chat_sessions=1 行、distill 两表在位（0 行，导入不自动蒸馏）。
- 诚实遗留（未动，附判断）：①删线程不级联 distill_queue/candidates 孤儿行——是否级联属产品判断（候选快照了 source_text 仍可裁决；衍生记忆是 RYOW 独立知识不应随源线程删），未擅自实现；②向量检索未接线（fastembed/ort 无 x86_64-pc-windows-gnu 预编译产物，本机无法启用 local-embed feature）；③二进制 50,228,224 B = 47.9 MiB / 50.23 MB 十进制，PRD「<50MB」口径临界（profile 已 strip+lto=fat+codegen-units=1，无低风险瘦身空间）；④mac/linux 打包仅 CI 可证。


## 借鉴清单（来源：微信文件 ai_studio_code.html「智忆底座」原型，只借交互不借皮肤）

- P2：悬停浮现行操作；导航 digest 徽标；低风险批量批准 + 类型过滤 pills；右侧常驻检查器 vs 详情抽屉二选一；ContextChips 公司级锁图标 + 逐 chip 跳过/静音（红线试跑器与替代链移至 P9）
- P3：线程行**结果 chips**（僵局求证次数/已验证技能/结晶贡献/偏好提取）+ 接入端过滤 + 增量扫描按钮
- P5：图谱**社区椭圆底色 + 节点类型着色 + 悬停高亮**；子 tab：社区图谱/业务对象词表/跨系统实体消歧；重算社区聚类与同步连接器结构动作
- P3：文档摄取后 feed  prepend 一条的模式
- P5：图谱选中 dim 非邻接节点（focus+context）
- P7：omni 捕获条三模式（记一笔/问知识库/导入文档）；试一问样例 chip
- P9：首页 feed 阅读列 max-width 排版
- 全局：Enter 提交一律带输入法合成态守卫（`!event.isComposing`）

## 未证明事项

- P4 perf 盒（161 消息蒸馏 < 2min）未跑：零 LLM 路径为单事务确定性抽取、无模型延迟，活体 6 消息亚秒
- mac/linux 打包仅能在 CI 验证，本机无该两平台运行时
- 3D 图谱（WebGL）未排入初版（P5b 可选）
- 对方许可证状态未确认，复用路径保持关闭