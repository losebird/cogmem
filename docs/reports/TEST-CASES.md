# CogMem 完整测试案例

| 属性 | 内容 |
| :--- | :--- |
| 版本 | 1.0（2026-12-09） |
| 依据 | `UNIVERSAL-COGNITIVE-MEMORY-PRD.md` v1.0、`UNIVERSAL-COGNITIVE-MEMORY-SPEC.md` v1.2、用户 2026-12-06 ~ 12-09 全部真机反馈（三轮共 30+ 项）、`PARITY-PLAN.md` 波次记录 |
| 被测对象 | CogMem 0.1.0 Windows 安装包（NSIS）+ 单二进制守护进程 `cogmem.exe` + 内置 `/ui` 控制台 + `cogmem-cli` + MCP 接入面 |
| 覆盖 | A 用户问题回归（REG）· B PRD 功能（P0/P1/P2 + 旅程）· C SPEC 工程铁律与阶段门禁 · D 非功能 KPI · E UI/UX 与本地化 |

## 0. 执行说明

### 0.1 验证方式图例

| 标记 | 含义 |
| :--- | :--- |
| 【UI】 | 已安装桌面客户端人工操作（%LOCALAPPDATA%\CogMem\cogmem-desktop.exe） |
| 【API】 | REST 活体实测。端口与令牌取自 `~/.cogmem/runtime.json`；守护进程仅绑 127.0.0.1 |
| 【CLI】 | `cogmem-cli` 子命令实测 |
| 【TEST】 | `cargo test`（黄金评测集 `crates/cogmem-core/tests/golden_eval.rs` 等）/ `tsc --noEmit` |
| 【PKG】 | 打包产物检查（体积、哈希、安装/卸载行为） |

### 0.2 环境与前置

1. 冒烟/实验一律用隔离 home：`cogmem serve --home <dir>` 或 `COGMEM_HOME=<dir>`（**不要**拿真实 `~/.cogmem` 做破坏性实验）。
2. 真实客户端活体：从 `~/.cogmem/runtime.json` 读 `port` 与 `auth_token`，请求带 `Authorization: Bearer <token>`。
3. 中文内容经脚本发送时用 UTF-8（Windows 控制台直接 curl 传中文会花）；PowerShell 命令避免 `$_` 被 bash 吞掉。
4. 重建二进制前必须先杀掉所有 `cogmem.exe` / `cogmem-desktop.exe` 进程，否则链接报 os error 5；构建序列固定为：ui-kit `npm run build` → 根目录 `cargo build --release -p cogmem-server` → `bash scripts/stage-sidecar.sh release` → `apps/desktop` 下 `tauri build`。任何一步**不得用管道吞退出码**。
5. 数据清理类用例（擦除/ purge）只在隔离 home 或经用户明确授权后对真实 home 执行。

### 0.3 优先级

- **P0**：铁律/数据安全/主流程，任何失败即阻断发布。
- **P1**：核心功能与用户已报问题的回归，失败需当波修复。
- **P2**：体验优化与边界场景。

### 0.4 已知诚实缺口（用例设计时不得假装通过）

| 缺口 | 现状 | 相关案例 |
| :--- | :--- | :--- |
| 向量（embedding）检索未接入搜索链路 | 深度模式 = FTS 召回扩展 + LLM 重排；`mode=vector` 不存在 | SEC-08、KPI-02 |
| mac/linux 打包 | release.yml 矩阵存在，本机无 runner，GitHub 保持本地 | KPI-01（仅 Windows 腿） |
| 3D 图谱 | 软件投影（canvas），非 WebGL | UI-08 |
| 3 条线程标题 | 全消息无人话且 project 空，retitles 诚实跳过 | REG-404 附注 |

> 原「10 条人形态蒸馏候选待裁决」缺口已于 2026-12-09 闭环（全部 accepted，详见附录 D.3）。

---

# Part A · 用户问题回归案例（REG）

> 覆盖用户自 2026-12-06 起提出的全部问题。每条注明问题原话摘要、复现/验证步骤与修复锚点。

## A0. 早期开发期反馈（12-07，会话 aa320ed3）

**REG-001 记忆检索速度** 【P0】【API/CLI】
- 问题：「查询记忆也太慢了吧？竞品 Nowledge Mem 不可能这么慢吧？」
- 步骤：①隔离 home 灌入 ≥10k 条记忆；②`GET /v1/search?q=<关键词>` 快搜 20 次取 P95；③`mode=deep` 同法。
- 预期：快搜 P95 < 100ms（PRD KPI）；deep 含 LLM 重排时如实标注耗时，零凭据时 `degraded=true` 且仍 < 2s。

**REG-002 记忆自动生成（非手动录入）** 【P0】【API/UI】
- 问题：「必须要这样才会生成记忆吗？记忆不应该是自动生成的吗？」
- 步骤：①导入/监听一条含人类形态要点的会话（watcher 扫描或 `POST /v1/observe`）；②不点任何「记一条」按钮；③查蒸馏队列与记忆列表。
- 预期：后台 SleepGate/蒸馏链路自动产出候选（人形态），进批量审阅/蒸馏队列待裁决；手动 `propose` 只是补充通道而非唯一通道。机器形态内容被 `textshape` 门拦截（见 REG-202）。

**REG-003 runtime.json 进程发现** 【P0】【API】
- 问题：「~/.cogmem/runtime.json 没找到这个文件啊」
- 步骤：①启动守护进程；②检查 `~/.cogmem/runtime.json` 存在、0600、含 `port/pid/auth_token/version/started_at`；③`pid` 与实际进程一致；④停进程后文件被清理或 pid 失效。
- 预期：发现契约如 SPEC §1.3；多实例不互相覆盖（第二实例应失败或共存策略明确）。

**REG-004 接入引导可用（任意 agent harness）** 【P1】【UI/CLI】
- 问题：「adapters/claude-code/mcp.json 合并进 .mcp.json 这个不知道怎么用」+「不是一定要适配 fde-x-desktop，还要可以适配任意 agent harness」
- 步骤：①按接入文档把 MCP 配置合入任意客户端（Claude Code `.mcp.json` 为例）；②客户端内出现 cogmem MCP 工具（memory_search/memory_propose/precheck_action 等）；③跑一次检索与一次提案。
- 预期：接入步骤有文档且可复制成功；MCP 面与 REST 面能力一致；不绑定特定宿主 DOM。

**REG-005 端口残留与单实例** 【P1】【CLI】
- 问题：「查一下 28256 监听在哪，是残留就清掉」
- 步骤：①启动→正常停止；②`netstat` 确认无残留监听；③强杀后重启，旧端口不被僵尸占用阻塞；④重复启动两次，第二实例行为明确（报错或接管）。
- 预期：优雅退出清理 pid/runtime.json；无孤儿监听。

**REG-006 构建警告清零** 【P2】【PKG】
- 问题：「把 Node 20 那个警告消掉吧」
- 步骤：完整跑一次 `npm run build` + `cargo build --release` + `tauri build`。
- 预期：无 Node 版本警告、无 error 级警告（warning 允许但需有记录）。

## A1. 第一轮真机测试（12-08 11:50，7 项）

**REG-101 打开应用不拉起终端窗口** 【P0】【UI】
- 问题：「打开应用，还会拉起一个终端，这个太影响用户体验了」
- 步骤：双击桌面/开始菜单图标启动客户端；观察任务栏与窗口。
- 预期：无黑色控制台窗口闪现；侧车以 `CREATE_NO_WINDOW` 拉起，日志落 `<home>/daemon.log`（5MB 轮转）。修复锚点 b3f0fa2。

**REG-102 模型服务商可自定义** 【P1】【UI】
- 问题：「模型服务商只能选择两个，还不能自定义模型提供商」
- 步骤：设置 → 服务商面板；添加自定义 OpenAI 兼容服务商（base URL + 模型名 + key）；点「验证」；拉取模型列表。
- 预期：`POST /v1/settings/llm/validate` 与 `/v1/settings/llm/models` 可用；自定义条目可保存/删除；key 不回显明文、不入导出包（见 SEC-08）。

**REG-103 服务地址集成，无需手填** 【P1】【UI】
- 问题：「为什么还要再填服务地址？这个不应该是完全集成在应用里了吗？」
- 步骤：全新安装后直接启动客户端（不配置任何服务商）。
- 预期：客户端经 runtime.json 自动发现本机守护进程并连接；零 LLM 下基础功能 100% 可用（PRD P0）；「服务地址」仅高级排障才需要。

**REG-104 首页最近活动可读、不溢出** 【P1】【UI】
- 问题：「首页最近活动里展示的信息，用户都看不懂是啥，有的信息还超出边框了」
- 步骤：导入含机器形态输出的会话；打开首页。
- 预期：①feed 只显示人读标题（机器形态被 `is_machine_shaped` 过滤，锚点 5d5ee0c + 波三）；②标题/摘要单行截断 + 悬停全文，无超出边框；③空态诚实显示「暂无」。

**REG-105 图谱美观可读** 【P1】【UI】
- 问题：「这个图谱太丑了……重新改造一下」
- 步骤：打开图谱页各子 tab（力导向/社区/对象/实体/3D）。
- 预期：力导向布局节点不重叠堆叠、社区凸包与着色生效、悬停高亮邻接；3D 子 tab 可拖拽旋转、深度有半径/透明度表达（软件投影，诚实标注非 WebGL）。

**REG-106 知识库内容可读、无乱码** 【P1】【UI】
- 问题：「知识库里生成的内容，用户也是看不懂，还有乱码」
- 步骤：生成 wiki（`POST /v1/wiki/generate`）后打开知识库页。
- 预期：中文环境标题/章节/类型标签全中文（展示层闭合集合映射，锚点波四）；Markdown 粗体/嵌套元信息正确渲染；条目为「**gist** + 日期 · 类型」形态而非原始 id 堆砌；无 mojibake。

**REG-107 七个功能页全部可用且有引导** 【P1】【UI】
- 问题：「技能、上下文、身份、工作区、批量审阅、行动建议、中断卡片……用户看了也不知道该怎么用」
- 步骤：逐页打开：技能/上下文/身份/工作区（记忆金库）/批量审阅/行动建议/中断卡片。
- 预期：每页有真实数据或诚实空态 + 使用引导文案；无死占位（身份视图与资料视图已实装，锚点波五 5a）；引导文案中文。

## A2. 第二轮真机测试（12-08 15:15，11 项）

**REG-201 应用内可操作 sleep 巩固且见效** 【P1】【UI/API】
- 问题：「'跑一下 sleep 巩固，让图谱出边'，这个能直接在应用里操作吗？」「我点了，但是好像没有任何效果」
- 步骤：①图谱页/设置页触发 sleep/巩固（`POST /v1/sleep/run` 或界面按钮）；②完成后看图谱边与结晶主题。
- 预期：应用内一键触发；前台活跃时如实提示「已让路」而非无反应；完成后 `GET /v1/graph/overview` 边数变化可见；社区主题未重算时如实显示无（不伪造）。

**REG-202 机器形态内容不入记忆（根因修复）** 【P0】【API/UI】
- 问题：「这些内容都是什么内容？看起来不像是正常的数据啊。记忆里面也有好多这样的内容」+ 复发反馈「之前不是清理掉吗？怎么还显示」
- 步骤：①导入含 `<system-reminder>`/工具 stdout/`<command-...>` 的会话；②跑蒸馏与 surprise gate；③查记忆列表、首页 feed、wiki、批量审阅。
- 预期：`textshape::is_machine_shaped` 在蒸馏 `extract()`、surprise gate（自动 learn）、导入标题选择三条路径全部拦截（锚点波三 5d5ee0c + MARKUP_PREFIXES 扩充 `<recommended_plugins`/`<system-reminder`/`<user-prompt`）；含「0 failed」等错误词的 stdout 不再被学成记忆（单测 `machine_shaped_stdout_with_error_words_not_learned`）；存量污染经 cleanup API 清理后不复发。

**REG-203 知识库无乱七八糟内容** 【P1】【UI】
- 问题：「知识库里的内容也是乱七八糟的，还有乱码，看起来也不像正常的数据」
- 步骤：同 REG-106，另加：清理污染后重新 generate wiki。
- 预期：wiki 源数据不含机器形态条目；重生成后主题可读；导出 Markdown（`GET /v1/wiki/export`）同样干净。

**REG-204 助手会话历史** 【P1】【UI/API】
- 问题：「助手缺少会话历史功能」
- 步骤：①助手页发起多轮对话；②切换视图再切回；③重启守护进程；④`GET /v1/chat/sessions` 与 `DELETE /v1/chat/sessions/{id}`。
- 预期：会话持久化（迁移 006_chat_sessions），切换与重启后存活，可删除（锚点 cdaeb57）。

**REG-205 技能功能完整可用** 【P1】【UI】
- 问题：「技能里的所有功能，用户还是不知道怎么使用，而且看起来感觉功能也没有完全做好」
- 步骤：技能页：创建/导入技能 → 看状态徽章 → dry-run → 评测与血缘 tab。
- 预期：StateBadge（draft/verified/needs_reverify/deprecated）中文；成功/失败计数显示；dry-run 无 trace 时如实标注 mode:static；`GET /v1/skills/evals` 历史表 + causal-trace 切片卡（波六 6b）；编辑依赖版本后自动 needs_reverify（见 SKL-02）。

**REG-206 上下文页可用** 【P1】【UI】
- 问题：「上下文用户也不知道怎么用」
- 步骤：打开上下文页；跑一次 `POST /v1/cognition/context-pack`。
- 预期：展示注入上下文的命中原因与信任档；红线锁定不可移除；本轮跳过/永久静音入口可见（与 PRD P1 上下文透明度一致，用例 CTX-01~03）。

**REG-207 工作区不每次重新加载** 【P2】【UI】
- 问题：「工作区看起来太简陋了，而且每次打开都要重新加载」
- 步骤：切换视图/重启客户端后回到工作区（记忆金库 VFS）。
- 预期：工作区选择与展开状态保持（或快速恢复）；VFS 树加载有骨架/缓存不白屏转圈；内容为人读预览（见 REG-404）。

**REG-208 批量审阅徽章与内容一致** 【P0】【UI】
- 问题：「批量审阅一直有个提示，但是点进去什么都看不到」+「10 条人类形态候选等你在批量审阅里裁决……但是我现在看 CogMem 里并没有这些内容」
- 步骤：①制造 N 条待审候选；②看侧栏/入口徽章数；③点进批量审阅与蒸馏队列分别核对。
- 预期：徽章数 = 实际待审数；**人形态蒸馏候选在「蒸馏队列」页的分诊区呈现，不在批量审阅**——两处入口各有引导文案说明归属（波后 UX 修正）；四队列（入档/矛盾/提案/清理）自动加载，tab 带计数（波五 5b）。

**REG-209 行动建议可用** 【P1】【UI】
- 问题：「行动建议也是一样，用户不知道怎么用」
- 步骤：打开行动建议页；制造一条 pending intervention。
- 预期：活体区块读 `GET /v1/cognition/pending-all`，按类型徽章 + 原因 + 时间列出，「去裁决」跳转中断卡处理（锚点 m17/2055669）；无待办时诚实空态；样例内容明确标注「演示」。

**REG-210 中断卡片可用** 【P1】【UI】
- 问题：「中断卡片也是用户不知道怎么用」
- 步骤：触发低置信 precheck → 中断卡出现 → 点选选项 → 勾选「以后同类照此处理」→ 提交。
- 预期：选项必选校验；remember 生成规则提案进待审；刷新/切页后未处理卡自动恢复（`GET /v1/cognition/pending` 断点恢复，SPEC 铁律 4）；按 caller_id 隔离不串台。

**REG-211 原型（ai_studio_code.html）功能对齐** 【P1】【UI】
- 问题：「我就感觉可以直接把这个 html 的 UI、功能和交互都补到这个应用里」
- 步骤：按原型逐屏对账清单核对（PARITY-PLAN 波五~七记录）：资料/身份视图、omni 捕获条三模式、试一问 chip、简报行动按钮、feed 点击跳转、评测与血缘 tab、级联擦除卡、palette 主实体组、IME 守卫。
- 预期：原型交互逐项落地或记录「核对免做/核对不做」理由；皮肤不照抄（只借交互）。

## A3. 第三轮（12-09 上午）

**REG-301 蒸馏候选裁决闭环** 【P0】【UI/API】
- 步骤：①蒸馏队列页看「待分诊」候选（含线程标题、源文摘录、置信度）；②三选一：采纳/合并/驳回；③采纳后立刻搜索该记忆。
- 预期：`POST /v1/distill/candidates/{id}/decide` 带 idempotency_key + expected_revision；重复提交幂等；revision 冲突返回 409 且前端刷新如实提示；采纳的记忆 RYOW 即刻可检索（`origin_uri='thread://<id>'`）。

**REG-302 清理后的污染不复发** 【P0】【API】
- 步骤：①cleanup API 清理机器形态存量（幂等键）；②重新导入同一批会话；③再查记忆/feed/wiki/批量审阅。
- 预期：存量清一次即净（cleanup 幂等）；新导入被 REG-202 三路径门拦截；wiki 重生成后无残留。

**REG-303 安装包重打包交付链** 【P0】【PKG】
- 步骤：按 §0.2 第 4 条完整序列重打包；校验：stage 二进制 sha256 = 新构建产物；安装后 %LOCALAPPDATA% 二进制 sha256 一致；`/v1/health` 200；下发 `/ui/assets/index-*.js` sha256 = 本次构建产物；index.html 引用同一 hash。
- 预期：交付链全程退出码可见（无管道掩盖）；运行中的 cogmem 进程先杀再链接；安装器 ~16 MiB。

## A4. 第四轮（12-09 06:09，4 项）

**REG-401 蒸馏队列「立即处理」有响应** 【P0】【UI】
- 问题：「我在蒸馏队列里点击立即处理，没有任何反应」
- 步骤：①队列有排队项时点「立即处理」；②队列为空时点；③前台会话活跃时点。
- 预期：手动触发不过让路门（`process_queued_manual`），有排队项即消费并提示条数；空队列提示「队列为空」（诚实反馈）；不再假装 yielded；按钮有 loading 态。

**REG-402 Ctrl+K 搜到记忆内容** 【P0】【UI】
- 问题：「ctrl+k 搜索不到记忆里的信息」
- 步骤：①Ctrl+K 输入记忆正文关键词；②看分组（页面/记忆/实体/制度/行动）；③点记忆命中；④切「深度推理」chip；⑤中文输入法合成态按回车。
- 预期：远端 `GET /v1/search` 防抖检索命中记忆正文；点击命中直达记忆页并打开该条检查器（setMemInspector 精确定位）；deep 模式可用、降级时显示 `degraded` 提示；IME 合成中回车不触发选中（isComposing 守卫）。

**REG-403 全系统中文环境无英文标签** 【P0】【UI】
- 问题：「wiki 里的……标签在中文环境下，不要用英文展示（这个适用整个系统）」
- 步骤：中文 locale 下逐页检查：记忆类型/范围筛选与 chip、wiki 标题/章节/类型、蒸馏队列状态、技能状态、中断卡、设置、导航 16 视图。
- 预期：闭合集合 token 全部走 `i18n/tokens.ts` 映射（unitTypeLabel/scopeLabel 等）；i18n 字典 zh/en 完整（当前 704 键，tsc 干净）；存储层保持语言中立（切 locale 不需重生成数据）。

**REG-404 工作区信念显示人读内容** 【P1】【UI】
- 问题：「工作区里的信念下面展示的是会话 id 吗？但是这个用户根本看不出来具体是什么内容」
- 步骤：工作区/记忆金库 VFS 看 /beliefs 与 /traces 条目；悬停 chip。
- 预期：beliefs 预览 = gist 摘录；traces 预览 = 「count · date」；原始 id 仅悬停可见；`vfs::ls` 条目携带 preview 字段（锚点波四）。附注：3 条线程标题因全消息无人话被 retitles 诚实跳过，属数据本身问题非展示缺陷。

## A5. 第六轮 14 项清单（12-09 09:50）逐项回归

| 编号 | 用户原话项 | 验证要点 | 锚点 |
| :--- | :--- | :--- | :--- |
| REG-601 | 业务对象词表 | 图谱·对象 tab 三栏（选择器/字段字典/可供性），字段来自 `fields_json`，affordances 带风险徽章 + confirm | 649e690 |
| REG-602 | 跨系统实体消歧 | 实体表「对齐」列：verified→人工确认合并、≥2 系统→跨系统映射、否则→仅单系统存在 | 649e690 |
| REG-603 | 会话批量提炼和管理 | 会话页勾选多条 →「批量提炼 (n)」→ 入队；导入/扫描增量/行内提炼在位 | 73e8bdf |
| REG-604 | 蒸馏队列 | 失败项「重试」（failed→queued 清 last_error）、排队项「取消」（queued→cancelled）、取消态徽章、空队列诚实提示 | 236ddd7 |
| REG-605 | 技能 | 状态徽章 + needs_reverify chip + 成功/失败计数 + 列表自动 revalidate + dry-run（已核实完整，无代码改动） | 波七核对 |
| REG-606 | 提案审阅 | `GET /v1/proposals` 列表；approve/reject 生效；agent_standard 令牌无权审批（403） | SEC-07 |
| REG-607 | 世界本体 | `GET /v1/ontology/inspect` 对象/关系/策略/红线全量；`/v1/ontology/affordances` HATEOAS | ONT-* |
| REG-608 | 运行与运维 | 设置诊断 tab、`GET /v1/diagnostics`、`GET /v1/metrics`、后台策略（预算滑条 + 前台让路）落 `runtime_policy.json` 并即时生效 | d0166ec |
| REG-609 | 评测与血缘 | 技能「评测与血缘」tab：`GET /v1/skills/evals` 历史 + `GET /v1/cognition/causal-trace` 切片 | 波六 6b |
| REG-610 | 类型/范围英文 | 同 REG-403（记忆页筛选与 chip 中文化） | 73e8bdf |
| REG-611 | 批量审阅 | 四队列加载 + 低风险一键批准（confidence ≥0.85 走 `/v1/digest/batch`）+ tab 计数 | 波五 5b |
| REG-612 | 行动建议 | 活体 pending-all 接线（同 REG-209） | 2055669 |
| REG-613 | 终端卡片（中断卡片） | 同 REG-210：pending-all 全量视图、选项必选、remember→提案、断点恢复 | cdaeb57 |
| REG-614 | 设置里的服务商 | 同 REG-102/103 + 后台策略区块（`GET/PUT /v1/settings/policy`，clamp 1..2000，即时应用到 SleepGate） | d0166ec |

---

# Part B · PRD 功能案例

## B1. P0 — MVP 核心基石

**PRD-P0-01 轻量运行与降级** 【P0】【PKG/API】
1. 安装包体积 < 50MB（当前 NSIS 16.13 MiB ✓）；二进制体积见 KPI-01（注意 MB/MiB 口径）。
2. 不配置任何模型 key、断网状态下：`/v1/search`、`/v1/fs/*`、`/v1/working-memory`、`/v1/observe`、`/v1/cognition/precheck`（纯规则部分）100% 可用；LLM 蒸馏安全入队等待而非报错。
3. 冷启动 < 500ms（KPI-03 测量法）。

**PRD-P0-02 多宿主安全接入** 【P0】【API】
1. 两个客户端（如 Claude Code MCP + 桌面 UI）同时连接不冲突、不串台（workspace/caller 隔离）。
2. 无 Bearer / 错 Origin → 401/403；`/v1/health` 豁免。
3. read_only 令牌：search/context-pack/fs_* 可用；observe 之外的写全部 403。
4. agent_standard 令牌：`/v1/redact/commit`、公司级红线审批 → 403（活体已验证 read_only GET ok / POST 403 / 吊销后 401）。

**PRD-P0-03 工作区隔离与迁移** 【P0】【API】
1. 两个工作区记忆物理隔离：A 区搜索不出 B 区内容。
2. `GET /v1/export` 为开放格式（OKF/aes-gcm 加密包），**不含任何 API key**（grep 导出包验证）。
3. `POST /v1/restore` 换 home 恢复后记忆可检索、红线全量在位。

**PRD-P0-04 本体自动同步（L1）** 【P1】【API】
1. `POST /v1/ontology/sync` 喂入 schema（describe/OpenAPI/App）后，对象/字段枚举/关联零手写生成。
2. 切换连接账号指纹后权限边界刷新（account_fingerprint 变化触发重同步）。

**PRD-P0-05 文档分级导入** 【P1】【API】
1. `.md/.txt/.docx/.xlsx/.pdf` 各导入一份含表格的文档；`GET /v1/ingest/documents` 列表在位。
2. 章节树与表格行保留（fs_cat 可见结构）；`.pdf` 无 VLM 凭据时诚实降级/入队。
3. 设置文档生效期与废止替代后，检索自动屏蔽过期文件（误召回 0%）。

**PRD-P0-06 共享工作记忆 today.md** 【P0】【API/UI】
1. `GET/PUT /v1/working-memory` 带 expected_revision；人工置顶区 ≤800 字，超限拒绝。
2. AI 简报只写 `ai_brief_md`，sleep 巩固后 `human_pinned_md` 逐字节不变。
3. 并发冲突保存返回 409/版本提示，不互相覆盖。

**PRD-P0-07 隐私与合规擦除** 【P0】【API】
1. observe 写入含银行卡号/API key 样式的文本 → 落库前脱敏（`redacted=1`，原文不入 SQLite）。
2. `POST /v1/redact/preview` 返回受影响衍生记忆/Crystal 数量；`commit` 后级联擦除 + 投影刷新 + 搜索不再命中；两步确认缺一不可（UI 级联擦除卡 preview→commit）。

## B2. P1 — 核心竞争力

**PRD-P1-01 跨系统消歧** 【P1】【API】
1. 两系统同税号客户实例注册后自动合并 `canonical_entities` + `entity_xref(verified=1)`；hop_planner 多跳查询 100% 连通。
2. 仅名称相似 → 生成 `world_proposals(kind='entity_merge')` 待人工确认，不自动合。

**PRD-P1-02 智能规则护栏（单调严格合并）** 【P0】【API/TEST】
1. Company 红线存在时，Workspace/Personal 级试图放宽 → PolicyCompiler 标红拒绝。
2. 冲突裁决 deny > require > warn；召回只含生效红线，作废条款 0 误召回。
3. `rule_expr_json` 恶意表达式被 `compileChecked()` 拒绝入库（无 eval）。

**PRD-P1-03 元认知澄清（僵局卡）** 【P0】【API】
1. 低置信/规则冲突动作 → probe_hops ≤2 后持久化 Impasse 到 `pending_interventions`。
2. 刷新页面/切面板/重启 daemon 后未处理卡自动恢复。
3. 不同 caller_id 的卡互不可见（防串台）。

**PRD-P1-04 智能记忆过滤（双门控）** 【P0】【API/TEST】
1. 已知熟练操作重复 50 次 → 仅计数递增，零新增记忆卡。
2. 报错/纠偏/新规律（Surprise）→ 写入 semantic_units。
3. 一次性数量/金额微调 → 不学成规则；首次跑通新工具链（Novelty）→ 保留轨迹。

**PRD-P1-05 上下文透明度** 【P1】【UI/API】
1. ContextPack 每条注入带 match_reason 与信任档；`[TRUSTED_POLICY]` 锁定不可剔除。
2. `POST /v1/memories/{id}/mute` 后不再召回；「本轮跳过」仅当次生效。
3. 外部来信（untrusted_corpus）强制标注不可信，防指令注入。

**PRD-P1-06 批审中心（四合一 Digest）** 【P0】【UI/API】
1. 聚合：待入档经验 / 矛盾并排三选一（选新/留旧/合并）/ 别名・Link・实体合并・Policy 提案 / 低风险过期清理。
2. `POST /v1/digest/batch` 带 idempotency_key；重放返回既有结果；revision 冲突 409。
3. 一键批准全部低风险仅作用于 confidence ≥0.85 子集，高危项必须逐条。

**PRD-P1-07 记忆生命周期** 【P1】【API/TEST】
1. 情景（episodic）30 天半衰期衰减可查（时间注入或 decay_score 断言）。
2. 语义规则 90 天后仍 100% 召回，只被 EVOLVES 标 superseded，不因时间遗忘。
3. 删除检索索引后 `POST /v1/rebuild` 从真相源 100% 重建（恢复率 KPI）。

## B3. P2 — 长期进化

**PRD-P2-01 技能自进化** 【P2】【API】
1. 多次成功未知轨迹 → 草拟技能（draft）。
2. 夜间 Dry-run 沙箱用历史录像回放，通过并写 `eval_runs` 才晋升 verified；沙箱不对外部真实系统发 live write。
3. 关联制度/依赖变更 → 自动 needs_reverify + `skill.invalidated` 事件。

**PRD-P2-02 知识结晶** 【P2】【API】
1. ≥3 个独立来源反复印证同一主题 → 后台合成结构化总结卡（unit_type=crystal），带 crystallized_from 边。
2. 结晶卡可溯源到每条来源记忆。

**PRD-P2-03 故障血缘溯源** 【P2】【UI/API】
1. 注入一条被污染轨迹 → `GET /v1/cognition/causal-trace` 沿 lineage 边切片，定位污染步骤。

**PRD-P2-04 跨区桥接与外部目录** 【P2】【API】
1. `POST /v1/bridges` 人工配对两工作区（scope_filter=beliefs_only）；对端只读、不可写穿。
2. VFS 像文件夹一样分页预览（fs_ls/fs_cat lines ≤200 保护）。

## B4. 核心旅程端到端（E2E）

**JRN-01 零门槛初始化** 【P0】【UI】
配好连接器 + 拖入制度文档 → 后台自动同步对象/字段/枚举（零等待）→ 生成口语别名、跨系统关联建议、红线草稿 → 待审中心一次「全部批准」→ 认知网络成型可检索。全程不手写本体。

**JRN-02 结合制度操作业务** 【P0】【API】
「按最新制度把紧急备件单特批过审」→ context-pack 全量拉出生效红线（屏蔽作废旧规）→ 实体消歧翻译客户主键 → 金额超限且缺特批单号 → 不瞎执行，生成结构化澄清卡（带选项）→ 勾选「以后同类照此处理」→ 生成规则提案入待审。

**JRN-03 熟练零等待 + 异常深查** 【P1】【API】
成熟技能 `skill_match` 语义分 ≥0.88 + 对象/动作精确命中 + 必填 100% + 依赖有效 → `ready_to_hand`（快捷直达）；依赖的制度更新 → 自动 needs_reverify → 切回深度推理并界面提示「该技能依赖的制度已更新，需重新验证」。缺参请求必须被拒走 breakdown。

**JRN-04 清晨工作台与防疲劳批审** 【P1】【UI】
首页顶部今日工作记忆：人工置顶区（AI 禁改）+ AI 晨报区；所有待审统一进待审中心，工作时段不弹窗打断；每天 1 分钟集中裁决。

**JRN-05 隐私可控与跨工具共享** 【P1】【API】
同一底座经 MCP 被 Claude Code/Cursor 接入时记忆直接可用；不相关记忆可「本轮跳过/不再召回」；涉密会话设置页擦除：先预览衍生卡片数量，确认后彻底抹除。

---

# Part C · SPEC 工程铁律与阶段门禁

## C1. 八大铁律（SPEC §0.2）

**SEC-01 事件真相源原子性** 【P0】【API/TEST】
1. `POST /v1/observe` 客户端传 seq → 被拒绝或忽略，服务端 Writer Actor 单事务原子分配单调 seq；并发 100 路 observe 零冲突（UNIQUE(stream_id,seq)）。
2. >8KB 载荷卸载 `.artifacts/<sha256>`，行内只留摘要 + artifact_sha256。
3. 写前 PII/密钥脱敏；级联 Tombstone 擦除同步清理衍生记忆、重算受影响 Crystal、刷新投影。

**SEC-02 三重持久性分离** 【P0】【TEST】
episodic 30 天半衰期；semantic 永不时间遗忘（仅 EVOLVES superseded）；procedural 强制 bound_deps_json，依赖变更自动 needs_reverify + skill.invalidated。

**SEC-03 双门控编码** 【P0】【TEST】— 同 PRD-P1-04，另加：高 Surprise 才写 semantic_units，低惊喜重复只计数。

**SEC-04 仲裁与 skill_match 严门槛** 【P0】【API】
1. risk=low 且硬规则全过 → 0 LLM 放行（0ms 级）。
2. probe_hops 上限 2；耗尽仍 <0.85 或遇 challenges → Impasse 持久化，按 (workspace_id, caller_id, session_id) 隔离。
3. skill_match 四条件任一不满足 → 不返回 ready_to_hand。

**SEC-05 单调严格合并 + 编译校验** 【P0】【TEST】— 同 PRD-P1-02；另加：全库 grep 确认无 `eval` 求值路径；恶意 JSONLogic 被 compileChecked 拒绝。

**SEC-06 RYOW 屏障** 【P0】【API】
批准一条 Policy/入档一条记忆后 50ms 内检索立刻命中（直读真相源 + Projection Outbox 刷投影）；`world_*`、`pending_interventions` 与规则校验直读 SQLite。

**SEC-07 回环 + 鉴权 + 能力分级** 【P0】【API】
1. 守护进程仅绑 127.0.0.1；外网接口不可达。
2. 非 `/v1/health` 全部校验 Bearer + Origin 白名单（localhost CSRF / DNS rebinding 拦截）。
3. 三档令牌矩阵逐一实测：read_only（search/context-pack/fs_*/world_inspect）；agent_standard（+observe/precheck/memory_propose/onto_propose）；admin（+digest/batch、redact/commit、export/restore、working-memory PUT）。越权一律 403。
4. 令牌生命周期：`POST /v1/auth/tokens` 颁发（明文仅返回一次）、列表（只显哈希前缀）、`DELETE /v1/auth/tokens/{id}` 吊销后即刻 401。

**SEC-08 凭据隔离与 Zero-LLM** 【P0】【API/PKG】
1. key 仅存 OS keychain 或 0600 凭据文件；SQLite、`/v1/export`、日志、前端响应全量 grep 无明文 key；内存 zeroize。
2. 无 key/断网：L1 同步、JSONLogic precheck、BM25 检索、VFS、today.md、observe 100% 可用；deep 检索诚实 `degraded=true`。

## C2. 阶段验收门禁（SPEC §6，抽样回归）

**GATE-P1** 二进制 <50MB、冷启动 <500ms；无令牌/非法 Origin 401/403；agent_standard 调 redact/commit 403；并发 observe 零冲突；>8KB 卸载 + rebuild 100% 恢复；today.md 分节不互冲；级联 redact + VFS 禁 raw HTML；Zero-LLM 正常。
**GATE-P2** crm/erp 实例经 entity_xref 消歧多跳 100% 连通；下级放宽公司红线被拦截且 deny 压过 require；恶意表达式被拒；probe_hops=2 熔断进 Impasse 且 caller 隔离；黄金测试全绿。
**GATE-P3** 批准 Policy 50ms RYOW；缺参 skill_match 拒绝；3 次成功 → 夜间沙箱晋升 verified；重复已知操作零新增；静音生效；90 天红线与技能 100% 召回。
**GATE-P4** 污点注入被 causal_trace 精确定位；daemon 挂起后宿主超时降级 today.md；/v1/metrics 指标准确；接入不触碰宿主 iframe DOM；交叉打包（mac/linux 仅 CI 腿）。

---

# Part D · 非功能 KPI 案例

| 编号 | 指标 | 目标（PRD §7） | 测量法 | 当前状态 |
| :--- | :--- | :--- | :--- | :--- |
| KPI-01 | 安装包/二进制体积 | <50MB | NSIS 产物 + `target/release/cogmem.exe` 字节数 | 安装包 16.13 MiB ✓；二进制 50,735,616 B = **48.39 MiB 达标**（口径已定 MiB，2026-12-10）/ 50.74 MB（十进制），余量持续收窄（C21 趋势，见 SPEC-PRD-AUDIT-REPORT） |
| KPI-02 | 快搜 P95 | <100ms（10k 记忆） | 灌库后 20 次 search 计时 | **✓ 达标**（2026-12-10 万条压测：search P95=30.2ms 客户端 / 5ms 服务端，100% 有命中；`scripts/stress-search.py` 可重复，VERIFICATION-REPORT KPI-2） |
| KPI-03 | 冷启动 | <500ms | 杀进程→health 200 计时，10 次取 P95 | **✓ 达标**（2026-12-10 实测 50ms，进程→health 200；VERIFICATION-REPORT KPI-1） |
| KPI-04 | today.md 降级读取 | <30ms | 本地读计时 | **✓ 达标**（2026-12-10 实测降级读 P95=16.4ms；VERIFICATION-REPORT KPI-2） |
| KPI-05 | 红线命中率/误召回 | 100% / 0% | 黄金评测集（golden_eval.rs）+ 作废条款注入 | 黄金集绿；**活体抽样清零（2026-12-12 真 daemon 只读）**：active 公司 deny 红线 context-pack 100% 注入 + precheck blocked+citations；误召回 0% 侧由黄金集背书（真库无 superseded/expired 政策） |
| KPI-06 | 抗噪 | 熟练 50 次零冗余；恶意跳过确认拦截 100% | 双门控回归 + 对抗集 | 双门控单测绿（2026-12-10 起 50 次循环口径，`golden_repeated_known_ops_zero_new_memory`）；**对抗集已建全绿（2026-12-12，`tests/adversarial_security.rs` 6 例）**：params 注入对确定性裁决惰性 / 无条件红线不受「废止声称」记忆影响且 ContextPack 锁定 100% / 信任档不被内容重标 / query 凭据不认 / 跨能力档扫描全 403 / 外部 Origin 403。百轮对话压测绿（M4 验收，`tests/hundred_round_load.rs`：200 请求 p95 10.8ms < 100ms、重复已知操作零新增、seq 单调至 100、零 LLM 日花费 0） |
| KPI-07 | 灾备 | 删索引重建恢复 100%；分节互冲 0% | rebuild 注入 + 并发 PUT | GATE-P1 覆盖 |
| KPI-08 | 可观测 | metrics 五指标在位 | `GET /v1/metrics`：precheck_p95_ms、search_fast_p95_ms、surprise_pass_rate、impasse_rate、daily_token_spent | **活体核对清零（2026-12-12 真 daemon）**：五字段名全在位、daily_token_spent=0（零 LLM 日花费口径同证） |

后台成本护栏（PRD §6.3）：**KPI-09** 前台会话活跃 → sleep/蒸馏立即让路（yield_foreground）；每日预算（distill_cycles_per_day，clamp 1..2000）用尽即停；设置改动落 `runtime_policy.json` 重启存活、即时生效。

---

# Part E · UI/UX 与本地化案例

**UI-01 导航全中文** 【P0】【UI】16 视图（记忆/会话/蒸馏/资料/图谱/知识库/助手/技能/上下文/身份/工作区/批量审阅/行动建议/中断卡/设置/红线）+ 首页，中文环境无英文标签、无裸枚举值。
**UI-02 闭合集合映射** 【P0】【TEST】unit_type 8 值、scope_tier 3 值、队列 5 态、技能 4 态全走 tokens.ts 映射；未知值原样透传不崩溃；tsc 干净、zh/en 键数一致（704）。
**UI-03 高危操作禁裸 Enter** 【P0】【UI】过账确认/批准公司红线/执行擦除：Enter 不提交；中文输入法合成态（isComposing）回车一律不触发选中/提交（palette 与卡片双处验证）。
**UI-04 诚实空态** 【P1】【UI】每个列表空数据显示明确「暂无 + 为什么空 + 去哪造」；加载失败显示错误条而非静默；队列空时「立即处理」给中性提示。
**UI-05 截断与悬停** 【P1】【UI】长标题/长 id 单行截断，悬停出全文；无内容超出边框（首页 feed、会话列表、wiki、实体表）。
**UI-06 VFS 防 XSS** 【P1】【API/UI】fs_cat 内容按纯文本/受限 Markdown 渲染，禁 raw HTML；`<script>` 样式内容显示为字面量。
**UI-07 降级可见** 【P1】【UI】deep 检索 degraded=true 时界面明示「模型不可用，已用本地降级」；Zero-LLM 下各页不出现红色报错风暴。
**UI-08 图谱可用性** 【P2】【UI】力导向/社区/3D 子 tab 切换；3D 拖拽旋转、深度表达；10k 节点下布局不假死（客户端布局性能抽测）。
**UI-09 状态保持** 【P2】【UI】工作区选择、视图内 tab、palette 历史在重启后按设计保持或明确重置；不出现「每次打开重新加载」白屏。
**UI-10 一次性敏感信息展示** 【P0】【UI】令牌明文仅颁发时展示一次，离开即不可再取；列表只显示哈希前缀与 scope。

---

# 附录 A · 常用活体命令

```bash
# 端口与令牌
PORT=$(python -c "import json;print(json.load(open('C:/Users/Administrator/.cogmem/runtime.json'))['port'])")
TOK=$(python -c "import json;print(json.load(open('C:/Users/Administrator/.cogmem/runtime.json'))['auth_token'])")
H="Authorization: Bearer $TOK"

curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:$PORT/v1/health          # 期望 200（豁免鉴权）
curl -s -H "$H" "http://127.0.0.1:$PORT/v1/search?q=报销&limit=5"                    # 快搜
curl -s -H "$H" "http://127.0.0.1:$PORT/v1/search?q=报销&mode=deep"                  # 深度（看 degraded 字段）
curl -s -H "$H" "http://127.0.0.1:$PORT/v1/distill/queue"                            # 队列状态
curl -s -H "$H" "http://127.0.0.1:$PORT/v1/cognition/pending-all"                    # 行动建议活体源
curl -s -H "$H" "http://127.0.0.1:$PORT/v1/auth/tokens"                              # 令牌台账
curl -s      "http://127.0.0.1:$PORT/v1/memories" -o /dev/null -w "%{http_code}\n"  # 期望 401
```

# 附录 B · 回归基线（历史全绿记录；最新全量回归见附录 D）

- `cargo test`：server/core 全绿（含 golden_eval、textshape、surprise_gate、access_tokens、retitles 相关单测）。
- `tsc --noEmit`（ui-kit）干净；i18n 704 键 zh/en。
- 活体：health 200；下发资产 hash 与构建一致（index-DgYPyZo9.js / cfd4d327…）；令牌三档矩阵、深度模式、retitles 二轮（updated 41 / skipped 22）均已活体抽验。
- 打包：NSIS 16.13 MiB；安装二进制 sha256 2f40f6d2…（2026-12-09 20:25 构建）。

# 附录 C · 问题 → 案例覆盖对照

| 用户反馈轮次 | 问题数 | 对应案例 |
| :--- | :--- | :--- |
| 12-07 早期（速度/自动记忆/发现/接入/端口/警告/harness） | 7 | REG-001~006 |
| 12-08 第一轮 | 7 | REG-101~107 |
| 12-08 第二轮 | 11 | REG-201~211 |
| 12-09 第三轮（候选归属/污染复发/重打包/测试方法） | 4 | REG-301~303 + §0.2 |
| 12-09 第四轮 | 4 | REG-401~404 |
| 12-09 原型对齐质询 | 1 | REG-211 + 波五~七记录 |
| 12-09 十四项清单 | 14 | REG-601~614 |
| PRD 功能面 | 7+7+4+5 旅程 | Part B |
| SPEC 铁律/门禁 | 8+4 | Part C |
| KPI | 9 | Part D |
| UI/UX 与本地化 | 10 | Part E |

---

# 附录 D · 全量回归执行记录（2026-12-09）

> 执行范围：能自动化的全部自动化（工程基线 / 打包 / 真实 home 活体只读+自清理 / 隔离 home 破坏性电池 / CLI / KPI 实测）。UI 人工案例未做 GUI 自动化，如实列入 D.5。

## D.1 结果总览

| 层 | 结果 |
| :--- | :--- |
| `cargo test --workspace` | **177/177 绿**（4 个测试二进制：4+146+24+3；含 golden_eval 24 项全绿） |
| `tsc --noEmit` + check-i18n | 干净；**704 键 zh/en 完整** |
| 活体电池（74 案例） | **73 PASS / 0 FAIL / 1 NOTE** |
| 打包 | 二进制/target 暂存件/安装目录三处 sha256 一致（`2f40f6d2…`）；NSIS 16,917,068 B = 16.13 MiB ✓ |

NOTE 一项：`search mode=bogus` → 200（宽容回退到 fast，记录为实际行为，非断言）。

## D.2 关键测量（KPI 腿）

| 指标 | 实测 | 判定 |
| :--- | :--- | :--- |
| KPI-01 体积 | 二进制 50,228,736 B = 47.90 MiB / 50.23 MB（十进制）；安装器 16.13 MiB | 安装器 ✓；二进制口径临界，待确认 MB 定义 |
| KPI-02 快搜 P95 | 17.5ms（median 15.3ms，×20，真实 home 当前规模 10 条记忆） | ✓（非 10k 压测，见 D.5） |
| KPI-03 冷启动 | **58ms**（隔离空 home，进程启动→health 200） | ✓ <500ms |
| KPI-08 metrics | `precheck_p95_ms / search_fast_p95_ms / surprise_pass_rate / impasse_rate / daily_token_spent` **5/5 在位** | ✓ |

## D.3 活体覆盖明细

- **鉴权矩阵（SEC-07）**：无令牌 401；非法 Origin 403；health 豁免 200；颁发 read_only → 读 200 / propose 403 / 再颁令牌 403；吊销 `{"revoked":true}` → 再访问 **401** → 重复吊销幂等 `false`；台账不含明文（UI-10 ✓）。
- **令牌生命周期附带发现**：回归脚本缺陷曾遗留 1 个孤儿活令牌（崩溃轮按 label 误吊销旧令牌所致），已当场吊销；现台账 5/5 全部 REVOKED，真实 home 无残留有效凭据。逐步调试独立证明吊销链路产品行为完全正常（首轮 SEC-07e FAIL 为脚本假阳性，非产品缺陷）。
- **SEC-01**：50 并发 observe，seq 唯一 50/50；>8KB 载荷 `artifact_sha256`+`offloaded` 落位 ✓。
- **PRD-P0-06**：wm PUT 200 → 陈旧 revision **409** → 801 字 **400** → 人工置顶逐字读回 ✓。
- **PRD-P0-03/07**：redact preview→commit 200（preview 含 derived_semantic_units/derived_crystals/artifact_files/events 计数）；rebuild 后 stats 200；**加密导出（passphrase）→ 第二隔离 home restore 200 → 置顶区数据逐字保留**；无 passphrase 加密导出被拒 400。
- **SEC-04**：skill_match 缺参 → `mode=breakdown`（不 ready_to_hand）✓；precheck+pending 200 ✓。
- **SEC-08/Zero-LLM（PRD-P0-01b）**：全新 home 无凭据，deep 检索 `degraded=true` ✓；fs/wm/onto/wiki 基础面 4/4 200 ✓；export 明文审计无密钥物料 ✓。
- **REG-005 多实例**：真实 daemon 在跑时隔离 daemon 并存 ✓；停后端口释放 ✓。
- **REG-303**：下发 `/ui/assets/index-DgYPyZo9.js` sha256 = 构建产物（`cfd4d327…`）✓。
- **CLI**：`--help`（子命令 start/status/recall/llm-setup）、`-V`、`status`（rc=0，令牌显示 `[redacted]`）、`recall`（rc=0，today.md 人工置顶区+AI 晨报读出）✓。**诚实差异**：SPEC §1.2 提及 CLI `search` 子命令，实现面以 `recall` 承载召回。
- **遗留项闭环**：10 条人形态蒸馏候选全部 `accepted`，成为 10 条正式记忆（2026-12-09 14:03 本地时间批量落库，内容对账：报销 5000 总监审批、fde-x-desktop 适配、AGENTS.md、xerrors/Yuxi、llm wiki 项目等）；队列 done=50 / failed=0 / pending=0。§0.4 对应行已更新。

## D.4 环境复原

隔离 home（regress-home/regress-home2）已删除；测试令牌全部吊销；真实客户端 daemon（pid 27812）与 desktop（34128）全程未受影响；临时脚本已清理；工作树除两个来源不明的 `.build-sentinel*` 外干净。

## D.5 本轮未覆盖（如实声明）

| 项 | 原因 | 替代覆盖 |
| :--- | :--- | :--- |
| Part E UI 人工案例大部分 | 无 GUI 自动化 | 客户端在跑可抽查；相关 UI 腿此前波次已活体验证 |
| KPI-02 万条规模压测 | 真实 home 仅 10 条记忆，10k 夹具未造 | 当前规模 P95=17.5ms 已远低于 100ms 线 |
| 真实 home 变更类（retitle/digest-batch/mute/redact-commit/sleep-run） | 避免变更用户数据 | golden 单测 + 隔离 home 电池 + 此前活体验证 |
| 向量检索、mac/linux 打包 | 已知诚实遗留（§0.4） | — |

---

# 附录 E · 实体测试执行记录（真实数据，2026-12-09）

> 应用户要求做的「实体测试验证」：不是截图、不是小夹具，而是逐个打真实接口、带实质断言（验证数据真的对，不只 200）。**真实 home 全程只读零改动**；写入/破坏性测试都在「真实数据导出→隔离副本恢复」上跑，副本测后即删。这也顺带在真实规模（4005 消息）上活体验证了附录 D 之后的导出完整性修复。

## E.1 三轮结果

| 轮次 | 范围 | 结果 |
| :--- | :--- | :--- |
| **Phase 1** | 真实 home 全只读功能（检索/记忆/VFS/会话/蒸馏状态/图谱/wiki/context-pack/skill-match/建议/stats/本体/技能/metrics/令牌/today.md/助手历史/红线/导出） | **46/46**（首轮 3 个 FAIL 全为脚本漏传 `workspace_id`/URL 未编码，修正后全过） |
| **Phase 2** | 真实 home 加密导出 → 隔离 daemon 恢复 → 17 表保真 | 首轮 **2/9**（暴露真 bug）；修复后 **9/9** |
| **Phase 3** | 写入/破坏性功能（observe/propose/working-memory/令牌/chat/会话导入/wiki 生成/rebuild/redact 级联/删线程/digest/sleep）在真实数据副本上 | **12/14**（2 个 FAIL 为脚本形态写错：digest batch 缺 `decisions` 数组、sleep 把 list 当 dict 解析；重验均 200 正常） |

## E.2 重大发现：恢复 413（真 bug，已修）

- **现象**：真实 home 导出包 **3.9MB**，`POST /v1/restore` 返回 **413 Payload Too Large**，隔离副本恢复后 0 行。
- **根因**：axum 默认 `DefaultBodyLimit` = 2MB，全局未覆盖；真实规模导出包被顶回 413。**PRD-P0-03「换电脑一键恢复」在真实数据下静默失效**——KB 级小夹具永不触发，只有用户真实 home（63 会话 / 4005 消息 / 3.9MB）才暴露。
- **修复**：`routes.rs` 全局 `.layer(DefaultBodyLimit::max(512MB))`（守护进程仅绑回环、restore 为 admin 鉴权，512MB 仅作失控兜底）。提交 `974572f`。
- **修后验证**：导出→恢复 **17 表行数逐一一致**（threads 63 / thread_messages 4005 / semantic_units 31 / distill_queue 50 / distill_candidates 10 / chat_sessions 1），真实内容『报销』可检索，9/10 抽样线程转录非空（余 1 为真实空线程）。
- **教训**：这正是「真人/真实数据测试」的价值——截图与小夹具抓不到规模相关的 P0 bug。

## E.3 写入功能逐项（真实数据副本，Phase 3）

observe（seq 原子单调 1/2/3）✓ · propose（记忆 10→11）✓ · working-memory（PUT 200 + 陈旧 revision **409** + 读回逐字）✓ · 令牌（颁发→可用→吊销→**401**）✓ · chat（会话持久化 1→2，零 LLM 降级如实）✓ · 会话导入 ✓ · wiki 生成（0→1 主题）✓ · rebuild（记忆无损 11→11）✓ · redact preview→commit（**级联 tombstone 3 事件**）✓ · 删线程（转录随之 404）✓ · digest batch（`decisions:[]` → 200）✓ · sleep run（list 响应 200）✓ · distill enqueue→process（200，processed=0 因列出线程均已蒸馏）。

## E.4 诚实缺口（数据现实，非产品 bug）

| 缺口 | 真相 | 既有覆盖 |
| :--- | :--- | :--- |
| **业务本体全空** | 真实 home **0 对象 / 0 实体 / 0 策略 / 0 动作 / 0 结晶**——未配业务连接器。实体消歧、affordances、precheck-against-action、僵局卡、业务对象词表**无真实数据可驱动** | 此前种子数据 + golden_eval 验证（GATE-P2、entity_xref 多跳、causal-trace 等 24 项绿） |
| **distill 裁决 / 僵局 resolve 下游** | 列出的 50 线程全部已蒸馏，造不出新待裁决候选；无业务动作触发僵局 | decide 由**用户本人裁决 10 条候选**实证；契约（幂等键 / 409）此前波次活体验证 |
| **Zero-LLM 降级** | 隔离副本无凭据，chat/wiki/distill 走诚实降级路径 | 降级行为本身被验证（degraded 如实、不报错风暴） |

## E.5 交付状态

两个修复（导出完整性 `19459b7` + 恢复 413 `974572f`）均已提交，并已重打包送进已安装客户端：安装二进制 sha256 `bf517be2…`（50,235,392 B），health 200，导出 17 表含全部五张新表（真实数据 threads=63 / thread_messages=4005）。真实 home 数据全程零改动。