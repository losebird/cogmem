# Universal Cognitive Memory & Ontology Substrate Spec v1.2（全 Rust 工程执行件）

> **产品定位**：独立、轻量、Local-First（且支持企业服务端部署）的 **通用 Agent 认知记忆与轻量本体底座**。  
> **技术形态**：**100% Rust 核心单二进制（`< 50MB`、毫秒级冷启动、零 Python / 零 Node 后端运行时依赖）**，内置 `HawDB`（零拷贝原生 Rust 集成）+ `rusqlite`（真相源）+ `rmcp`（MCP Server）+ `axum`（REST/SSE）+ `rust-embed`（内置控制台 UI）。  
> **核心理念**：**类 Nowledge Mem 记忆引擎**（Triple 持久性分离、`EVOLVES`、Crystals、VFS、`~/ai-now/memory.md`）+ **轻量 Palantir Ontology**（三层自动生成 Objects/Links/Actions/Policies、实例级实体消歧、HATEOAS `_affordances`、JSONLogic 安全规则）+ **认知科学增强**（`Novelty+Surprise` 双门控、`Bartlett` 重构、元认知 `Arbiter` 与 `Impasse` 持久化、`causal_trace` 血缘切片）。  
> **核心边界铁律（Brain Only, Never Hands）**：**本底座只充当“记忆、世界模型、可供性与安全护栏顾问”；绝不替代宿主（如 `fde-x-desktop` / Claude Code / LangGraph）去直接执行业务写回或调度通用定时工作流。**

---

## 0. 核心架构边界与工程铁律

### 0.1 底座 vs. 宿主 Harness 权责切分（严禁越界）

| 能力域 | 归本底座（`cogmem` Rust 引擎） | 归宿主 Harness（如 `fde-x-desktop` / Claude Code） |
|---|---|---|
| **情景与记忆** | Event Sourcing `event_traces`（服务端原子分配 `seq`、脱敏 + >8KB Blob 卸载 + 级联 Tombstone）、`Novelty+Surprise` 编码、`EVOLVES`、`Crystal`、`today.md`、`Cognitive VFS` | 通过 `observe` / Hooks 上报对话 Turn、工具报错与人类纠偏 |
| **轻量本体与实体消歧** | 三层自动本体生成（`sync-schema` + `link-proposer` + `policy-compiler` + `onto_propose`）、**跨系统实例消歧（`canonical_entities` + `entity_xref`）**、三级单调严格规则合并 | 连接业务系统，将 `describe` / OpenAPI / App Schema 与规章文档喂给底座 |
| **执行前顾问与护栏** | 提供只读 `precheck()`：计算 HATEOAS `_affordances`、JSONLogic 硬校验、显式 `Confidence` 路由、按 `(workspace_id, caller_id, session_id)` 隔离持久化 `Impasse` | **真正执行动作**：宿主弹窗 `Preview`、持令牌调外部 API 写入、执行 `Workflow` 与业务回退 |
| **程序性技能（Skills）** | 存储 `SKILL.md` + 声明式步骤模板 + `bound_deps` 版本失效检测 + Dry-run 录像回归，提供严门槛 `skill_match()` 建议 | 按自身运行时能力决定直跑确定性流程（上手态），还是交大模型推演（在手态） |
| **分发与安全隔离** | **单一 Rust 二进制 `cogmem`（`< 50MB`，冷启动 `< 50ms`）**，通过 `~/.cogmem/runtime.json` 发现，Bearer Token + Origin + 能力分级鉴权对外服务 | 通过标准 MCP（`stdio`/HTTP）或 REST/SSE 挂载，**绝不绑定特定宿主 DOM 或引入 1.8GB Python Sidecar** |

### 0.2 八大不可违背的工程铁律

1. **有界、原子且可合规擦除的事件真相源**：`POST /v1/observe` 由服务端按 `stream_id` **单写者 Actor 原子分配单调 `seq`**（禁止客户端传入 `seq`）；写前 PII/密钥脱敏，>8KB 载荷卸载至 `.artifacts/<sha256>`；支持**级联 Tombstone 擦除**（同步清理衍生记忆、重算受影响 `Crystal` 并刷新投影）。
2. **三重记忆持久性物理分离**：
   - `Episodic`（情景）：30 天半衰期衰减；
   - `Semantic`（语义）：**永不**因时间久远自动遗忘，只通过 `EVOLVES` 演化标为 `superseded`；
   - `Procedural`（技能）：强制记录 `bound_deps_json` 依赖指纹；依赖变更自动置为 `needs_reverify` 并推送 `skill.invalidated`。
3. **`Surprise + Novelty` 双门控编码**：已知常规重复只递增计数；高 `Surprise`（客观故障/规则字段纠偏）写入 `semantic_units`（一次性数量/金额微调默认不学成规则）；高 `Novelty`（首次成功的新工具链）保留轨迹供夜间固化 Skill。
4. **独立元认知仲裁、`max_probe_hops = 2` 与高精 `skill_match`**：低风险纯规则 0ms 放行；高风险/软规则唤醒独立 Critic；探查最多 `2` 跳，不达标单调升级为 **`Impasse`** 持久化到 `pending_interventions`（按 `caller_id` 隔离防串台）；`skill_match` 必须同时满足 `语义分 >= 0.88 + 对象/动作精确命中 + 100% 必填参数齐备 + 依赖有效` 才推荐上手态。
5. **Policy 单调严格合并原则（Monotonic Restrictiveness）**：三级作用域遵循 `Company > Workspace > Personal`，**下级规则只能追加限制（更严），绝不能放宽或覆盖上级 `Company` 红线**；裁决优先级 **`BLOCK/DENY > REQUIRE_CONFIRM/REQUIRE_FIELD > WARN`**；`rule_expr_json` 强制在入库前经 `datalogic-rs::compileChecked()` 校验，**严禁任何脚本 `eval`**。
6. **RYOW（Read-Your-Own-Writes）同步屏障**：`world_*`、`pending_interventions` 与规则校验**直读 SQLite/PG 真相源**；前台人工入档/修改 `today.md`/静音通过 Projection Outbox 同步刷投影，保证“刚批准即刻搜到”。
7. **本地回环防 CSRF 与能力分级**：禁止无鉴权裸奔监听！所有非 `/v1/health` 接口必须校验 `Authorization: Bearer <token>` 与 `Origin` 白名单；MCP 客户端按 `read_only` / `agent_standard` / `admin` 分配能力令牌，外部 Agent 无权调用 `/redact` 或审批 `world_proposals`。
8. **独立凭据隔离与无 LLM 零阻塞降级**：LLM API Key 仅存 OS Keychain（`keyring`）或 `0600` 独立加密凭据文件（内存用 `zeroize` 清零，**严禁入 SQLite 或 `/v1/export`**）；未配置 Key 或断网时，L1 本体同步、JSONLogic `precheck`、BM25/已有向量检索、`VFS`、`today.md` 和 `observe` **必须 100% 可用**。

---

## 1. 锁死版全 Rust 技术栈与工程结构

### 1.1 精确技术栈选型表（已锁死，禁止擅自替换）

| 层级 | 锁死选型 | 具体职责与架构作用 |
|---|---|---|
| **语言与构建** | **Rust (2024 Edition, stable)** + **Cargo Workspace** | 编译为单一二进制 `cogmem`，零 GC、零 Python/Node 后端依赖；交叉编译目标：`aarch64-apple-darwin`、`x86_64-apple-darwin`、`x86_64-pc-windows-msvc`、`x86_64-unknown-linux-gnu`。 |
| **异步运行时 & HTTP/SSE** | **`tokio`** + **`axum` (0.8)** + **`tower-http`** | 异步任务调度、CancellationToken（前台让路）、REST API、SSE 游标流、Origin/Bearer 中间件。 |
| **MCP 协议层** | **`rmcp`**（官方 Model Context Protocol Rust SDK） | 原生支持 `stdio`（给 CLI/Claude Code）与 Streamable HTTP `/mcp`（给桌面端/远程宿主），`#[tool]` 宏生成强类型 Schema。 |
| **真相源存储（SoT）** | **单机**：**`rusqlite`**（开启 `bundled` + `fts5` + `WAL`）<br>**企业服务端（Feature Flag）**：**`sqlx`**（PostgreSQL 16+） | 零外部 C 库安装负担；通过统一 `TruthStore` trait 隔离本地 SQLite 与服务端 PostgreSQL（RLS）。 |
| **多模图 + 向量 + BM25** | **`hawdb`**（Rust crate 原生嵌入） | 进程内零拷贝直连 Cypher 图、DiskANN/RaBitQ 向量、BM25、CoW 分支与 Fail-closed `ReadBudget`；通过 `ProjectionEngine` trait 保留版本守卫与一键重建。 |
| **安全规则与 Schema 校验** | **`datalogic-rs`** + **`jsonschema`** | 编译型纯 Rust JSONLogic（~10ns/次求值，支持入库 `compileChecked()` 静态校验）+ 标准 JSON Schema 入参校验。 |
| **LLM 编排与结构化抽取** | **`rig-core`** | 统一调用 OpenAI / Anthropic / DeepSeek / Gemini / Ollama，强类型 Extractor（Triage/Policy/EVOLVES/Crystal）与 Tool 调度。 |
| **本地 Embedding & Rerank** | **`fastembed`**（`ort` / `candle`，支持按需下载） | 本地跑多语向量（如 `BGE-M3`、`Qwen3-text`）并内置 **`TextRerank`** 交叉编码重排；模型按需下载至 `~/.cogmem/models/`（**不打进二进制**）。 |
| **纯 Rust 文档解析** | **`calamine`**（`.xlsx/.xls`）、**`pulldown-cmark`**（`.md` AST）、**`zip` + `quick-xml`**（`.docx`） | 按标题树无损切分 `L0/L1/L2` 并保留完整表格；`.pdf` 走 VLM API（经 `rig-core`）或可选外部 Docling HTTP 接口。 |
| **安全、加密、CLI & 监控** | **`keyring`** + **`aes-gcm` + `sha2` + `zeroize`** + **`clap`** + **`tracing` + `opentelemetry`** | OS 钥匙串凭据管理、AES-256-GCM 导出包加密、内存密钥清零、CLI `cogmem`、`/v1/metrics` 与 OpenTelemetry 追踪。 |
| **嵌入式 Web 控制台 UI** | **`packages/ui-kit`**（React 18 + TS + Tailwind + Radix UI）+ **`rust-embed`** | 构建后的纯静态产物通过 `rust-embed` 直接焊进 `cogmem` 二进制，由 `axum` 挂载在 `/ui`；同时可导出供 `fde-x-desktop` 复用。 |

### 1.2 Cargo Workspace 结构与核心 `Cargo.toml` 清单

```text
universal-cognitive-memory/
├── Cargo.toml                          # Workspace 根配置
├── migrations/
│   └── 001_cognitive_memory_core.sql   # SQLite / PG 真相源初始化 DDL
├── crates/
│   ├── cogmem-core/                    # 纯核心引擎（无 HTTP/CLI 依赖，可作为库嵌入）
│   │   ├── src/
│   │   │   ├── config/                 # credentials.rs (keyring+zeroize), model_router.rs (rig-core)
│   │   │   ├── store/                  # actor.rs (单写者序列化), db.rs, projection.rs (hawdb), vfs.rs, backup.rs
│   │   │   ├── embed/                  # embedder.rs (API/fastembed/BM25), doc_parser.rs (calamine/pulldown-cmark)
│   │   │   ├── ontology/               # sync_schema.rs, link_proposer.rs, entity_resolver.rs, policy_compiler.rs, policy_eval.rs (datalogic-rs), affordance.rs, hop_planner.rs
│   │   │   ├── memory/                 # surprise_gate.rs, triage_distill.rs, evolves.rs, retrieval.rs, sleep_worker.rs
│   │   │   └── cognition/              # context_assembler.rs, arbiter.rs, causal_trace.rs
│   │   └── tests/
│   │       └── golden_eval.rs          # 自动化认知与安全黄金评测集
│   ├── cogmem-server/                  # 守护进程（axum + rmcp + rust-embed + runtime.json + SIGTERM 优雅退出）
│   └── cogmem-cli/                     # CLI（clap：start, status, search, fs, ontology, redact, rebuild, export）
├── packages/
│   ├── ui-kit/                         # React 18 + TS + Tailwind + Radix（编译产物 embed 进 server，也可单独引用）
│   └── adapters/                       # 宿主接入脚本与桥接包（fde-x-desktop / claude-code / cursor）
└── scripts/
    └── build-ui-and-bin.sh             # 先 build ui-kit，再 cargo build --release
```

根 `Cargo.toml` 依赖参考（执行初始化时通过 `cargo check` 锁定兼容版本写入 `Cargo.lock`）：

```toml
[workspace]
resolver = "2"
members = ["crates/cogmem-core", "crates/cogmem-server", "crates/cogmem-cli"]

[workspace.package]
edition = "2024"
license = "Apache-2.0"

[workspace.dependencies]
tokio = { version = "1", features = ["full"] }
tokio-util = "0.7"
axum = { version = "0.8", features = ["macros"] }
tower-http = { version = "0.6", features = ["cors", "trace"] }
rmcp = { version = "0.1", features = ["server", "transport-io", "transport-streamable-http-server"] }
hawdb = "*" # 接入时锁定 crates.io / git release 精确 tag
rusqlite = { version = "0.32", features = ["bundled", "fts5"] }
# sqlx = { version = "0.8", features = ["runtime-tokio", "postgres"] } # server-pg feature 按需启用
rig-core = "*"
fastembed = "*"
datalogic-rs = "*"
jsonschema = "*"
calamine = "*"
pulldown-cmark = "0.12"
zip = "2"
quick-xml = "0.37"
keyring = "3"
aes-gcm = "0.10"
sha2 = "0.10"
zeroize = { version = "1", features = ["derive"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
chrono = { version = "0.4", features = ["serde"] }
ulid = "1"
clap = { version = "4", features = ["derive"] }
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "json"] }
opentelemetry = "*"
rust-embed = "8"
thiserror = "2"
anyhow = "1"
```

### 1.3 单写者并发模型与进程发现契约

1. **Single-Writer Actor（消除锁竞争与 `SQLITE_BUSY` / HawDB Lease 冲突）**：
   - `cogmem-core` 内为每个激活的 `workspace_id` 维护一个轻量 **Writer Actor（`tokio::sync::mpsc` 通道 + 专用阻塞线程 `spawn_blocking`）**，独占持有 `rusqlite` 写连接与 `hawdb` 唯一写租约；
   - 所有并发来自多宿主的 `POST /v1/observe`、`digest/batch`、`sleep-worker` 全部排队进入该 Actor 顺序执行，彻底保证 `seq` 原子单调递增和 RYOW 一致性；只读查询走 `HawDB` 并发读事务 / SQLite WAL 只读连接池。
2. **进程发现与优雅退出**：
   - 启动时写入 `~/.cogmem/daemon.pid` 与 `0600` 权限 `~/.cogmem/runtime.json`（`{ "port": 14242, "pid": ..., "auth_token": "...", "version": "...", "started_at": "..." }`）；
   - 监听 `SIGINT` / `SIGTERM`：停止接新请求 → 通知 `sleep-worker` `CancellationToken` 中止 → 刷盘 `HawDB` WAL 并释放目录租约 → 删除 `daemon.pid` 后安全退出。

---

## 2. 核心数据模型（DDL 规范）

```sql
-- ==========================================
-- 0. 空间与跨工作区显式桥接
-- ==========================================
CREATE TABLE IF NOT EXISTS spaces (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  name TEXT NOT NULL,
  shared_context TEXT NOT NULL DEFAULT '',
  is_default INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS memory_bridges (
  id TEXT PRIMARY KEY,
  source_workspace_id TEXT NOT NULL,
  target_workspace_id TEXT NOT NULL,
  scope_filter TEXT NOT NULL DEFAULT 'beliefs_only',
  created_at TEXT NOT NULL,
  UNIQUE(source_workspace_id, target_workspace_id)
);

-- ==========================================
-- 1. 情景不可变事件流（服务端原子 seq + Blob 卸载 + Tombstone）
-- ==========================================
CREATE TABLE IF NOT EXISTS event_traces (
  id TEXT PRIMARY KEY,
  stream_id TEXT NOT NULL,
  seq INTEGER NOT NULL,                 -- 严格由 Writer Actor 单事务原子自增分配
  workspace_id TEXT NOT NULL,
  caller_id TEXT NOT NULL DEFAULT '',   -- 宿主来源标识，如 'fde-x-desktop' | 'claude-code'
  event_type TEXT NOT NULL,             -- 'turn'|'tool_call'|'tool_result'|'human_edit'|'breakdown'|'impasse'|'tombstone'
  actor TEXT NOT NULL,
  tool_chain_sig TEXT NOT NULL DEFAULT '',
  input_json TEXT NOT NULL DEFAULT '{}', -- 已写前脱敏
  expected_outcome TEXT DEFAULT '',
  actual_outcome TEXT DEFAULT '',        -- <=8KB 摘要；超大卸载至 .artifacts/<sha256>
  artifact_sha256 TEXT NOT NULL DEFAULT '',
  surprise_score REAL NOT NULL DEFAULT 0.0,
  novelty_flag INTEGER NOT NULL DEFAULT 0,
  causal_parents_json TEXT NOT NULL DEFAULT '[]',
  redacted INTEGER NOT NULL DEFAULT 0,
  origin_uri TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(stream_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_traces_gate ON event_traces(workspace_id, surprise_score, novelty_flag, created_at);

-- ==========================================
-- 2. 语义记忆与知识结晶表（Tulving 语义持久层）
-- ==========================================
CREATE TABLE IF NOT EXISTS semantic_units (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  space_id TEXT NOT NULL DEFAULT 'default',
  scope_tier TEXT NOT NULL DEFAULT 'workspace', -- 'company' | 'workspace' | 'personal'
  unit_type TEXT NOT NULL,              -- 'fact'|'preference'|'decision'|'plan'|'learning'|'event'|'context'|'crystal'
  gist TEXT NOT NULL,
  delta TEXT NOT NULL DEFAULT '',
  labels_json TEXT NOT NULL DEFAULT '[]',
  metadata_json TEXT NOT NULL DEFAULT '{}',
  importance REAL NOT NULL DEFAULT 0.5,
  confidence REAL NOT NULL DEFAULT 0.5,
  decay_score REAL NOT NULL DEFAULT 1.0,
  access_count INTEGER NOT NULL DEFAULT 0,
  muted INTEGER NOT NULL DEFAULT 0,
  last_accessed_at TEXT NOT NULL,
  event_time TEXT,
  event_precision TEXT,
  lifecycle_state TEXT NOT NULL DEFAULT 'draft', -- 'draft'|'active'|'superseded'|'archived'|'removed'
  superseded_by TEXT,
  trust_tier TEXT NOT NULL DEFAULT 'verified_memory', -- 'trusted_policy'|'verified_memory'|'untrusted_corpus'
  origin_uri TEXT NOT NULL,
  content_sha256 TEXT NOT NULL,
  embedding_model_id TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sem_active ON semantic_units(workspace_id, space_id, scope_tier, lifecycle_state, muted);

-- ==========================================
-- 3. 语义演化、结晶、血缘与本体锚定边
-- ==========================================
CREATE TABLE IF NOT EXISTS cognitive_edges (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  from_id TEXT NOT NULL,
  to_id TEXT NOT NULL,
  edge_family TEXT NOT NULL,            -- 'evolves' | 'crystal' | 'lineage' | 'ontology_anchor'
  edge_kind TEXT NOT NULL,              -- 'replaces'|'enriches'|'confirms'|'challenges'|'crystallized_from'|'data_flow'|'affordance_enable'|'trust_taint'|'advises_action'|'advises_object'
  confidence REAL NOT NULL DEFAULT 0.8,
  reason TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_edges_from_to ON cognitive_edges(workspace_id, from_id, to_id);

-- ==========================================
-- 4. 程序性技能目录（推荐配方 + 依赖失效追踪；执行权归宿主）
-- ==========================================
CREATE TABLE IF NOT EXISTS procedural_skills (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  name TEXT NOT NULL,
  trigger_description TEXT NOT NULL,
  target_object_id TEXT NOT NULL DEFAULT '',
  target_action_id TEXT NOT NULL DEFAULT '',
  tool_chain_sig TEXT NOT NULL DEFAULT '',
  skill_markdown TEXT NOT NULL,
  recipe_kind TEXT NOT NULL,            -- 'deterministic_steps' | 'prompt_playbook'
  steps_json TEXT,
  bound_deps_json TEXT NOT NULL DEFAULT '[]',
  source_trace_ids_json TEXT NOT NULL DEFAULT '[]',
  state TEXT NOT NULL DEFAULT 'draft',  -- 'draft' | 'verified' | 'needs_reverify' | 'deprecated'
  success_count INTEGER NOT NULL DEFAULT 0,
  failure_count INTEGER NOT NULL DEFAULT 0,
  version INTEGER NOT NULL DEFAULT 1,
  updated_at TEXT NOT NULL
);

-- ==========================================
-- 5. 世界本体（Schema 级）+ 实例级实体消歧（Instance 级）
-- ==========================================
CREATE TABLE IF NOT EXISTS world_objects (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  scope_tier TEXT NOT NULL DEFAULT 'workspace',
  system_id TEXT NOT NULL,
  account_fingerprint TEXT NOT NULL DEFAULT '',
  name TEXT NOT NULL,
  display_name TEXT NOT NULL,
  aliases_json TEXT NOT NULL DEFAULT '[]',
  primary_key TEXT NOT NULL,
  fields_json TEXT NOT NULL,
  schema_version INTEGER NOT NULL DEFAULT 1,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS world_links (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  from_object_id TEXT NOT NULL,
  to_object_id TEXT NOT NULL,
  relation TEXT NOT NULL,
  from_field TEXT NOT NULL,
  to_field TEXT NOT NULL,
  cardinality TEXT NOT NULL DEFAULT '1:N',
  origin TEXT NOT NULL DEFAULT 'schema',
  status TEXT NOT NULL DEFAULT 'active'
);

CREATE TABLE IF NOT EXISTS canonical_entities (
  id TEXT PRIMARY KEY,                  -- 'ent_<ulid>'
  workspace_id TEXT NOT NULL,
  object_type TEXT NOT NULL,
  canonical_name TEXT NOT NULL,
  aliases_json TEXT NOT NULL DEFAULT '[]',
  match_keys_json TEXT NOT NULL DEFAULT '{}', -- 如 {"tax_id":"914403..."}
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS entity_xref (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  canonical_entity_id TEXT NOT NULL,
  system_id TEXT NOT NULL,
  object_id TEXT NOT NULL,
  external_pk TEXT NOT NULL,
  confidence REAL NOT NULL DEFAULT 1.0,
  verified INTEGER NOT NULL DEFAULT 0,
  UNIQUE(workspace_id, system_id, object_id, external_pk)
);
CREATE INDEX IF NOT EXISTS idx_xref_canon ON entity_xref(workspace_id, canonical_entity_id);

CREATE TABLE IF NOT EXISTS world_actions (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  object_id TEXT NOT NULL,
  action_name TEXT NOT NULL,
  risk_level TEXT NOT NULL,             -- 'low' | 'medium' | 'high' | 'critical'
  requires_confirmation INTEGER NOT NULL DEFAULT 1,
  input_schema_json TEXT NOT NULL,
  rule_fields_json TEXT NOT NULL DEFAULT '[]',
  preconditions_json TEXT NOT NULL DEFAULT '[]',
  hateoas_hint TEXT NOT NULL DEFAULT '',
  action_version INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS world_policies (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  scope_tier TEXT NOT NULL DEFAULT 'company', -- 'company' > 'workspace' > 'personal'（下级只收紧不放宽）
  effect TEXT NOT NULL DEFAULT 'require', -- 'deny' | 'require' | 'warn'
  title TEXT NOT NULL,
  rule_text TEXT NOT NULL,
  rule_expr_json TEXT,                  -- datalogic-rs::compileChecked() 验证过的 JSONLogic
  target_object_id TEXT,
  target_action_id TEXT,
  doc_uri TEXT NOT NULL,
  effective_from TEXT,
  effective_to TEXT,
  supersedes_id TEXT,
  policy_version INTEGER NOT NULL DEFAULT 1,
  lifecycle_state TEXT NOT NULL DEFAULT 'draft',
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS world_proposals (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  proposal_kind TEXT NOT NULL,          -- 'alias' | 'link' | 'entity_merge' | 'policy' | 'precondition' | 'auto_rule_from_impasse'
  target_id TEXT NOT NULL DEFAULT '',
  payload_json TEXT NOT NULL,
  reason TEXT NOT NULL DEFAULT '',
  origin_uri TEXT NOT NULL DEFAULT '',
  confidence REAL NOT NULL DEFAULT 0.5,
  status TEXT NOT NULL DEFAULT 'pending',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

-- ==========================================
-- 6. 持久化中断（按 caller_id 隔离）、分节工作记忆与评测
-- ==========================================
CREATE TABLE IF NOT EXISTS pending_interventions (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  caller_id TEXT NOT NULL DEFAULT '',
  session_id TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL,                   -- 'impasse' | 'precheck_advisory'
  mode TEXT NOT NULL DEFAULT 'breakdown',
  payload_json TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending', -- 'pending' | 'resolved' | 'expired' | 'cancelled'
  idempotency_key TEXT NOT NULL DEFAULT '',
  revision INTEGER NOT NULL DEFAULT 1,
  expires_at TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_pending_caller ON pending_interventions(workspace_id, caller_id, session_id, status);

CREATE TABLE IF NOT EXISTS working_memory (
  workspace_id TEXT NOT NULL,
  space_id TEXT NOT NULL DEFAULT 'default',
  human_pinned_md TEXT NOT NULL DEFAULT '', -- 人类专属（<=800字）
  ai_brief_md TEXT NOT NULL DEFAULT '',     -- 后台晨报专属
  active_goals_json TEXT NOT NULL DEFAULT '[]',
  unresolved_conflicts_json TEXT NOT NULL DEFAULT '[]',
  revision INTEGER NOT NULL DEFAULT 1,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (workspace_id, space_id)
);

CREATE TABLE IF NOT EXISTS eval_runs (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  eval_kind TEXT NOT NULL,
  target_id TEXT NOT NULL DEFAULT '',
  passed INTEGER NOT NULL,
  score REAL NOT NULL DEFAULT 0.0,
  metrics_json TEXT NOT NULL DEFAULT '{}',
  details_json TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL
);
```

---

## 3. 核心 Rust 引擎模块开发规范

### 3.1 凭据、模型路由与降级底座（`config/`, `store/`, `embed/`）

1. **凭据与双模型路由（`keyring` + `zeroize` + `rig-core`）**：LLM API Key 仅存 OS 钥匙串或 `0600` `~/.cogmem/credentials.json`，内存结构体派生 `ZeroizeOnDrop`。通过 `rig-core` 配置双路由：`reflex_model`（轻量快模型）与 `synthesis_model`（强模型）。**无 Key 或断网时（Zero-LLM 模式）**：L1 本体同步、`datalogic-rs` `precheck`、BM25/已有向量检索、`VFS`、`today.md` 和 `observe` 100% 正常工作，LLM 蒸馏安全入队等待。
2. **Embedding 三级降级 & 纯 Rust 文档解析**：
   - Embedding：API `/embeddings` → `fastembed` 本地按需懒下载量化模型（支持 BGE-M3 / Qwen3，不进基础二进制）→ 零模型 BM25 降级；
   - 文档解析：`pulldown-cmark`（`.md` 标题树）、`calamine`（`.xlsx`）、`zip + quick-xml`（`.docx`）；`.pdf` 通过 `rig-core` 调 VLM API 或可选远端 Docling HTTP。
3. **Trace 原子写、RYOW 与级联擦除**：Writer Actor 单事务分配 `seq`、写前脱敏、`>8KB` 卸载；前台变更通过 Projection Outbox 同步刷新 `HawDB`（RYOW 屏障）；`redact_stream()` 先预览衍生 `semantic_units` / `Crystal` 影响，确认后同步级联擦除并刷新投影。
4. **`Cognitive VFS`**：`vfs.rs` 投影 `/working/today.md`、`/world/...`、`/entities/...`、`/beliefs/...`、`/skills/...`、`/traces/...`，严格受 `HawDB ReadBudget <= 24KB`（及 `fs_cat` `lines <= 200`）保护。

### 3.2 本体同步、实例消歧与单调规则合并（`ontology/`）

1. **L1–L3 本体自动生成**：连接器 `describe` / OpenAPI / App Spec 同步 `world_objects/links/actions`；`rig-core` 驱动 `link_proposer` 与 `policy_compiler` 生成别名、跨系统 `Link` 与 `Policy` 草稿；运行时 `onto_propose` 与纠偏事件持续反哺。
2. **实例级实体消歧（`entity_resolver.rs`）**：确定性唯一键（`tax_id`/`email`/`phone`）自动合入 `canonical_entities` + `entity_xref (verified=1)`；仅名称相似时写入 `world_proposals (kind='entity_merge')`；`hop_planner` 跨系统查询前先经 `entity_xref` 翻译外部主键。
3. **单调严格规则合并（`policy_eval.rs`）**：
   - 入库前调用 `datalogic_rs::compileChecked()` 验证语法；
   - 合并 `Company > Workspace > Personal` 时严格保证**下级只能收紧、绝不能放宽 `Company` 红线**，冲突裁决 **`deny > require > warn`**；`policy_compiler` 检测到下级放宽上级阈值时直接标红拒绝。

### 3.3 `ContextPack 2.0`、`Precheck` 仲裁与高精 `skill_match`（`cognition/`）

1. **`ContextPack 2.0`**：确定性定轨 + `world_policies` 100% 全量注入 + 混合检索（`HawDB` DiskANN + BM25 + 图锚点 + `fastembed` `TextRerank` 重排，过滤 `muted=1` 与 `superseded`）+ `match_reason` 归因标签 + 三档围栏。
2. **`Precheck` 仲裁与防死循环**：
   - `risk_level === 'low'` 且硬规则全过 → 0 LLM Critic；否则计算 `0.40*det + 0.30*grounding + 0.20*policy + 0.10*(1-conflict)`；
   - `probe_hops` 上限 `2`，耗尽仍 `< 0.85` 或有 `challenges` 冲突则按 `(workspace_id, caller_id, session_id)` 持久化 `Impasse` 到 `pending_interventions`。
3. **`skill_match` 严门槛防误触**：同时满足 **`语义分 >= 0.88` + `target_object_id/action_id` 精确匹配 + 100% 必填参数齐备 + `bound_deps_json` 版本全有效**，才返回 `mode: 'ready_to_hand'`；否则返回 `mode: 'breakdown'`。

### 3.4 双门控记忆与睡眠巩固（`memory/`）

* `Surprise + Novelty` 双门控防止冷启动新流程被过滤；
* `sleep_worker` 监听 `tokio_util::sync::CancellationToken`，前台会话 `running` 时立即让路并受日预算熔断；只更新 `ai_brief_md`（不动 `human_pinned_md`）；用真实录像输入在 **Dry-run 沙箱**回放通过并写入 `eval_runs` 才将 Skill 晋升 `verified`；
* `causal_trace` 仅沿 `lineage` 边做运行时污点/依赖切片（表格数据定量因果另接可选 `DoWhy` 工具）。

---

## 4. 标准化安全接口契约（`axum` + `rmcp` + Capability Scopes）

### 4.1 鉴权与能力分级

* 守护进程默认仅绑 `127.0.0.1`（动态端口写入 `~/.cogmem/runtime.json`），所有非 `/v1/health` 接口必须校验 `Authorization: Bearer <token>` 与白名单 `Origin`（`tower-http` 中间件拦截 localhost CSRF / DNS Rebinding）。
* 三档能力令牌：
  - `read_only`：`search`、`context-pack`、`fs_*`、`world_inspect`；
  - `agent_standard`（外部 MCP 默认）：`read_only` + `observe` + `precheck` + `memory_propose` + `onto_propose`；
  - `admin`（宿主机主界面/CLI 本人）：全部 + `digest/batch` + `redact/commit` + `export` + `restore` + `working-memory PUT`。

### 4.2 MCP Tools（`rmcp`）/ REST API（`axum`）/ 可观测性

* **MCP Tools**：`memory_search`、`memory_propose`、`onto_inspect`（含 `entity_xref`）、`onto_propose`、`precheck_action`、`skill_match`、`fs_ls` / `fs_cat` / `fs_grep` / `fs_recall`。
* **REST API**：
  - `POST /v1/ontology/sync`、`POST /v1/ingest/document`、`POST /v1/observe`（带 `workspace_id` + `caller_id`，服务端 Writer Actor 原子分配 `seq`）；
  - `POST /v1/context-pack`、`POST /v1/precheck`、`GET /v1/cognition/pending?workspace_id=&caller_id=&session_id=`、`POST /v1/cognition/interventions/:id/resolve`（`idempotency_key` + `409`）；
  - `GET/PUT /v1/working-memory`（`expected_revision`）、`GET /v1/digest`、`POST /v1/digest/batch`、`POST /v1/memories/:id/mute`；
  - `POST /v1/redact/preview|commit`、`POST /v1/rebuild`、`GET /v1/export`（`aes-gcm` 加密 OKF）、`POST /v1/restore`、`GET/POST/DELETE /v1/bridges`；
  - **可观测与内置 UI**：`GET /v1/health`、`GET /v1/metrics`（`tracing` 指标：`precheck_p95_ms`、`search_fast_p95_ms`、`surprise_pass_rate`、`impasse_rate`、`daily_token_spent`）、`GET /ui/*`（`rust-embed` 挂载控制台）。
* **SSE 事件（按 `(workspace_id, caller_id)` 过滤，支持 `since` 回放）**：`cognition.mode`、`cognition.intervention`、`cognition.digest_ready`、`skill.invalidated`、`projection.rebuild_progress`。

---

## 5. 前端 UI-Kit 与宿主接入规范（含 `fde-x-desktop` 接入蓝图）

### 5.1 六大前端模块（内置于 `/ui` 并可作为包导出）

1. **`ContextChips`**：显示归因标签、`[TRUSTED_POLICY]` 锁定不可剔除、提供 `本轮跳过` 与 `不再召回 (/mute)`。
2. **`ImpasseCard`**：从 `/cognition/pending` 断点恢复、支持 `picks` 点选与 `[ ] 以后同类照此处理`。
3. **`ActionAdvicesBanner`**：嵌入宿主确认抽屉顶部，显示制度引文 + 经验提示 + **仅修改 `rule_fields_json` 类字段才提示记住改法** + **禁裸 `Enter` 与输入法合成态误提交**。
4. **`DigestReviewPanel`**：四合一批量审阅（入档 / 矛盾三选一 / 别名・Link・实体合并・Policy 提案 / 低风险清理，带 `idempotency_key` 与 `409` 刷新）。
5. **`ExtendedMindWorkspace`**：分节 `today.md`（人工置顶区 AI 禁改）+ `fs_cat` 200行分页浏览器（禁 raw HTML 防 XSS）。
6. **`SkillAndWorldPanel` & `CognitiveSettings`**：展示 `world_*`、实例消歧合并、Skill 依赖失效与 Dry-run 测试、LLM/Embedding 降级状态、级联擦除预览、Rebuild 与 OKF 备份恢复。

### 5.2 接入 `fde-x-desktop` 的极简适配器（零修改 `/dsh-app/` iframe）

* **`fde-x-desktop` 保留自己的**：`runtime/plan/`（工作流）、`dsh-lan-assist`（过账闸门）、`/dsh-app/` iframe、SQLite `001–021` 事务表。
* **替换与挂载**：删掉 1.8GB `dsh-semantic-os` 与 `semantic-http.ts`，将静态编译后的 `cogmem` 单二进制随 Electron `resources/` 分发；启动时读取 `~/.cogmem/runtime.json` 拿端口与 `auth_token`；`fde-x-dsh-bridge` 挂载 `cogmem` 的 `agent_standard` MCP；`AI.tsx` 外层状态条监听 `cognition.mode`/`pending`；`BusinessConnectors.tsx` 调 `/v1/ontology/sync`；`BizPreviewDrawer.tsx` 调 `/v1/precheck` 与 `/v1/observe`；`Memory.tsx` / `SemanticSettings.tsx` 直接 iframe/组件挂载 `http://127.0.0.1:<port>/ui` 或 `ui-kit`。

---

## 6. 四阶段 Rust 开发路线与黄金验收门禁（严格串行）

* **Phase 1（Cargo Workspace + 安全底座 + `rusqlite`/`hawdb` + `VFS` + 分节 `today.md`）**：
  * **验收**：`cargo build --release` 产出 `< 50MB` 二进制，冷启动 `< 500ms`；无 Bearer Token 或非法 `Origin` 返回 `401/403`；`agent_standard` 令牌调 `/redact/commit` 返回 `403`；多并发 `observe` 原子 `seq` 零冲突；>8KB 卸载 + 一键 `rebuild` 100% 恢复；`today.md` 分节不互冲；级联 `redact` 清理衍生记忆且 `VFS` 禁 raw HTML；Zero-LLM 模式正常运行。
* **Phase 2（三层本体 + 实例消歧 + `datalogic-rs` 单调校验 + `precheck` + `Impasse`）**：
  * **验收**：CRM `crm_881` 与 ERP `erp_204` 经 `entity_xref` 消歧后多跳查询 100% 连通；下级 `Workspace` 试图放宽 `Company` 红线被 `PolicyCompiler` 拦截且 `deny` 压过 `require`；`rule_expr_json` 恶意表达式被 `compileChecked()` 拒绝；`probe_hops=2` 熔断进 `Impasse` 且按 `caller_id` 隔离不串台；`cargo test` 黄金测试全绿。
* **Phase 3（`Novelty+Surprise` 双门控 + `fastembed` 重排 + RYOW + 睡眠巩固）**：
  * **验收**：批准一条 `Policy` 后 50ms 内检索立刻生效（RYOW）；缺省参数请求被 `skill_match` 拒绝走 `Ready-to-hand`；新 4 步工具链 3 次成功后经夜间录像 Dry-run 沙箱回放晋升 `verified`；重复已知操作零新增记忆；`ContextChips` 静音生效；90 天 `Company` 红线与 Skill 100% 召回。
* **Phase 4（`causal_trace` + `rust-embed` UI + `fde-x-desktop`/CLI 联合压测）**：
  * **验收**：多步污点注入轨迹被 `causal_trace` 精确定位；挂起 `cogmem` 后宿主 `before_prompt` 在超时内降级至 `today.md`；`/v1/metrics` 指标准确；`fde-x-desktop` 接入后不触碰 `/dsh-app/` iframe DOM，Mac/Win 交叉打包通过。

---

## 7. 反过度工程边界（明确不做）

* **不**在底座内直接写外部业务系统 API，也不在底座内实现通用工作流定时器。
* **不**在无鉴权与 Origin 校验的情况下监听本地端口，也不对外部 MCP 暴露 `admin` 级擦除接口。
* **不**允许下级作用域规则放宽 `Company` 级红线，也不用任何脚本 `eval` 求值。
* **不**把大模型权重或数百 MB Embedding 模型硬打包进基础 Rust 二进制（模型一律按需懒下载）。
* **不**在夜间睡眠任务中对外部真实系统发 live write 回归测试，也**不**把 `DoWhy/EconML` 强套在单次会话文本日志上。