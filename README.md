# CogMem — 通用认知记忆与业务本体底座

独立运行、轻量秒开的 AI Agent 认知记忆与企业业务理解中枢。**100% Rust 单二进制**
（零 Python / 零 Node 后端运行时依赖），内置 HawDB 图投影 + rusqlite 真相源 +
axum REST + rust-embed 控制台。设计文档见
[UNIVERSAL-COGNITIVE-MEMORY-SPEC.md](UNIVERSAL-COGNITIVE-MEMORY-SPEC.md)（选型锁死）与
[UNIVERSAL-COGNITIVE-MEMORY-PRD.md](UNIVERSAL-COGNITIVE-MEMORY-PRD.md)。

## 核心能力

- **Triple 记忆持久性**：情景（`event_traces`，服务端原子 seq、写前脱敏、>8KB Blob 卸载、级联 Tombstone）
  / 语义（`semantic_units`，永不时间遗忘，EVOLVES 演化）/ 程序性（`procedural_skills`，依赖失效追踪）
- **`Surprise + Novelty` 双门控**：常规重复零新增记忆；报错/纠偏蒸馏为语义记忆；
  数值微调（≤10%）默认不学成规则；首次新工具链保留轨迹供夜间固化
- **轻量 Palantir 式本体**：三层 Objects/Links/Actions/Policies 自动同步、确定性唯一键实体消歧
  （`entity_xref`）、多跳查询计划、HATEOAS `_affordances`、JSONLogic `compile_checked` 安全规则
- **单调严格策略**：Company > Workspace > Personal 只紧不松，`deny > require > warn`，无任何 `eval`
- **元认知仲裁**：precheck 置信度 + `probe_hops≤2` 熔断 → Impasse 持久化（按 caller 隔离、幂等 resolve）
- **睡眠巩固**：知识结晶（≥3 独立来源）、Skill Dry-run 沙箱回放晋升（零 live write）、AI 晨报
  （人工置顶区禁改）；前台会话让路 + 日预算熔断
- **RYOW 一致性**：单写者 Actor + Projection Outbox，写返回即检索可见（批准 Policy <50ms 实测）
- **安全底座**：Bearer 三档能力令牌（read_only < agent_standard < admin）、Origin 白名单、
  Zero-LLM 全功能降级、OKF AES-256-GCM 灾备包、凭据零明文

## 构建与运行

```bash
# Windows x86_64-pc-windows-gnu 需完整 MinGW-w64（C:\mingw64）在 PATH
cargo build --release          # 产出 target/release/cogmem.exe（<50MB）+ cogmem-cli.exe
cargo test --workspace         # 455+ 项测试（2026-12-20 基线）（单元 + 黄金验收 + API + CLI）

# 控制台前端（改动 packages/ui-kit 后需重新构建再 cargo build，产物焊入二进制）
cd packages/ui-kit && npm install && npm run build

# OTel 追踪导出（可选，默认关）：启用后设 COGMEM_OTLP_ENDPOINT 即导出 observe/search/precheck span
cargo build --release --features otlp

# LLM 增强路径（可选，Zero-LLM 铁律 8）：凭据缺失时全部功能照常降级
cogmem-cli llm-setup --provider deepseek            # key 从 stdin 读入，0600 落盘，绝不回显
cogmem-cli llm-setup --provider anthropic --bearer  # 网关型（AUTH_TOKEN/Bearer）认证

cogmem --port 0                # 守护进程：127.0.0.1 + 动态端口，runtime.json 落盘
cogmem-cli status              # 运行状态（token 脱敏）
cogmem-cli recall              # before_prompt 召回；daemon 挂起 2s 内降级 today.md 缓存
```

数据目录 `~/.cogmem`（`COGMEM_HOME` 可覆盖）。`tokens.json` 三档令牌、`runtime.json`
运行发现、`/ui` 内置控制台（React 六模块：上下文胶囊/中断卡片/行动建议/
批量审阅/工作区/技能与设置；数据一律走 `/v1` 鉴权 API）。

## 路线图状态

四阶段串行验收（SPEC §6）**已全部完成**，测试 455+ 项全绿（2026-12-20 基线）：

| 阶段 | 内容 | 验收 |
|---|---|---|
| Phase 1 | Workspace + 安全底座 + VFS + today.md + 双投影 + OKF | ✅ `a84cde8` |
| Phase 2 | 三层本体 + 实体消歧 + 单调规则 + precheck/Impasse | ✅ `88ce061` |
| Phase 3 | 双门控编码 + 睡眠巩固 + RYOW + 知识结晶 | ✅ `2713fc3` |
| Phase 4 | causal_trace + /ui 控制台 + metrics + 降级召回 | ✅ `0964938` |

### 延迟项（门禁外增量，按 Issue 跟踪）

| Issue | 内容 | 备注 |
|---|---|---|
| ~~#1~~ | ~~rmcp MCP Server（§4.2 MCP Tools）~~ | ✅ 已交付（`cogmem --mcp` stdio，11 工具，agent_standard 面） |
| ~~#2~~ | ~~SSE 事件流（cognition.mode 等 + since 回放）~~ | ✅ 已交付（`/v1/events` SSE + `/v1/events/poll` 游标回放） |
| ~~#3~~ | ~~packages/ui-kit React 六大模块~~ | ✅ 已交付（`packages/ui-kit`，构建产物焊入二进制 `/ui`；含技能目录 `/v1/skills`） |
| ~~#4~~ | ~~rig-core 双模型路由 + LLM Critic + 重排~~ | ✅ 已交付（DeepSeek/Anthropic 双方言；Critic 注记 + LLM 重排；fastembed 仍留 `local-embed` feature 待 MSVC/Linux/macOS） |
| ~~#5~~ | ~~文档摄取 /v1/ingest/document~~ | ✅ 已交付（md/txt/docx/xlsx，untrusted_corpus 强制标） |
| ~~#6~~ | ~~批审中心后端（alias/link/entity_merge + Digest）~~ | ✅ 已交付（digest + batch 幂等；auto_rule 需 LLM 辅助仍开放） |
| ~~#7~~ | ~~memory_bridges 跨区桥接~~ | ✅ 已交付（`/v1/bridges` CRUD + 桥接感知检索/ContextPack，via_bridge 归因） |
| ~~#9~~ | ~~OpenTelemetry 导出~~ | ✅ 已交付（optional feature `otlp` 默认关，零依赖零体积影响；启用走 OTLP HTTP protobuf 无 tonic，40.7→45.2MB） |
| ~~#8~~ | ~~宿主接入层（重定义：任意 agent harness）~~ | ✅ 已交付（`adapters/` 接入契约 + Streamable HTTP `/mcp` + 一致性自检脚本；fde-x-desktop 留蓝图，Mac 交叉打包需 CI 环境） |

## 铁律（不可妥协项）

详见 SPEC §0.2：单写者 Actor、真相源唯一（投影可丢弃重建）、写前脱敏、
下级不得放宽 Company 红线、无任何脚本 `eval`、模型权重不打进二进制、
夜间任务零 live write、外部 MCP 不暴露 admin 级擦除。