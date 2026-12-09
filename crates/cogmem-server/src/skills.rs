//! 技能目录 REST（P8）：列表/详情/创建/更新/outcome 记录/Dry-run 记录/
//! curator 提案审阅。
//!
//! 读走 `Engine::read_conn`（spawn_blocking 让路 tokio）；写一律经 Writer
//! Actor 闭包（单写者铁律）。能力分级见 `auth::min_scope_for`：GET 只读档，
//! 其余治理动作 admin 档。
//!
//! 列表读取前先做依赖失效重验（verified → needs_reverify 自动翻转，
//! SPEC §1）：只读连接先纯检查，无失效项不打写者线程。

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use cogmem_core::error::CogMemError;
use cogmem_core::store::skills;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

/// 嵌套路由（routes.rs 一行 nest 挂载到 /v1/skills）。
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(list_skills).post(create_skill))
        .route("/proposals", get(list_skill_proposals).post(propose_skill))
        .route("/evals", get(list_evals))
        .route("/{id}", get(get_skill).put(update_skill))
        .route("/{id}/outcomes", post(record_outcome))
        .route("/{id}/dry-run", post(dry_run_skill))
}

/// `GET /v1/skills/evals` — 历史沙箱回归评测（read_only）：eval_runs 台账
/// （联结技能名；只读连接，不打写者线程）。
async fn list_evals(State(state): State<AppState>, Query(q): Query<WsQuery>) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
        let conn = engine.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT e.id, e.eval_kind, COALESCE(s.name, e.target_id), e.passed, e.score,
                    e.metrics_json, e.created_at
               FROM eval_runs e
               LEFT JOIN procedural_skills s
                 ON s.id = e.target_id AND s.workspace_id = e.workspace_id
              WHERE e.workspace_id = ?1
              ORDER BY e.created_at DESC LIMIT 50",
        )?;
        let items = stmt
            .query_map(rusqlite::params![ws], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "eval_kind": r.get::<_, String>(1)?,
                    "skill_name": r.get::<_, String>(2)?,
                    "passed": r.get::<_, bool>(3)?,
                    "score": r.get::<_, f64>(4)?,
                    "metrics": serde_json::from_str::<Value>(
                        &r.get::<_, String>(5)?,
                    ).unwrap_or(json!({})),
                    "created_at": r.get::<_, String>(6)?,
                }))
            })?
            .filter_map(|r| r.ok())
            .collect::<Vec<_>>();
        Ok(json!({ "items": items }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => task_err(join),
    }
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

/// `GET /v1/skills` — 目录列表（read_only；读取前重验依赖失效）。
async fn list_skills(State(state): State<AppState>, Query(q): Query<WsQuery>) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
        let conn = engine.read_conn()?;
        let stale = skills::stale_verified(&conn, &ws)?;
        if stale.is_empty() {
            return serde_json::to_value(cogmem_core::cognition::arbiter::list_skills(
                &conn, &ws,
            )?)
            .map_err(Into::into);
        }
        drop(conn);
        // 有失效项：经写者翻转后再列（RYOW：列表返回即新状态）
        engine.writer().write_json(move |conn| {
            skills::revalidate(conn, &ws)?;
            serde_json::to_value(cogmem_core::cognition::arbiter::list_skills(conn, &ws)?)
                .map_err(Into::into)
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `GET /v1/skills/{id}` — 详情（SKILL.md / 依赖指纹对照 / outcome 台账）。
async fn get_skill(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WsQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let id_err = id.clone();
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        skills::get_skill(&conn, &ws, &id)
    });
    match fut.await {
        Ok(Ok(Some(detail))) => (StatusCode::OK, Json(serde_json::to_value(detail).unwrap())).into_response(),
        Ok(Ok(None)) => err(CogMemError::NotFound(format!("skill {id_err}"))),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize)]
struct SkillCreateBody {
    #[serde(default)]
    workspace_id: Option<String>,
    name: String,
    trigger_description: String,
    #[serde(default)]
    skill_markdown: String,
    #[serde(default)]
    recipe_kind: Option<String>,
    #[serde(default)]
    target_object_id: Option<String>,
    #[serde(default)]
    target_action_id: Option<String>,
    #[serde(default)]
    bound_deps: Option<Vec<Value>>,
    #[serde(default)]
    steps_json: Option<Value>,
}

/// `POST /v1/skills` — 手动创建（admin；draft 态，晋升走 Dry-run）。
async fn create_skill(State(state): State<AppState>, Json(body): Json<SkillCreateBody>) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let input = skills::SkillInput {
        name: body.name,
        trigger_description: body.trigger_description,
        skill_markdown: body.skill_markdown,
        recipe_kind: body.recipe_kind,
        target_object_id: body.target_object_id,
        target_action_id: body.target_action_id,
        bound_deps: body.bound_deps,
        steps_json: body.steps_json,
    };
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let id = skills::create_skill(conn, &ws, &input)?;
            Ok(json!({ "skill_id": id, "state": "draft" }))
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `PUT /v1/skills/{id}` — 更新（admin；内容变更 version+1 且 verified→needs_reverify）。
async fn update_skill(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<SkillCreateBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let patch = skills::SkillPatch {
        name: Some(body.name),
        trigger_description: Some(body.trigger_description),
        skill_markdown: Some(body.skill_markdown),
        recipe_kind: body.recipe_kind,
        target_object_id: body.target_object_id,
        target_action_id: body.target_action_id,
        bound_deps: body.bound_deps,
        steps_json: body.steps_json,
    };
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            skills::update_skill(conn, &ws, &id, &patch)?;
            let detail = skills::get_skill(conn, &ws, &id)?
                .ok_or_else(|| CogMemError::NotFound(format!("skill {id}")))?;
            Ok(serde_json::to_value(detail).unwrap_or_else(|_| json!({"skill_id": id})))
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize)]
struct OutcomeBody {
    #[serde(default)]
    workspace_id: Option<String>,
    success: bool,
    #[serde(default)]
    note: String,
}

/// `POST /v1/skills/{id}/outcomes` — 人工 outcome 记录（admin）。
async fn record_outcome(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<OutcomeBody>,
) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            skills::record_outcome(conn, &ws, &id, body.success, &body.note)
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `POST /v1/skills/{id}/dry-run` — Dry-run 沙箱记录（admin；通过即晋升 verified）。
async fn dry_run_skill(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WsQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| skills::dry_run(conn, &ws, &id))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

/// `GET /v1/skills/proposals` — curator 提案审阅队列（read_only；仅 skill kind）。
async fn list_skill_proposals(
    State(state): State<AppState>,
    Query(q): Query<WsQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || -> Result<Value, CogMemError> {
        let conn = engine.read_conn()?;
        let all = cogmem_core::ontology::proposal::list_proposals(&conn, &ws)?;
        let rows: Vec<_> = all
            .into_iter()
            .filter(|p| p.proposal_kind == "skill")
            .collect();
        Ok(json!({ "proposals": rows }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}

#[derive(Deserialize)]
struct ProposeBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(flatten)]
    input: skills::SkillProposalInput,
}

/// `POST /v1/skills/proposals` — curator 提案入队（admin；同 payload 幂等复用）。
async fn propose_skill(State(state): State<AppState>, Json(body): Json<ProposeBody>) -> Response {
    let engine = state.engine.clone();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let proposal_id = skills::propose_skill(conn, &ws, &body.input)?;
            Ok(json!({ "proposal_id": proposal_id }))
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(j) => task_err(j),
    }
}