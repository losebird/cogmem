//! REST 路由与处理器（SPEC §4.2 Phase 1 子集）。
//!
//! 所有 SQLite 阻塞调用经 `spawn_blocking` 让路 tokio 工作线程；
//! 写操作一律经 Writer Actor（RYOW / 单写者铁律）。

use std::sync::atomic::Ordering;
use std::sync::Arc;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Json;
use cogmem_core::embed::doc_ingest::DocMeta;
use cogmem_core::error::CogMemError;
use cogmem_core::ontology::entity_extract;
use cogmem_core::ontology::proposal;
use cogmem_core::store::actor::ObserveRequest;
use cogmem_core::store::{vfs, working_memory};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::require_auth;
use crate::events::CogEvent;
use crate::ingest_tasks::{DbTask, TaskStatus};
use crate::state::AppState;

/// 优雅停机触发器（G6④）：`POST /v1/admin/shutdown` notify_one，main.rs 的
/// `with_graceful_shutdown` select! 等同一信号 → 走与 ctrl_c 完全相同的优雅退出
/// 路径（停 worker → writer.shutdown checkpoint WAL → 删 pid）。进程级单触发器，
/// 全局静态最简（不必穿 AppState/路由 State）。
pub static SHUTDOWN_NOTIFY: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);

/// `POST /v1/admin/shutdown`（admin，min_scope_for 钉死）：请求守护进程优雅停机。
/// 回 202 后 main 的 graceful_shutdown future 完成 → 干净退出。调用方（desktop
/// 侧车退出）仍应等待 + 硬 kill 兜底，故此处不等退出、只触发。
async fn admin_shutdown() -> Response {
    SHUTDOWN_NOTIFY.notify_one();
    (StatusCode::ACCEPTED, Json(json!({ "shutting_down": true }))).into_response()
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/observe", post(observe))
        .route("/v1/working-memory", get(get_working_memory).put(put_working_memory))
        .route("/v1/redact/preview", post(redact_preview))
        .route("/v1/redact/commit", post(redact_commit))
        .route("/v1/rebuild", post(rebuild))
        // A2 向量索引重建（admin；API embeddings 档，派生数据可无损重建）
        .route("/v1/embed/rebuild", post(crate::embed_api::embed_rebuild))
        .route("/v1/search", get(search))
        .route("/v1/fs/ls", get(fs_ls))
        .route("/v1/fs/cat", get(fs_cat))
        .route("/v1/fs/grep", get(fs_grep))
        .route("/v1/metrics", get(metrics))
        .route("/v1/export", get(export))
        .route("/v1/restore", post(restore))
        .route("/v1/projection/status", get(projection_status))
        // Phase 2：本体与认知仲裁
        .route("/v1/ontology/sync", post(ontology_sync))
        .route("/v1/ontology/instances", post(ontology_register_instance))
        .route("/v1/ontology/inspect", get(ontology_inspect))
        .route("/v1/ontology/propose", post(ontology_propose))
        .route("/v1/ontology/propose-links", post(ontology_propose_links))
        .route("/v1/ontology/affordances", post(ontology_affordances))
        .route("/v1/cognition/precheck", post(cognition_precheck))
        .route("/v1/cognition/pending", get(cognition_pending))
        .route(
            "/v1/cognition/interventions/{id}/resolve",
            post(cognition_resolve),
        )
        .route("/v1/cognition/context-pack", post(cognition_context_pack))
        .route("/v1/cognition/skill-match", post(cognition_skill_match))
        // Phase 3：记忆治理、提案批准与睡眠巩固
        .route("/v1/memories/{id}/mute", post(memory_mute))
        .route("/v1/memories/{id}/supersede", post(memory_supersede))
        .route("/v1/proposals", get(list_proposals))
        .route("/v1/proposals/{id}/approve", post(approve_proposal))
        .route("/v1/sleep/run", post(sleep_run))
        // Phase 4：因果血缘切片 + 内置控制台（/ui 仅静态资产，数据仍走鉴权 API）
        .route("/v1/cognition/causal-trace", get(cognition_causal_trace))
        .route("/ui", get(crate::ui::index))
        .route("/ui/", get(crate::ui::index))
        .route("/ui/{*path}", get(crate::ui::serve))
        // 批审中心后端（issue #6）：审阅摘要 + 批量裁决
        .route("/v1/digest", get(digest))
        .route("/v1/digest/batch", post(digest_batch))
        // 文档摄取（issue #5）
        .route("/v1/ingest/document", post(ingest_document))
        .route("/v1/ingest/documents", get(list_documents))
        .route("/v1/ingest/documents/units", get(document_units))
        .route("/v1/ingest/documents/raw", get(document_raw))
        .route("/v1/ingest/documents/set-path", post(set_document_path))
        .route("/v1/ingest/documents/open", post(open_document))
        .route("/v1/ingest/documents/forget", post(forget_document))
        .route("/v1/ingest/tasks/{id}", get(ingest_task_status))
        // SSE 事件流（issue #2）：实时流 + 游标轮询
        .route("/v1/events", get(events_sse))
        .route("/v1/events/poll", get(events_poll))
        // 跨区记忆桥接（issue #7）：读列出 / 写治理
        .route("/v1/bridges", get(list_bridges).post(create_bridge))
        .route("/v1/bridges", delete(delete_bridge))
        // 技能目录（P8）：列表/详情/创建/更新/outcome/Dry-run/curator 提案
        .nest("/v1/skills", crate::skills::router())
        // 提案驳回（P8 审阅队列复用；批准仍走 /v1/proposals/{id}/approve）
        .route("/v1/proposals/{id}/reject", post(reject_proposal))
        // 首页只读聚合（P1b）：统计磁贴 + 按日活动日历
        .route("/v1/stats", get(stats))
        .route("/v1/activity", get(activity))
        // 首页三 tab 数据源（read_only）：合并时间线 / 事件流水明细
        .route("/v1/timeline", get(crate::stats::timeline_handler))
        .route("/v1/traces", get(crate::stats::traces_handler))
        // 记忆视图（P2）：列表 + 批量 preview/commit（单条静音仍在上方 /v1/memories/{id}/mute）
        .merge(crate::memories::router())
        // 会话 threads（P3）：列表/转录/导入导出/批量/watcher
        .nest("/v1/threads", crate::threads::router())
        // 蒸馏队列与分诊（P4）：队列/入队/消费/候选/裁决
        .merge(crate::distill::router())
        // 知识图谱（P5）：总览/社区/节点详情/词表/消歧 + 重算与同步触发器
        .merge(crate::graph::router())
        // ── P7 对话助手追加块（并发合并：新路由只加在本块内） ──
        // 对话助手：提问 → ContextPack 检索 → 回答；零 LLM 降级见 chat.rs
        // （FX2：会话历史列表/详情/删除路由同在 chat::router 内追加）
        .merge(crate::chat::router())
        // ── FX2 四视图重做追加块（并发合并：新路由只加在本块内） ──
        // digest 批审：草稿列表 + 入档/矛盾裁决 + 低风险清理（machine-scan/cleanup）
        .merge(crate::digest::router())
        // 中断全量视图（控制台「显示全部」）：跨 caller/session 拉取待裁决中断
        .route("/v1/cognition/pending-all", get(cognition_pending_all))
        // P9 追加：onboarding/设置/实验室/诊断 + 红线干跑/制度文档链 + 首页追加
        .merge(crate::settings::router())
        .merge(crate::redline::router())
        .route("/v1/home-extras", get(crate::stats::home_extras_handler))
        // Wiki（P6）：主题页生成/列表/详情/导出 + 知识树浏览（P6 追加块）
        .merge(crate::wiki::router())
        .merge(crate::auth::router())
        // Streamable HTTP MCP（issue #8）：任意 MCP 宿主免子进程直挂；
        // 同一 rmcp 服务与工具面，POST/GET(SSE)/DELETE 由服务内部分派
        .route_service("/mcp", crate::mcp::CogmemMcp::http_service(state.clone()))
        // 优雅停机关闭（G6④）：desktop 侧车退出请求 daemon 走 ctrl_c 同一条优雅
        // 路径，替代硬 kill。admin 档；仅回环可达，admin 令牌本已握全权，停机是
        // 其中破坏最小的一项（daemon 由 desktop/标志文件自动重起）。
        .route("/v1/admin/shutdown", post(admin_shutdown))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_auth,
        ))
        // 请求体上限：axum 默认 2MB 会把真实规模（数千消息、MB 级）的导出恢复包
        // 顶回 413 Payload Too Large，令 PRD-P0-03「换电脑一键恢复」在真实数据下
        // 静默失效（小夹具测试永不触发）。守护进程仅绑回环且 restore 为 admin 鉴权，
        // 放宽到 512MB 仅作失控兜底，非业务约束。
        .layer(DefaultBodyLimit::max(512 * 1024 * 1024))
        .with_state(state)
}

// ── Phase 2 公共：spawn_blocking 结果收敛 ─────────────────────────────

type WriteTask = tokio::task::JoinHandle<Result<serde_json::Value, CogMemError>>;

async fn json_task_result(fut: WriteTask) -> Response {
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// 带 workspace_id 的信封（flatten 让请求体保持扁平）。
#[derive(Deserialize)]
struct SyncBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(flatten)]
    schema: cogmem_core::ontology::sync_schema::SchemaSyncInput,
}

#[derive(Deserialize)]
struct InstanceBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(flatten)]
    reg: cogmem_core::ontology::entity_resolver::InstanceRegistration,
}

// ── Phase 2：本体同步与实例注册（admin，经写者 Actor 串行） ───────────

async fn ontology_sync(State(state): State<AppState>, Json(body): Json<SyncBody>) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    // SSE 发布键（body 稍后 move 进阻塞任务）
    let (ws_ev, sys_ev) = (ws.clone(), body.schema.system_id.clone());
    let fut = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .write_json(move |conn| {
                let report =
                    cogmem_core::ontology::sync_schema::sync_schema(conn, &ws, &body.schema)?;
                let mut v = serde_json::to_value(report).map_err(CogMemError::from)?;
                // 本体同步 bump 版本 → 绑定技能依赖失效自动翻转（SPEC §1）
                let flipped = cogmem_core::store::skills::revalidate(conn, &ws)?;
                v["skills_reverified"] = json!(flipped.len());
                Ok(v)
            })
    });
    match fut.await {
        Ok(Ok(v)) => {
            // 本体同步可能 bump action_version → 绑定技能需重验
            state.events.publish(CogEvent::SkillInvalidated {
                workspace_id: ws_ev,
                system_id: sys_ev,
            });
            (StatusCode::OK, Json(v)).into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn ontology_register_instance(
    State(state): State<AppState>,
    Json(body): Json<InstanceBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .write_json(move |conn| {
                let res = cogmem_core::ontology::entity_resolver::register_instance(
                    conn, &ws, &body.reg,
                )?;
                serde_json::to_value(res).map_err(Into::into)
            })
    });
    json_task_result(fut).await
}

// ── Phase 2：本体检视与提案（read_only / agent_standard） ─────────────

#[derive(Deserialize)]
struct InspectQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    system_id: Option<String>,
    #[serde(default)]
    object_id: Option<String>,
    #[serde(default)]
    entity_id: Option<String>,
}

async fn ontology_inspect(
    State(state): State<AppState>,
    Query(q): Query<InspectQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        let conn = engine.read_conn()?;
        let params = cogmem_core::ontology::inspect::InspectParams {
            workspace_id: ws,
            system_id: q.system_id,
            object_id: q.object_id,
            entity_id: q.entity_id,
        };
        let mut v = cogmem_core::ontology::inspect::inspect(&conn, &params)?;
        // 摘要模式下附带待审提案列表（批审中心数据源）
        if params.entity_id.is_none() && params.object_id.is_none() {
            v["pending_proposal_list"] =
                serde_json::to_value(cogmem_core::ontology::proposal::list_proposals(
                    &conn,
                    &params.workspace_id,
                )?)?;
        }
        Ok(v)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct ProposeBody {
    #[serde(default)]
    workspace_id: Option<String>,
    /// policy | alias | link | entity_merge | precondition
    kind: String,
    payload: serde_json::Value,
    #[serde(default)]
    reason: String,
}

async fn ontology_propose(
    State(state): State<AppState>,
    Json(body): Json<ProposeBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let kind = body.kind.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            // policy 类提案走 compile_checked 校验通道（恶意表达式进不了队列）
            if kind == "policy" {
                let input: cogmem_core::ontology::policy_compiler::PolicyInput =
                    serde_json::from_value(body.payload.clone())
                        .map_err(|e| CogMemError::Invalid(format!("invalid policy payload: {e}")))?;
                let pid = cogmem_core::ontology::policy_compiler::propose_policy(
                    conn, &ws, &input, &body.reason,
                )?;
                return Ok(serde_json::json!({ "proposal_id": pid, "kind": kind }));
            }
            let pid = cogmem_core::ontology::proposal::insert_proposal(
                conn, &ws, &kind, "", &body.payload, &body.reason, "host://propose", 0.5,
            )?;
            Ok(serde_json::json!({ "proposal_id": pid, "kind": kind }))
        })
    });
    json_task_result(fut).await
}

#[derive(Deserialize)]
struct ProposeLinksBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn ontology_propose_links(
    State(state): State<AppState>,
    Json(body): Json<ProposeLinksBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let limit = body.limit;
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let rows =
                cogmem_core::ontology::link_proposer::propose_cross_system_links(conn, &ws, limit)?;
            Ok(serde_json::json!({ "proposals": rows, "count": rows.len() }))
        })
    });
    json_task_result(fut).await
}

#[derive(Deserialize)]
struct AffordancesBody {
    #[serde(default)]
    workspace_id: Option<String>,
    object_id: String,
    #[serde(default)]
    params: serde_json::Value,
}

async fn ontology_affordances(
    State(state): State<AppState>,
    Json(body): Json<AffordancesBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        let conn = engine.read_conn()?;
        let aff = cogmem_core::ontology::affordance::compute(
            &conn, &ws, &body.object_id, &body.params,
        )?;
        Ok(serde_json::json!({ "_affordances": aff }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

// ── Phase 2：认知仲裁（precheck / Impasse / ContextPack / skill_match） ──

async fn cognition_precheck(
    State(state): State<AppState>,
    Json(req): Json<cogmem_core::cognition::arbiter::PrecheckRequest>,
) -> Response {
    let engine = state.engine.clone();
    // 事件发布键（req 稍后 move 进阻塞任务，先取出）
    let (ev_ws, ev_caller, ev_session) =
        (req.workspace_id.clone(), req.caller_id.clone(), req.session_id.clone());
    // LLM Critic 注记所需的请求侧快照（req 稍后 move 进阻塞任务）
    let (ev_risk, ev_object, ev_action, ev_params) = (
        req.risk_level.clone(),
        req.object_id.clone(),
        req.action_id.clone(),
        req.params.clone(),
    );
    let mut g = crate::telemetry::start("cogmem.precheck");
    g.attr("workspace_id", ev_ws.clone());
    g.attr("caller_id", ev_caller.clone());
    // precheck 可能持久化 Impasse → 必须经写者 Actor（单写者铁律）
    let t0 = std::time::Instant::now();
    let fut = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .write_json(move |conn| {
                let resp = cogmem_core::cognition::arbiter::precheck(conn, &req)?;
                serde_json::to_value(resp).map_err(Into::into)
            })
    });
    match fut.await {
        Ok(Ok(mut v)) => {
            let m = &state.metrics;
            m.precheck_total.fetch_add(1, Ordering::Relaxed);
            m.precheck_latency_ms.record(t0.elapsed().as_millis() as u64);
            // breakdown = 熔断进 Impasse（impasse_rate 分子）
            if v.get("mode").and_then(|m| m.as_str()) == Some("breakdown") {
                m.impasse_total.fetch_add(1, Ordering::Relaxed);
            }
            // SSE：cognition.mode +（如熔断）cognition.intervention created
            let mode = v.get("mode").and_then(|x| x.as_str()).unwrap_or("").to_string();
            g.attr("mode", mode.clone());
            let confidence = v.get("confidence").and_then(|x| x.as_f64()).unwrap_or(0.0);
            state.events.publish(CogEvent::CognitionMode {
                workspace_id: ev_ws.clone(),
                caller_id: ev_caller.clone(),
                session_id: ev_session.clone(),
                mode: mode.clone(),
                confidence,
            });
            if let Some(iid) = v.get("impasse_id").and_then(|x| x.as_str()) {
                state.events.publish(CogEvent::Intervention {
                    workspace_id: ev_ws,
                    caller_id: ev_caller,
                    session_id: ev_session,
                    intervention_id: iid.to_string(),
                    action: "created".into(),
                });
            }
            // LLM Critic（issue #4）：非低风险且已配置凭据 → reflex 模型复核注记。
            // 只增不改：确定性裁决仍是权威；失败/超时 fail-soft（铁律 8）。
            if ev_risk != "low" {
                if let Some(llm) = &state.llm {
                    let ctx = json!({
                        "request": {
                            "risk_level": ev_risk,
                            "object_id": ev_object,
                            "action_id": ev_action,
                            "params": ev_params,
                        },
                        "result": v.clone(),
                    });
                    let outcome = tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        cogmem_core::cognition::llm::critique(llm, &ctx),
                    )
                    .await;
                    match outcome {
                        Ok(Ok(o)) => {
                            state.metrics.add_llm_tokens(o.total_tokens);
                            v["critic"] = o.block;
                        }
                        Ok(Err(e)) => {
                            tracing::debug!(error = %e, "llm critic failed");
                            v["critic"] = json!({"invoked": false, "error": e.to_string()});
                        }
                        Err(_) => {
                            v["critic"] = json!({"invoked": false, "error": "timeout"});
                        }
                    }
                }
            }
            (StatusCode::OK, Json(v)).into_response()
        }
        Ok(Err(e)) => {
            g.error(e.to_string());
            err(e)
        }
        Err(join) => {
            let msg = format!("task join failed: {join}");
            g.error(msg.clone());
            err(CogMemError::Invalid(msg))
        }
    }
}

#[derive(Deserialize)]
struct PendingQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    caller_id: String,
    #[serde(default)]
    session_id: String,
}

async fn cognition_pending(
    State(state): State<AppState>,
    Query(q): Query<PendingQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        let conn = engine.read_conn()?;
        let pending = cogmem_core::cognition::arbiter::list_pending(
            &conn, &ws, &q.caller_id, &q.session_id,
        )?;
        Ok(serde_json::json!({ "pending": pending }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

// ── FX2 四视图重做追加块（并发合并：新处理器只加在本块内） ───────────

/// `GET /v1/cognition/pending-all` — 工作区全部待裁决中断（含 caller/session
/// 来源标识；控制台「显示全部」用，read_only 档见 auth.rs FX2 块）。
async fn cognition_pending_all(
    State(state): State<AppState>,
    Query(q): Query<ProposalsQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        let conn = engine.read_conn()?;
        let pending = cogmem_core::cognition::arbiter::list_pending_all(&conn, &ws)?;
        Ok(serde_json::json!({ "pending": pending }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn cognition_resolve(
    State(state): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(req): Json<cogmem_core::cognition::arbiter::ResolveRequest>,
) -> Response {
    let engine = state.engine.clone();
    let ws = engine.default_workspace();
    let ws_ev = ws.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let report =
                cogmem_core::cognition::arbiter::resolve_intervention(conn, &ws, &id, &req)?;
            serde_json::to_value(report).map_err(Into::into)
        })
    });
    match fut.await {
        Ok(Ok(v)) => {
            // SSE：cognition.intervention resolved（caller/session 不在裁决请求里，置空）
            if let Some(iid) = v.get("id").and_then(|x| x.as_str()) {
                state.events.publish(CogEvent::Intervention {
                    workspace_id: ws_ev,
                    caller_id: String::new(),
                    session_id: String::new(),
                    intervention_id: iid.to_string(),
                    action: "resolved".into(),
                });
            }
            (StatusCode::OK, Json(v)).into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn cognition_context_pack(
    State(state): State<AppState>,
    Json(intent): Json<cogmem_core::cognition::context_assembler::Intent>,
) -> Response {
    let engine = state.engine.clone();
    // LLM 重排所需的查询词快照（intent 稍后 move 进阻塞任务）
    let query = intent.query.clone();
    // A2 向量档（fail-soft）：与 search 处理器同一查询向量口径
    let qvec = match query.as_deref() {
        Some(qt) if !qt.trim().is_empty() => crate::embed_api::query_embedding(&state, qt).await,
        _ => None,
    };
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        let conn = engine.read_conn()?;
        let pack = cogmem_core::cognition::context_assembler::assemble_with_query_embedding(
            &conn,
            &intent,
            qvec.as_ref(),
        )?;
        Ok(serde_json::to_value(pack)?)
    });
    match fut.await {
        Ok(Ok(mut v)) => {
            // ContextPack LLM 重排（issue #4）：credentials.rerank 显式开启才执行；
            // 校验排列后重排 memories，任何失败 fail-soft 保持原序
            if let Some(llm) = &state.llm {
                if llm.rerank {
                    if let Some(mems) = v
                        .get_mut("memories")
                        .and_then(|m| m.as_array_mut())
                        .filter(|m| !m.is_empty())
                    {
                        let q = query.clone().unwrap_or_default();
                        if !q.is_empty() {
                            let snapshot = mems.clone();
                            let outcome = tokio::time::timeout(
                                std::time::Duration::from_secs(8),
                                cogmem_core::cognition::llm::rerank_memories(llm, &q, &snapshot),
                            )
                            .await;
                            match outcome {
                                Ok(Ok(o)) => {
                                    state.metrics.add_llm_tokens(o.total_tokens);
                                    let orig = std::mem::take(mems);
                                    *mems = o
                                        .order
                                        .iter()
                                        .filter_map(|i| orig.get(*i).cloned())
                                        .collect();
                                    v["reranked"] = json!(true);
                                }
                                Ok(Err(e)) => {
                                    tracing::debug!(error = %e, "llm rerank failed")
                                }
                                Err(_) => tracing::debug!("llm rerank timeout"),
                            }
                        }
                    }
                }
            }
            (StatusCode::OK, Json(v)).into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn cognition_skill_match(
    State(state): State<AppState>,
    Json(req): Json<cogmem_core::cognition::arbiter::SkillMatchRequest>,
) -> Response {
    let engine = state.engine.clone();
    // C4 向量路径：查询向量 + 触发向量幂等回填（fail-soft：无服务 → Dice）
    let qemb = crate::embed_api::query_embedding(&state, &req.query).await;
    crate::embed_api::ensure_skill_trigger_embeddings(&state, &req.workspace_id).await;
    let qvec = qemb.map(|q| q.vec);
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        let conn = engine.read_conn()?;
        let resp = cogmem_core::cognition::arbiter::skill_match_with_query_embedding(
            &conn, &req, qvec.as_deref(),
        )?;
        serde_json::to_value(resp).map_err(Into::into)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

fn err(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(json!({ "error": e.to_string() }))).into_response()
}

// ── health ─────────────────────────────────────────────────────────────

async fn health(State(state): State<AppState>) -> Response {
    // LLM 降级状态（SPEC §5.1 CognitiveSettings）：只暴露模型名，绝不暴露 key
    let llm = match &state.llm {
        Some(r) => json!({
            "configured": true,
            "reflex_model": r.reflex_model,
            "synthesis_model": r.synthesis_model,
            "rerank": r.rerank,
        }),
        None => json!({"configured": false}),
    };
    // C19：Embedding 档降级指示（审计 C19 清零）——只暴露模型名不暴露 key/base
    let embedding = cogmem_core::config::credentials::Credentials::load(&state.engine.home())
        .map(|c| {
            let model = c.embedding_model.as_deref().unwrap_or("").to_string();
            json!({
                "configured": !model.trim().is_empty(),
                "model": model,
            })
        })
        .unwrap_or(json!({"configured": false, "model": ""}));
    (
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "version": state.version,
            "uptime_secs": state.started_at.elapsed().as_secs(),
            // zero_llm = LLM 路由器是否在位（启动时凭据缺失/无效即降级态，
            // 与 llm.configured 同口径）；运行期可达性不属本字段（见 chat
            // 响应的 degraded/llm_error）。修复前为硬编码 true（占位残余）。
            "zero_llm": state.llm.is_none(),
            "llm": llm,
            "embedding": embedding,
        })),
    )
        .into_response()
}

// ── observe ────────────────────────────────────────────────────────────

async fn observe(State(state): State<AppState>, Json(req): Json<ObserveRequest>) -> Response {
    // 前台会话心跳：睡眠巩固立即让路（SPEC §3.4）
    state.sleep_gate.note_activity();
    let mut g = crate::telemetry::start("cogmem.observe");
    g.attr("workspace_id", req.workspace_id.clone());
    let engine = state.engine.clone();
    match tokio::task::spawn_blocking(move || engine.writer().observe(req)).await {
        Ok(Ok(result)) => {
            g.attr("gate_decision", result.gate.decision.to_string());
            let m = &state.metrics;
            m.observe_total.fetch_add(1, Ordering::Relaxed);
            // 双门控决策计数（surprise_pass_rate 口径见 state::Metrics）
            match result.gate.decision {
                "learn_semantic" => m.gate_learn.fetch_add(1, Ordering::Relaxed),
                "duplicate_count" => m.gate_duplicate.fetch_add(1, Ordering::Relaxed),
                "novelty_trace" => m.gate_novelty.fetch_add(1, Ordering::Relaxed),
                _ => m.gate_skip.fetch_add(1, Ordering::Relaxed),
            };
            (StatusCode::OK, Json(serde_json::to_value(&result).unwrap())).into_response()
        }
        Ok(Err(e)) => {
            g.error(e.to_string());
            err(e)
        }
        Err(join) => {
            let msg = format!("task join failed: {join}");
            g.error(msg.clone());
            err(CogMemError::Invalid(msg))
        }
    }
}

// ── working memory ─────────────────────────────────────────────────────

#[derive(Deserialize)]
struct WmQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    space_id: Option<String>,
}

#[derive(Deserialize)]
struct WmPutBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    space_id: Option<String>,
    #[serde(default)]
    human_pinned_md: Option<String>,
    #[serde(default)]
    ai_brief_md: Option<String>,
    pub expected_revision: i64,
}

async fn get_working_memory(
    State(state): State<AppState>,
    Query(q): Query<WmQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let space = q.space_id.unwrap_or_else(|| "default".into());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        working_memory::get(&conn, &ws, &space)
    });
    match fut.await {
        Ok(Ok(wm)) => (StatusCode::OK, Json(serde_json::to_value(&wm).unwrap())).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn put_working_memory(
    State(state): State<AppState>,
    Json(body): Json<WmPutBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let req = working_memory::WorkingMemoryPutReq {
        space_id: body.space_id,
        human_pinned_md: body.human_pinned_md,
        ai_brief_md: body.ai_brief_md,
        expected_revision: body.expected_revision,
    };
    let fut = tokio::task::spawn_blocking(move || engine.writer().working_memory_put(&ws, req));
    match fut.await {
        Ok(Ok(wm)) => {
            state
                .metrics
                .working_memory_puts
                .fetch_add(1, Ordering::Relaxed);
            (StatusCode::OK, Json(serde_json::to_value(&wm).unwrap())).into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

// ── redact / rebuild ───────────────────────────────────────────────────

#[derive(Deserialize)]
struct StreamBody {
    #[serde(default)]
    workspace_id: Option<String>,
    stream_id: String,
}

async fn redact_preview(State(state): State<AppState>, Json(body): Json<StreamBody>) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let stream = body.stream_id;
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        cogmem_core::store::actor::redact_preview(&conn, &ws, &stream)
    });
    match fut.await {
        Ok(Ok(p)) => (StatusCode::OK, Json(serde_json::to_value(&p).unwrap())).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn redact_commit(State(state): State<AppState>, Json(body): Json<StreamBody>) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let stream = body.stream_id;
    let fut = tokio::task::spawn_blocking(move || engine.writer().redact_commit(&ws, &stream));
    match fut.await {
        Ok(Ok(report)) => {
            state.metrics.redact_commits.fetch_add(1, Ordering::Relaxed);
            (StatusCode::OK, Json(serde_json::to_value(&report).unwrap())).into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn rebuild(State(state): State<AppState>) -> Response {
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || engine.writer().rebuild());
    match fut.await {
        Ok(Ok(report)) => {
            // SSE：projection.rebuild_progress（完成帧）
            state.events.publish(CogEvent::RebuildProgress {
                workspace_id: state.default_workspace(),
                semantic_indexed: report.semantic_indexed,
                traces_indexed: report.traces_indexed,
                done: true,
            });
            (StatusCode::OK, Json(serde_json::to_value(&report).unwrap())).into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

// ── search（BM25 降级路径） ────────────────────────────────────────────

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    /// fast（缺省）| deep：deep = 标签/别名召回扩展 + LLM 重排；
    /// 凭据缺失时零 LLM 降级（确定性合并序，degraded=true）。
    #[serde(default)]
    mode: Option<String>,
}

async fn search(State(state): State<AppState>, Query(q): Query<SearchQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let mut g = crate::telemetry::start("cogmem.search");
    g.attr("workspace_id", ws.clone());
    let query = q.q;
    let query_c = query.clone();
    let limit = q.limit;
    let t0 = std::time::Instant::now();
    let deep = q.mode.as_deref() == Some("deep");
    // A2 向量档（fail-soft）：查询向量 → RRF 融合；未配置/不可用/失败 →
    // None = 纯 BM25（铁律 8；5s 超时，热路径不等待）
    let qvec = crate::embed_api::query_embedding(&state, &query).await;
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        // 桥接感知检索：显式 memory_bridges 的跨区命中带 via_bridge 归因
        let mut hits =
            cogmem_core::store::bridges::search_bridged(&conn, &ws, &query_c, limit, qvec.as_ref())?;
        if deep {
            // 召回扩展（确定性、零 LLM）：标签子串或 gist 子串命中补入。
            // 文档屏蔽与 backup::search 同口径（宽容过滤：仅注册行明示
            // 屏蔽才拦）——否则被废止/过期文档的块会从这条 LIKE 补召回绕过。
            let mut stmt = conn.prepare(
                "SELECT id, substr(gist, 1, 200), trust_tier, lifecycle_state,
                           COALESCE(json_extract(metadata_json, '$.filename'), origin_uri)
                   FROM semantic_units
                  WHERE workspace_id = ?1
                    AND lifecycle_state IN ('active','draft') AND muted = 0
                    AND (labels_json LIKE '%' || ?2 || '%' OR gist LIKE '%' || ?2 || '%')
                    AND (COALESCE(json_extract(metadata_json, '$.document_id'), '') = ''
                         OR NOT EXISTS (
                              SELECT 1 FROM ingested_documents d
                               WHERE d.id = json_extract(metadata_json, '$.document_id')
                                 AND (d.status <> 'active'
                                      OR (d.effective_from IS NOT NULL AND d.effective_from > ?4)
                                      OR (d.effective_to IS NOT NULL AND d.effective_to <= ?4))))
                  LIMIT ?3",
            )?;
            let seen: std::collections::HashSet<String> =
                hits.iter().map(|h| h.ref_id.clone()).collect();
            let extra: Vec<cogmem_core::store::backup::SearchHit> = stmt
                .query_map(
                    rusqlite::params![
                        ws,
                        query_c,
                        (limit.unwrap_or(20) * 2) as i64,
                        cogmem_core::store::actor::now_rfc3339()
                    ],
                    |r| {
                    Ok(cogmem_core::store::backup::SearchHit {
                        kind: "semantic",
                        ref_id: r.get::<_, String>(0)?,
                        workspace_id: ws.clone(),
                        snippet: r.get::<_, String>(1)?,
                        rank: 0.0,
                        trust_tier: r.get::<_, String>(2)?,
                        lifecycle: r.get::<_, String>(3)?,
                        source: r.get::<_, Option<String>>(4)?,
                        via_bridge: None,
                        via_entity: None,
                    })
                })?
                .filter_map(|r| r.ok())
                .filter(|h| !seen.contains(&h.ref_id))
                .collect();
            hits.extend(extra);
        }
        // 消费召回 instrumentation（效用可测）：命中 semantic 单元即 bump
        // last_accessed_at。此前该列仅 INSERT 时赋值、检索从不更新，效用报告因此
        // 测不到「真被召回」。best-effort：失败不影响检索返回；走单写者 Actor 保证
        // 不变量。同步置于检索的 spawn_blocking 内 → 响应返回时已生效（可测）。
        let touch: Vec<String> = hits
            .iter()
            .filter(|h| h.kind == "semantic")
            .map(|h| h.ref_id.clone())
            .collect();
        if !touch.is_empty() {
            let now = cogmem_core::store::actor::now_rfc3339();
            let ws_t = ws.clone();
            let _ = engine.writer().write_json(move |conn| {
                for id in &touch {
                    conn.execute(
                        "UPDATE semantic_units SET last_accessed_at=?1 WHERE id=?2 AND workspace_id=?3",
                        rusqlite::params![now.as_str(), id.as_str(), ws_t.as_str()],
                    )?;
                }
                Ok(json!(true))
            });
        }
        Ok::<_, CogMemError>(hits)
    });
    match fut.await {
        Ok(Ok(hits)) => {
            g.attr("hits", hits.len().to_string());
            state.metrics.searches.fetch_add(1, Ordering::Relaxed);
            state
                .metrics
                .search_latency_ms
                .record(t0.elapsed().as_millis() as u64);
            // deep：LLM 重排（凭据在则真重排；缺失/失败零 LLM 降级 degraded=true）
            let mut degraded = false;
            let hits_out = if deep {
                let reranked = match cogmem_core::config::credentials::Credentials::load(
                    state.engine.home(),
                ) {
                    Some(creds) => match cogmem_core::config::model_router::LlmRouter::from_credentials(
                        &creds,
                    ) {
                        Ok(router) => {
                            let vals: Vec<serde_json::Value> = hits
                                .iter()
                                .take(20)
                                .map(|h| {
                                    serde_json::to_value(h).unwrap_or(json!({}))
                                })
                                .collect();
                            match cogmem_core::cognition::llm::rerank_memories(
                                &router, &query, &vals,
                            )
                            .await
                            {
                                Ok(out) => {
                                    let mut reordered: Vec<_> = out
                                        .order
                                        .iter()
                                        .filter_map(|i| hits.get(*i).cloned())
                                        .collect();
                                    reordered
                                        .extend(hits.iter().skip(20).cloned());
                                    Some(reordered)
                                }
                                Err(_) => None,
                            }
                        }
                        Err(_) => None,
                    },
                    None => None,
                };
                match reranked {
                    Some(r) => r,
                    None => {
                        degraded = true;
                        hits
                    }
                }
            } else {
                hits
            };
            (
                StatusCode::OK,
                Json(json!({
                    "hits": hits_out,
                    "mode": if deep { "deep" } else { "fast" },
                    "degraded": degraded,
                })),
            )
                .into_response()
        }
        Ok(Err(e)) => {
            g.error(e.to_string());
            err(e)
        }
        Err(join) => {
            let msg = format!("task join failed: {join}");
            g.error(msg.clone());
            err(CogMemError::Invalid(msg))
        }
    }
}

// ── VFS ────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct FsLsQuery {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
}

#[derive(Deserialize)]
struct FsCatQuery {
    path: String,
    #[serde(default)]
    lines: Option<usize>,
    /// C20 分页：起始行（0 基）
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    workspace_id: Option<String>,
}

#[derive(Deserialize)]
struct FsGrepQuery {
    q: String,
    #[serde(default)]
    prefix: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn fs_ls(State(state): State<AppState>, Query(q): Query<FsLsQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let path = q.path.unwrap_or_else(|| "/".into());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        vfs::ls(&conn, &ws, &path)
    });
    match fut.await {
        Ok(Ok(entries)) => (StatusCode::OK, Json(json!({ "entries": entries }))).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn fs_cat(State(state): State<AppState>, Query(q): Query<FsCatQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let path = q.path;
    let lines = q.lines;
    let offset = q.offset;
    let path_resp = path.clone();
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        vfs::cat_page(&conn, &ws, &path, lines, offset, engine.artifacts_dir())
    });
    match fut.await {
        Ok(Ok(text)) => (
            StatusCode::OK,
            Json(json!({ "path": path_resp, "content": text })),
        )
            .into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn fs_grep(State(state): State<AppState>, Query(q): Query<FsGrepQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let pattern = q.q;
    let prefix = q.prefix.unwrap_or_default();
    let limit = q.limit;
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        vfs::grep(&conn, &ws, &pattern, &prefix, limit, engine.artifacts_dir())
    });
    match fut.await {
        Ok(Ok(hits)) => (StatusCode::OK, Json(json!({ "hits": hits }))).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

// ── OKF 灾备导出/恢复（SPEC §4.2） ─────────────────────────────────────

#[derive(Deserialize)]
struct ExportQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    /// 含情景流水账与 artifacts（体积大）。宽容解析：1/0/true/false
    #[serde(default)]
    traces: Option<String>,
    /// 明文模式（无需 passphrase，仅供本机审计）。宽容解析：1/0/true/false
    #[serde(default)]
    plain: Option<String>,
    /// `format=markdown` → 开放可读 Markdown 导出（PRD P0；无需 passphrase）
    #[serde(default)]
    format: Option<String>,
}

fn parse_bool_flag(s: Option<&String>) -> bool {
    matches!(
        s.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1") | Some("true") | Some("yes") | Some("on")
    )
}

async fn export(
    State(state): State<AppState>,
    Query(q): Query<ExportQuery>,
    headers: axum::http::HeaderMap,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let opts = cogmem_core::store::okf::ExportOptions {
        include_traces: parse_bool_flag(q.traces.as_ref()),
        plain: parse_bool_flag(q.plain.as_ref()),
    };
    let passphrase = headers
        .get("x-cogmem-passphrase")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let markdown = q.format.as_deref() == Some("markdown");
    if !markdown && !opts.plain && passphrase.is_none() {
        return err(CogMemError::Invalid(
            "encrypted export requires x-cogmem-passphrase header".into(),
        ));
    }

    let ws_for_task = ws.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, CogMemError> {
        let manifest = engine.export_package(&ws_for_task, &opts)?;
        if markdown {
            Ok(cogmem_core::store::okf::render_markdown(&manifest).into_bytes())
        } else if opts.plain {
            Ok(serde_json::to_vec_pretty(&manifest)?)
        } else {
            cogmem_core::store::okf::encrypt_package(&manifest, passphrase.as_deref().unwrap())
        }
    });
    match fut.await {
        Ok(Ok(bytes)) => {
            let filename = if markdown {
                format!("cogmem-{ws}-memories.md")
            } else {
                format!("cogmem-{ws}-okf.bin")
            };
            let ctype = if markdown {
                "text/markdown; charset=utf-8"
            } else {
                "application/octet-stream"
            };
            (
                StatusCode::OK,
                [
                    ("content-type", ctype),
                    ("content-disposition", &format!("attachment; filename=\"{filename}\"")),
                ],
                bytes,
            )
                .into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn restore(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let passphrase = match headers.get("x-cogmem-passphrase").and_then(|v| v.to_str().ok()) {
        Some(p) => p.to_string(),
        None => {
            return err(CogMemError::Invalid(
                "x-cogmem-passphrase header required".into(),
            ))
        }
    };
    let engine = state.engine.clone();
    let package = body.to_vec();
    let fut = tokio::task::spawn_blocking(move || engine.restore(&package, &passphrase));
    match fut.await {
        Ok(Ok(report)) => (StatusCode::OK, Json(serde_json::to_value(&report).unwrap())).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

async fn projection_status(State(state): State<AppState>) -> Response {
    match state.engine.projection_status() {
        Ok(status) => (StatusCode::OK, Json(serde_json::to_value(&status).unwrap())).into_response(),
        Err(e) => err(e),
    }
}

// ── metrics ────────────────────────────────────────────────────────────

async fn metrics(State(state): State<AppState>) -> Response {
    let m = &state.metrics;
    let observe_total = m.observe_total.load(Ordering::Relaxed) as f64;
    let precheck_total = m.precheck_total.load(Ordering::Relaxed);
    let gate_passed = m.gate_learn.load(Ordering::Relaxed)
        + m.gate_duplicate.load(Ordering::Relaxed)
        + m.gate_novelty.load(Ordering::Relaxed);
    (
        StatusCode::OK,
        Json(json!({
            "observe_total": observe_total as u64,
            "working_memory_puts": m.working_memory_puts.load(Ordering::Relaxed),
            "redact_commits": m.redact_commits.load(Ordering::Relaxed),
            "searches": m.searches.load(Ordering::Relaxed),
            "requests_rejected_401": m.requests_rejected_401.load(Ordering::Relaxed),
            "requests_rejected_403": m.requests_rejected_403.load(Ordering::Relaxed),
            "uptime_secs": state.started_at.elapsed().as_secs(),
            // SPEC §4.2 指标五件套（口径见 state::Metrics 文档）
            "precheck_total": precheck_total,
            "precheck_p95_ms": m.precheck_latency_ms.p95_ms(),
            "search_fast_p95_ms": m.search_latency_ms.p95_ms(),
            "surprise_pass_rate": if observe_total > 0.0 { gate_passed as f64 / observe_total } else { 0.0 },
            "impasse_rate": if precheck_total > 0 {
                m.impasse_total.load(Ordering::Relaxed) as f64 / precheck_total as f64
            } else { 0.0 },
            "daily_token_spent": m.daily_tokens(),
            "gate_decisions": {
                "learn_semantic": m.gate_learn.load(Ordering::Relaxed),
                "duplicate_count": m.gate_duplicate.load(Ordering::Relaxed),
                "novelty_trace": m.gate_novelty.load(Ordering::Relaxed),
                "skip_known": m.gate_skip.load(Ordering::Relaxed),
            },
        })),
    )
        .into_response()
}
// ── Phase 3：记忆静音 / 提案批准 / 睡眠巩固 ───────────────────────────

#[derive(Deserialize)]
struct MuteBody {
    #[serde(default)]
    workspace_id: Option<String>,
    /// 缺省 true（静音）；false = 取消静音恢复召回
    #[serde(default)]
    mute: Option<bool>,
}

/// `POST /v1/memories/{id}/mute` — ContextChips「不再召回」（admin）。
async fn memory_mute(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Option<MuteBody>>,
) -> Response {
    let body = body.unwrap_or(MuteBody { workspace_id: None, mute: None });
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let mute = body.mute.unwrap_or(true);
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || engine.writer().mute_memory(&ws, &id, mute));
    match fut.await {
        Ok(Ok(report)) => (StatusCode::OK, Json(serde_json::to_value(&report).unwrap())).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct SupersedeBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    superseded_by: Option<String>,
}

/// `POST /v1/memories/{id}/supersede` — 治理级取代（admin）：旧记忆被
/// `superseded_by` 取代，保留演化链（superseded_by 指针 + evolves/replaces 边）；
/// RYOW 旧版即刻退出检索。与 mute（可逆隐藏、无链）互补：本动作是带链留痕的
/// 状态迁移，供去重/规则纠错类治理使用。
async fn memory_supersede(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Option<SupersedeBody>>,
) -> Response {
    let body = body.unwrap_or(SupersedeBody {
        workspace_id: None,
        superseded_by: None,
    });
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let Some(superseded_by) = body.superseded_by.filter(|s| !s.trim().is_empty()) else {
        return err(CogMemError::Invalid("superseded_by is required".into()));
    };
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .supersede_memory(&ws, &id, &superseded_by)
    });
    match fut.await {
        Ok(Ok(report)) => (StatusCode::OK, Json(serde_json::to_value(&report).unwrap())).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct ProposalsQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// `GET /v1/proposals` — 待审提案队列（read_only）。
async fn list_proposals(
    State(state): State<AppState>,
    Query(q): Query<ProposalsQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        proposal::list_proposals(&conn, &ws)
    });
    match fut.await {
        Ok(Ok(rows)) => (StatusCode::OK, Json(serde_json::to_value(&rows).unwrap())).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct TraceQuery {
    workspace_id: Option<String>,
    event_id: String,
}

/// `GET /v1/cognition/causal-trace` — 多步污点/依赖血缘切片（read_only）。
async fn cognition_causal_trace(
    State(state): State<AppState>,
    Query(q): Query<TraceQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        cogmem_core::cognition::causal_trace::slice(&conn, &ws, &q.event_id)
    });
    match fut.await {
        Ok(Ok(s)) => (StatusCode::OK, Json(serde_json::to_value(&s).unwrap())).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct WorkspaceBody {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// `POST /v1/proposals/{id}/approve` — 批准 Policy 提案（admin）。
/// 批准即生效：compile_checked + 单调门禁复验后落档 active，
/// ContextPack/precheck 直读真相源 → 返回即检索可见（RYOW）。
async fn approve_proposal(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Option<WorkspaceBody>>,
) -> Response {
    let ws = body
        .map(|b| b.workspace_id)
        .unwrap_or(None)
        .unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let report = proposal::approve_proposal(conn, &ws, &id)?;
            serde_json::to_value(report).map_err(Into::into)
        })
    });
    json_task_result(fut).await
}

/// `POST /v1/sleep/run` — 同步执行一次睡眠巩固（admin；运维/验收用）。
/// body 可缺省（全工作区）或指定 `workspace_id`。
async fn sleep_run(State(state): State<AppState>, Json(body): Json<Option<WorkspaceBody>>) -> Response {
    let ws = body.and_then(|b| b.workspace_id);
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || engine.writer().consolidate(ws.as_deref()));
    match fut.await {
        Ok(Ok(reports)) => {
            // SSE：cognition.digest_ready（每工作区一帧）
            for r in &reports {
                state.events.publish(CogEvent::DigestReady {
                    workspace_id: r.workspace_id.clone(),
                    crystals_created: r.crystals_created,
                    skills_promoted: r.skills_promoted.len(),
                });
            }
            (StatusCode::OK, Json(serde_json::to_value(&reports).unwrap())).into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

// ── 批审中心后端（issue #6） ───────────────────────────────────────────

/// `GET /v1/digest` — 审阅摘要（read_only）。
async fn digest(State(state): State<AppState>, Query(q): Query<ProposalsQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        proposal::digest(&conn, &ws)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct DocumentsQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// `GET /v1/ingest/documents` — 已摄取文档聚合列表（read_only）：
/// 按 metadata.filename 分组（分块数 / 最近入档时间 / 文档级治理状态），
/// 供「资料」视图。状态口径：superseded（被废止替代）/ expired / pending
/// （未生效）/ active；查询期惰性判定（与检索屏蔽同口径）。
async fn list_documents(State(state): State<AppState>, Query(q): Query<DocumentsQuery>) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        let conn = engine.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT json_extract(semantic_units.metadata_json, '$.filename') AS f,
                    COUNT(*) AS n,
                    MAX(semantic_units.created_at) AS last,
                    MAX(d.status) AS dstatus,
                    MAX(d.effective_from) AS dfrom,
                    MAX(d.effective_to) AS dto,
                    MAX(d.source_path) AS dsrc
               FROM semantic_units
               LEFT JOIN ingested_documents d
                      ON d.workspace_id = semantic_units.workspace_id
                     AND d.filename = json_extract(semantic_units.metadata_json, '$.filename')
              WHERE semantic_units.workspace_id = ?1 AND semantic_units.unit_type = 'context'
                AND semantic_units.lifecycle_state != 'removed'
              GROUP BY f ORDER BY last DESC",
        )?;
        let now = cogmem_core::store::actor::now_rfc3339();
        let docs = stmt
            .query_map(rusqlite::params![ws], |r| {
                let status_raw: Option<String> = r.get(3)?;
                let from: Option<String> = r.get(4)?;
                let to: Option<String> = r.get(5)?;
                let src: Option<String> = r.get(6)?;
                let status = match status_raw.as_deref() {
                    Some("superseded") => "superseded",
                    Some(_) => {
                        if to.as_deref().is_some_and(|t| t <= now.as_str()) {
                            "expired"
                        } else if from.as_deref().is_some_and(|f| f > now.as_str()) {
                            "pending"
                        } else {
                            "active"
                        }
                    }
                    // 注册前旧数据：视为 active（检索不屏蔽）
                    None => "active",
                };
                Ok(json!({
                    "filename": r.get::<_, String>(0)?,
                    "chunks": r.get::<_, i64>(1)?,
                    "last_ingested": r.get::<_, String>(2)?,
                    "status": status,
                    "effective_from": from,
                    "effective_to": to,
                    "source_path": src.filter(|s| !s.trim().is_empty()),
                }))
            })?
            .filter_map(|r| r.ok())
            .collect::<Vec<_>>();
        Ok(json!({ "documents": docs }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct UnitsQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    filename: String,
}

/// `GET /v1/ingest/documents/units` — 文档下钻（read_only）：该文档的全部
/// context 记忆块（含 removed，lifecycle 原样呈现），供「资料」视图下钻。
async fn document_units(
    State(state): State<AppState>,
    Query(q): Query<UnitsQuery>,
) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let filename = q.filename.trim().to_string();
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        let conn = engine.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, unit_type, lifecycle_state, created_at, updated_at,
                    substr(gist, 1, 160)
               FROM semantic_units
              WHERE workspace_id = ?1 AND unit_type = 'context'
                AND json_extract(metadata_json, '$.filename') = ?2
              ORDER BY created_at DESC",
        )?;
        let units = stmt
            .query_map(rusqlite::params![ws, filename], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "unit_type": r.get::<_, String>(1)?,
                    "lifecycle_state": r.get::<_, String>(2)?,
                    "created_at": r.get::<_, String>(3)?,
                    "updated_at": r.get::<_, String>(4)?,
                    "gist": r.get::<_, String>(5)?,
                }))
            })?
            .filter_map(|r| r.ok())
            .collect::<Vec<_>>();
        Ok(json!({ "units": units }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct RawQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    filename: String,
}

/// `GET /v1/ingest/documents/raw` — 查看导入文档原文（read_only）。
/// 原文不另存列/工件：由记忆块还原——`semantic_units.delta` 承载块全文、
/// `metadata_json` 带 `chunk_title`/`chunk_index`，按 chunk_index 序拼接还原
/// （脱敏口径，`approximate:true`）。对原文存储功能之前已摄取的文档同样可用
/// （块即原文载体），无需回填。
async fn document_raw(
    State(state): State<AppState>,
    Query(q): Query<RawQuery>,
) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let filename = q.filename.trim().to_string();
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        let conn = engine.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT COALESCE(json_extract(metadata_json, '$.chunk_title'), ''),
                    COALESCE(delta, '')
               FROM semantic_units
              WHERE workspace_id = ?1 AND unit_type = 'context'
                AND json_extract(metadata_json, '$.filename') = ?2
              ORDER BY CAST(json_extract(metadata_json, '$.chunk_index') AS INTEGER)",
        )?;
        let rows = stmt.query_map(rusqlite::params![ws, filename], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut parts: Vec<String> = Vec::new();
        for row in rows {
            let (title, delta) = row?;
            if title.trim().is_empty() {
                parts.push(delta);
            } else {
                parts.push(format!("# {}\n\n{}", title, delta));
            }
        }
        if parts.is_empty() {
            return Err(CogMemError::Invalid(format!(
                "no reconstructable original for {filename}"
            )));
        }
        Ok(json!({
            "filename": filename,
            "content": parts.join("\n\n"),
            "approximate": true,
        }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct SetPathBody {
    #[serde(default)]
    workspace_id: Option<String>,
    filename: String,
    /// 源文件绝对路径（trim 后非空；登记到 ingested_documents.source_path）
    source_path: String,
}

/// `POST /v1/ingest/documents/set-path` — 补录/修改源路径（admin，2026-12-15
/// 原文链接功能 B1）：控制台上传拿不到路径（浏览器安全模型），用户手动粘贴原文
/// 绝对路径登记，供「打开原文」。注册表行缺失（009 前旧数据）→ 清晰拒绝。
async fn set_document_path(State(state): State<AppState>, Json(body): Json<SetPathBody>) -> Response {
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let filename = body.filename.trim().to_string();
    let source_path = body.source_path.trim().to_string();
    if filename.is_empty() {
        return err(CogMemError::Invalid("filename is required".into()));
    }
    if source_path.is_empty() {
        return err(CogMemError::Invalid("source_path is required".into()));
    }
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let now = cogmem_core::store::actor::now_rfc3339();
            let updated = conn.execute(
                "UPDATE ingested_documents SET source_path = ?3, updated_at = ?4
                  WHERE workspace_id = ?1 AND filename = ?2",
                rusqlite::params![ws, filename, source_path, now],
            )?;
            if updated == 0 {
                return Err(CogMemError::Invalid(format!(
                    "no registered document for {filename} (nothing to set-path)"
                )));
            }
            Ok(json!({ "filename": filename, "source_path": source_path, "updated": updated }))
        })
    });
    json_task_result(fut).await
}

#[derive(Deserialize)]
struct OpenBody {
    #[serde(default)]
    workspace_id: Option<String>,
    filename: String,
}

/// `POST /v1/ingest/documents/open` — 打开原文（admin，2026-12-15 原文链接
/// 功能 C「一键打开」）：取注册表 source_path，校验存在后经 daemon 侧
/// ShellExecute 用系统默认应用打开。原文不入库（铁律 1 脱敏），只登记路径——
/// 打开的是用户磁盘上的真原文。未登记路径 / 路径已不存在 → 清晰拒绝（不弹）。
async fn open_document(State(state): State<AppState>, Json(body): Json<OpenBody>) -> Response {
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let filename = body.filename.trim().to_string();
    if filename.is_empty() {
        return err(CogMemError::Invalid("filename is required".into()));
    }
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        // 读路径（只读连接，不经写者——打开文件不是库写操作）
        let conn = engine.read_conn()?;
        let src: Option<String> = conn
            .query_row(
                "SELECT source_path FROM ingested_documents
                  WHERE workspace_id = ?1 AND filename = ?2",
                rusqlite::params![ws, filename],
                |r| r.get(0),
            )
            .ok()
            .flatten();
        let Some(path) = src.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
            return Err(CogMemError::Invalid(format!(
                "no source path registered for {filename} — ingest via CLI or set-path first"
            )));
        };
        if !std::path::Path::new(&path).exists() {
            return Err(CogMemError::Invalid(format!(
                "source path no longer exists: {path}"
            )));
        }
        crate::launcher::open_path(&path).map_err(CogMemError::Invalid)?;
        Ok(json!({ "filename": filename, "opened": path }))
    });
    json_task_result(fut).await
}

#[derive(Deserialize)]
struct ForgetBody {
    #[serde(default)]
    workspace_id: Option<String>,
    filename: String,
}

/// `POST /v1/ingest/documents/forget` — 忘记文档（admin；软删除，2026-12-14
/// 用户拍板）：该文档全部 context 记忆块置 lifecycle_state='removed'
/// （检索/列表/文档聚合全口径排除；行保留可审计可回滚），ingested_documents.
/// status 同步 'forgotten'（登记行留审计痕迹）。
/// 回滚口径：相关 removed 行回 'active'、登记行回 'active'。
async fn forget_document(
    State(state): State<AppState>,
    Json(body): Json<ForgetBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let filename = body.filename.trim().to_string();
    if filename.is_empty() {
        return err(CogMemError::Invalid("filename is required".into()));
    }
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let now = cogmem_core::store::actor::now_rfc3339();
            let forgotten = conn.execute(
                "UPDATE semantic_units SET lifecycle_state = 'removed', updated_at = ?3
                  WHERE workspace_id = ?1 AND unit_type = 'context'
                    AND json_extract(metadata_json, '$.filename') = ?2
                    AND lifecycle_state != 'removed'",
                rusqlite::params![ws, filename, now],
            )?;
            conn.execute(
                "UPDATE ingested_documents SET status = 'forgotten', updated_at = ?3
                  WHERE workspace_id = ?1 AND filename = ?2",
                rusqlite::params![ws, filename, now],
            )?;
            Ok(json!({ "forgotten": forgotten, "filename": filename }))
        })
    });
    json_task_result(fut).await
}

/// 生效期日期边界归一：RFC3339（任意时区偏移）→ UTC 毫秒 Z；纯日期
/// YYYY-MM-DD → 当日 00:00:00.000Z（UI 日期控件产出纯日期；effective_to
/// 同为「自该时刻起屏蔽」的排他口径，与检索过滤 `effective_to <= now` 一致）。
/// 空/空白 = 未指定。不可解析 → 400（拒收，而非存下会让屏蔽语义悄悄失真的值）。
fn normalize_effective_date(
    v: Option<String>,
    field: &str,
) -> Result<Option<String>, CogMemError> {
    let Some(s) = v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&s) {
        return Ok(Some(
            dt.with_timezone(&chrono::Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        ));
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(&s, "%Y-%m-%d") {
        let dt = d.and_hms_opt(0, 0, 0).expect("midnight is valid").and_utc();
        return Ok(Some(
            dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        ));
    }
    Err(CogMemError::Invalid(format!(
        "{field} must be RFC3339 or YYYY-MM-DD: {s}"
    )))
}

#[derive(Deserialize)]
struct IngestBody {
    #[serde(default)]
    workspace_id: Option<String>,
    filename: String,
    /// 原始文件内容的 base64（JSON 传输避免 multipart 依赖）
    content_base64: String,
    /// 文档生效起点（ISO-8601；缺省 = 立即生效）
    #[serde(default)]
    effective_from: Option<String>,
    /// 文档生效终点（ISO-8601；缺省 = 长期有效；过期检索期自动屏蔽）
    #[serde(default)]
    effective_to: Option<String>,
    /// 废止替代的旧文档（id 或 filename → 旧文档 superseded）
    #[serde(default)]
    supersedes: Option<String>,
    /// 源文件路径（2026-12-15 原文链接功能）：CLI ingest 自动携带；控制台上传
    /// 拿不到路径（浏览器安全模型）→ 资料视图手动补录（set-path 端点）。
    #[serde(default)]
    source_path: Option<String>,
}

/// `POST /v1/ingest/document` — 文档摄取（admin；语料强制 untrusted_corpus）。
/// 配置了解析服务（`parser-service.json` → Docling）时，命中扩展名（默认 pdf）
/// 由服务端转 Markdown 后回灌标准摄取管道；未配置 → core 清晰拒绝（铁律 8）。
async fn ingest_document(
    State(state): State<AppState>,
    Json(body): Json<IngestBody>,
) -> Response {
    let IngestBody {
        workspace_id,
        filename,
        content_base64,
        effective_from,
        effective_to,
        supersedes,
        source_path,
    } = body;
    // 生效期日期在边界归一（检索屏蔽是字典序比较，混时区偏移会破坏序）
    let effective_from = match normalize_effective_date(effective_from, "effective_from") {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let effective_to = match normalize_effective_date(effective_to, "effective_to") {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    // 源路径边界归一：trim，空 = 未提供（重摄取时 COALESCE 保旧值）
    let source_path = source_path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let ws = workspace_id.unwrap_or_else(|| state.default_workspace());
    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    // 图片 → VLM 转录（多模态导入主路径；无凭据 = 清晰拒绝，铁律 8）
    if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
        return ingest_via_vision(
            state,
            filename,
            content_base64,
            ws,
            DocMeta {
                effective_from,
                effective_to,
                supersedes,
                origin: Some("vlm".into()),
                source_path: source_path.clone(),
            },
        )
        .await;
    }
    if let Some(cfg) = crate::parser_service::ParserServiceConfig::load(&state.engine.home()) {
        if cfg.handles(&ext) {
            return ingest_via_parser_service(
                state,
                cfg,
                filename,
                content_base64,
                ws,
                DocMeta {
                    effective_from,
                    effective_to,
                    supersedes,
                    origin: Some("parser-service".into()),
                    source_path,
                },
            )
            .await;
        }
    }
    let doc_meta = DocMeta {
        effective_from,
        effective_to,
        supersedes,
        origin: Some("local".into()),
        source_path,
    };
    let engine = state.engine.clone();
    let extract_ws = ws.clone();
    let extract_filename = filename.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .ingest_document_with_meta(&ws, &filename, &content_base64, Some(doc_meta))
    });
    match fut.await {
        Ok(Ok(report)) => {
            // 摄取后后台实体抽取锚定（无 LLM 自动跳过）
            spawn_entity_extraction(&state, &extract_ws, &extract_filename);
            (StatusCode::OK, Json(serde_json::to_value(&report).unwrap())).into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// 解析服务路径：bytes → Docling 转换 → Markdown → 标准管道（脱敏/去重/
/// untrusted_corpus/RYOW 全复用）。服务失败如实报错，不静默降级。
async fn ingest_via_parser_service(
    state: AppState,
    cfg: crate::parser_service::ParserServiceConfig,
    filename: String,
    content_base64: String,
    ws: String,
    doc_meta: DocMeta,
) -> Response {
    let bytes = match cogmem_core::store::okf::base64_decode(&content_base64) {
        Ok(b) => b,
        Err(e) => return err(e),
    };
    let parsed = match cfg.convert(&filename, &bytes).await {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    // 薄文本层 PDF（正文在图像里）：wrapper 渲染页图 → 逐页 VLM 转录
    if !parsed.vision_pages.is_empty() {
        return ingest_via_vision_pages(
            state,
            filename,
            ws,
            parsed.vision_pages,
            doc_meta,
            content_base64,
        )
        .await;
    }
    let stem = file_stem(&filename);
    finish_markdown_ingest(
        &state,
        &ws,
        &format!("{stem}.parsed.md"),
        &parsed.md,
        doc_meta,
        &cfg.provider,
    )
    .await
}

/// 薄文本层 PDF 视觉 OCR（**异步任务模型**）：wrapper 渲染页图后立即返回
/// 任务回执（202 + task_id），逐页 VLM 转录在后台任务跑；客户端轮询
/// `GET /v1/ingest/tasks/{id}` 取逐页进度/结果。与图片通道同 doctrine：
/// 无凭据 = 清晰拒绝；逐页 120s 超时；token 计入当日计量。提示词要求
/// 忽略重复灰色水印/横幅装饰文本。
async fn ingest_via_vision_pages(
    state: AppState,
    filename: String,
    ws: String,
    pages: Vec<String>,
    doc_meta: DocMeta,
    content_base64: String,
) -> Response {
    let Some(llm) = state.llm.clone() else {
        return err(CogMemError::Invalid(
            "image-based PDF requires configured LLM credentials (VLM) for page OCR; zero-LLM mode has no vision path"
                .into(),
        ));
    };
    let pages_total = pages.len();
    let task_id = state.tasks.create(&ws, &filename, pages_total as u32);
    // 任务行持久化（源文档 base64 + DocMeta 快照）：重启后轮询可续跑/读终态。
    // 持久化失败仅日志（续跑能力降级，摄取主路径不受影响）。
    let meta_json = serde_json::to_string(&doc_meta).unwrap_or_else(|_| "{}".to_string());
    {
        let (tid, ws_p, fn_p) = (task_id.clone(), ws.clone(), filename.clone());
        let eng = state.engine.clone();
        match tokio::task::spawn_blocking(move || {
            eng.writer().write_json(move |conn| {
                crate::ingest_tasks::db_create(
                    conn,
                    &tid,
                    &ws_p,
                    &fn_p,
                    pages_total as i64,
                    &meta_json,
                    &content_base64,
                    &cogmem_core::store::actor::now_rfc3339(),
                )?;
                Ok(json!({}))
            })
        })
        .await
        {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::debug!(error = %e, "vision task db_create failed (resume degraded)"),
            Err(e) => tracing::debug!(error = %e, "vision task db_create join failed"),
        }
    }
    let poll_url = format!("/v1/ingest/tasks/{task_id}");
    let resp_filename = filename.clone();
    let st = state.clone();
    let tid = task_id.clone();
    tokio::spawn(async move {
        run_vision_ocr(st, tid, filename, ws, pages, Vec::new(), doc_meta, llm).await;
    });
    (
        StatusCode::ACCEPTED,
        Json(json!({
            "task_id": task_id,
            "status": "transcribing",
            "filename": resp_filename,
            "pages_total": pages_total,
            "poll_url": poll_url,
        })),
    )
        .into_response()
}

/// 失败 + 终态持久化（铁律 8 如实报错；持久化保证重启后终态仍可读）。
async fn fail_task(state: &AppState, task_id: &str, error: String) {
    state.tasks.fail(task_id, error.clone());
    mirror_task_finish(state, task_id, TaskStatus::Failed, None, Some(&error)).await;
}

/// 任务终态持久化（经写者 Actor；失败仅日志——不影响内存面与摄取结果）。
async fn mirror_task_finish(
    state: &AppState,
    task_id: &str,
    status: TaskStatus,
    result: Option<&Value>,
    error: Option<&str>,
) {
    let eng = state.engine.clone();
    let tid = task_id.to_string();
    let result = result.cloned();
    let error = error.map(str::to_string);
    match tokio::task::spawn_blocking(move || {
        eng.writer().write_json(move |conn| {
            crate::ingest_tasks::db_finish(
                conn,
                &tid,
                status,
                result.as_ref(),
                error.as_deref(),
                &cogmem_core::store::actor::now_rfc3339(),
            )?;
            Ok(json!({}))
        })
    })
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::debug!(error = %e, "vision task finish mirror failed"),
        Err(e) => tracing::debug!(error = %e, "vision task finish mirror join failed"),
    }
}

/// 后台执行：逐页 VLM 转录 → 增量更新任务进度 → 拼接 Markdown 回灌标准管道。
/// 任一页失败/超时即如实标记任务 failed（铁律 8，不静默降级）；完成时把
/// 摄取报告存入任务 result。`done[i]` = 续跑时已持久化的逐页转录（Some 跳过
/// VLM 直接复用）；逐页文本与终态经写者 Actor 持久化（断点续跑依据）。
async fn run_vision_ocr(
    state: AppState,
    task_id: String,
    filename: String,
    ws: String,
    pages: Vec<String>,
    done: Vec<Option<String>>,
    doc_meta: DocMeta,
    llm: Arc<cogmem_core::config::model_router::LlmRouter>,
) {
    const PAGE_PROMPT: &str = "把这一页文档内容转录为 Markdown，供认知记忆语料使用：忠实转录正文/标题/表格内容；忽略重复的灰色水印/横幅装饰文本；若本页无正文内容，只输出 [EMPTY]。只输出 Markdown。";
    const PAGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
    let mut sections = Vec::new();
    for (i, b64) in pages.iter().enumerate() {
        // 续跑：已持久化转录的页跳过 VLM，直接复用文本
        let text = match done.get(i).and_then(|o| o.clone()) {
            Some(t) => t,
            None => {
                let bytes = match cogmem_core::store::okf::base64_decode(b64) {
                    Ok(b) => b,
                    Err(e) => {
                        fail_task(&state, &task_id, e.to_string()).await;
                        return;
                    }
                };
                let outcome =
                    tokio::time::timeout(PAGE_TIMEOUT, llm.transcribe_image(PAGE_PROMPT, &bytes, "png"))
                        .await;
                let reply = match outcome {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => {
                        fail_task(&state, &task_id, e.to_string()).await;
                        return;
                    }
                    Err(_) => {
                        fail_task(
                            &state,
                            &task_id,
                            format!("vision transcription timed out (120s) at page {}", i + 1),
                        )
                        .await;
                        return;
                    }
                };
                state.metrics.add_llm_tokens(reply.input_tokens + reply.output_tokens);
                let t = reply.text.trim().to_string();
                // 逐页文本持久化（续跑跳过依据；经写者 Actor）
                let (tid_p, t_p) = (task_id.clone(), t.clone());
                let eng = state.engine.clone();
                match tokio::task::spawn_blocking(move || {
                    eng.writer().write_json(move |conn| {
                        crate::ingest_tasks::db_page(
                            conn,
                            &tid_p,
                            i as i64,
                            &t_p,
                            &cogmem_core::store::actor::now_rfc3339(),
                        )?;
                        Ok(json!({}))
                    })
                })
                .await
                {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => tracing::debug!(error = %e, "vision page persist failed"),
                    Err(e) => tracing::debug!(error = %e, "vision page persist join failed"),
                }
                t
            }
        };
        state.tasks.update_progress(&task_id, (i + 1) as u32);
        if text.is_empty() || text == "[EMPTY]" {
            continue; // 无正文页如实跳过
        }
        sections.push(format!("## page:{}\n\n{}", i + 1, text));
    }
    if sections.is_empty() {
        fail_task(
            &state,
            &task_id,
            "vision OCR produced no body content for any page".into(),
        )
        .await;
        return;
    }
    let stem = file_stem(&filename);
    let meta = DocMeta {
        origin: Some("vision-ocr".into()),
        ..doc_meta
    };
    match run_markdown_ingest(
        &state,
        &ws,
        &format!("{stem}.vision.md"),
        &sections.join("\n\n"),
        meta,
        "vision-ocr",
    )
    .await
    {
        Ok(v) => {
            state.tasks.succeed(&task_id, v.clone());
            mirror_task_finish(&state, &task_id, TaskStatus::Done, Some(&v), None).await;
        }
        Err(e) => fail_task(&state, &task_id, e.to_string()).await,
    }
}

/// 懒续跑：持久行 transcribing 且无活 runner → 重渲染页图（parser-service）
/// → 跳过已持久化转录的页 → 续跑剩余页（复用 [`run_vision_ocr`]）。无 LLM /
/// 无配置 / 重渲染失败 → 终态 failed 持久化如实（铁律 8，不静默挂起）。
async fn spawn_vision_resume(state: AppState, row: DbTask) {
    let Some(llm) = state.llm.clone() else {
        fail_task(
            &state,
            &row.id,
            "resume requires configured LLM credentials (VLM); zero-LLM mode cannot resume".into(),
        )
        .await;
        return;
    };
    if !state.tasks.attach_resume(
        &row.id,
        &row.workspace_id,
        &row.filename,
        row.pages_total,
        row.pages_done,
    ) {
        return; // 并发轮询已挂载 / 活 runner 在跑
    }
    let st = state.clone();
    let (tid, ws, filename, meta_json, source) = (
        row.id.clone(),
        row.workspace_id.clone(),
        row.filename.clone(),
        row.meta_json.clone(),
        row.source_b64.clone(),
    );
    tokio::spawn(async move {
        let doc_meta: DocMeta = meta_json
            .as_deref()
            .and_then(|m| serde_json::from_str(m).ok())
            .unwrap_or_default();
        let Some(src) = source else {
            fail_task(&st, &tid, "resume has no source document (source_b64 cleared)".into())
                .await;
            return;
        };
        let Some(cfg) = crate::parser_service::ParserServiceConfig::load(st.engine.home()) else {
            fail_task(&st, &tid, "resume requires parser-service config".into()).await;
            return;
        };
        let bytes = match cogmem_core::store::okf::base64_decode(&src) {
            Ok(b) => b,
            Err(e) => {
                fail_task(&st, &tid, e.to_string()).await;
                return;
            }
        };
        let pages = match cfg.convert(&filename, &bytes).await {
            Ok(p) if !p.vision_pages.is_empty() => p.vision_pages,
            Ok(_) => {
                fail_task(&st, &tid, "resume re-convert produced no vision pages".into()).await;
                return;
            }
            Err(e) => {
                fail_task(&st, &tid, format!("resume re-convert failed: {e}")).await;
                return;
            }
        };
        let done_pages = match tokio::task::spawn_blocking({
            let eng = st.engine.clone();
            let tid2 = tid.clone();
            move || -> cogmem_core::error::Result<Vec<(i64, String)>> {
                let conn = eng.read_conn()?;
                crate::ingest_tasks::db_done_pages(&conn, &tid2)
            }
        })
        .await
        {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                tracing::debug!(error = %e, "resume done-pages read failed (treat as none)");
                Vec::new()
            }
            Err(e) => {
                tracing::debug!(error = %e, "resume done-pages join failed (treat as none)");
                Vec::new()
            }
        };
        let done: Vec<Option<String>> = pages
            .iter()
            .enumerate()
            .map(|(i, _)| {
                done_pages
                    .iter()
                    .find(|(idx, _)| *idx == i as i64)
                    .map(|(_, t)| t.clone())
            })
            .collect();
        run_vision_ocr(st, tid, filename, ws, pages, done, doc_meta, llm).await;
    });
}

/// `GET /v1/ingest/tasks/{id}` — 视觉 OCR 任务进度/结果轮询（admin；与 ingest
/// 同鉴权）。status: transcribing（pages_done/total 递增）| done（result 携带
/// 摄取报告）| failed（error 携带原因）。内存 miss → 读持久行（重启/TTL 驱逐
/// 后仍可读终态；transcribing 且无活 runner → 懒续跑）。两者皆无 → 清晰 400。
async fn ingest_task_status(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if let Some(task) = state.tasks.get(&id) {
        return (StatusCode::OK, Json(task.to_json())).into_response();
    }
    let engine = state.engine.clone();
    let id_r = id.clone();
    let row = match tokio::task::spawn_blocking(move || -> cogmem_core::error::Result<Option<DbTask>> {
        let conn = engine.read_conn()?;
        crate::ingest_tasks::db_load(&conn, &id_r)
    })
    .await
    {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return err(e),
        Err(join) => return err(CogMemError::Invalid(format!("task join failed: {join}"))),
    };
    let Some(row) = row else {
        return err(CogMemError::Invalid(format!("unknown or expired ingest task: {id}")));
    };
    if row.status == TaskStatus::Transcribing {
        spawn_vision_resume(state.clone(), row.clone()).await;
    }
    let mut v = json!({
        "task_id": row.id,
        "workspace_id": row.workspace_id,
        "filename": row.filename,
        "status": match row.status {
            TaskStatus::Transcribing => "transcribing",
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
        },
        "pages_total": row.pages_total,
        "pages_done": row.pages_done,
    });
    if let Some(r) = &row.result {
        v["result"] = r.clone();
    }
    if let Some(e) = &row.error {
        v["error"] = json!(e);
    }
    (StatusCode::OK, Json(v)).into_response()
}

/// 图片路径（多模态导入）：bytes → VLM 转录 Markdown → 标准管道。
/// 无 LLM 凭据 = 清晰拒绝（图片通道依赖模型，确定性管道不受影响）；
/// 转录失败/超时如实报错。token 计入当日计量。
async fn ingest_via_vision(
    state: AppState,
    filename: String,
    content_base64: String,
    ws: String,
    doc_meta: DocMeta,
) -> Response {
    let Some(llm) = state.llm.clone() else {
        return err(CogMemError::Invalid(
            "image ingestion requires configured LLM credentials (VLM); zero-LLM mode has no vision path"
                .into(),
        ));
    };
    let bytes = match cogmem_core::store::okf::base64_decode(&content_base64) {
        Ok(b) => b,
        Err(e) => return err(e),
    };
    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    const VISION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
    let prompt = "把这张图片转录/描述为 Markdown，供认知记忆语料使用：文档/截图/白板中的文字请忠实转录；照片请描述关键内容。只输出 Markdown。";
    let outcome =
        tokio::time::timeout(VISION_TIMEOUT, llm.transcribe_image(prompt, &bytes, &ext)).await;
    let reply = match outcome {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return err(e),
        Err(_) => {
            return err(CogMemError::Invalid("vision transcription timed out (120s)".into()))
        }
    };
    state.metrics.add_llm_tokens(reply.input_tokens + reply.output_tokens);
    let stem = file_stem(&filename);
    finish_markdown_ingest(&state, &ws, &format!("{stem}.vlm.md"), &reply.text, doc_meta, "vlm")
        .await
}

fn file_stem(filename: &str) -> String {
    filename
        .rsplit_once('.')
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| filename.to_string())
}

/// Markdown 文本回灌标准摄取管道（与本地 .md 完全相同的脱敏/去重/信任档/RYOW 面）；
/// 文件名标注解析来源（.parsed.md / .vlm.md），响应附 parsed_by；
/// `doc_meta` 携带文档级生效期/废止替代（PRD P0）。
async fn finish_markdown_ingest(
    state: &AppState,
    ws: &str,
    md_filename: &str,
    md: &str,
    doc_meta: DocMeta,
    via: &str,
) -> Response {
    match run_markdown_ingest(state, ws, md_filename, md, doc_meta, via).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => err(e),
    }
}

/// Markdown 回灌核心：经写者 Actor 落库，返回摄取报告（含 parsed_by）。
/// 同步响应（`finish_markdown_ingest`）与视觉 OCR 后台任务共用同一落库面。
async fn run_markdown_ingest(
    state: &AppState,
    ws: &str,
    md_filename: &str,
    md: &str,
    doc_meta: DocMeta,
    via: &str,
) -> Result<Value, CogMemError> {
    let b64 = cogmem_core::store::okf::base64_encode(md.as_bytes());
    let engine = state.engine.clone();
    let ws = ws.to_string();
    let md_filename = md_filename.to_string();
    let via = via.to_string();
    let extract_ws = ws.clone();
    let extract_filename = md_filename.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .ingest_document_with_meta(&ws, &md_filename, &b64, Some(doc_meta))
    });
    match fut.await {
        Ok(Ok(report)) => {
            let mut v = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
            v["parsed_by"] = json!(via);
            // 摄取后后台实体抽取锚定（知识图谱实体层；无 LLM 自动跳过）
            spawn_entity_extraction(state, &extract_ws, &extract_filename);
            Ok(v)
        }
        Ok(Err(e)) => Err(e),
        Err(join) => Err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

// ── 摄取后实体抽取锚定（知识图谱实体层：LLM 抽取 + 确定性锚定） ──────────

/// 文档摄取后的 fire-and-forget 后台实体抽取：无 LLM → 跳过（fail-soft，铁律
/// 8——抽取是增强、不阻断摄取）；有 LLM → spawn 后台任务从文档单元抽实体并
/// 锚定（ontology_anchor 边）。失败仅日志、不影响摄取结果（摄取已提交）。
/// 也被 graph 的实体回填端点复用（`crate::graph::backfill_entities`）。
/// 抽取 LLM 并发上限（v2 回填限流收口，2026-12-14）：backfill 与摄取钩子
/// 逐文档 fire-and-forget 一个任务——文档量级化后网关被无界并发打；进程级
/// 信号量封顶并发 `complete` 调用，超额排队（背压而非拒绝，行为小规模不变）。
const EXTRACT_MAX_CONCURRENCY: usize = 2;

fn extract_semaphore() -> &'static tokio::sync::Semaphore {
    static SEM: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    SEM.get_or_init(|| tokio::sync::Semaphore::new(EXTRACT_MAX_CONCURRENCY))
}

pub(crate) fn spawn_entity_extraction(state: &AppState, ws: &str, filename: &str) {
    if state.llm.is_none() {
        return;
    }
    let st = state.clone();
    let ws = ws.to_string();
    let filename = filename.to_string();
    tokio::spawn(async move {
        let _permit = extract_semaphore().acquire().await; // 限流：封顶并发抽取
        run_entity_extraction(st, ws, filename).await;
    });
}

/// 后台执行：文档单元 gist 拼接 → `llm.complete` 抽实体 → 解析 → 写者锚定
/// （canonical_entities 去重 + ontology_anchor 边）。逐单元全文锚定在 core
/// （[`entity_extract::anchor_document_entities`]），此处只做异步编排。
async fn run_entity_extraction(state: AppState, ws: String, filename: String) {
    use std::time::Duration;
    const EXTRACT_TIMEOUT: Duration = Duration::from_secs(90);
    const EXTRACTION_MAX_CHARS: usize = 20_000;
    let Some(llm) = state.llm.clone() else { return };

    // 1. 抽取输入：文档单元 gist 拼接（封顶，上下文友好）
    let (engine, ws_r, filename_r) = (state.engine.clone(), ws.clone(), filename.clone());
    let text = match tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        entity_extract::document_extraction_text(&conn, &ws_r, &filename_r, EXTRACTION_MAX_CHARS)
    })
    .await
    {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "entity extraction: unit read failed");
            return;
        }
        Err(e) => {
            tracing::debug!(error = %e, "entity extraction: read join failed");
            return;
        }
    };
    if text.trim().is_empty() {
        return;
    }

    // 2. LLM 抽取（synthesis 模型；token 计入当日计量）
    let prompt = entity_extract::extraction_prompt(&text);
    let reply = match tokio::time::timeout(EXTRACT_TIMEOUT, llm.complete(&prompt, true)).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "entity extraction: llm failed");
            return;
        }
        Err(_) => {
            tracing::debug!("entity extraction: llm timeout");
            return;
        }
    };
    state.metrics.add_llm_tokens(reply.input_tokens + reply.output_tokens);

    // 3. 解析 → 写者锚定（确定性名匹配，Zero-LLM）
    let entities = entity_extract::parse_entities(&reply.text);
    if entities.is_empty() {
        return;
    }
    let engine = state.engine.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let now = cogmem_core::store::actor::now_rfc3339();
        let result = engine.writer().write_json(move |conn| {
            let rep = entity_extract::anchor_document_entities(conn, &ws, &filename, &entities, &now)?;
            serde_json::to_value(rep).map_err(Into::into)
        });
        if let Err(e) = &result {
            tracing::debug!(error = %e, "entity extraction: anchor write failed");
        }
        result
    })
    .await;
}

/// `POST /v1/digest/batch` — 批量裁决（admin；idempotency_key 重放返回既有结果）。
async fn digest_batch(
    State(state): State<AppState>,
    Json(req): Json<proposal::BatchRequest>,
) -> Response {
    let ws = req
        .workspace_id
        .clone()
        .unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let mut req = req;
            req.workspace_id = Some(ws.clone());
            proposal::batch_review(conn, &ws, &req)
        })
    });
    json_task_result(fut).await
}

// ── SSE 事件流（issue #2，SPEC §4.2） ──────────────────────────────────

#[derive(Deserialize)]
struct EventsQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    caller_id: Option<String>,
    /// 回放游标（不含）；缺省 0 = 全缓冲回放
    #[serde(default)]
    since: Option<u64>,
}

/// 过滤：workspace 必配；caller 仅对带 caller 的事件生效（全局事件放行）。
fn ev_matches(ev: &crate::events::CogEvent, ws: &Option<String>, caller: &Option<String>) -> bool {
    let (ev_ws, ev_caller) = ev.filter_keys();
    if let Some(w) = ws {
        if ev_ws != w {
            return false;
        }
    }
    if let Some(c) = caller {
        if let Some(ec) = ev_caller {
            if ec != c {
                return false;
            }
        }
    }
    true
}

/// `GET /v1/events/poll` — 游标回放（JSON；可测且兼容不支持 SSE 的宿主）。
async fn events_poll(State(state): State<AppState>, Query(q): Query<EventsQuery>) -> Response {
    let since = q.since.unwrap_or(0);
    let events: Vec<_> = state
        .events
        .buffer_since(since)
        .into_iter()
        .filter(|e| ev_matches(&e.event, &q.workspace_id, &q.caller_id))
        .collect();
    (
        StatusCode::OK,
        Json(json!({ "events": events, "cursor": state.events.latest_cursor() })),
    )
        .into_response()
}

/// `GET /v1/events` — SSE 实时流：先回放（since 之后），再直播，游标去重。
/// 先订阅后读缓冲 → 无间隙；直播断开（Disconnected）即结束流，
/// 宿主带 `since` 重连补齐（Lagged 缺口同理）。
async fn events_sse(State(state): State<AppState>, Query(q): Query<EventsQuery>) -> Response {
    use crate::events::SeededEvent;
    use axum::body::Bytes;
    use std::collections::VecDeque;

    struct EventStream {
        /// 回放积压（手动排空，无流包装）
        replay: VecDeque<SeededEvent>,
        live: tokio_stream::wrappers::BroadcastStream<SeededEvent>,
        /// 直播已结束（断开后钉死为 None，避免重复 poll）
        ended: bool,
        /// 已发出的最大游标（去重：先订阅后回放可能与直播重叠）
        last_sent: u64,
        ws: Option<String>,
        caller: Option<String>,
    }

    fn frame(ev: &SeededEvent) -> Bytes {
        let data = serde_json::to_string(&ev.event).unwrap_or_default();
        Bytes::from(format!("id: {}\ndata: {}\n\n", ev.cursor, data))
    }

    impl futures_core::Stream for EventStream {
        type Item = Result<Bytes, std::convert::Infallible>;

        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            use std::task::Poll;
            let this = self.as_mut().get_mut();
            // 1) 回放积压（游标去重 + 过滤）
            while let Some(ev) = this.replay.pop_front() {
                if ev.cursor <= this.last_sent {
                    continue;
                }
                this.last_sent = ev.cursor;
                if ev_matches(&ev.event, &this.ws, &this.caller) {
                    return Poll::Ready(Some(Ok(frame(&ev))));
                }
            }
            // 2) 直播
            if this.ended {
                return Poll::Ready(None);
            }
            match futures_core::Stream::poll_next(std::pin::Pin::new(&mut this.live), cx) {
                Poll::Ready(Some(Ok(ev))) => {
                    if ev.cursor <= this.last_sent {
                        cx.waker().wake_by_ref();
                        return Poll::Pending;
                    }
                    this.last_sent = ev.cursor;
                    if ev_matches(&ev.event, &this.ws, &this.caller) {
                        Poll::Ready(Some(Ok(frame(&ev))))
                    } else {
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    }
                }
                // Lagged：跳过缺口（宿主带 since 重连补齐）
                Poll::Ready(Some(Err(_))) => {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
                // Disconnected：直播结束
                Poll::Ready(None) => {
                    this.ended = true;
                    Poll::Ready(None)
                }
                Poll::Pending => Poll::Pending,
            }
        }
    }

    let since = q.since.unwrap_or(0);
    let rx = state.events.subscribe(); // 先订阅后回放 → 无间隙
    let stream = EventStream {
        replay: state.events.buffer_since(since).into(),
        live: tokio_stream::wrappers::BroadcastStream::new(rx),
        ended: false,
        last_sent: since,
        ws: q.workspace_id,
        caller: q.caller_id,
    };
    (
        [
            ("content-type", "text/event-stream"),
            ("cache-control", "no-store"),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response()
}

// ── 跨区记忆桥接（issue #7，SPEC §4.2 /v1/bridges） ────────────────────

#[derive(Deserialize)]
struct BridgeQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

#[derive(Deserialize)]
struct BridgeBody {
    #[serde(default)]
    workspace_id: Option<String>,
    target_workspace_id: String,
    /// beliefs_only（默认，仅语义信念）| all（语义+情景）
    #[serde(default)]
    scope_filter: Option<String>,
}

/// `GET /v1/bridges` — 出向桥接列表（read_only）。
async fn list_bridges(State(state): State<AppState>, Query(q): Query<BridgeQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        cogmem_core::store::bridges::list(&conn, &ws)
    });
    match fut.await {
        Ok(Ok(rows)) => (StatusCode::OK, Json(serde_json::to_value(&rows).unwrap())).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// `POST /v1/bridges` — 建立桥接（admin；幂等）。
async fn create_bridge(State(state): State<AppState>, Json(body): Json<BridgeBody>) -> Response {
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let target = body.target_workspace_id;
    let scope = body.scope_filter;
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .write_json(move |conn| -> Result<serde_json::Value, CogMemError> {
                let bridge =
                    cogmem_core::store::bridges::create(conn, &ws, &target, scope.as_deref())?;
                serde_json::to_value(bridge).map_err(Into::into)
            })
    });
    json_task_result(fut).await
}

/// `DELETE /v1/bridges?workspace_id=&target_workspace_id=` — 拆除桥接（admin）。
async fn delete_bridge(
    State(state): State<AppState>,
    Query(q): Query<BridgeBody>,
) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let target = q.target_workspace_id.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let removed = cogmem_core::store::bridges::delete(conn, &ws, &target)?;
            Ok(json!({ "removed": removed }))
        })
    });
    json_task_result(fut).await
}

// ── 提案驳回（P8） ─────────────────────────────────────────────────────

/// `POST /v1/proposals/{id}/reject` — 驳回待审提案（admin；仅 pending 可驳）。
async fn reject_proposal(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Option<WorkspaceBody>>,
) -> Response {
    let ws = body
        .and_then(|b| b.workspace_id)
        .unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            cogmem_core::ontology::proposal::reject_proposal(conn, &ws, &id)?;
            Ok(json!({ "proposal_id": id, "status": "rejected" }))
        })
    });
    json_task_result(fut).await
}

// ── 首页只读聚合（P1b） ────────────────────────────────────────────────

/// `GET /v1/stats` — 统计磁贴计数（read_only）。
async fn stats(State(state): State<AppState>, Query(q): Query<ProposalsQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        crate::stats::stats(&conn, &ws)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// `GET /v1/activity` — 按日活动日历（read_only）。
async fn activity(State(state): State<AppState>, Query(q): Query<ProposalsQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        crate::stats::activity(&conn, &ws)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}
