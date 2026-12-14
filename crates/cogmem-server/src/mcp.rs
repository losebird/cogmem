//! MCP Server（SPEC §4.2 MCP Tools、§5.2 宿主桥接）。
//!
//! stdio 模式（`cogmem mcp`）：宿主（fde-x-dsh-bridge / Claude Code / Cursor）
//! 以子进程方式挂载。**能力面恒为 `agent_standard`**——只读查询 + observe/
//! propose/precheck/skill-match；admin 级治理动作（redact/export/mute/approve/
//! ingest/sleep）一律不暴露（SPEC §0.2 铁律 7：外部 MCP 不得拿到 admin）。
//!
//! 工具返回统一信封 `{ok: true, ...} | {ok: false, error}`。DB 访问经
//! `spawn_blocking` + Writer Actor（单写者/RYOW 铁律不变）。
//!
//! 架构边界（2026-12-14 定档，非待修缺陷）：stdio 模式进程内直开 Engine
//! （本进程自持写者 Actor，与 daemon 共享同一库文件，跨进程并发由 SQLite
//! WAL + 文件锁承担）。因此工具描述/指令文本由**会话启动时的二进制**提供
//! ——daemon 换装后，已在线的 MCP 会话不自动升级，新契约自宿主重启 MCP
//! （或新会话）起生效。Streamable HTTP 模式（`/mcp`）与 daemon 同进程，
//! 无此边界。

use cogmem_core::cognition::arbiter::{
    PrecheckRequest, SkillMatchRequest, precheck, skill_match,
    skill_match_with_query_embedding,
};
use cogmem_core::cognition::context_assembler::{Intent, assemble_with_query_embedding};
use cogmem_core::error::CogMemError;
use cogmem_core::ontology::policy_compiler::{PolicyInput, propose_policy};
use cogmem_core::ontology::proposal::insert_proposal;
use cogmem_core::store::{backup, vfs};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, ServiceExt as _, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

/// 工具统一失败信封。
fn fail<E: std::fmt::Display>(e: E) -> Value {
    json!({ "ok": false, "error": e.to_string() })
}

/// spawn_blocking 结果收敛为信封（JSON 字符串；工具返回面统一 String）。
async fn envelope(fut: tokio::task::JoinHandle<Result<Value, CogMemError>>) -> String {
    match fut.await {
        Ok(Ok(v)) => v.to_string(),
        Ok(Err(e)) => fail(e).to_string(),
        Err(j) => fail(format!("task join failed: {j}")).to_string(),
    }
}

#[derive(Clone)]
pub struct CogmemMcp {
    state: AppState,
    tool_router: ToolRouter<Self>,
}

/// Streamable HTTP 传输上的 MCP 服务类型（issue #8）。
pub type McpHttpService =
    rmcp::transport::streamable_http_server::StreamableHttpService<
        CogmemMcp,
        rmcp::transport::streamable_http_server::session::local::LocalSessionManager,
    >;

impl CogmemMcp {
    pub fn new(state: AppState) -> Self {
        Self {
            state,
            tool_router: Self::tool_router(),
        }
    }

    /// stdio 服务循环（`cogmem mcp` 入口；进程生命周期 = MCP 会话）。
    pub async fn serve_stdio(state: AppState) -> anyhow::Result<()> {
        let server = CogmemMcp::new(state).serve(rmcp::transport::stdio()).await?;
        server.waiting().await?;
        Ok(())
    }

    /// Streamable HTTP MCP 服务（issue #8，SPEC §1.1：桌面端/远程宿主挂载）。
    /// 与 stdio 同一 11 工具、同一 agent_standard 能力面；HTTP 层鉴权由
    /// require_auth 承担（/mcp → AgentStandard，read_only 被档位门拒绝）。
    /// 默认配置只认 loopback Host（rmcp 内建 DNS-rebinding 防护）。
    pub fn http_service(state: AppState) -> McpHttpService {
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService,
            session::local::LocalSessionManager,
        };
        StreamableHttpService::new(
            move || Ok(CogmemMcp::new(state.clone())),
            std::sync::Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default(),
        )
    }

    fn ws(&self, requested: Option<String>) -> String {
        requested.unwrap_or_else(|| self.state.default_workspace())
    }
}

// #[tool_handler] 生成 list_tools/call_tool/get_tool（经 Self::tool_router()）；
// 自带 get_info 时宏不再生成。
#[tool_handler]
impl ServerHandler for CogmemMcp {
    fn get_info(&self) -> ServerConfig {
        // 写侧契约（2026-12-13 根因修复）：指令面此前只读不写——agent 学到的
        // 项目教训会被宿主私有记忆机制接走，底座只剩查询。机制（memory_propose）
        // 一直在，缺的是"何时用"的触发契约；这段文本是产品对 agent 说话的唯一
        // 通道，必须把写触发立起来。
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("CogMem 认知记忆底座（agent_standard 能力面：检索/提案/预检/技能匹配/VFS）。写契约：查询记忆一律用 memory_search；用户明确要求记住某事、或你沉淀出值得长期保留的项目坑/经验/决策时，用 memory_propose 写入本底座（落为 draft 进批审队列，写返回即可检索）——不要只写进宿主私有记忆。")
    }
}

// ── 参数结构（JsonSchema 由 #[tool_router] 生成给宿主） ────────────────

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchParams {
    #[schemars(description = "查询词（BM25；FTS5 unicode61 不做 CJK 分词，请用完整词元）")]
    pub query: String,
    #[schemars(description = "工作区，缺省 default")]
    pub workspace_id: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProposeMemoryParams {
    #[schemars(description = "建议记忆内容（gist）")]
    pub gist: String,
    pub workspace_id: Option<String>,
    #[schemars(description = "来源标识（如 turn://stream/7）")]
    pub origin_uri: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct InspectParamsMcp {
    pub workspace_id: Option<String>,
    pub system_id: Option<String>,
    pub object_id: Option<String>,
    pub entity_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OntoProposeParams {
    #[schemars(description = "alias | link | entity_merge | policy | precondition")]
    pub kind: String,
    pub payload: Value,
    #[schemars(description = "提案理由")]
    pub reason: String,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PrecheckParams {
    pub workspace_id: Option<String>,
    #[schemars(description = "宿主来源标识（Impasse 按 caller 隔离）")]
    pub caller_id: String,
    #[schemars(default)]
    pub session_id: Option<String>,
    pub object_id: Option<String>,
    pub action_id: Option<String>,
    #[schemars(description = "动作参数")]
    pub params: Value,
    #[schemars(description = "low | medium | high | critical")]
    pub risk_level: Option<String>,
    pub probe_system: Option<String>,
    pub probe_pk: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SkillMatchParams {
    pub query: String,
    pub workspace_id: Option<String>,
    pub object_id: Option<String>,
    pub action_id: Option<String>,
    pub params: Value,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FsPathParams {
    #[schemars(description = "VFS 路径，如 /working/today.md、/beliefs、/traces")]
    pub path: Option<String>,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FsCatParams {
    pub path: String,
    #[schemars(description = "行数上限（<=200）")]
    pub lines: Option<usize>,
    #[schemars(description = "分页起始行（0 基，C20）")]
    #[serde(default)]
    pub offset: Option<usize>,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FsGrepParams {
    pub q: String,
    pub prefix: Option<String>,
    pub workspace_id: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FsRecallParams {
    #[schemars(description = "召回查询词")]
    pub query: Option<String>,
    pub workspace_id: Option<String>,
}

// ── 工具面（SPEC §4.2 十件套） ─────────────────────────────────────────

#[tool_router]
impl CogmemMcp {
    #[tool(description = "记忆检索（毫秒级 BM25；含待审 draft，hits 带 lifecycle/trust_tier 标记，untrusted_corpus 为外部摄取语料。查询记忆一律用本工具，禁止直查 SQLite 数据库）")]
    async fn memory_search(&self, Parameters(p): Parameters<SearchParams>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        // A2 向量档（fail-soft）：未配置/失败 → None = 纯 BM25
        let qvec = crate::embed_api::query_embedding(&self.state, &p.query).await;
        let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
            let conn = engine.read_conn()?;
            let hits =
                backup::search_with_query_embedding(&conn, &ws, &p.query, p.limit, qvec.as_ref())?;
            Ok(json!({ "ok": true, "hits": hits }))
        });
        envelope(fut).await
    }

    #[tool(description = "建议一条记忆——用户明确要求记住某事、或你沉淀出值得长期保留的项目坑/经验/决策时用（落为 draft，进批审摘要队列；agent 无直接生效权。写返回即检索可见，带 draft 标记）")]
    async fn memory_propose(&self, Parameters(p): Parameters<ProposeMemoryParams>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        let origin = p.origin_uri.unwrap_or_else(|| "mcp://agent".into());
        let fut = tokio::task::spawn_blocking(move || {
            // 经写者 Actor + 投影 outbox（RYOW）：draft 立即进入检索索引
            let id = engine.writer().propose_memory(&ws, &p.gist, &origin)?;
            Ok(json!({ "ok": true, "unit_id": id, "state": "draft" }))
        });
        envelope(fut).await
    }

    #[tool(description = "本体检视（objects/links/actions/policies/entities + 待审提案）")]
    async fn onto_inspect(&self, Parameters(p): Parameters<InspectParamsMcp>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
            let conn = engine.read_conn()?;
            let params = cogmem_core::ontology::inspect::InspectParams {
                workspace_id: ws,
                system_id: p.system_id,
                object_id: p.object_id,
                entity_id: p.entity_id,
            };
            let mut v = cogmem_core::ontology::inspect::inspect(&conn, &params)?;
            v["pending_proposal_list"] =
                serde_json::to_value(cogmem_core::ontology::proposal::list_proposals(
                    &conn, &params.workspace_id,
                )?)?;
            let mut out = json!({ "ok": true });
            out["data"] = v;
            Ok(out)
        });
        envelope(fut).await
    }

    #[tool(description = "提交本体提案（policy 类走 compileChecked 校验；批准权在 admin/人工）")]
    async fn onto_propose(&self, Parameters(p): Parameters<OntoProposeParams>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        let fut = tokio::task::spawn_blocking(move || {
            engine
                .writer()
                .write_json(move |conn| -> Result<Value, CogMemError> {
                    let pid = if p.kind == "policy" {
                        let input: PolicyInput = serde_json::from_value(p.payload)
                            .map_err(|e| CogMemError::Invalid(format!("invalid policy payload: {e}")))?;
                        propose_policy(conn, &ws, &input, &p.reason)?
                    } else {
                        insert_proposal(conn, &ws, &p.kind, "", &p.payload, &p.reason, "mcp://agent", 0.5)?
                    };
                    Ok(json!({ "ok": true, "proposal_id": pid, "kind": p.kind }))
                })
        });
        envelope(fut).await
    }

    #[tool(description = "动作预检（制度裁决 + 置信度仲裁；probe_hops≤2，僵局持久化并按 caller 隔离）")]
    async fn precheck_action(&self, Parameters(p): Parameters<PrecheckParams>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        let req = PrecheckRequest {
            workspace_id: ws,
            caller_id: p.caller_id,
            session_id: p.session_id.unwrap_or_default(),
            object_id: p.object_id,
            action_id: p.action_id,
            params: p.params,
            risk_level: p.risk_level.unwrap_or_else(|| "medium".into()),
            probe_system: p.probe_system,
            probe_pk: p.probe_pk,
        };
        let fut = tokio::task::spawn_blocking(move || {
            engine
                .writer()
                .write_json(move |conn| -> Result<Value, CogMemError> {
                    let resp = precheck(conn, &req)?;
                    let mut v = serde_json::to_value(&resp)?;
                    v["ok"] = json!(true);
                    Ok(v)
                })
        });
        envelope(fut).await
    }

    #[tool(description = "技能匹配严门槛（语义≥0.88 + 目标精确 + 100% 必填参数 + 依赖有效 → ready_to_hand）")]
    async fn skill_match(&self, Parameters(p): Parameters<SkillMatchParams>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        let req = SkillMatchRequest {
            workspace_id: ws.clone(),
            query: p.query.clone(),
            object_id: p.object_id,
            action_id: p.action_id,
            params: p.params,
        };
        // C4 向量路径（fail-soft：无 embeddings 服务 → Dice 原口径）
        let qemb = crate::embed_api::query_embedding(&self.state, &req.query).await;
        crate::embed_api::ensure_skill_trigger_embeddings(&self.state, &ws).await;
        let qvec = qemb.map(|q| q.vec);
        let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
            let conn = engine.read_conn()?;
            let resp = skill_match_with_query_embedding(&conn, &req, qvec.as_deref())?;
            let mut v = serde_json::to_value(&resp)?;
            v["ok"] = json!(true);
            Ok(v)
        });
        envelope(fut).await
    }

    #[tool(description = "认知上下文组装（制度 100% 注入 + 记忆命中 + 实体锚点 + 围栏）")]
    async fn context_pack(&self, Parameters(p): Parameters<FsRecallParams>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        // A2 向量档（fail-soft）：与 REST context-pack 同一查询向量口径
        let qvec = match p.query.as_deref() {
            Some(qt) if !qt.trim().is_empty() => {
                crate::embed_api::query_embedding(&self.state, qt).await
            }
            _ => None,
        };
        let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
            let conn = engine.read_conn()?;
            let pack = assemble_with_query_embedding(
                &conn,
                &Intent {
                    workspace_id: ws,
                    query: p.query,
                    ..Default::default()
                },
                qvec.as_ref(),
            )?;
            let mut v = serde_json::to_value(&pack)?;
            v["ok"] = json!(true);
            Ok(v)
        });
        envelope(fut).await
    }

    #[tool(description = "VFS 目录浏览（/working /beliefs /skills /world /traces）")]
    async fn fs_ls(&self, Parameters(p): Parameters<FsPathParams>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        let path = p.path.unwrap_or_else(|| "/".into());
        let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
            let conn = engine.read_conn()?;
            let entries = vfs::ls(&conn, &ws, &path)?;
            Ok(json!({ "ok": true, "path": path, "entries": entries }))
        });
        envelope(fut).await
    }

    #[tool(description = "VFS 读文件（today.md/beliefs/traces；HTML 转义、行数≤200）")]
    async fn fs_cat(&self, Parameters(p): Parameters<FsCatParams>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
            let conn = engine.read_conn()?;
            let text = vfs::cat_page(&conn, &ws, &p.path, p.lines, p.offset, engine.artifacts_dir())?;
            Ok(json!({ "ok": true, "path": p.path, "content": text }))
        });
        envelope(fut).await
    }

    #[tool(description = "VFS 内容搜索（跨 beliefs/skills/world 前缀过滤）")]
    async fn fs_grep(&self, Parameters(p): Parameters<FsGrepParams>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        let prefix = p.prefix.unwrap_or_default();
        let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
            let conn = engine.read_conn()?;
            let hits = vfs::grep(&conn, &ws, &p.q, &prefix, p.limit, engine.artifacts_dir())?;
            Ok(json!({ "ok": true, "hits": hits }))
        });
        envelope(fut).await
    }

    #[tool(description = "今日工作记忆召回（before_prompt 语义：today.md 全文）")]
    async fn fs_recall(&self, Parameters(p): Parameters<FsRecallParams>) -> String {
        let engine = self.state.engine.clone();
        let ws = self.ws(p.workspace_id);
        let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
            let conn = engine.read_conn()?;
            let text = vfs::cat(&conn, &ws, "/working/today.md", None, engine.artifacts_dir())?;
            Ok(json!({ "ok": true, "path": "/working/today.md", "content": text }))
        });
        envelope(fut).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> (AppState, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("cogmem-mcp-test-{}", ulid::Ulid::new()));
        let engine = cogmem_core::store::db::Engine::open(&dir).expect("engine");
        let tokens = crate::state::TokenSet::load_or_create(&dir).expect("tokens");
        (crate::state::AppState::new(engine, tokens), dir)
    }

    #[tokio::test]
    async fn tools_answer_with_ok_envelope() {
        let (state, dir) = env();
        let mcp = CogmemMcp::new(state);

        // 种子：observe 一条报错 → 有记忆可检索
        let obs = cogmem_core::store::actor::ObserveRequest {
            workspace_id: "default".into(),
            stream_id: "s1".into(),
            caller_id: "mcp-test".into(),
            event_type: "tool_result".into(),
            actor: "test".into(),
            input_json: json!({"q": "发票要求"}),
            expected_outcome: String::new(),
            actual_outcome: "同步失败：超时".into(),
            origin_uri: "test://mcp".into(),
            surprise_score: 0.0,
            novelty_flag: false,
            tool_chain_sig: String::new(),
            causal_parents: vec![],
        };
        mcp.state.engine.writer().observe(obs).unwrap();

        let hits: Value = serde_json::from_str(
            &mcp.memory_search(Parameters(SearchParams {
                query: "同步失败".into(),
                workspace_id: None,
                limit: None,
            }))
            .await,
        )
        .unwrap();
        assert_eq!(hits["ok"], true, "envelope: {hits}");
        assert!(!hits["hits"].as_array().unwrap().is_empty());

        let recall: Value = serde_json::from_str(
            &mcp.fs_recall(Parameters(FsRecallParams { query: None, workspace_id: None }))
                .await,
        )
        .unwrap();
        assert_eq!(recall["ok"], true);
        assert!(recall["content"].as_str().unwrap().contains("今日工作记忆"));

        let pre: Value = serde_json::from_str(
            &mcp.precheck_action(Parameters(PrecheckParams {
                workspace_id: None,
                caller_id: "c1".into(),
                session_id: None,
                object_id: None,
                action_id: None,
                params: json!({}),
                risk_level: Some("low".into()),
                probe_system: None,
                probe_pk: None,
            }))
            .await,
        )
        .unwrap();
        assert_eq!(pre["ok"], true, "precheck: {pre}");
        assert!(pre["mode"].is_string());

        // 提案通道：policy 提案入队（不直接生效）
        let prop: Value = serde_json::from_str(
            &mcp.onto_propose(Parameters(OntoProposeParams {
                kind: "policy".into(),
                payload: json!({
                    "scope_tier": "workspace", "effect": "warn",
                    "title": "MCP 提案", "rule_text": "提交前核对", "doc_uri": ""
                }),
                reason: "mcp test".into(),
                workspace_id: None,
            }))
            .await,
        )
        .unwrap();
        assert_eq!(prop["ok"], true, "propose: {prop}");
        assert!(prop["proposal_id"].as_str().unwrap().starts_with("prop_"));

        drop(mcp);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tool_router_assembles() {
        // 路由表可构建即证明 #[tool_router] 宏装配成功（10 工具 + context_pack）
        let (state, dir) = env();
        let mcp = CogmemMcp::new(state);
        // ToolRouter 无同步枚举 API 时以 serve 前置构建为准
        let _ = mcp.tool_router;
        std::fs::remove_dir_all(&dir).ok();
    }
}