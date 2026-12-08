//! 对话助手 REST（P7，AI Now 对齐）：提问 → ContextPack 检索 → 回答。
//!
//! Zero-LLM 铁律 8：凭据缺失（或模型调用失败/超时）时**绝不假装模型回答**，
//! 返回检索命中（citations）与 today.md 摘要并显式 `degraded: true`；
//! 有凭据时经 [`crate::state::AppState::llm`] 双模型路由的 synthesis 模型作答，
//! 提示词注入制度 100% 全量条目与记忆命中（ID 供回答内引用）。

use std::sync::atomic::Ordering;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Json;
use cogmem_core::cognition::context_assembler::{self, Intent};
use cogmem_core::error::{CogMemError, Result};
use cogmem_core::store::vfs;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/v1/chat", post(chat))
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
}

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
    let q = question.clone();
    let w = ws.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<(Value, String)> {
        let conn = engine.read_conn()?;
        let pack = context_assembler::assemble(
            &conn,
            &Intent {
                workspace_id: w.clone(),
                query: Some(q),
                ..Default::default()
            },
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
                state.metrics.llm_tokens_spent.fetch_add(
                    reply.input_tokens + reply.output_tokens,
                    Ordering::Relaxed,
                );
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
    (StatusCode::OK, Json(v)).into_response()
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