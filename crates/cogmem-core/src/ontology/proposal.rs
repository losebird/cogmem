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