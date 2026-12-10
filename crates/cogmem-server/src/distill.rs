//! 蒸馏队列 REST（P4）：队列状态 / 入队 / 立即消费 / 分诊候选 / 三选一裁决。
//!
//! 读走 `Engine::read_conn`（spawn_blocking 让路 tokio）；写一律经 Writer
//! Actor（单写者铁律）。消费逐项检查 `SleepGate`——前台会话活跃即让路，
//! 队列保持 queued（如实呈现，不假装失败）。
//!
//! 判定层双通道（issue #4 LLM Critic 蒸馏）：reflex 模型可用时
//! [`llm_process_next`] 语义判定（高置信自动入库、低置信进裁决）；
//! 判定不可用（无凭据/超时/失败）fail-soft 回落词表启发式（Zero-LLM
//! 铁律 8），显式单条蒸馏（msg_seq>0）恒走词表路径（用户已拍板）。
//! 能力分级见 `auth::min_scope_for`：GET 只读档，入队/消费/裁决为治理
//! 动作仅 admin。

use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use cogmem_core::cognition::llm;
use cogmem_core::error::{CogMemError, Result};
use cogmem_core::memory::distill_queue::{self, BATCH_LIMIT, LlmVerdict};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

/// 单次消费上限（worker tick 与手动 process 共用）。
pub const PROCESS_BATCH: usize = BATCH_LIMIT;
/// LLM 判定超时（整会话消息批量送判，提示词比 precheck Critic 大；
/// 本地网关实测秒级，30s 上限防挂死 worker tick）。
const JUDGE_TIMEOUT: Duration = Duration::from_secs(30);

/// 路由面（routes.rs merge 挂载；路径含 /v1/distill 前缀）。
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/distill/queue", get(queue_status))
        .route("/v1/distill/enqueue", post(enqueue))
        .route("/v1/distill/process", post(process))
        .route("/v1/distill/requeue", post(requeue))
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

/// LLM 判定消费一项：peek 队列 → 装载可判消息 → reflex 批量判定 →
/// Writer 入库（高置信自动入库）。`Ok(None)` = 无排队项；`Err` = **LLM
/// 本身不可用**（超时/网关失败，调用方回落词表路径，fail-soft 铁律 8）。
///
/// 两种「不走 LLM」的正常项不触发整批回落（一项一策，不拖累其余项）：
/// - 显式单条（msg_seq>0）：用户已拍板 → 仅该项走词表路径（explicit 语义）；
/// - 无可判消息（全机器形态/过短）：空判定直接置 done（0 候选）。
pub async fn llm_process_next(state: &AppState, ws: &str) -> Result<Option<Value>> {
    let Some(router) = state.llm.clone() else {
        return Err(CogMemError::Invalid("llm not configured".into()));
    };
    // 1) peek + 装载消息（读连接，spawn_blocking 让路 tokio）
    let engine = state.engine.clone();
    let ws2 = ws.to_string();
    let peeked = tokio::task::spawn_blocking(
        move || -> Result<Option<(String, i64, Vec<(i64, String, String)>)>> {
            let conn = engine.read_conn()?;
            let item: Option<(String, i64, String)> = conn
                .query_row(
                    "SELECT id, msg_seq, thread_id FROM distill_queue
                  WHERE workspace_id = ?1 AND state = 'queued'
                  ORDER BY created_at, id LIMIT 1",
                    rusqlite::params![ws2],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .ok();
            let Some((qid, msg_seq, thread_id)) = item else {
                return Ok(None);
            };
            let msgs = if msg_seq > 0 {
                Vec::new() // 显式单条不走 LLM（下方单独处理）
            } else {
                distill_queue::judgeable_messages(&conn, &ws2, &thread_id, msg_seq)?
            };
            Ok(Some((qid, msg_seq, msgs)))
        },
    )
    .await
    .map_err(|j| CogMemError::Invalid(format!("task join failed: {j}")))?
    ?;
    let Some((qid, item_msg_seq, msgs)) = peeked else {
        return Ok(None);
    };

    // 显式单条：仅该项走词表路径（process_queued_manual 逐项消费最旧项），
    // 不触发整批回落
    if item_msg_seq > 0 {
        let engine = state.engine.clone();
        let ws3 = ws.to_string();
        let summary = tokio::task::spawn_blocking(move || {
            engine
                .writer()
                .write_json(move |conn| {
                    let s = distill_queue::process_queued_manual(conn, &ws3, 1)?;
                    serde_json::to_value(s).map_err(Into::into)
                })
        })
        .await
        .map_err(|j| CogMemError::Invalid(format!("task join failed: {j}")))?;
        let v = summary?;
        let rep = v
            .get("reports")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .cloned()
            .unwrap_or(json!({}));
        return Ok(Some(json!({
            "queue_id": rep.get("queue_id").cloned().unwrap_or(json!(qid)),
            "state": rep.get("state").cloned().unwrap_or(json!("done")),
            "created": rep.get("created").cloned().unwrap_or(json!(0)),
            "auto_accepted": 0,
            "skipped": rep.get("skipped").cloned().unwrap_or(json!(0)),
            "model": "markers",
        })));
    }

    // 无可判消息（全机器形态/过短）：空判定置 done（0 候选），不触发回落
    if msgs.is_empty() {
        let report = state
            .engine
            .writer()
            .distill_llm_ingest(ws, &qid, router.reflex_model.as_str(), Vec::new())?;
        return Ok(Some(report));
    }

    // 2) reflex 批量判定（超时 fail-soft，与 precheck Critic 同模式）
    let excerpts: Vec<(usize, String)> = msgs
        .iter()
        .enumerate()
        .map(|(i, (_, _, content))| {
            (i, content.chars().take(distill_queue::SOURCE_MAX).collect())
        })
        .collect();
    let refs: Vec<(usize, &str)> = excerpts.iter().map(|(i, c)| (*i, c.as_str())).collect();
    let (verdicts, tokens) = match tokio::time::timeout(
        JUDGE_TIMEOUT,
        llm::judge_distill(&router, &refs),
    )
    .await
    {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            return Err(CogMemError::Invalid(format!(
                "llm judge timeout ({}s)",
                JUDGE_TIMEOUT.as_secs()
            )))
        }
    };

    // 3) idx → msg_seq 映射（越界下标已在 parse 层拒绝）
    let llm_verdicts: Vec<LlmVerdict> = verdicts
        .iter()
        .filter_map(|v| {
            msgs.get(v.idx).map(|(seq, _, _)| LlmVerdict {
                msg_seq: *seq,
                unit_type: v.unit_type.clone(),
                gist: v.gist.clone(),
                confidence: v.confidence,
                reason: v.reason.clone(),
            })
        })
        .collect();

    // 4) Writer 入库（RYOW：高置信自动入库响应即可检索）
    let model = router.reflex_model.clone();
    let report = state.engine.writer().distill_llm_ingest(ws, &qid, &model, llm_verdicts)?;

    // 5) token 计量（与 Critic/rerank 同源）
    state
        .metrics
        .llm_tokens_spent
        .fetch_add(tokens, Ordering::Relaxed);
    Ok(Some(serde_json::to_value(report)?))
}

/// `POST /v1/distill/process` — 立即消费队列（后台 worker 之外的手动触发）。
/// reflex 可用 → LLM 判定逐条消费；判定不可用 → 词表启发式回落。
/// 让路时返回 `{processed: 0, yielded: "foreground_active"|"recent_activity"}`，
/// 队列保持 queued（不是错误）。
async fn process(State(state): State<AppState>, Json(body): Json<Option<ProcessBody>>) -> Response {
    let body = body.unwrap_or_default();
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());

    // LLM 判定优先（fail-soft：单项判定失败 → 词表路径清余量）
    if state.llm.is_some() {
        let mut llm_reports: Vec<Value> = Vec::new();
        let mut fell_back = false;
        for _ in 0..PROCESS_BATCH {
            match llm_process_next(&state, &ws).await {
                Ok(Some(v)) => llm_reports.push(v),
                Ok(None) => break, // 队列空
                Err(e) => {
                    tracing::warn!(error = %e, "llm distill failed; marker fallback for remainder");
                    fell_back = true;
                    break;
                }
            }
        }
        if !fell_back {
            return (
                StatusCode::OK,
                Json(json!({
                    "processed": llm_reports.len(),
                    "yielded": Value::Null,
                    "mode": "llm",
                    "reports": llm_reports,
                })),
            )
                .into_response();
        }
        // 中途失败：词表路径清余量（含失败项），合并计数如实报告
        let engine = state.engine.clone();
        let ws2 = ws.clone();
        let n_llm = llm_reports.len();
        let fut = tokio::task::spawn_blocking(move || {
            engine.writer().write_json(move |conn| {
                let summary = distill_queue::process_queued_manual(conn, &ws2, PROCESS_BATCH)?;
                serde_json::to_value(summary).map_err(Into::into)
            })
        });
        return match fut.await {
            Ok(Ok(mut v)) => {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("mode".into(), json!("markers-fallback"));
                    obj.insert("llm_reports".into(), json!(llm_reports));
                    let legacy = obj.get("processed").and_then(Value::as_u64).unwrap_or(0);
                    obj.insert("processed".into(), json!(n_llm as u64 + legacy));
                }
                (StatusCode::OK, Json(v)).into_response()
            }
            Ok(Err(e)) => err(e),
            Err(j) => task_err(j),
        };
    }

    // 无 reflex：词表启发式路径（Zero-LLM 降级，照常消费）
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
struct RequeueBody {
    #[serde(default)]
    workspace_id: Option<String>,
    /// 限量（缺省 50；防大队列一次性全重置）
    #[serde(default)]
    limit: Option<usize>,
}

/// `POST /v1/distill/requeue` — 再蒸馏已消费会话（admin）：done → queued
/// （限量）。LLM 判定层重判；既有候选按内容去重（rejected 不复活），
/// 只有新发现落候选。
async fn requeue(State(state): State<AppState>, Json(body): Json<RequeueBody>) -> Response {
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let limit = body.limit.unwrap_or(50);
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || engine.writer().distill_requeue(&ws, limit));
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
        engine.writer().write_json(move |conn| -> Result<serde_json::Value> {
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
        engine.writer().write_json(move |conn| -> Result<serde_json::Value> {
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

