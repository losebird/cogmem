//! 蒸馏队列 REST（P4）：队列状态 / 入队 / 立即消费 / 分诊候选 / 三选一裁决。
//!
//! 读走 `Engine::read_conn`（spawn_blocking 让路 tokio）；写一律经 Writer
//! Actor（单写者铁律）。消费逐项检查 `SleepGate`——前台会话活跃即让路，
//! 队列保持 queued（如实呈现，不假装失败）；Zero-LLM 下蒸馏为确定性
//! 启发式抽取，无模型 Key 照常消费。能力分级见 `auth::min_scope_for`：
//! GET 只读档，入队/消费/裁决为治理动作仅 admin。

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use cogmem_core::error::CogMemError;
use cogmem_core::memory::distill_queue::{self, BATCH_LIMIT};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

/// 单次消费上限（worker tick 与手动 process 共用）。
pub const PROCESS_BATCH: usize = BATCH_LIMIT;

/// 路由面（routes.rs merge 挂载；路径含 /v1/distill 前缀）。
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/distill/queue", get(queue_status))
        .route("/v1/distill/enqueue", post(enqueue))
        .route("/v1/distill/process", post(process))
        .route("/v1/distill/retry", post(retry_item))
        .route("/v1/distill/cancel", post(cancel_item))
        .route("/v1/distill/candidates", get(list_candidates))
        .route("/v1/distill/candidates/{id}/decide", post(decide))
}

fn err(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(json!({ "error": e.to_string() }))).into_response()
}

fn task_err(join: tokio::task::JoinError) -> Response {
    err(CogMemError::Invalid(format!("task join failed: {join}")))
}

#[derive(Deserialize)]
struct WsQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// `GET /v1/distill/queue` — 队列状态（项 + 计数 + 待分诊数）。
async fn queue_status(State(state): State<AppState>, Query(q): Query<WsQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        distill_queue::queue_status(&conn, &ws)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize)]
struct EnqueueBody {
    #[serde(default)]
    workspace_id: Option<String>,
    thread_id: String,
    /// 0（缺省）= 整段会话；>0 = 单条消息（转录视图逐条蒸馏）。
    #[serde(default)]
    msg_seq: Option<i64>,
}

/// `POST /v1/distill/enqueue` — 入队一条蒸馏请求（幂等）。
async fn enqueue(State(state): State<AppState>, Json(body): Json<EnqueueBody>) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let thread_id = body.thread_id.clone();
    let msg_seq = body.msg_seq.unwrap_or(0);
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let rep = distill_queue::enqueue(conn, &ws, &thread_id, msg_seq)?;
            serde_json::to_value(rep).map_err(Into::into)
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize, Default)]
struct ProcessBody {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// `POST /v1/distill/process` — 立即消费队列（后台 worker 之外的手动触发）。
/// 让路时返回 `{processed: 0, yielded: "foreground_active"|"recent_activity"}`，
/// 队列保持 queued（不是错误）。
async fn process(State(state): State<AppState>, Json(body): Json<Option<ProcessBody>>) -> Response {
    let body = body.unwrap_or_default();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            // 手动触发不过让路门（process_queued_manual）：用户显式点击
            // 还返回 yielded 在体验上等于「点了没反应」（三轮真机测试反馈）。
            let summary = distill_queue::process_queued_manual(conn, &ws, PROCESS_BATCH)?;
            serde_json::to_value(summary).map_err(Into::into)
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize)]
struct CandidatesQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    /// pending | accepted | merged | rejected；缺省全部。
    #[serde(default)]
    state: Option<String>,
}

#[derive(Deserialize)]
struct ItemBody {
    #[serde(default)]
    workspace_id: Option<String>,
    id: String,
}

/// POST /v1/distill/retry — 失败项重试（admin）：failed → queued。
async fn retry_item(State(state): State<AppState>, Json(body): Json<ItemBody>) -> Response {
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let id = body.id;
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| -> Result<serde_json::Value, CogMemError> {
            let done = distill_queue::retry(conn, &ws, &id)?;
            Ok(serde_json::json!({ "retried": done }))
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// POST /v1/distill/cancel — 排队项取消（admin）：queued → cancelled。
async fn cancel_item(State(state): State<AppState>, Json(body): Json<ItemBody>) -> Response {
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let id = body.id;
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| -> Result<serde_json::Value, CogMemError> {
            let done = distill_queue::cancel(conn, &ws, &id)?;
            Ok(serde_json::json!({ "cancelled": done }))
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `GET /v1/distill/candidates` — 分诊候选列表（含线程标题与源文摘录）。
async fn list_candidates(
    State(state): State<AppState>,
    Query(q): Query<CandidatesQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        distill_queue::list_candidates(&conn, &ws, q.state.as_deref())
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(json!({ "items": v }))).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize)]
struct DecideBody {
    #[serde(default)]
    workspace_id: Option<String>,
    /// accept | merge | reject
    decision: String,
    /// 幂等键：同 (workspace, key) 重放返回既有结果。
    idempotency_key: String,
    /// 候选现行 revision；不匹配 → 409（前端刷新后重试）。
    expected_revision: i64,
}

/// `POST /v1/distill/candidates/{id}/decide` — 分诊三选一裁决（经 Writer
/// Actor；入库记忆携带 origin_uri='thread://<thread_id>'，RYOW 即刻可检索）。
async fn decide(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<DecideBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let id_err = id.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().distill_decide(
            &ws,
            &id,
            &body.decision,
            &body.idempotency_key,
            body.expected_revision,
        )
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(CogMemError::NotFound(_))) => {
            err(CogMemError::NotFound(format!("candidate {id_err}")))
        }
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

