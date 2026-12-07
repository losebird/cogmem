//! HATEOAS `_affordances`（SPEC §0.1：执行前顾问——底座只计算可供性，
//! 真正执行与确认弹窗归宿主）。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;

use super::policy_eval::{Decision, PolicyFacts, evaluate};

#[derive(Debug, Clone, Serialize)]
pub struct Affordance {
    pub action_id: String,
    pub name: String,
    pub risk_level: String,
    pub requires_confirmation: bool,
    /// 该动作上的规则裁决（宿主据此决定拦截/确认/放行）
    pub decision: Decision,
    pub hateoas_hint: String,
    /// 规则类字段（宿主 Preview  drawer 仅这些字段变更才提示记住改法）
    pub rule_fields: Vec<String>,
}

/// 计算某对象上全部动作的可供性（含逐动作规则裁决）。
pub fn compute(
    conn: &Connection,
    workspace_id: &str,
    object_id: &str,
    params_json: &serde_json::Value,
) -> Result<Vec<Affordance>> {
    let mut stmt = conn.prepare(
        "SELECT id, action_name, risk_level, requires_confirmation, hateoas_hint, rule_fields_json
         FROM world_actions
         WHERE workspace_id = ?1 AND object_id = ?2
         ORDER BY action_name",
    )?;
    let rows = stmt
        .query_map(params![workspace_id, object_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)? != 0,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();

    let mut out = Vec::with_capacity(rows.len());
    for (id, name, risk, requires_conf, hint, rule_fields) in rows {
        let verdict = evaluate(
            conn,
            workspace_id,
            &PolicyFacts {
                object_id: Some(object_id.to_string()),
                action_id: Some(id.clone()),
                params: params_json.clone(),
            },
        )?;
        out.push(Affordance {
            action_id: id,
            name,
            risk_level: risk,
            requires_confirmation: requires_conf,
            decision: verdict.decision,
            hateoas_hint: hint,
            rule_fields: serde_json::from_str(&rule_fields).unwrap_or_default(),
        });
    }
    Ok(out)
}