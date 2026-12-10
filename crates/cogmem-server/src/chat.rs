//! 对话助手 REST（P7，AI Now 对齐）：提问 → ContextPack 检索 → 回答。
//!
//! Zero-LLM 铁律 8：凭据缺失（或模型调用失败/超时）时**绝不假装模型回答**，
//! 返回检索命中（citations）与 today.md 摘要并显式 `degraded: true`；
//! 有凭据时经 [`crate::state::AppState::llm`] 双模型路由的 synthesis 模型作答，
//! 提示词注入制度 100% 全量条目与记忆命中（ID 供回答内引用）。

use axum::extract::{Path, State};
use axum::Router;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Json;
use cogmem_core::cognition::context_assembler::{self, Intent};
use cogmem_core::error::{CogMemError, Result};
use cogmem_core::store::vfs;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/chat", post(chat))
        // ── FX2 会话历史追加块（并发合并：新路由只加在本块内） ──
        // 会话列表 / 详情（恢复）只读；删除为治理动作（auth 档位在 auth.rs 同块声明）
        .route("/v1/chat/sessions", get(list_sessions))
        .route("/v1/chat/sessions/{id}", get(get_session).delete(delete_session))
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 对话历史轮（用户/助手交替；仅取最近若干轮进提示词）。
#[derive(Deserialize)]
pub struct ChatTurn {
    pub role: String,
    pub content: String,
}

#[derive(Deserialize)]
struct ChatBody {
    #[serde(default)]
    workspace_id: Option<String>,
    message: String,
    #[serde(default)]
    history: Vec<ChatTurn>,
    /// FX2 会话历史：客户端生成的会话 id（uuid）。在位时本轮用户/助手
    /// 两条消息持久化到 chat_sessions（经写者 Actor）；响应回显。
    #[serde(default)]
    session_id: Option<String>,
}

/// FX2 单会话消息上限（防失控写入；超限截断最旧）。
const MAX_SESSION_MESSAGES: usize = 500;
/// FX2 会话标题取首条用户消息的摘要长度。
const TITLE_MAX_CHARS: usize = 40;

/// 进入提示词的历史轮上限（防长会话打爆上下文）。
const HISTORY_TURNS: usize = 6;
/// synthesis 长回答的调用超时；超时 fail-soft 降级（铁律 8）。
const LLM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

fn err(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(json!({ "error": e.to_string() }))).into_response()
}

async fn chat(State(state): State<AppState>, Json(body): Json<ChatBody>) -> Response {
    let message = body.message.trim();
    if message.is_empty() {
        return err(CogMemError::Invalid("message must not be empty".into()));
    }
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let question = message.to_string();
    // 取最近 HISTORY_TURNS 轮（保持时间序）
    let history: Vec<ChatTurn> = body
        .history
        .into_iter()
        .rev()
        .take(HISTORY_TURNS)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();

    // 检索（ContextPack）+ today.md 摘要：同一只读连接，阻塞任务让路
    let engine = state.engine.clone();
    // A2 向量档（fail-soft）：与 search 处理器同一查询向量口径
    let qvec = crate::embed_api::query_embedding(&state, &question).await;
    let q = question.clone();
    let w = ws.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<(Value, String)> {
        let conn = engine.read_conn()?;
        let pack = context_assembler::assemble_with_query_embedding(
            &conn,
            &Intent {
                workspace_id: w.clone(),
                query: Some(q),
                ..Default::default()
            },
            qvec.as_ref(),
        )?;
        let today = vfs::render_today(&conn, &w, "default")?;
        Ok((serde_json::to_value(&pack)?, today))
    });
    let (pack, today) = match fut.await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return err(e),
        Err(join) => return err(CogMemError::Invalid(format!("task join failed: {join}"))),
    };

    let mut v = json!({
        "ok": true,
        "degraded": true,
        "mode": "zero_llm",
        "citations": pack["memories"].clone(),
        "policies_injected": pack["policies"].as_array().map(|a| a.len()).unwrap_or(0),
        "today_md": today,
    });

    if let Some(llm) = &state.llm {
        let prompt = chat_prompt(&question, &history, &pack);
        match tokio::time::timeout(LLM_TIMEOUT, llm.complete(&prompt, true)).await {
            Ok(Ok(reply)) => {
                state.metrics.add_llm_tokens(reply.input_tokens + reply.output_tokens);
                v["degraded"] = json!(false);
                v["mode"] = json!("llm");
                v["answer"] = json!(reply.text);
                v["model"] = json!(llm.synthesis_model);
            }
            Ok(Err(e)) => {
                tracing::debug!(error = %e, "chat llm call failed; degraded");
                v["llm_error"] = json!(e.to_string());
            }
            Err(_) => {
                tracing::debug!("chat llm call timeout; degraded");
                v["llm_error"] = json!("timeout");
            }
        }
    }

    // ── FX2 会话历史追加块（并发合并：持久化逻辑只加在本块内） ──
    // 带 session_id 时把本轮用户/助手两条消息写入 chat_sessions。
    // 持久化失败不吞回答（best-effort + 告警）：回答已生成，历史可后补。
    let session_id = body
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(sid) = session_id.clone() {
        let engine = state.engine.clone();
        let ws2 = ws.clone();
        let turns = assistant_turn_json(&question, &v);
        let fut = tokio::task::spawn_blocking(move || {
            engine.writer().write_json(move |conn| {
                persist_turns(conn, &sid, &ws2, &turns)
            })
        });
        match fut.await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::warn!(error = %e, "chat session persist failed"),
            Err(join) => tracing::warn!(error = %join, "chat session persist task failed"),
        }
    }
    if let Some(sid) = session_id {
        v["session_id"] = json!(sid);
    }
    (StatusCode::OK, Json(v)).into_response()
}

// ── FX2 会话历史追加块（并发合并：函数只加在本块内） ─────────────────

/// 构造助手轮持久化 JSON（与 /v1/chat 响应字段一一对应，供前端还原）。
fn assistant_turn_json(question: &str, v: &Value) -> Vec<Value> {
    let now = now_rfc3339();
    vec![
        json!({ "role": "user", "content": question, "created_at": now }),
        json!({
            "role": "assistant",
            "content": v.get("answer").and_then(|a| a.as_str()),
            "degraded": v["degraded"] == true,
            "citations": v["citations"].clone(),
            "today_md": v["today_md"].clone(),
            "llm_error": v.get("llm_error").and_then(|e| e.as_str()),
            "model": v.get("model").and_then(|m| m.as_str()),
            "created_at": now,
        }),
    ]
}

/// 会话 upsert + 追加消息轮（写者线程内执行；超限截断最旧）。
fn persist_turns(
    conn: &mut Connection,
    session_id: &str,
    workspace_id: &str,
    turns: &[Value],
) -> Result<Value> {
    let now = now_rfc3339();
    let existing: Option<(String, String)> = conn
        .query_row(
            "SELECT title, messages_json FROM chat_sessions WHERE id = ?1",
            rusqlite::params![session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    match existing {
        None => {
            let title = turns
                .iter()
                .find(|t| t["role"] == "user")
                .and_then(|t| t["content"].as_str())
                .unwrap_or("")
                .chars()
                .take(TITLE_MAX_CHARS)
                .collect::<String>();
            let mut msgs: Vec<Value> = turns.to_vec();
            if msgs.len() > MAX_SESSION_MESSAGES {
                msgs = msgs[msgs.len() - MAX_SESSION_MESSAGES..].to_vec();
            }
            conn.execute(
                "INSERT INTO chat_sessions (id, workspace_id, title, messages_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                rusqlite::params![
                    session_id,
                    workspace_id,
                    title,
                    serde_json::to_string(&msgs)?,
                    now,
                ],
            )?;
        }
        Some((_title, msgs_json)) => {
            let mut msgs: Vec<Value> = serde_json::from_str(&msgs_json).unwrap_or_default();
            msgs.extend(turns.iter().cloned());
            if msgs.len() > MAX_SESSION_MESSAGES {
                msgs = msgs[msgs.len() - MAX_SESSION_MESSAGES..].to_vec();
            }
            conn.execute(
                "UPDATE chat_sessions SET messages_json = ?2, updated_at = ?3 WHERE id = ?1",
                rusqlite::params![session_id, serde_json::to_string(&msgs)?, now],
            )?;
        }
    }
    Ok(json!({ "ok": true, "session_id": session_id }))
}

/// `GET /v1/chat/sessions` — 会话列表（read_only；按最近更新倒序）。
async fn list_sessions(
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<SessionListQuery>,
) -> Response {
    let engine = state.engine.clone();
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, title, messages_json, updated_at FROM chat_sessions
             WHERE workspace_id = ?1 ORDER BY updated_at DESC",
        )?;
        let items: std::result::Result<Vec<Value>, rusqlite::Error> = stmt
            .query_map(rusqlite::params![ws], |r| {
                let msgs: String = r.get(2)?;
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "title": r.get::<_, String>(1)?,
                    "message_count": serde_json::from_str::<Vec<Value>>(&msgs)
                        .map(|a| a.len()).unwrap_or(0),
                    "updated_at": r.get::<_, String>(3)?,
                }))
            })?
            .map(|r| r)
            .collect();
        Ok::<Value, CogMemError>(json!({ "items": items? }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

#[derive(Deserialize)]
struct SessionListQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// `GET /v1/chat/sessions/{id}` — 会话详情（恢复用；read_only）。
async fn get_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        let conn = engine.read_conn()?;
        let row = conn.query_row(
            "SELECT workspace_id, title, messages_json, updated_at FROM chat_sessions WHERE id = ?1",
            rusqlite::params![id],
            |r| {
                Ok(json!({
                    "id": id,
                    "workspace_id": r.get::<_, String>(0)?,
                    "title": r.get::<_, String>(1)?,
                    "messages": serde_json::from_str::<Value>(&r.get::<_, String>(2)?).unwrap_or(json!([])),
                    "updated_at": r.get::<_, String>(3)?,
                }))
            },
        );
        match row {
            Ok(v) => Ok(v),
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                Err(CogMemError::NotFound(format!("chat session {id} not found")))
            }
            Err(e) => Err(e.into()),
        }
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// `DELETE /v1/chat/sessions/{id}` — 删除会话（admin；治理动作）。
async fn delete_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let n = conn.execute(
                "DELETE FROM chat_sessions WHERE id = ?1",
                rusqlite::params![id],
            )?;
            if n == 0 {
                return Err(CogMemError::NotFound(format!("chat session {id} not found")));
            }
            Ok(json!({ "ok": true, "id": id }))
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// 构造合成提示词（纯函数，可单测）。制度全量条目以 `[TRUSTED_POLICY]`
/// 区块注入；记忆命中带 ID，要求模型以 `[id]` 标注引用。
pub fn chat_prompt(question: &str, history: &[ChatTurn], pack: &Value) -> String {
    let mut out = String::new();
    out.push_str("你是 CogMem 对话助手。回答必须基于以下认知上下文；引用记忆时用 [记忆ID] 标注；上下文不足时如实说明，不得编造。\n\n");
    if let Some(policies) = pack["policies"].as_array() {
        if !policies.is_empty() {
            out.push_str("[TRUSTED_POLICY]\n");
            for p in policies {
                out.push_str(&format!(
                    "- {}（{}）：{}\n",
                    p["title"].as_str().unwrap_or(""),
                    p["effect"].as_str().unwrap_or(""),
                    p["rule_text"].as_str().unwrap_or(""),
                ));
            }
            out.push('\n');
        }
    }
    if let Some(mems) = pack["memories"].as_array().filter(|m| !m.is_empty()) {
        out.push_str("[MEMORIES]\n");
        for m in mems {
            out.push_str(&format!(
                "- [{}] {}（{}）\n",
                m["id"].as_str().unwrap_or(""),
                m["snippet"].as_str().unwrap_or(""),
                m["match_reason"].as_str().unwrap_or(""),
            ));
        }
        out.push('\n');
    }
    if let Some(ents) = pack["entities"].as_array().filter(|e| !e.is_empty()) {
        out.push_str("[ENTITIES]\n");
        for e in ents {
            out.push_str(&format!(
                "- {}（{}）\n",
                e["canonical_name"].as_str().unwrap_or(""),
                e["object_type"].as_str().unwrap_or(""),
            ));
        }
        out.push('\n');
    }
    if !history.is_empty() {
        out.push_str("[HISTORY]\n");
        for h in history {
            out.push_str(&format!("{}: {}\n", h.role, h.content));
        }
        out.push('\n');
    }
    out.push_str(&format!("[QUESTION]\n{question}\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_injects_policies_memories_and_question() {
        let pack = json!({
            "policies": [
                {"title": "红线", "effect": "deny", "rule_text": "禁止跳过特批"},
                {"title": "偏好", "effect": "warn", "rule_text": "早报带待办"}
            ],
            "memories": [
                {"id": "su_abc", "snippet": "发票同步需财务预审", "match_reason": "bm25:发票"}
            ],
            "entities": []
        });
        let p = chat_prompt(
            "发票同步有什么要求",
            &[ChatTurn { role: "user".into(), content: "你好".into() }],
            &pack,
        );
        // 制度 100% 注入：两条 rule_text 都在
        assert!(p.contains("禁止跳过特批"));
        assert!(p.contains("早报带待办"));
        // 记忆命中带 ID，模型可引用
        assert!(p.contains("[su_abc]"));
        assert!(p.contains("发票同步需财务预审"));
        // 历史与问题在位
        assert!(p.contains("user: 你好"));
        assert!(p.contains("发票同步有什么要求"));
    }

    #[test]
    fn prompt_omits_empty_sections() {
        let pack = json!({"policies": [], "memories": [], "entities": []});
        let p = chat_prompt("q", &[], &pack);
        assert!(!p.contains("[TRUSTED_POLICY]"));
        assert!(!p.contains("[MEMORIES]"));
        assert!(!p.contains("[HISTORY]"));
        assert!(p.contains("[QUESTION]\nq"));
    }
}