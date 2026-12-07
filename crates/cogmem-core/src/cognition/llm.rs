//! LLM 增强路径（issue #4，SPEC §3.3.1/§3.3.2）：
//! - `critique`：precheck 置信度的独立 LLM Critic（**注记性**——确定性裁决
//!   仍是权威，Critic 只追加复核意见，符合 Zero-LLM 铁律 8 与单调严格原则）；
//! - `rerank_memories`：ContextPack 检索结果 LLM 重排（fastembed TextRerank
//!   在 windows-gnu 无 ONNX 产物的替代路径，`credentials.rerank` 显式开启）。
//!
//! 两者都只在调用方给出 router 时执行；任何失败由调用方 fail-soft 降级。

use serde_json::{json, Value};

use crate::config::model_router::LlmRouter;
use crate::error::{CogMemError, Result};

// ── Critic ─────────────────────────────────────────────────────────────

pub struct CriticOutcome {
    /// 并入 precheck 响应的 `critic` 注记块。
    pub block: Value,
    /// 本轮消耗的 token（input+output，供 llm_tokens_spent 计量）。
    pub total_tokens: u64,
}

/// 构造 Critic 提示词（纯函数，可单测）。context 形态：
/// `{"request": {risk_level, object_id, action_id, params}, "result": {mode, confidence, components, citations}}`
pub fn critic_prompt(context: &Value) -> String {
    let request = context.get("request").cloned().unwrap_or(json!({}));
    let result = context.get("result").cloned().unwrap_or(json!({}));
    format!(
        "你是 CogMem 的独立元认知 Critic，负责复核一次高风险行动预检（precheck）的仲裁结果。\n\
         预检请求：\n{request}\n\
         确定性仲裁结果（权威，不可更改）：\n{result}\n\
         请独立评估该仲裁的置信度是否恰当，指出任何被忽略的风险或依据不足。\n\
         只输出一个 JSON 对象，不要任何其他文本或代码围栏：\n\
         {{\"confidence\": <0到1之间的小数，你认为恰当的置信度>, \"concerns\": [\"<具体顾虑>\", ...], \"reasoning\": \"<一句话理由>\"}}"
    )
}

/// 解析 Critic 回复中的 JSON（容忍代码围栏与前后杂质；纯函数，可单测）。
pub fn parse_critic(text: &str) -> Result<Value> {
    let trimmed = text.trim();
    let start = trimmed
        .find('{')
        .ok_or_else(|| CogMemError::Invalid("critic reply has no JSON object".into()))?;
    let end = trimmed
        .rfind('}')
        .ok_or_else(|| CogMemError::Invalid("critic reply has no JSON object".into()))?;
    let parsed: Value = serde_json::from_str(&trimmed[start..=end])
        .map_err(|e| CogMemError::Invalid(format!("critic reply is not valid JSON: {e}")))?;
    // confidence 夹到 [0,1]，缺省视为 1（无负面意见）
    let conf = parsed
        .get("confidence")
        .and_then(Value::as_f64)
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    let concerns: Vec<String> = parsed
        .get("concerns")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "confidence": conf,
        "concerns": concerns,
        "reasoning": parsed.get("reasoning").and_then(Value::as_str).unwrap_or(""),
    }))
}

/// 调用 reflex 模型复核；调用方决定超时与降级。
pub async fn critique(router: &LlmRouter, context: &Value) -> Result<CriticOutcome> {
    let reply = router.complete(&critic_prompt(context), false).await?;
    let verdict = parse_critic(&reply.text)?;
    let det = context
        .get("result")
        .and_then(|r| r.get("confidence"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    Ok(CriticOutcome {
        block: json!({
            "invoked": true,
            "model": router.reflex_model,
            "det_confidence": det,
            "llm_confidence": verdict["confidence"],
            "concerns": verdict["concerns"],
            "reasoning": verdict["reasoning"],
        }),
        total_tokens: reply.input_tokens + reply.output_tokens,
    })
}

// ── Rerank ─────────────────────────────────────────────────────────────

pub struct RerankOutcome {
    /// 新顺序（原下标排列，必须是 0..len 的一个排列）。
    pub order: Vec<usize>,
    pub total_tokens: u64,
}

/// 构造重排提示词（纯函数，可单测）。memories 为 ContextPack 的 memories 数组。
pub fn rerank_prompt(query: &str, memories: &[Value]) -> String {
    let mut lines = Vec::with_capacity(memories.len());
    for (i, m) in memories.iter().enumerate() {
        let snippet = m.get("snippet").and_then(Value::as_str).unwrap_or("");
        let snippet: String = snippet.chars().take(200).collect();
        let reason = m.get("match_reason").and_then(Value::as_str).unwrap_or("");
        lines.push(format!("[{i}] ({reason}) {snippet}"));
    }
    format!(
        "你是检索重排器。用户查询：「{query}」\n\
         候选记忆条目（编号 → 命中原因 → 摘要）：\n{}\n\
         按与查询的相关度从高到低重排。只输出一个 JSON 对象：\n\
         {{\"order\": [<原编号，按相关度降序，每个编号恰好出现一次>]}}",
        lines.join("\n")
    )
}

/// 解析重排回复并校验为合法排列（纯函数，可单测）。
pub fn parse_rerank(text: &str, len: usize) -> Result<Vec<usize>> {
    let trimmed = text.trim();
    let start = trimmed
        .find('{')
        .ok_or_else(|| CogMemError::Invalid("rerank reply has no JSON object".into()))?;
    let end = trimmed
        .rfind('}')
        .ok_or_else(|| CogMemError::Invalid("rerank reply has no JSON object".into()))?;
    let parsed: Value = serde_json::from_str(&trimmed[start..=end])
        .map_err(|e| CogMemError::Invalid(format!("rerank reply is not valid JSON: {e}")))?;
    let order: Vec<usize> = parsed
        .get("order")
        .and_then(Value::as_array)
        .ok_or_else(|| CogMemError::Invalid("rerank reply missing order array".into()))?
        .iter()
        .map(|v| {
            v.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| CogMemError::Invalid("rerank order has non-integer entry".into()))
        })
        .collect::<Result<_>>()?;
    // 必须是 0..len 的完整排列（缺项/重复/越界一律拒绝，调用方保持原序）
    let mut seen = vec![false; len];
    for &i in &order {
        if i >= len || seen[i] {
            return Err(CogMemError::Invalid(format!(
                "rerank order is not a permutation of 0..{len}"
            )));
        }
        seen[i] = true;
    }
    if !seen.into_iter().all(|s| s) {
        return Err(CogMemError::Invalid(format!(
            "rerank order is not a permutation of 0..{len}"
        )));
    }
    Ok(order)
}

/// 调用 reflex 模型对候选记忆重排；校验失败即 Err（调用方保持原序）。
pub async fn rerank_memories(
    router: &LlmRouter,
    query: &str,
    memories: &[Value],
) -> Result<RerankOutcome> {
    let reply = router.complete(&rerank_prompt(query, memories), false).await?;
    Ok(RerankOutcome {
        order: parse_rerank(&reply.text, memories.len())?,
        total_tokens: reply.input_tokens + reply.output_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn critic_prompt_contains_request_and_result() {
        let ctx = json!({
            "request": {"risk_level": "high", "object_id": "obj_1"},
            "result": {"mode": "advisory", "confidence": 0.72},
        });
        let p = critic_prompt(&ctx);
        assert!(p.contains("high"));
        assert!(p.contains("obj_1"));
        assert!(p.contains("0.72"));
        assert!(p.contains("confidence"));
    }

    #[test]
    fn critic_parse_tolerates_fences_and_junk() {
        let v = parse_critic("好的，这是结果：\n```json\n{\"confidence\": 0.4, \"concerns\": [\"金额超限\"], \"reasoning\": \"risk high\"}\n```\n").unwrap();
        assert!((v["confidence"].as_f64().unwrap() - 0.4).abs() < 1e-9);
        assert_eq!(v["concerns"][0], "金额超限");
        // confidence 越界被夹取
        let v2 = parse_critic(r#"{"confidence": 5.0}"#).unwrap();
        assert_eq!(v2["confidence"], json!(1.0));
        // 无 JSON → 错误
        assert!(parse_critic("no json here").is_err());
    }

    #[test]
    fn rerank_parse_validates_permutation() {
        assert_eq!(parse_rerank(r#"{"order": [2, 0, 1]}"#, 3).unwrap(), vec![2, 0, 1]);
        // 缺项 / 重复 / 越界都拒绝
        assert!(parse_rerank(r#"{"order": [0, 1]}"#, 3).is_err());
        assert!(parse_rerank(r#"{"order": [0, 0, 1]}"#, 3).is_err());
        assert!(parse_rerank(r#"{"order": [0, 1, 3]}"#, 3).is_err());
        assert!(parse_rerank("garbage", 3).is_err());
    }

    #[test]
    fn rerank_prompt_truncates_snippets() {
        let long = "x".repeat(500);
        let mems = vec![json!({"snippet": long, "match_reason": "bm25"})];
        let p = rerank_prompt("q", &mems);
        assert!(p.contains("[0] (bm25)"));
        assert!(p.chars().filter(|c| *c == 'x').count() == 200);
    }
}