//! Wiki REST（P6）：主题页生成/列表/详情/Markdown 导出 + 知识树集合浏览。
//!
//! 生成作业经写者 Actor 全量重建 `wiki_topics` 派生表（幂等，零 LLM）；
//! 列表/详情/导出/树读只读连接（RYOW）。auth 中间件按 `/v1/wiki/` 前缀
//! 治理档：generate 仅 admin，其余 read_only。

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Json;
use cogmem_core::error::{CogMemError, Result};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

fn err(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(json!({ "error": e.to_string() }))).into_response()
}

fn ok(v: Value) -> Response {
    (StatusCode::OK, Json(v)).into_response()
}

/// spawn_blocking + 收敛（与 graph.rs 同构）。
macro_rules! read_task {
    ($state:expr, $ws:expr, $body:expr) => {{
        let engine = $state.engine.clone();
        let ws = $ws;
        let fut = tokio::task::spawn_blocking(move || -> Result<Value> {
            let conn = engine.read_conn()?;
            ($body)(&conn, &ws)
        });
        match fut.await {
            Ok(Ok(v)) => ok(v),
            Ok(Err(e)) => err(e),
            Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
        }
    }};
}

#[derive(Deserialize)]
struct WikiQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

// ── 生成（admin；经写者 Actor） ────────────────────────────────────────

/// `POST /v1/wiki/generate` — 重算主题页（admin）。
async fn generate(
    State(state): State<AppState>,
    Json(body): Json<Option<WikiQuery>>,
) -> Response {
    let body = body.unwrap_or(WikiQuery { workspace_id: None });
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let report = cogmem_core::store::wiki::generate(conn, &ws)?;
            serde_json::to_value(report).map_err(Into::into)
        })
    });
    match fut.await {
        Ok(Ok(v)) => ok(v),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

// ── 列表 / 详情 ────────────────────────────────────────────────────────

/// `GET /v1/wiki/topics` — 主题列表（read_only）。
async fn list_topics(State(state): State<AppState>, Query(q): Query<WikiQuery>) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    read_task!(state, ws, |conn: &Connection, ws: &str| -> Result<Value> {
        let mut stmt = conn.prepare(
            "SELECT slug, kind, title, summary_md, source_count, generated_at
             FROM wiki_topics WHERE workspace_id = ?1 ORDER BY kind, title",
        )?;
        let items: std::result::Result<Vec<Value>, _> = stmt
            .query_map(params![ws], |r| {
                Ok(json!({
                    "slug": r.get::<_, String>(0)?,
                    "kind": r.get::<_, String>(1)?,
                    "title": r.get::<_, String>(2)?,
                    "summary": r.get::<_, String>(3)?,
                    "source_count": r.get::<_, i64>(4)?,
                    "generated_at": r.get::<_, String>(5)?,
                }))
            })?
            .collect();
        Ok(json!({ "topics": items? }))
    })
}

/// `GET /v1/wiki/topic/{slug}` — 主题详情（read_only；slug 需 URL 编码）。
async fn topic_detail(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<WikiQuery>,
) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    read_task!(state, ws, |conn: &Connection, ws: &str| -> Result<Value> {
        let row = conn
            .query_row(
                "SELECT slug, kind, title, summary_md, body_md, source_count, generated_at
                 FROM wiki_topics WHERE workspace_id = ?1 AND slug = ?2",
                params![ws, slug],
                |r| {
                    Ok(json!({
                        "slug": r.get::<_, String>(0)?,
                        "kind": r.get::<_, String>(1)?,
                        "title": r.get::<_, String>(2)?,
                        "summary": r.get::<_, String>(3)?,
                        "body_md": r.get::<_, String>(4)?,
                        "source_count": r.get::<_, i64>(5)?,
                        "generated_at": r.get::<_, String>(6)?,
                    }))
                },
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => {
                    CogMemError::Invalid(format!("topic not found: {slug}"))
                }
                other => other.into(),
            })?;
        Ok(row)
    })
}

// ── Markdown 导出 ──────────────────────────────────────────────────────

/// `GET /v1/wiki/export` — 全部主题导出为单个 Markdown 附件（read_only）。
async fn export_markdown(
    State(state): State<AppState>,
    Query(q): Query<WikiQuery>,
) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let ws_task = ws.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<String> {
        let conn = engine.read_conn()?;
        cogmem_core::store::wiki::render_markdown(&conn, &ws_task)
    });
    match fut.await {
        Ok(Ok(md)) => {
            let filename = format!("cogmem-{ws}-wiki.md");
            (
                StatusCode::OK,
                [
                    ("content-type", "text/markdown; charset=utf-8"),
                    ("content-disposition", &format!("attachment; filename=\"{filename}\"")),
                ],
                md,
            )
                .into_response()
        }
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

// ── 知识树集合浏览（按类型/标签/日期） ─────────────────────────────────

#[derive(Deserialize)]
struct TreeQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    /// 叶子集合：`type:<unit_type>` | `tag:<label>` | `date:<YYYY-MM-DD>`；缺省只回分组计数
    #[serde(default)]
    group: Option<String>,
}

/// 成员行上限（树浏览防巨页）。
const TREE_MEMBER_LIMIT: i64 = 100;

fn tree(conn: &Connection, ws: &str, group: Option<&str>) -> Result<Value> {
    const BASE: &str = "workspace_id = ?1 AND lifecycle_state = 'active' AND muted = 0";

    if let Some(g) = group {
        let (kind, key) = g.split_once(':').ok_or_else(|| {
            CogMemError::Invalid("group must be type:<v> | tag:<v> | date:<v>".into())
        })?;
        let where_sql = match kind {
            "type" => format!("{BASE} AND unit_type = ?2"),
            "tag" => {
                format!("{BASE} AND EXISTS (SELECT 1 FROM json_each(semantic_units.labels_json) j WHERE j.value = ?2)")
            }
            "date" => format!("{BASE} AND substr(created_at, 1, 10) = ?2"),
            other => {
                return Err(CogMemError::Invalid(format!(
                    "unknown group kind: {other}"
                )))
            }
        };
        let sql = format!(
            "SELECT id, unit_type, substr(gist, 1, 160), created_at, labels_json
             FROM semantic_units WHERE {where_sql}
             ORDER BY created_at DESC LIMIT ?3"
        );
        let mut stmt = conn.prepare(&sql)?;
        let members: std::result::Result<Vec<Value>, _> = stmt
            .query_map(params![ws, key, TREE_MEMBER_LIMIT], |r| {
                let labels: String = r.get(4)?;
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "unit_type": r.get::<_, String>(1)?,
                    "gist": r.get::<_, String>(2)?,
                    "created_at": r.get::<_, String>(3)?,
                    "labels": serde_json::from_str::<Value>(&labels).unwrap_or(json!([])),
                }))
            })?
            .collect();
        return Ok(json!({ "group": g, "members": members? }));
    }

    let count = |sql: &str| -> Result<i64> {
        conn.query_row(sql, params![ws], |r| r.get(0)).map_err(Into::into)
    };
    let total = count(&format!("SELECT COUNT(*) FROM semantic_units WHERE {BASE}"))?;

    let groups = |sql: &str| -> Result<Vec<Value>> {
        let mut stmt = conn.prepare(sql)?;
        let rows: std::result::Result<Vec<Value>, _> = stmt
            .query_map(params![ws], |r| {
                Ok(json!({ "key": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)? }))
            })?
            .collect();
        rows.map_err(Into::into)
    };
    let by_type = groups(&format!(
        "SELECT unit_type, COUNT(*) FROM semantic_units WHERE {BASE}
         GROUP BY unit_type ORDER BY unit_type"
    ))?;
    let by_tag = groups(
        "SELECT j.value, COUNT(*) FROM semantic_units s, json_each(s.labels_json) j
          WHERE s.workspace_id = ?1 AND s.lifecycle_state = 'active' AND s.muted = 0
          GROUP BY j.value ORDER BY j.value",
    )?;
    let by_date = groups(&format!(
        "SELECT substr(created_at, 1, 10), COUNT(*) FROM semantic_units WHERE {BASE}
         GROUP BY 1 ORDER BY 1"
    ))?;

    Ok(json!({
        "total": total,
        "by_type": by_type,
        "by_tag": by_tag,
        "by_date": by_date,
    }))
}

/// `GET /v1/wiki/tree` — 知识树集合计数/成员（read_only）。
async fn knowledge_tree(
    State(state): State<AppState>,
    Query(q): Query<TreeQuery>,
) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let group = q.group;
    read_task!(state, ws, move |conn: &Connection, ws: &str| -> Result<Value> {
        tree(conn, ws, group.as_deref())
    })
}

/// P6 路由面：merge 进 routes::router（auth 中间件按 `/v1/wiki/` 前缀治理档）。
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/wiki/generate", post(generate))
        .route("/v1/wiki/topics", get(list_topics))
        .route("/v1/wiki/topic/{slug}", get(topic_detail))
        .route("/v1/wiki/export", get(export_markdown))
        .route("/v1/wiki/tree", get(knowledge_tree))
}