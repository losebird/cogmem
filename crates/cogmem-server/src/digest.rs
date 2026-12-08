//! 批审增量 REST（FX2）：草稿列表（含同主题冲突对）+ 入档/矛盾三选一裁决。
//!
//! - `GET /v1/digest/drafts`：read_only（auth.rs FX2 块）；
//! - `POST /v1/digest/drafts/{id}/decide`：admin，经写者 Actor（RYOW Outbox），
//!   `idempotency_key` 重放返回既有结果；状态已变 → 409。
//!
//! 注意：低风险清理（`/v1/digest/machine-scan` 与 `/v1/digest/cleanup/apply`）
//! 是并行增量的契约面，不在本模块实现（前端按契约接线，404 时如实提示）。

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Json;
use axum::Router;
use cogmem_core::error::CogMemError;
use serde::Deserialize;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/digest/drafts", get(list_drafts))
        .route("/v1/digest/drafts/{id}/decide", post(decide_draft))
}

fn err(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        code,
        Json(serde_json::json!({ "error": e.to_string() })),
    )
        .into_response()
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
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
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
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}