//! REST 路由与处理器（SPEC §4.2 Phase 1 子集）。
//!
//! 所有 SQLite 阻塞调用经 `spawn_blocking` 让路 tokio 工作线程；
//! 写操作一律经 Writer Actor（RYOW / 单写者铁律）。

use std::sync::atomic::Ordering;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Json;
use cogmem_core::error::CogMemError;
use cogmem_core::store::actor::ObserveRequest;
use cogmem_core::store::{backup, vfs, working_memory};
use serde::Deserialize;
use serde_json::json;

use crate::auth::require_auth;
use crate::state::AppState;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/observe", post(observe))
        .route("/v1/working-memory", get(get_working_memory).put(put_working_memory))
        .route("/v1/redact/preview", post(redact_preview))
        .route("/v1/redact/commit", post(redact_commit))
        .route("/v1/rebuild", post(rebuild))
        .route("/v1/search", get(search))
        .route("/v1/fs/ls", get(fs_ls))
        .route("/v1/fs/cat", get(fs_cat))
        .route("/v1/fs/grep", get(fs_grep))
        .route("/v1/metrics", get(metrics))
        .route("/v1/export", get(export))
        .route("/v1/restore", post(restore))
        .route("/v1/projection/status", get(projection_status))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_auth,
        ))
        .with_state(state)
}

fn err(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(json!({ "error": e.to_string() }))).into_response()
}

// ── health ─────────────────────────────────────────────────────────────

async fn health(State(state): State<AppState>) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "version": state.version,
            "uptime_secs": state.started_at.elapsed().as_secs(),
            "zero_llm": true,
        })),
    )
        .into_response()
}

// ── observe ────────────────────────────────────────────────────────────

async fn observe(State(state): State<AppState>, Json(req): Json<ObserveRequest>) -> Response {
    let engine = state.engine.clone();
    match tokio::task::spawn_blocking(move || engine.writer().observe(req)).await {
        Ok(Ok(result)) => {
            state
                .metrics
                .observe_total
                .fetch_add(1, Ordering::Relaxed);
            (StatusCode::OK, Json(serde_json::to_value(&result).unwrap())).into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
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
}

async fn search(State(state): State<AppState>, Query(q): Query<SearchQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let query = q.q;
    let limit = q.limit;
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        backup::search(&conn, &ws, &query, limit)
    });
    match fut.await {
        Ok(Ok(hits)) => {
            state.metrics.searches.fetch_add(1, Ordering::Relaxed);
            (StatusCode::OK, Json(json!({ "hits": hits }))).into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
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
    let path_resp = path.clone();
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        vfs::cat(&conn, &ws, &path, lines)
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
        vfs::grep(&conn, &ws, &pattern, &prefix, limit)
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
    if !opts.plain && passphrase.is_none() {
        return err(CogMemError::Invalid(
            "encrypted export requires x-cogmem-passphrase header".into(),
        ));
    }

    let ws_for_task = ws.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, CogMemError> {
        let manifest = engine.export_package(&ws_for_task, &opts)?;
        if opts.plain {
            Ok(serde_json::to_vec_pretty(&manifest)?)
        } else {
            cogmem_core::store::okf::encrypt_package(&manifest, passphrase.as_deref().unwrap())
        }
    });
    match fut.await {
        Ok(Ok(bytes)) => {
            let filename = format!("cogmem-{ws}-okf.bin");
            (
                StatusCode::OK,
                [
                    ("content-type", "application/octet-stream"),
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
    (
        StatusCode::OK,
        Json(json!({
            "observe_total": m.observe_total.load(Ordering::Relaxed),
            "working_memory_puts": m.working_memory_puts.load(Ordering::Relaxed),
            "redact_commits": m.redact_commits.load(Ordering::Relaxed),
            "searches": m.searches.load(Ordering::Relaxed),
            "requests_rejected_401": m.requests_rejected_401.load(Ordering::Relaxed),
            "requests_rejected_403": m.requests_rejected_403.load(Ordering::Relaxed),
            "uptime_secs": state.started_at.elapsed().as_secs(),
        })),
    )
        .into_response()
}