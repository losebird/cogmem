//! 规则求值与三级裁决（SPEC §3.2.3、§0.2 铁律 5）。
//!
//! 裁决优先级：**`DENY > REQUIRE_CONFIRM > WARN > ALLOW`**。
//! 表达式经共享 `rule_engine()` 求值（入库时已 compile_checked，
//! 求值阶段仍是编译型 JSONLogic，严禁任何脚本 eval）。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;

use super::policy_compiler::rule_engine;

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 裁决档位（Ord 顺序即严格程度，裁决 = 命中集合的最大值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Warn,
    RequireConfirm,
    Deny,
}

impl Decision {
    pub fn as_str(&self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Warn => "warn",
            Decision::RequireConfirm => "require_confirm",
            Decision::Deny => "deny",
        }
    }
}

fn effect_to_decision(effect: &str) -> Decision {
    match effect {
        "deny" => Decision::Deny,
        "require" => Decision::RequireConfirm,
        "warn" => Decision::Warn,
        _ => Decision::Allow,
    }
}

/// 求值事实：对象/动作 + 参数字段（JSONLogic `var` 从 params 取值）。
#[derive(Debug, Clone, Default)]
pub struct PolicyFacts {
    pub object_id: Option<String>,
    pub action_id: Option<String>,
    pub params: serde_json::Value,
}

/// 制度引文（ContextChips / ActionAdvicesBanner 展示用）。
#[derive(Debug, Clone, Serialize)]
pub struct PolicyCitation {
    pub policy_id: String,
    pub scope_tier: String,
    pub effect: String,
    pub title: String,
    pub rule_text: String,
    pub doc_uri: String,
    pub hit: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    pub decision: Decision,
    /// 全部命中规则（按严格度降序），deny 恒在首位
    pub matched: Vec<PolicyCitation>,
    /// 参与求值的适用规则总数
    pub evaluated: usize,
}

/// P9 红线试跑：全量适用规则 + 命中标记（零 LLM 只读面）。
#[derive(Debug, Clone, Serialize)]
pub struct RuleHit {
    pub id: String,
    pub scope_tier: String,
    pub effect: String,
    pub title: String,
    pub rule_text: String,
    pub doc_uri: String,
    pub hit: bool,
}

/// 对 (object, action, params) 求全部适用 active 规则并三级裁决。
pub fn evaluate(conn: &Connection, workspace_id: &str, facts: &PolicyFacts) -> Result<Verdict> {
    let (decision, rules, evaluated) = evaluate_verbose(conn, workspace_id, facts)?;
    let mut matched: Vec<PolicyCitation> = rules
        .iter()
        .filter(|r| r.hit)
        .map(|r| PolicyCitation {
            policy_id: r.id.clone(),
            scope_tier: r.scope_tier.clone(),
            effect: r.effect.clone(),
            title: r.title.clone(),
            rule_text: r.rule_text.clone(),
            doc_uri: r.doc_uri.clone(),
            hit: true,
        })
        .collect();
    // 裁决 = 命中集合的最大严格度；deny > require > warn（稳定序，同级保持查询序）
    matched.sort_by(|a, b| effect_to_decision(&b.effect).cmp(&effect_to_decision(&a.effect)));
    Ok(Verdict {
        decision,
        matched,
        evaluated,
    })
}

/// 求值全量适用规则：返回 (裁决, 带命中标记的规则全集, 参与求值数)。
/// `evaluate` 与 P9 红线试跑器共用此真相路径（零 LLM）。
pub fn evaluate_verbose(
    conn: &Connection,
    workspace_id: &str,
    facts: &PolicyFacts,
) -> Result<(Decision, Vec<RuleHit>, usize)> {
    let now_s = now();
    let mut stmt = conn.prepare(
        "SELECT id, scope_tier, effect, title, rule_text, rule_expr_json, doc_uri
         FROM world_policies
         WHERE workspace_id = ?1 AND lifecycle_state = 'active'
           AND (target_object_id IS NULL OR target_object_id = ?2)
           AND (target_action_id IS NULL OR target_action_id = ?3)
           AND (effective_from IS NULL OR effective_from <= ?4)
           AND (effective_to IS NULL OR effective_to >= ?4)",
    )?;
    let rows = stmt
        .query_map(
            params![
                workspace_id,
                facts.object_id,
                facts.action_id,
                now_s,
            ],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, String>(6)?,
                ))
            },
        )?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();

    let params_str = facts.params.to_string();
    let mut rules: Vec<RuleHit> = Vec::new();
    for (id, tier, effect, title, rule_text, expr, doc_uri) in &rows {
        let hit = match expr {
            // 无表达式 = 无条件适用（如"此类操作必须确认"）
            None => true,
            Some(e) => match rule_engine().eval_str(e.as_str(), params_str.as_str()) {
                Ok(result) => result == "true",
                Err(err) => {
                    // 防御：入库已 compile_checked，求值失败不应发生；
                    // 失败按未命中处理并记录（绝不 eval 兜底）。
                    tracing::warn!(policy_id = %id, error = %err, "rule eval failed, treated as miss");
                    false
                }
            },
        };
        rules.push(RuleHit {
            id: id.clone(),
            scope_tier: tier.clone(),
            effect: effect.clone(),
            title: title.clone(),
            rule_text: rule_text.clone(),
            doc_uri: doc_uri.clone(),
            hit,
        });
    }

    // 裁决 = 命中集合的最大严格度；deny > require > warn
    let decision = rules
        .iter()
        .filter(|r| r.hit)
        .map(|r| effect_to_decision(&r.effect))
        .max()
        .unwrap_or(Decision::Allow);

    Ok((decision, rules, rows.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::policy_compiler::{PolicyInput, compile_and_store};

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    fn policy(tier: &str, effect: &str, expr: serde_json::Value) -> PolicyInput {
        PolicyInput {
            scope_tier: tier.into(),
            effect: effect.into(),
            title: format!("{tier}-{effect}"),
            rule_text: "test rule".into(),
            rule_expr_json: Some(expr),
            target_object_id: Some("obj_order".into()),
            target_action_id: Some("act_approve".into()),
            doc_uri: "doc://test".into(),
            effective_from: None,
            effective_to: None,
        }
    }

    #[test]
    fn deny_beats_require() {
        let mut c = conn();
        // company require（需确认）
        compile_and_store(
            &mut c,
            "ws",
            &policy("company", "require", serde_json::json!({"==": [{"var": "status"}, "draft"]})),
        )
        .unwrap();
        // company deny（红线）——同目标
        compile_and_store(
            &mut c,
            "ws",
            &policy("company", "deny", serde_json::json!({">": [{"var": "amount"}, 50000]})),
        )
        .unwrap();

        let facts = PolicyFacts {
            object_id: Some("obj_order".into()),
            action_id: Some("act_approve".into()),
            params: serde_json::json!({"status": "draft", "amount": 80000}),
        };
        let v = evaluate(&c, "ws", &facts).unwrap();
        assert_eq!(v.decision, Decision::Deny, "deny must outweigh require");
        assert_eq!(v.matched[0].effect, "deny", "deny citation first");
        assert_eq!(v.matched.len(), 2);
    }

    #[test]
    fn expr_miss_yields_allow() {
        let mut c = conn();
        compile_and_store(
            &mut c,
            "ws",
            &policy("company", "deny", serde_json::json!({">": [{"var": "amount"}, 50000]})),
        )
        .unwrap();
        let facts = PolicyFacts {
            object_id: Some("obj_order".into()),
            action_id: Some("act_approve".into()),
            params: serde_json::json!({"amount": 100}),
        };
        let v = evaluate(&c, "ws", &facts).unwrap();
        assert_eq!(v.decision, Decision::Allow);
        assert!(v.matched.is_empty());
        assert_eq!(v.evaluated, 1);
    }

    #[test]
    fn superseded_and_other_workspace_invisible() {
        let mut c = conn();
        let stored = compile_and_store(
            &mut c,
            "ws",
            &policy("company", "deny", serde_json::json!(true)),
        )
        .unwrap();
        c.execute(
            "UPDATE world_policies SET lifecycle_state = 'superseded' WHERE id = ?1",
            [&stored.id],
        )
        .unwrap();
        let facts = PolicyFacts {
            object_id: Some("obj_order".into()),
            action_id: Some("act_approve".into()),
            params: serde_json::json!({}),
        };
        let v = evaluate(&c, "ws", &facts).unwrap();
        assert_eq!(v.decision, Decision::Allow, "superseded policy must not apply");
        let v2 = evaluate(&c, "other-ws", &facts).unwrap();
        assert_eq!(v2.decision, Decision::Allow, "cross-workspace isolation");
    }
}