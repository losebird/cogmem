//! digest 批审 REST：低风险清理子流（数据质量治理）+ 草稿列表与入档/矛盾裁决。
//!
//! - `GET /v1/digest/machine-scan`：机器形态记忆扫描（read_only 档，只读聚合）；
//! - `POST /v1/digest/cleanup/apply`：批量静音/软删（admin 档治理动作；
//!   idempotency_key 重放返回既有结果，batch_runs 台账 `digestcleanup:` 前缀隔离）；
//! - `GET /v1/digest/drafts`：草稿列表含同主题冲突对（read_only）；
//! - `POST /v1/digest/drafts/{id}/decide`：archive/discard/adopt_new/keep_old/
//!   keep_both（admin，经写者 Actor RYOW Outbox，idempotency_key 重放收敛）。
//!
//! 读走 `Engine::read_conn`（spawn_blocking 让路 tokio）；写一律经 Writer
//! Actor（单写者铁律 + RYOW Outbox：清理/裁决后检索、图投影即刻退出）。
//! 能力分级见 `auth::min_scope_for`。机器形态判定与蒸馏闸门、wiki 净化
//! 共用 `cogmem_core::textshape`（单一真相）。

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use cogmem_core::error::CogMemError;
use serde::Deserialize;
use serde_json::json;

use crate::state::AppState;

/// 路由面（routes.rs merge 挂载；路径含 /v1/digest 前缀）。
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/digest/machine-scan", get(machine_scan))
        .route("/v1/digest/cleanup/apply", post(cleanup_apply))
        .route("/v1/digest/drafts", get(list_drafts))
        .route("/v1/digest/drafts/{id}/decide", post(decide_draft))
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

/// `GET /v1/digest/machine-scan` — 机器形态记忆扫描（read_only）。
/// 返回活跃非静音且 gist 为机器形态的记忆 `{items: [{id, gist_preview,
/// unit_type, created_at}]}`（低风险清理候选面）。
async fn machine_scan(State(state): State<AppState>, Query(q): Query<WsQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        cogmem_core::memory::cleanup::machine_scan(&conn, &ws)
    });
    match fut.await {
        Ok(Ok(items)) => (StatusCode::OK, Json(json!({ "items": items }))).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize)]
struct CleanupBody {
    #[serde(default)]
    workspace_id: Option<String>,
    ids: Vec<String>,
    /// mute | delete
    action: String,
    /// 幂等键：同 (workspace, key) 重放返回既有结果（replayed=true）。
    idempotency_key: String,
}

/// `POST /v1/digest/cleanup/apply` — 批量清理（admin）。
/// `mute` = 置 muted=1（可逆，「不再召回」同语义）；`delete` = 软删
/// （lifecycle_state='removed'，P2 批量删除同语义）。缺失/已处理 ids 进
/// skipped 报告（再跑收敛到同一末态，不报错）。
async fn cleanup_apply(State(state): State<AppState>, Json(body): Json<CleanupBody>) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.clone().unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .digest_cleanup(&ws, &body.ids, &body.action, &body.idempotency_key)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize)]
struct DraftsQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// `GET /v1/digest/drafts` — 草稿列表（含 conflicts_with；read_only）。
async fn list_drafts(State(state): State<AppState>, Query(q): Query<DraftsQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        cogmem_core::memory::digest_review::list_drafts(&conn, &ws)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => task_err(join),
    }
}

#[derive(Deserialize)]
struct DecideBody {
    #[serde(default)]
    workspace_id: Option<String>,
    /// archive | discard | adopt_new | keep_old | keep_both
    decision: String,
    idempotency_key: String,
}

/// `POST /v1/digest/drafts/{id}/decide` — 入档/丢弃/矛盾三选一（admin）。
async fn decide_draft(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<DecideBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body
        .workspace_id
        .unwrap_or_else(|| state.default_workspace());
    let decision = body.decision.clone();
    let key = body.idempotency_key.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .digest_decide(&ws, &id, &decision, &key)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => task_err(join),
    }
}