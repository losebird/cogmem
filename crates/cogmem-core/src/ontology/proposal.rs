//! 待审提案队列（`world_proposals`）通用读写。
//!
//! 提案种类：`alias` | `link` | `entity_merge` | `policy` | `precondition` |
//! `auto_rule_from_impasse`。agent 只能入队（`onto_propose`），批准权在
//! admin/人工（批审中心，Phase 4 UI）。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::{CogMemError, Result};

pub const PROPOSAL_KINDS: &[&str] = &[
    "alias",
    "link",
    "entity_merge",
    "policy",
    "precondition",
    "auto_rule_from_impasse",
];

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 通用提案入队（kind 白名单校验；policy 类请走 policy_compiler::propose_policy
/// 以获得 compile_checked 校验）。
pub fn insert_proposal(
    conn: &mut Connection,
    workspace_id: &str,
    kind: &str,
    target_id: &str,
    payload: &serde_json::Value,
    reason: &str,
    origin_uri: &str,
    confidence: f64,
) -> Result<String> {
    if !PROPOSAL_KINDS.contains(&kind) {
        return Err(CogMemError::Invalid(format!("unsupported proposal kind: {kind}")));
    }
    let id = format!("prop_{}", ulid::Ulid::new());
    conn.execute(
        "INSERT INTO world_proposals
         (id, workspace_id, proposal_kind, target_id, payload_json, reason, origin_uri, confidence, status, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9, ?9)",
        params![
            id,
            workspace_id,
            kind,
            target_id,
            payload.to_string(),
            reason,
            origin_uri,
            confidence,
            now(),
        ],
    )?;
    Ok(id)
}

#[derive(Debug, Clone, Serialize)]
pub struct ProposalView {
    pub id: String,
    pub proposal_kind: String,
    pub target_id: String,
    pub payload: serde_json::Value,
    pub reason: String,
    pub confidence: f64,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApproveReport {
    pub proposal_id: String,
    pub proposal_kind: String,
    pub applied: bool,
    pub result: serde_json::Value,
}

/// 批准一条待审提案（admin/人工路径）。
///
/// - `policy`：payload 反序列化为 [`PolicyInput`] 后走
///   `policy_compiler::compile_and_store` —— **compile_checked 与单调门禁
///   在批准时刻再次执行**（提案阶段的校验不豁免批准路径）；落档即
///   `lifecycle_state='active'`，ContextPack/precheck 直读真相源 →
///   批准返回即检索生效（RYOW，SPEC §6 Phase 3 验收）。
/// - 其余 kind（alias/link/entity_merge/…）：批审中心属 Phase 4 UI，
///   当前明确拒绝（不留"看似批准实际未生效"的假状态）。
pub fn approve_proposal(
    conn: &mut Connection,
    workspace_id: &str,
    proposal_id: &str,
) -> Result<ApproveReport> {
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT proposal_kind, payload_json, status FROM world_proposals
             WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, proposal_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let Some((kind, payload, status)) = row else {
        return Err(CogMemError::NotFound(format!(
            "proposal {proposal_id} not found in workspace {workspace_id}"
        )));
    };
    if status != "pending" {
        return Err(CogMemError::Conflict(format!(
            "proposal {proposal_id} already {status}"
        )));
    }

    if kind != "policy" {
        return Err(CogMemError::Invalid(format!(
            "approval for kind '{kind}' belongs to the batch review center (Phase 4); only 'policy' is approvable now"
        )));
    }

    let input: super::policy_compiler::PolicyInput = serde_json::from_str(&payload)
        .map_err(|e| CogMemError::Invalid(format!("policy payload malformed: {e}")))?;
    let stored = super::policy_compiler::compile_and_store(conn, workspace_id, &input)?;

    conn.execute(
        "UPDATE world_proposals SET status = 'approved', target_id = ?3, updated_at = ?4
         WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, proposal_id, stored.id, now()],
    )?;

    Ok(ApproveReport {
        proposal_id: proposal_id.to_string(),
        proposal_kind: kind,
        applied: true,
        result: serde_json::json!({
            "policy_id": stored.id,
            "policy_version": stored.policy_version,
            "lifecycle_state": stored.lifecycle_state,
        }),
    })
}

pub fn list_proposals(conn: &Connection, workspace_id: &str) -> Result<Vec<ProposalView>> {
    let mut stmt = conn.prepare(
        "SELECT id, proposal_kind, target_id, payload_json, reason, confidence, status, created_at
         FROM world_proposals
         WHERE workspace_id = ?1 AND status = 'pending'
         ORDER BY created_at",
    )?;
    let rows = stmt
        .query_map(params![workspace_id], |r| {
            Ok(ProposalView {
                id: r.get(0)?,
                proposal_kind: r.get(1)?,
                target_id: r.get(2)?,
                payload: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                reason: r.get(4)?,
                confidence: r.get(5)?,
                status: r.get(6)?,
                created_at: r.get(7)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    fn policy_payload() -> serde_json::Value {
        serde_json::json!({
            "scope_tier": "company",
            "effect": "deny",
            "title": "红线",
            "rule_text": "禁止跳过特批",
            "doc_uri": "doc://制度#1"
        })
    }

    #[test]
    fn policy_proposal_approve_activates_and_is_idempotent_guarded() {
        let mut c = conn();
        let pid = insert_proposal(
            &mut c, "ws", "policy", "", &policy_payload(), "r", "o", 0.5,
        )
        .unwrap();
        let rep = approve_proposal(&mut c, "ws", &pid).unwrap();
        assert!(rep.applied);
        let policy_id = rep.result["policy_id"].as_str().unwrap().to_string();

        let state: (String, String) = c
            .query_row(
                "SELECT lifecycle_state, id FROM world_policies WHERE id = ?1",
                [&policy_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state.0, "active");

        // 提案已 approved；重复批准 → Conflict（409）
        let status: String = c
            .query_row(
                "SELECT status FROM world_proposals WHERE id = ?1",
                [&pid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "approved");
        assert!(matches!(
            approve_proposal(&mut c, "ws", &pid),
            Err(CogMemError::Conflict(_))
        ));
    }

    #[test]
    fn non_policy_kinds_are_rejected_until_phase4() {
        let mut c = conn();
        let pid = insert_proposal(
            &mut c, "ws", "alias", "obj_x", &serde_json::json!({"alias": "鹅厂"}), "r", "o", 0.5,
        )
        .unwrap();
        let err = approve_proposal(&mut c, "ws", &pid).unwrap_err();
        assert!(matches!(err, CogMemError::Invalid(_)));
    }

    #[test]
    fn approve_revalidates_monotonic_gate() {
        use crate::ontology::policy_compiler::compile_and_store;
        use crate::ontology::policy_compiler::PolicyInput;
        let mut c = conn();
        // 已存在明确目标的 Company deny 红线
        compile_and_store(
            &mut c,
            "ws",
            &PolicyInput {
                scope_tier: "company".into(),
                effect: "deny".into(),
                title: "红线".into(),
                rule_text: "禁止".into(),
                rule_expr_json: None,
                target_object_id: Some("obj_order".into()),
                target_action_id: None,
                doc_uri: String::new(),
                effective_from: None,
                effective_to: None,
            },
        )
        .unwrap();
        // 提案：下级 require 覆盖红线目标域 → 批准时单调门禁必须再次拦截
        let payload = serde_json::json!({
            "scope_tier": "workspace",
            "effect": "require",
            "title": "放宽尝试",
            "rule_text": "需要确认即可",
            "target_object_id": "obj_order",
            "doc_uri": ""
        });
        let pid = insert_proposal(&mut c, "ws", "policy", "", &payload, "r", "o", 0.5).unwrap();
        assert!(matches!(
            approve_proposal(&mut c, "ws", &pid),
            Err(CogMemError::Forbidden(_))
        ));
    }
}