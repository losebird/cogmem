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

// ── Skill 综合（E5，2026-12-14 用户拍板）──────────────────────────────

/// 综合提示词：把工具链录像压成带意图的可复用程序。明确禁带完整命令
/// 原文——录像正文不得原样灌进技能文本（缺陷 4 的正面约束）。
pub fn synth_prompt(sig: &str, steps_excerpt: &str) -> String {
    format!(
        "你是 CogMem 的技能综合器。下面是某条工具链录像的结构化摘要（工具序列与每步输入截断）。\n\
         请综合成一段可复用的操作程序：markdown，先一句意图概述，再按步骤列出每步目的与关键参数提示。\n\
         不要编造录像中没有的步骤；不要包含完整命令原文；控制在 400 字内。\n\
         只输出 markdown 正文。\n\n\
         工具序列：{sig}\n\n录像摘要：\n{excerpt}",
        sig = sig,
        excerpt = steps_excerpt
    )
}

/// 解析综合结果：剥代码围栏；空结果视为失败（调用方回落确定性口径）。
pub fn parse_synth(text: &str) -> Option<String> {
    let t = text.trim();
    let t = t
        .strip_prefix("```markdown")
        .or_else(|| t.strip_prefix("```"))
        .unwrap_or(t);
    let t = t.strip_suffix("```").unwrap_or(t).trim();
    if t.is_empty() {
        return None;
    }
    Some(t.chars().take(2000).collect())
}

/// 调用 reflex 模型综合技能程序；超时与降级由调用方决定（fail-soft）。
pub async fn synth_skill(
    router: &LlmRouter,
    sig: &str,
    steps_excerpt: &str,
) -> Result<String> {
    let reply = router.complete(&synth_prompt(sig, steps_excerpt), false).await?;
    parse_synth(&reply.text)
        .ok_or_else(|| crate::error::CogMemError::Invalid("synth reply empty".into()))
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

// ── Distill Critic（LLM 语义判定；词表启发式降级为无模型 fallback） ────

/// gist 截断长度（与 distill_queue::GIST_MAX 同口径）。
const DISTILL_GIST_MAX: usize = 160;
/// 判定理由截断长度。
const DISTILL_REASON_MAX: usize = 240;
/// 可接受的候选类型（semantic_units 既有词表；越界回落 learning）。
const DISTILL_UNIT_TYPES: &[&str] = &["preference", "learning", "fact"];

/// LLM 蒸馏判定结论（`idx` = 消息列表下标；由编排层映射回 msg_seq）。
#[derive(Debug, Clone)]
pub struct DistillVerdict {
    pub idx: usize,
    pub unit_type: String,
    pub gist: String,
    pub confidence: f64,
    pub reason: String,
}

/// 构造蒸馏判定提示词（纯函数，可单测）。messages 为 (下标, 截断后内容)。
pub fn distill_prompt(messages: &[(usize, &str)]) -> String {
    let lines: Vec<String> = messages
        .iter()
        .map(|(i, c)| format!("[{i}] {c}"))
        .collect();
    format!(
        "你是 CogMem 的蒸馏判官：从下列编号的用户会话消息中，选出值得长期记忆的内容。\n\
         记忆价值标准：持久的偏好、规则制度、明确决策、客观事实——半年后仍然有用；\n\
         一次性操作指令、闲聊寒暄、提问、工具输出片段不是记忆素材。\n\
         消息：\n{}\n\
         只输出一个 JSON 对象，不要任何其他文本或代码围栏：\n\
         {{\"items\": [{{\"i\": <消息编号>, \"unit_type\": \"preference|learning|fact\", \
         \"gist\": \"<蒸馏后的自包含记忆语句，不超过{}字>\", \"confidence\": <0到1之间的小数，你认为这条值得长期记忆的把握>, \
         \"reason\": \"<一句话理由>\"}}]}}\n\
         只列出值得记忆的消息；没有则输出 {{\"items\": []}}。",
        lines.join("\n"),
        DISTILL_GIST_MAX,
    )
}

/// 解析判定回复中的 JSON（容忍代码围栏与前后杂质；纯函数，可单测）。
/// `n` = 消息条数：越界下标的条目拒绝；机器形态 gist 丢弃（与蒸馏闸门同口径）。
pub fn parse_distill(text: &str, n: usize) -> Result<Vec<DistillVerdict>> {
    let trimmed = text.trim();
    let start = trimmed
        .find('{')
        .ok_or_else(|| CogMemError::Invalid("distill reply has no JSON object".into()))?;
    let end = trimmed
        .rfind('}')
        .ok_or_else(|| CogMemError::Invalid("distill reply has no JSON object".into()))?;
    let parsed: Value = serde_json::from_str(&trimmed[start..=end])
        .map_err(|e| CogMemError::Invalid(format!("distill reply is not valid JSON: {e}")))?;
    let items = parsed
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| CogMemError::Invalid("distill reply has no items array".into()))?;
    let mut out = Vec::new();
    for it in items {
        let Some(idx) = it.get("i").and_then(Value::as_u64).map(|v| v as usize) else {
            continue;
        };
        if idx >= n {
            continue; // 越界下标：拒绝（防幻觉编号）
        }
        if it.get("worth").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let gist: String = it
            .get("gist")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(DISTILL_GIST_MAX)
            .collect();
        if gist.is_empty() || crate::textshape::is_machine_shaped(&gist) {
            continue; // 空 gist / 机器形态 gist：丢弃（蒸馏只收人话）
        }
        let unit_type = match it.get("unit_type").and_then(Value::as_str) {
            Some(t) if DISTILL_UNIT_TYPES.contains(&t) => t.to_string(),
            _ => "learning".to_string(),
        };
        let confidence = it
            .get("confidence")
            .and_then(Value::as_f64)
            .unwrap_or(0.5)
            .clamp(0.0, 1.0);
        let reason: String = it
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(DISTILL_REASON_MAX)
            .collect();
        out.push(DistillVerdict {
            idx,
            unit_type,
            gist,
            confidence,
            reason,
        });
    }
    Ok(out)
}

/// 调用 reflex 模型批量判定；调用方决定超时与降级（与 critique/rerank 同模式）。
pub async fn judge_distill(
    router: &LlmRouter,
    messages: &[(usize, &str)],
) -> Result<(Vec<DistillVerdict>, u64)> {
    let reply = router.complete(&distill_prompt(messages), false).await?;
    let verdicts = parse_distill(&reply.text, messages.len())?;
    Ok((verdicts, reply.input_tokens + reply.output_tokens))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distill_prompt_carries_messages_and_criteria() {
        let p = distill_prompt(&[(0, "我偏好 PDF 报表"), (1, "查一下天气")]);
        assert!(p.contains("[0] 我偏好 PDF 报表"));
        assert!(p.contains("[1] 查一下天气"));
        assert!(p.contains("半年后仍然有用"));
        assert!(p.contains("\"items\""));
    }

    #[test]
    fn distill_parse_tolerates_fences_and_validates() {
        let reply = "```json\n{\"items\": [\n\
            {\"i\": 0, \"unit_type\": \"preference\", \"gist\": \"用户偏好 PDF 格式报表\", \"confidence\": 0.95, \"reason\": \"持久偏好\"},\n\
            {\"i\": 9, \"gist\": \"越界编号应被拒绝\"},\n\
            {\"i\": 1, \"unit_type\": \"banana\", \"gist\": \"非法类型回落 learning\"},\n\
            {\"i\": 2, \"worth\": false, \"gist\": \"明确不值得\"},\n\
            {\"i\": 3, \"gist\": \"  \"},\n\
            {\"i\": 4, \"gist\": \"{\\\"stdout\\\": \\\"ok\\\"}\", \"confidence\": 9}\n\
        ]}\n```";
        let v = parse_distill(reply, 6).unwrap();
        assert_eq!(v.len(), 2, "只保留合法条目: {v:?}");
        assert_eq!(v[0].idx, 0);
        assert_eq!(v[0].unit_type, "preference");
        assert!((v[0].confidence - 0.95).abs() < 1e-9);
        assert_eq!(v[1].idx, 1);
        assert_eq!(v[1].unit_type, "learning", "非法类型回落 learning");

        // 类型回落 + 置信度夹取 + 机器形态丢弃
        let v2 = parse_distill(
            r#"{"items": [
                {"i": 0, "unit_type": "weird", "gist": "规则一", "confidence": 5},
                {"i": 1, "gist": "{\"stdout\": \"x\"}", "confidence": 0.9}
            ]}"#,
            3,
        )
        .unwrap();
        assert_eq!(v2.len(), 1);
        assert_eq!(v2[0].unit_type, "learning");
        assert!((v2[0].confidence - 1.0).abs() < 1e-9);
    }

    #[test]
    fn distill_parse_rejects_garbage_and_empty_items() {
        assert!(parse_distill("no json", 3).is_err());
        assert!(parse_distill("{\"items\": \"x\"}", 3).is_err());
        assert!(parse_distill("{\"items\": []}", 3).unwrap().is_empty());
    }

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