//! P9 红线规则实时试跑器与制度文档替代链 REST（零 LLM）。
//!
//! - `POST /v1/redline/dryrun`：用户输入假设动作 (object, action, params)，
//!   在既有 precheck 的规则求值真相路径（[`policy_eval::evaluate_verbose`]）上
//!   干跑：返回裁决 + 全量 active 规则的命中标记。**不经** `/v1/cognition/precheck`
//!   （后者会持久化 Impasse 且可能触发 LLM Critic）；本端点只读、零 LLM。
//! - `GET /v1/policies/docs`：制度文档替代链——按 `doc_uri` 分组 world_policies，
//!   active/superseded 计数 + 已提取红线数（active deny）+ 版本链；
//!   自动屏蔽说明：superseded 规则在求值 SQL 里即不可见（lifecycle_state='active' 过滤）。

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Json;
use cogmem_core::error::{CogMemError, Result};
use cogmem_core::ontology::policy_eval::{PolicyFacts, evaluate_verbose};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/redline/dryrun", post(redline_dryrun))
        .route("/v1/policies/docs", get(policy_docs))
}

fn err(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(json!({ "error": e.to_string() }))).into_response()
}

fn ok(v: Value) -> Response {
    (StatusCode::OK, Json(v)).into_response()
}

#[derive(Debug, Deserialize)]
struct DryRunBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    object_id: Option<String>,
    #[serde(default)]
    action_id: Option<String>,
    #[serde(default)]
    params: Value,
}

/// `POST /v1/redline/dryrun` — 零 LLM 干跑（read_only）。
async fn redline_dryrun(
    State(state): State<AppState>,
    Json(body): Json<DryRunBody>,
) -> Response {
    let ws = body
        .workspace_id
        .unwrap_or_else(|| state.default_workspace());
    let facts = PolicyFacts {
        object_id: body.object_id,
        action_id: body.action_id,
        params: body.params,
    };
    let fut = tokio::task::spawn_blocking(move || -> Result<Value> {
        let conn = state.engine.read_conn()?;
        let (decision, rules, evaluated) = evaluate_verbose(&conn, &ws, &facts)?;
        Ok(json!({
            "decision": decision.as_str(),
            "rules": rules,
            "evaluated": evaluated,
        }))
    });
    match fut.await {
        Ok(Ok(v)) => ok(v),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// `GET /v1/policies/docs` — 制度文档替代链（read_only）。
/// 每个 doc_uri 一条链：active/superseded/draft 计数、已提取红线数（active deny）、
/// 以及按 policy_version 排序的规则链（supersedes_id 指针）。
async fn policy_docs(State(state): State<AppState>) -> Response {
    let fut = tokio::task::spawn_blocking(move || -> Result<Value> {
        let conn = state.engine.read_conn()?;
        let ws = state.default_workspace();
        let mut stmt = conn.prepare(
            "SELECT doc_uri,
                    SUM(CASE WHEN lifecycle_state='active' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN lifecycle_state='superseded' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN lifecycle_state='draft' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN lifecycle_state='active' AND effect='deny' THEN 1 ELSE 0 END)
             FROM world_policies
             WHERE workspace_id = ?1
             GROUP BY doc_uri
             ORDER BY doc_uri",
        )?;
        let mut docs: Vec<Value> = stmt
            .query_map(params![ws], |r| {
                Ok(json!({
                    "doc_uri": r.get::<_, String>(0)?,
                    "active": r.get::<_, i64>(1)?,
                    "superseded": r.get::<_, i64>(2)?,
                    "draft": r.get::<_, i64>(3)?,
                    "redlines": r.get::<_, i64>(4)?,
                }))
            })?
            .filter_map(|r| r.ok())
            .collect();
        // 每文档的规则链（版本升序；supersedes_id 指向前版）
        for doc in &mut docs {
            let uri = doc["doc_uri"].as_str().unwrap_or("").to_string();
            let mut ps = conn.prepare(
                "SELECT id, title, scope_tier, effect, policy_version, lifecycle_state,
                        COALESCE(supersedes_id, '')
                 FROM world_policies
                 WHERE workspace_id = ?1 AND doc_uri = ?2
                 ORDER BY policy_version, id",
            )?;
            doc["policies"] = Value::Array(
                ps.query_map(params![ws, uri], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "title": r.get::<_, String>(1)?,
                        "scope_tier": r.get::<_, String>(2)?,
                        "effect": r.get::<_, String>(3)?,
                        "version": r.get::<_, i64>(4)?,
                        "state": r.get::<_, String>(5)?,
                        "supersedes_id": r.get::<_, String>(6)?,
                    }))
                })?
                .filter_map(|r| r.ok())
                .collect(),
            );
        }
        Ok(json!({ "docs": docs }))
    });
    match fut.await {
        Ok(Ok(v)) => ok(v),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}