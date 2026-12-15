//! 记忆视图 REST（P2）：列表（筛选/排序/分页）+ 批量移动/删除（preview → commit）。
//!
//! 单条静音沿用既有 `POST /v1/memories/{id}/mute`（routes.rs），本模块不重复。
//! 列表/预览走只读连接；提交经写者 Actor 串行（单写者铁律），
//! 幂等键重放返回既有结果（复用 `batch_runs` 台账，键前缀隔离），
//! revision（updated_at）不匹配 → `CogMemError::Conflict`（HTTP 409）。

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Json;
use cogmem_core::error::{CogMemError, Result};
use cogmem_core::store::projection::ProjectionEvent;
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

/// 分页与批量上限（防误传巨值）。
const MAX_LIMIT: i64 = 200;
const MAX_IDS: usize = 500;

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 排序白名单：枚举值 → ORDER BY 片段（绝不拼接用户输入）。
fn order_by(sort: Option<&str>) -> &'static str {
    match sort.unwrap_or("newest") {
        "oldest" => "created_at ASC",
        "updated" => "updated_at DESC",
        "importance" => "importance DESC, updated_at DESC",
        "gist" => "gist ASC",
        _ => "created_at DESC",
    }
}

/// state tab → WHERE 片段；`all` 排除 removed（软删后全 tab 不可见）。
fn state_where(state: Option<&str>) -> &'static str {
    match state.unwrap_or("all") {
        "active" => "lifecycle_state = 'active'",
        "archived" => "lifecycle_state = 'archived'",
        _ => "lifecycle_state != 'removed'",
    }
}

fn like_escape(q: &str) -> String {
    let mut s = String::with_capacity(q.len() + 2);
    s.push('%');
    for c in q.chars() {
        if matches!(c, '%' | '_' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('%');
    s
}

// ── 列表 ───────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    /// gist 子串匹配（LIKE，转义 % _ \）
    #[serde(default)]
    q: Option<String>,
    /// unit_type 精确匹配（fact/preference/.../crystal）
    #[serde(default)]
    r#type: Option<String>,
    /// scope_tier 精确匹配（company/workspace/personal）
    #[serde(default)]
    scope: Option<String>,
    /// tab：all | active | archived
    #[serde(default)]
    state: Option<String>,
    /// newest | oldest | updated | importance | gist
    #[serde(default)]
    sort: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

/// `GET /v1/memories` — 记忆列表（read_only）。
async fn list_memories(State(state): State<AppState>, Query(q): Query<ListQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q
        .workspace_id
        .clone()
        .unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        list(&conn, &ws, &q)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

fn list(conn: &Connection, ws: &str, q: &ListQuery) -> Result<Value> {
    let limit = q.limit.unwrap_or(50).clamp(1, MAX_LIMIT);
    let offset = q.offset.unwrap_or(0).max(0);
    let mut where_sql = String::from("workspace_id = ?1 AND ");
    where_sql.push_str(state_where(q.state.as_deref()));
    let mut params: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Text(ws.into())];

    if let Some(t) = q.r#type.as_deref().filter(|t| !t.is_empty()) {
        where_sql.push_str(" AND unit_type = ?");
        params.push(rusqlite::types::Value::Text(t.to_string()));
    }
    if let Some(s) = q.scope.as_deref().filter(|s| !s.is_empty()) {
        where_sql.push_str(" AND scope_tier = ?");
        params.push(rusqlite::types::Value::Text(s.to_string()));
    }
    if let Some(query) = q.q.as_deref().filter(|s| !s.trim().is_empty()) {
        where_sql.push_str(" AND gist LIKE ? ESCAPE '\\'");
        params.push(rusqlite::types::Value::Text(like_escape(query.trim())));
    }
    let where_sql = &where_sql;

    // 总数与三 tab 计数（同一 WHERE 前缀）
    let base = format!("FROM semantic_units WHERE {where_sql}");
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) {base}"),
        rusqlite::params_from_iter(params.iter()),
        |r| r.get(0),
    )?;
    let mut counts = serde_json::Map::new();
    for (key, st) in [
        ("all", "lifecycle_state != 'removed'"),
        ("active", "lifecycle_state = 'active'"),
        ("archived", "lifecycle_state = 'archived'"),
    ] {
        let n: i64 = conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM semantic_units WHERE workspace_id = ?1 AND {st}"
            ),
            params![ws],
            |r| r.get(0),
        )?;
        counts.insert(key.to_string(), json!(n));
    }

    let sql = format!(
        "SELECT id, unit_type, scope_tier, lifecycle_state, muted, gist,
                labels_json, importance, confidence, trust_tier, created_at, updated_at,
                metadata_json
         {base} ORDER BY {} LIMIT ? OFFSET ?",
        order_by(q.sort.as_deref())
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut args: Vec<rusqlite::types::Value> = params;
    args.push(rusqlite::types::Value::Integer(limit));
    args.push(rusqlite::types::Value::Integer(offset));
    let items: std::result::Result<Vec<Value>, rusqlite::Error> = stmt
        .query_map(rusqlite::params_from_iter(args.iter()), |r| {
            let labels: String = r.get(6)?;
            let metadata: String = r.get(12)?;
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "unit_type": r.get::<_, String>(1)?,
                "scope_tier": r.get::<_, String>(2)?,
                "lifecycle_state": r.get::<_, String>(3)?,
                "muted": r.get::<_, i64>(4)? != 0,
                "gist": r.get::<_, String>(5)?,
                "labels": serde_json::from_str::<Value>(&labels).unwrap_or(json!([])),
                "importance": r.get::<_, f64>(7)?,
                "confidence": r.get::<_, f64>(8)?,
                "trust_tier": r.get::<_, String>(9)?,
                "created_at": r.get::<_, String>(10)?,
                "updated_at": r.get::<_, String>(11)?,
                "revision": r.get::<_, String>(11)?,
                // L1 认识论归因（无标注 = null）：治理面一眼可读「谁说的/谁批的」
                "epistemics": serde_json::from_str::<Value>(&metadata)
                    .ok()
                    .and_then(|m| m.get("epistemics").cloned())
                    .unwrap_or(Value::Null),
            }))
        })?
        .map(|r| r)
        .collect();
    Ok(json!({
        "items": items?,
        "total": total,
        "limit": limit,
        "offset": offset,
        "counts": counts,
    }))
}

// ── 批量 preview / commit ──────────────────────────────────────────────

#[derive(Deserialize)]
struct BulkPreviewBody {
    #[serde(default)]
    workspace_id: Option<String>,
    /// move | delete
    op: String,
    /// move 必填：active | archived
    #[serde(default)]
    target_state: Option<String>,
    ids: Vec<String>,
}

/// `POST /v1/memories/bulk/preview` — 批量操作预演（admin；只读）。
async fn bulk_preview(
    State(state): State<AppState>,
    Json(body): Json<BulkPreviewBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body
        .workspace_id
        .clone()
        .unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        preview(&conn, &ws, &body)
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

fn validate_op(op: &str, target: Option<&str>) -> Result<()> {
    match op {
        "move" => match target {
            Some("active") | Some("archived") => Ok(()),
            _ => Err(CogMemError::Invalid(
                "move requires target_state active|archived".into(),
            )),
        },
        "delete" => Ok(()),
        _ => Err(CogMemError::Invalid(format!("unknown op '{op}'"))),
    }
}

/// 逐 id 取行并判定可执行性；preview 与 commit 共用。
fn inspect_rows(
    conn: &Connection,
    ws: &str,
    op: &str,
    target: Option<&str>,
    ids: &[String],
) -> Result<Vec<Value>> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids.iter().take(MAX_IDS) {
        let row = conn.query_row(
            "SELECT unit_type, lifecycle_state, muted, gist, updated_at
             FROM semantic_units WHERE id = ?1 AND workspace_id = ?2",
            params![id, ws],
            |r| {
                Ok(json!({
                    "unit_type": r.get::<_, String>(0)?,
                    "lifecycle_state": r.get::<_, String>(1)?,
                    "muted": r.get::<_, i64>(2)? != 0,
                    "gist": r.get::<_, String>(3)?,
                    "revision": r.get::<_, String>(4)?,
                }))
            },
        );
        let item = match row {
            Ok(mut v) => {
                let st = v["lifecycle_state"].as_str().unwrap_or("");
                let (eligible, reason) = match op {
                    "move" if st == target.unwrap_or("") => (false, "already_in_state"),
                    _ if st == "removed" => (false, "removed"),
                    _ => (true, ""),
                };
                v["id"] = json!(id);
                v["eligible"] = json!(eligible);
                if !reason.is_empty() {
                    v["reason"] = json!(reason);
                }
                v
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                json!({ "id": id, "eligible": false, "reason": "missing" })
            }
            Err(e) => return Err(e.into()),
        };
        out.push(item);
    }
    Ok(out)
}

fn preview(conn: &Connection, ws: &str, body: &BulkPreviewBody) -> Result<Value> {
    validate_op(&body.op, body.target_state.as_deref())?;
    if body.ids.is_empty() {
        return Err(CogMemError::Invalid("ids is empty".into()));
    }
    if body.ids.len() > MAX_IDS {
        return Err(CogMemError::Invalid(format!(
            "too many ids (max {MAX_IDS})"
        )));
    }
    let items = inspect_rows(conn, ws, &body.op, body.target_state.as_deref(), &body.ids)?;
    let skipped = body.ids.len().saturating_sub(items.len());
    Ok(json!({
        "op": body.op,
        "target_state": body.target_state,
        "count": items.iter().filter(|i| i["eligible"] == true).count(),
        "skipped": skipped,
        "items": items,
    }))
}

#[derive(Deserialize)]
struct ExpectedRev {
    id: String,
    revision: String,
}

#[derive(Deserialize)]
struct BulkCommitBody {
    #[serde(default)]
    workspace_id: Option<String>,
    op: String,
    #[serde(default)]
    target_state: Option<String>,
    idempotency_key: String,
    /// preview 返回的 (id, revision=updated_at) 对；任一不匹配 → 409。
    expected: Vec<ExpectedRev>,
}

/// `POST /v1/memories/bulk/commit` — 批量提交（admin）。
/// 幂等：同 (workspace, idempotency_key) 重放返回既有结果（replayed=true）；
/// revision 陈旧或行缺失 → 409，前端刷新后重试。
/// RYOW：生命周期迁移推投影事件（removed/archived → SemanticRemove 即刻退出
/// 检索；active 复活 → SemanticUpsert 重索引），经 `write_json_with_events`
/// 在同一写者命令内 drain。
async fn bulk_commit(State(state): State<AppState>, Json(body): Json<BulkCommitBody>) -> Response {
    let engine = state.engine.clone();
    let ws = body
        .workspace_id
        .clone()
        .unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .write_json_with_events(move |conn, outbox| commit(conn, &ws, &body, outbox))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct EpistemicsBackfillBody {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// `POST /v1/memories/epistemics-backfill` — 存量认识论归因回填（admin）：
/// metadata/origin 确定性反推、幂等、first-write-wins（已标注跳过）。无投影
/// 事件（metadata 不入 FTS 索引），走 write_json 通道。
async fn epistemics_backfill(
    State(state): State<AppState>,
    Json(body): Json<EpistemicsBackfillBody>,
) -> Response {
    let ws = body
        .workspace_id
        .unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let report = cogmem_core::memory::retrieval::backfill_epistemics(conn, &ws)?;
            serde_json::to_value(report).map_err(Into::into)
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

fn commit(
    conn: &mut Connection,
    ws: &str,
    body: &BulkCommitBody,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<Value> {
    validate_op(&body.op, body.target_state.as_deref())?;
    if body.idempotency_key.trim().is_empty() {
        return Err(CogMemError::Invalid("idempotency_key is required".into()));
    }
    if body.expected.is_empty() {
        return Err(CogMemError::Invalid("expected is empty".into()));
    }
    let ledger_key = format!("bulkmem:{}", body.idempotency_key);

    // 重放：既有台账直接返回
    if let Some(saved) = conn
        .query_row(
            "SELECT result_json FROM batch_runs WHERE workspace_id = ?1 AND idempotency_key = ?2",
            params![ws, ledger_key],
            |r| r.get::<_, String>(0),
        )
        .ok()
    {
        let mut v: Value = serde_json::from_str(&saved).unwrap_or_default();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("replayed".into(), json!(true));
        }
        return Ok(v);
    }

    // 乐观并发：全部行先校验（missing / revision 不匹配 → 409），再一次性落库
    let mut stale = Vec::new();
    let mut ids = Vec::with_capacity(body.expected.len());
    // (id, gist, delta, labels_json)：落库后推投影事件用（SemanticUpsert 需原文；
    // commit 只改 lifecycle_state/updated_at，原文即事件所需）
    let mut rows = Vec::with_capacity(body.expected.len());
    for e in &body.expected {
        let cur: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT updated_at, gist, delta, labels_json
                   FROM semantic_units WHERE id = ?1 AND workspace_id = ?2",
                params![e.id, ws],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok();
        match cur {
            Some((rev, gist, delta, labels)) if rev == e.revision => {
                ids.push(e.id.clone());
                rows.push((e.id.clone(), gist, delta, labels));
            }
            _ => stale.push(e.id.clone()),
        }
    }
    if !stale.is_empty() {
        return Err(CogMemError::Conflict(format!(
            "stale revision for: {}",
            stale.join(", ")
        )));
    }
    if ids.is_empty() {
        return Err(CogMemError::Conflict("nothing to commit".into()));
    }

    let new_state = if body.op == "move" {
        body.target_state.clone().unwrap_or_else(|| "active".into())
    } else {
        "removed".into()
    };
    let ts = now();
    {
        let tx = conn.transaction()?;
        let mut pv: Vec<rusqlite::types::Value> = vec![
            rusqlite::types::Value::Text(new_state.clone()),
            rusqlite::types::Value::Text(ts.clone()),
            rusqlite::types::Value::Text(ws.to_string()),
        ];
        let mut placeholders = Vec::with_capacity(ids.len());
        for (_i, id) in ids.iter().enumerate() {
            placeholders.push(format!("?{}", pv.len() + 1));
            pv.push(rusqlite::types::Value::Text(id.clone()));
        }
        let sql = format!(
            "UPDATE semantic_units SET lifecycle_state = ?1, updated_at = ?2
             WHERE workspace_id = ?3 AND id IN ({})",
            placeholders.join(", ")
        );
        tx.execute(&sql, rusqlite::params_from_iter(pv.iter()))?;
        tx.commit()?;
    }

    // 投影事件（RYOW）：removed/archived 即刻退出检索（SemanticRemove）；
    // active 重索引（SemanticUpsert——archived/removed 复活依赖，draft→active
    // 幂等重投）。drain 由 Writer Actor 命令（ClosureWithEvents）负责。
    for (id, gist, delta, labels) in &rows {
        if new_state == "removed" || new_state == "archived" {
            outbox.push(ProjectionEvent::SemanticRemove {
                workspace_id: ws.to_string(),
                id: id.clone(),
            });
        } else {
            outbox.push(ProjectionEvent::SemanticUpsert {
                workspace_id: ws.to_string(),
                id: id.clone(),
                gist: gist.clone(),
                delta: delta.clone(),
                labels_json: labels.clone(),
            });
        }
    }

    let report = json!({
        "op": body.op,
        "target_state": body.target_state,
        "ok": ids.len(),
        "ids": ids,
        "replayed": false,
    });
    conn.execute(
        "INSERT INTO batch_runs (id, workspace_id, idempotency_key, result_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            format!("bat_{}", ulid::Ulid::new()),
            ws,
            ledger_key,
            report.to_string(),
            ts,
        ],
    )?;
    Ok(report)
}

#[derive(Deserialize)]
struct ProposeBody {
    #[serde(default)]
    workspace_id: Option<String>,
    gist: String,
    /// 来源 URI（可选）：缺省 `note://desktop`（omni 捕获条「记一笔」）；
    /// `cogmem-cli propose` 等 fallback 客户端传自己的来源（如 `cli://agent`）
    /// 以保留正确溯源归因。
    #[serde(default)]
    origin_uri: Option<String>,
}

/// `POST /v1/memories/propose` — 快记捕获（omni 捕获条「记一笔」）：落 draft
/// 进批审队列（提议语义：写返回即检索可见带 draft 标记，批准经批审；RYOW）。
/// 同为 MCP `memory_propose` / `cogmem-cli propose` 的 REST parity 入口。
async fn propose_note(State(state): State<AppState>, Json(body): Json<ProposeBody>) -> Response {
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let gist = body.gist;
    let origin = body
        .origin_uri
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "note://desktop".to_string());
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().propose_memory(&ws, &gist, &origin)
    });
    match fut.await {
        Ok(Ok(id)) => (StatusCode::OK, Json(json!({ "unit_id": id, "state": "draft" }))).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

fn err(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(json!({ "error": e.to_string() }))).into_response()
}

/// P2 路由面：merge 进 routes::router 的 Router<AppState> 链
/// （auth 中间件按 `/v1/memories/` 前缀治理档）。
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/memories", get(list_memories))
        .route("/v1/memories/propose", post(propose_note))
        .route("/v1/memories/bulk/preview", post(bulk_preview))
        .route("/v1/memories/bulk/commit", post(bulk_commit))
        .route("/v1/memories/epistemics-backfill", post(epistemics_backfill))
}