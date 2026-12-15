//! 会话 threads REST（P3）：列表/详情/转录/导入/导出/批量/watcher。
//!
//! 读走 `Engine::read_conn`（spawn_blocking 让路 tokio）；写一律经 Writer
//! Actor 闭包（单写者铁律）。能力分级见 `auth::min_scope_for`：GET 只读档，
//! 其余（导入/导出/删除/批量/watcher 控制）admin 档。

use std::sync::{Arc, Mutex};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use cogmem_core::error::CogMemError;
use cogmem_core::error::Result as CoreResult;
use cogmem_core::store::db::Engine;
use cogmem_core::store::redact::sha256_hex;
use cogmem_core::store::threads as core_threads;
use cogmem_core::store::threads::{ExportDoc, ImportInput};
use cogmem_core::store::watcher::{self, ScanReport};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

/// 嵌套路由（routes.rs 一行 nest 挂载到 /v1/threads）。
#[derive(Deserialize)]
struct RetitleQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// POST /v1/threads/retitles — 存量标题治理（admin）：标题机器形态的线程，
/// 从 thread_messages 首条非机器形态 user 消息重选标题（截 80 字）；
/// 无合格候选则保留原标题（诚实跳过）。
async fn retitles_threads(State(state): State<AppState>, Query(q): Query<RetitleQuery>) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| -> Result<serde_json::Value, CogMemError> {
            let mut stmt =
                conn.prepare("SELECT id, title, project FROM threads WHERE workspace_id = ?1")?;
            let rows: Vec<(String, String, String)> = stmt
                .query_map(rusqlite::params![ws], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .filter_map(|r| r.ok())
                .collect();
            let mut updated = 0usize;
            let mut skipped = 0usize;
            for (id, title, project) in rows {
                if !cogmem_core::textshape::is_machine_shaped(&title) {
                    skipped += 1;
                    continue;
                }
                // 回退链：user 消息 → 任意角色 → project 名；全无则保留原标题
                let mut cand: Option<String> = None;
                for role_filter in ["user", ""] {
                    let mut msg = conn.prepare(
                        "SELECT content FROM thread_messages
                          WHERE workspace_id = ?1 AND thread_id = ?2
                            AND (?3 = '' OR role = ?3)
                          ORDER BY seq LIMIT 500",
                    )?;
                    cand = msg
                        .query_map(rusqlite::params![ws, id, role_filter], |r| {
                            r.get::<_, String>(0)
                        })?
                        .filter_map(|r| r.ok())
                        .find(|c| {
                            !c.trim().is_empty()
                                && !cogmem_core::textshape::is_machine_shaped(c)
                        });
                    if cand.is_some() {
                        break;
                    }
                }
                let final_title = cand.or_else(|| {
                    let p = project.trim();
                    if p.is_empty() {
                        None
                    } else {
                        Some(p.chars().take(80).collect())
                    }
                });
                match final_title {
                    Some(c) => {
                        conn.execute(
                            "UPDATE threads SET title = ?2 WHERE id = ?1",
                            rusqlite::params![id, c.chars().take(80).collect::<String>()],
                        )?;
                        updated += 1;
                    }
                    None => skipped += 1,
                }
            }
            Ok(serde_json::json!({ "updated": updated, "skipped": skipped }))
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(list_threads))
        .route("/import", post(import_threads))
        .route("/bulk", post(bulk_threads))
        .route("/retitles", post(retitles_threads))
        .route("/watcher/status", get(watcher_status))
        .route("/watcher/start", post(watcher_start))
        .route("/watcher/stop", post(watcher_stop))
        .route("/watcher/scan", post(watcher_scan))
        .route("/{id}", get(get_thread).delete(delete_thread))
        .route("/{id}/transcript", get(get_transcript))
        .route("/{id}/export", get(export_thread))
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

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

/// `GET /v1/threads` — host 过滤 + 搜索 + 分页 + 已导入 hosts。
async fn list_threads(State(state): State<AppState>, Query(q): Query<ListQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        let (items, total) = core_threads::list_threads(
            &conn,
            &ws,
            q.host.as_deref(),
            q.q.as_deref(),
            q.limit.unwrap_or(50),
            q.offset.unwrap_or(0),
        )?;
        let hosts = core_threads::list_hosts(&conn, &ws)?;
        Ok(json!({ "items": items, "total": total, "hosts": hosts }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `GET /v1/threads/{id}` — 详情（含结果 chips）。
async fn get_thread(State(state): State<AppState>, Path(id): Path<String>, Query(q): Query<WsQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let id_err = id.clone();
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        core_threads::get_thread(&conn, &ws, &id)
    });
    match fut.await {
        Ok(Ok(Some(row))) => (StatusCode::OK, Json(row)).into_response(),
        Ok(Ok(None)) => err(CogMemError::NotFound(format!("thread {id_err}"))),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `GET /v1/threads/{id}/transcript` — 转录（seq 升序）。
async fn get_transcript(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WsQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let id_echo = id.clone();
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        core_threads::transcript(&conn, &ws, &id)
    });
    match fut.await {
        Ok(Ok(msgs)) => (
            StatusCode::OK,
            Json(json!({ "thread_id": id_echo, "messages": msgs })),
        )
            .into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `GET /v1/threads/{id}/export` — 规范导出文档（roundtrip-safe）。
async fn export_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WsQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        core_threads::export_document(&conn, &ws, &id)
    });
    match fut.await {
        Ok(Ok(doc)) => (StatusCode::OK, Json(doc)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize)]
struct ImportBody {
    #[serde(default)]
    workspace_id: Option<String>,
    /// 显式 host 覆盖；缺省按路径探测适配器。
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
}

/// `POST /v1/threads/import` — 单文件与批量导入。
///
/// 文件内容嗅探：带 `cogmem_thread_export` 标记 → 导出文档重导入；
/// 否则按适配器解析（Claude Code / Codex jsonl）。
async fn import_threads(State(state): State<AppState>, Json(body): Json<ImportBody>) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let host_override = body.host.clone();
    let paths = body.paths.clone();
    let fut = tokio::task::spawn_blocking(move || {
        if paths.is_empty() {
            return Err(CogMemError::Invalid("paths is required".into()));
        }
        let registry = watcher::default_registry();
        let mut out: Vec<Value> = Vec::with_capacity(paths.len());
        for path in &paths {
            let p = std::path::Path::new(path);
            let content = match std::fs::read_to_string(p) {
                Ok(c) => c,
                Err(e) => {
                    out.push(json!({ "path": path, "ok": false, "error": e.to_string() }));
                    continue;
                }
            };
            // 导出文档？（整文件单个 JSON 对象且带标记）
            if let Ok(v) = serde_json::from_str::<Value>(content.trim()) {
                if v.get("cogmem_thread_export").and_then(|x| x.as_u64()) == Some(1) {
                    let doc: ExportDoc = serde_json::from_value(v)?;
                    let ws2 = ws.clone();
                    let res = engine.writer().write_json(move |conn| {
                        let rep = core_threads::import_export_document(conn, &ws2, &doc)?;
                        serde_json::to_value(rep).map_err(Into::into)
                    });
                    match res {
                        Ok(v) => out.push(json!({ "path": path, "ok": true, "report": v })),
                        Err(e) => {
                            out.push(json!({ "path": path, "ok": false, "error": e.to_string() }))
                        }
                    }
                    continue;
                }
            }
            let host = host_override.clone().or_else(|| {
                registry
                    .iter()
                    .find(|ad| (ad.detect)(p))
                    .map(|ad| ad.host.to_string())
            });
            let Some(host) = host else {
                out.push(json!({
                    "path": path,
                    "ok": false,
                    "error": "cannot detect source host; pass host explicitly"
                }));
                continue;
            };
            let Some(ad) = registry.iter().find(|ad| ad.host == host) else {
                out.push(json!({ "path": path, "ok": false, "error": format!("unknown host {host}") }));
                continue;
            };
            let parsed = match (ad.parse)(p, &content) {
                Ok(s) => s,
                Err(e) => {
                    out.push(json!({ "path": path, "ok": false, "error": e.to_string() }));
                    continue;
                }
            };
            let input = ImportInput {
                host: host.clone(),
                session_id: parsed.session_id,
                source_path: path.clone(),
                content_sha256: sha256_hex(content.as_bytes()),
                title: parsed.title,
                project: parsed.project,
                first_at: parsed.first_at,
                last_at: parsed.last_at,
                messages: parsed.messages,
            };
            let ws2 = ws.clone();
            let res = engine.writer().write_json(move |conn| {
                let rep = core_threads::import_session(conn, &ws2, &input)?;
                serde_json::to_value(rep).map_err(Into::into)
            });
            match res {
                Ok(v) => out.push(json!({ "path": path, "ok": true, "report": v })),
                Err(e) => out.push(json!({ "path": path, "ok": false, "error": e.to_string() })),
            }
        }
        Ok(json!({ "results": out }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize)]
struct BulkBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    ids: Vec<String>,
    /// delete | move
    #[serde(default)]
    action: String,
    #[serde(default)]
    target_workspace_id: Option<String>,
    /// true = 仅预览不落库
    #[serde(default)]
    dry_run: bool,
}

/// `POST /v1/threads/bulk` — 批量删除/移动（preview-then-commit）。
async fn bulk_threads(State(state): State<AppState>, Json(body): Json<BulkBody>) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let target = body.target_workspace_id.unwrap_or_default();
    let ids = body.ids;
    let action = body.action;
    let dry_run = body.dry_run;
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let rep = core_threads::bulk_threads(conn, &ws, &ids, &action, &target, dry_run)?;
            serde_json::to_value(rep).map_err(Into::into)
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `DELETE /v1/threads/{id}` — 单条删除（连带转录）。
async fn delete_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WsQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let id_err = id.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let gone = core_threads::delete_thread(conn, &ws, &id)?;
            Ok(json!({ "deleted": gone }))
        })
    });
    match fut.await {
        Ok(Ok(v)) if v["deleted"] == true => (StatusCode::OK, Json(v)).into_response(),
        Ok(Ok(_)) => err(CogMemError::NotFound(format!("thread {id_err}"))),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

// ── watcher 生命周期（手动启停 + 增量扫描） ────────────────────────────

/// watcher 周期（秒）。
const WATCHER_INTERVAL_SECS: u64 = 30;

struct CtlState {
    running: bool,
    busy: bool,
    stop: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
    last: Option<ScanReport>,
}

/// watcher 控制器：挂在 AppState 上，REST 启停/扫描/状态。
pub struct WatcherCtl {
    engine: Engine,
    ctl: Arc<Mutex<CtlState>>,
}

impl WatcherCtl {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            ctl: Arc::new(Mutex::new(CtlState {
                running: false,
                busy: false,
                stop: None,
                handle: None,
                last: None,
            })),
        }
    }

    /// 同步执行一次增量扫描（手动触发与周期循环共用）。
    pub fn run_scan(&self) -> CoreResult<ScanReport> {
        run_scan_with(&self.ctl, &self.engine)
    }

    /// 启动周期 watcher（幂等：已运行直接返回）。立即先扫一次。
    pub fn start(&self) -> CoreResult<()> {
        let (engine, rx, ctl) = {
            let mut c = self.lock();
            if c.running {
                return Ok(());
            }
            let (tx, rx): (Sender<()>, Receiver<()>) = mpsc::channel();
            c.stop = Some(tx);
            c.running = true;
            (self.engine.clone(), rx, self.ctl.clone())
        };
        let handle = std::thread::Builder::new()
            .name("cogmem-watcher".into())
            .spawn(move || loop {
                // 启动即扫一次，随后按周期扫描；stop 通道断开/收到即退出。
                // 走 run_scan_with 而非裸扫描：周期结果必须落 ctl.last，
                // 否则 status 的 last_scan 永远为空（可观测性陷阱）。
                let _ = run_scan_with(&ctl, &engine);
                match rx.recv_timeout(Duration::from_secs(WATCHER_INTERVAL_SECS)) {
                    Ok(()) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            })
            .map_err(|e| CogMemError::Io(e))?;
        let mut c = self.lock();
        c.handle = Some(handle);
        // 持久化启动意图（2026-12-14「监视未启动」修复）：内存 Mutex 状态
        // 随 daemon 重启丢失，手动启动一次后每次重启都要再点。标志文件
        // 存在 → daemon 启动时自动恢复（main.rs）；stop 即用户明确意图，
        // 删标志不再恢复。写失败不影响本次运行（best effort）。
        if let Err(e) = std::fs::write(self.engine.home().join("watcher.running"), "") {
            tracing::warn!("watcher flag write failed: {e}");
        }
        Ok(())
    }

    /// 停止 watcher（等待循环线程退出）。
    pub fn stop(&self) -> CoreResult<()> {
        let (stop, handle) = {
            let mut c = self.lock();
            c.running = false;
            (c.stop.take(), c.handle.take())
        };
        if let Some(tx) = stop {
            let _ = tx.send(());
        }
        if let Some(h) = handle {
            let _ = h.join();
        }
        let _ = std::fs::remove_file(self.engine.home().join("watcher.running"));
        Ok(())
    }

    pub fn status(&self) -> Value {
        let c = self.lock();
        json!({
            "running": c.running,
            "busy": c.busy,
            "interval_secs": WATCHER_INTERVAL_SECS,
            "last_scan": c.last,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CtlState> {
        self.ctl.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// 扫描一次并把结果记入共享状态（手动触发与周期循环共用同一实现）。
fn run_scan_with(ctl: &Mutex<CtlState>, engine: &Engine) -> CoreResult<ScanReport> {
    {
        let mut c = ctl.lock().unwrap_or_else(|e| e.into_inner());
        if c.busy {
            return Err(CogMemError::Conflict("scan already in progress".into()));
        }
        c.busy = true;
    }
    let registry = watcher::default_registry();
    let res = watcher::scan_once(engine, &registry);
    {
        let mut c = ctl.lock().unwrap_or_else(|e| e.into_inner());
        c.busy = false;
        if let Ok(rep) = &res {
            c.last = Some(rep.clone());
        }
    }
    res
}

/// `GET /v1/threads/watcher/status`
async fn watcher_status(State(state): State<AppState>) -> Response {
    (StatusCode::OK, Json(state.threads_watcher.status())).into_response()
}

/// `POST /v1/threads/watcher/start`
async fn watcher_start(State(state): State<AppState>) -> Response {
    let ctl = state.threads_watcher.clone();
    let ctl_status = ctl.clone();
    let res = tokio::task::spawn_blocking(move || ctl.start()).await;
    match res {
        Ok(Ok(())) => (StatusCode::OK, Json(ctl_status.status())).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `POST /v1/threads/watcher/stop`
async fn watcher_stop(State(state): State<AppState>) -> Response {
    let ctl = state.threads_watcher.clone();
    let ctl_status = ctl.clone();
    let res = tokio::task::spawn_blocking(move || ctl.stop()).await;
    match res {
        Ok(Ok(())) => (StatusCode::OK, Json(ctl_status.status())).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `POST /v1/threads/watcher/scan` — 同步增量扫描（UI「扫描增量」按钮）。
async fn watcher_scan(State(state): State<AppState>) -> Response {
    let ctl = state.threads_watcher.clone();
    let res = tokio::task::spawn_blocking(move || ctl.run_scan()).await;
    match res {
        Ok(Ok(rep)) => (StatusCode::OK, Json(rep)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}