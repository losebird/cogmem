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
    // P8：curator 技能提案（创建/更新技能，批准即落目录）
    "skill",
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
/// - 其余 kind 按 kind 分派各自 approve_* 实现批准（entity_merge：xref
///   重锚定 + 别名并集 + 候选实体删除，详见各函数）；未知 kind 明确拒绝
///   （不留"看似批准实际未生效"的假状态）。
pub fn approve_proposal(
    conn: &mut Connection,
    workspace_id: &str,
    proposal_id: &str,
) -> Result<ApproveReport> {
    let row: Option<(String, String, String, String)> = conn
        .query_row(
            "SELECT proposal_kind, payload_json, status, target_id FROM world_proposals
             WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, proposal_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .ok();
    let Some((kind, payload, status, target_id)) = row else {
        return Err(CogMemError::NotFound(format!(
            "proposal {proposal_id} not found in workspace {workspace_id}"
        )));
    };
    // 技能提案批准幂等：已 approved 重放返回既有结果（不重复落技能）
    if status == "approved" && kind == "skill" {
        return Ok(ApproveReport {
            proposal_id: proposal_id.to_string(),
            proposal_kind: kind,
            applied: false,
            result: serde_json::json!({"replayed": true, "skill_id": target_id}),
        });
    }
    if status != "pending" {
        return Err(CogMemError::Conflict(format!(
            "proposal {proposal_id} already {status}"
        )));
    }

    let (result, target_id) = match kind.as_str() {
        "policy" => approve_policy(conn, workspace_id, &payload)?,
        "alias" => approve_alias(conn, workspace_id, &payload)?,
        "link" => approve_link(conn, workspace_id, &payload)?,
        "entity_merge" => approve_entity_merge(conn, workspace_id, &payload)?,
        "precondition" => approve_precondition(conn, workspace_id, &payload)?,
        "skill" => crate::store::skills::apply_skill_proposal(conn, workspace_id, proposal_id)?,
        other => {
            return Err(CogMemError::Invalid(format!(
                "approval for kind '{other}' requires LLM-assisted rule synthesis (issue #6 follow-up); not approvable yet"
            )))
        }
    };

    conn.execute(
        "UPDATE world_proposals SET status = 'approved', target_id = ?3, updated_at = ?4
         WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, proposal_id, target_id, now()],
    )?;

    Ok(ApproveReport {
        proposal_id: proposal_id.to_string(),
        proposal_kind: kind,
        applied: true,
        result,
    })
}

fn approve_policy(
    conn: &mut Connection,
    workspace_id: &str,
    payload: &str,
) -> Result<(serde_json::Value, String)> {
    let input: super::policy_compiler::PolicyInput = serde_json::from_str(payload)
        .map_err(|e| CogMemError::Invalid(format!("policy payload malformed: {e}")))?;
    // compile_checked + 单调门禁在批准时刻复验（提案阶段校验不豁免批准路径）
    let stored = super::policy_compiler::compile_and_store(conn, workspace_id, &input)?;
    Ok((
        serde_json::json!({
            "policy_id": stored.id,
            "policy_version": stored.policy_version,
            "lifecycle_state": stored.lifecycle_state,
        }),
        stored.id,
    ))
}

/// alias 批准：别名并入 `world_objects.aliases_json`（幂等去重）。
/// payload: {"object_id": "...", "alias": "..."}
fn approve_alias(
    conn: &mut Connection,
    workspace_id: &str,
    payload: &str,
) -> Result<(serde_json::Value, String)> {
    #[derive(serde::Deserialize)]
    struct P {
        object_id: String,
        alias: String,
    }
    let p: P =
        serde_json::from_str(payload).map_err(|e| CogMemError::Invalid(format!("alias payload malformed: {e}")))?;
    if p.alias.trim().is_empty() {
        return Err(CogMemError::Invalid("alias must not be empty".into()));
    }
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM world_objects WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, p.object_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if exists == 0 {
        return Err(CogMemError::NotFound(format!(
            "object {} not found",
            p.object_id
        )));
    }
    let aliases_json: String = conn.query_row(
        "SELECT aliases_json FROM world_objects WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, p.object_id],
        |r| r.get(0),
    )?;
    let mut aliases: Vec<String> = serde_json::from_str(&aliases_json).unwrap_or_default();
    let added = !aliases.iter().any(|a| a == &p.alias);
    if added {
        aliases.push(p.alias.clone());
        conn.execute(
            "UPDATE world_objects SET aliases_json = ?3, updated_at = ?4 WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, p.object_id, serde_json::to_string(&aliases)?, now()],
        )?;
    }
    Ok((
        serde_json::json!({"object_id": p.object_id, "alias": p.alias, "added": added}),
        p.object_id,
    ))
}

/// link 批准：跨系统 Link 落档（重复即跳过，幂等）。
/// payload: {"from_object_id","to_object_id","relation","from_field","to_field","cardinality"?}
fn approve_link(
    conn: &mut Connection,
    workspace_id: &str,
    payload: &str,
) -> Result<(serde_json::Value, String)> {
    #[derive(serde::Deserialize)]
    struct P {
        from_object_id: String,
        to_object_id: String,
        relation: String,
        from_field: String,
        to_field: String,
        #[serde(default)]
        cardinality: Option<String>,
    }
    let p: P =
        serde_json::from_str(payload).map_err(|e| CogMemError::Invalid(format!("link payload malformed: {e}")))?;
    for (field, id) in [("from_object_id", &p.from_object_id), ("to_object_id", &p.to_object_id)] {
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM world_objects WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id, id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if n == 0 {
            return Err(CogMemError::NotFound(format!("{field} {id} not found")));
        }
    }
    let dup: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM world_links
             WHERE workspace_id = ?1 AND from_object_id = ?2 AND to_object_id = ?3
               AND relation = ?4 AND from_field = ?5 AND to_field = ?6",
            params![workspace_id, p.from_object_id, p.to_object_id, p.relation, p.from_field, p.to_field],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let link_id = if dup > 0 {
        String::new() // 已存在：幂等跳过
    } else {
        let id = format!("lnk_{}", ulid::Ulid::new());
        conn.execute(
            "INSERT INTO world_links
             (id, workspace_id, from_object_id, to_object_id, relation, from_field, to_field, cardinality, origin, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'proposal', 'active')",
            params![
                id, workspace_id, p.from_object_id, p.to_object_id, p.relation,
                p.from_field, p.to_field,
                p.cardinality.as_deref().unwrap_or("1:N"),
            ],
        )?;
        id
    };
    Ok((
        serde_json::json!({"link_id": link_id, "created": !link_id.is_empty()}),
        link_id,
    ))
}

/// entity_merge 批准：候选实体并入既有实体——xref 与锚定边重锚定、
/// 别名/匹配键并集、候选实体删除（删除前边已重锚定/去重，无悬空边）。
/// 候选定位两路：`candidate.entity_id`（文档实体提案，无 xref，
/// [`crate::ontology::entity_extract`] 锚定 pass 产生）优先；否则
/// xref 的 system_id+external_pk（connector 注册路径）。
/// payload: {"candidate":{"entity_id"|"system_id"+"external_pk","canonical_name",...},
///           "existing_entity_id"}
fn approve_entity_merge(
    conn: &mut Connection,
    workspace_id: &str,
    payload: &str,
) -> Result<(serde_json::Value, String)> {
    let v: serde_json::Value = serde_json::from_str(payload)
        .map_err(|e| CogMemError::Invalid(format!("entity_merge payload malformed: {e}")))?;
    let existing_id = v["existing_entity_id"]
        .as_str()
        .ok_or_else(|| CogMemError::Invalid("missing existing_entity_id".into()))?
        .to_string();
    let candidate_entity_id = v["candidate"]["entity_id"].as_str().map(str::to_string);
    let system_id = v["candidate"]["system_id"].as_str();
    let external_pk = v["candidate"]["external_pk"].as_str();
    if candidate_entity_id.is_none() && (system_id.is_none() || external_pk.is_none()) {
        return Err(CogMemError::Invalid(
            "entity_merge payload needs candidate.entity_id or candidate.system_id + external_pk"
                .into(),
        ));
    }

    let existing: Option<(String, String, String)> = conn
        .query_row(
            "SELECT canonical_name, aliases_json, match_keys_json FROM canonical_entities
             WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, existing_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let Some((existing_name, existing_aliases, existing_keys)) = existing else {
        return Err(CogMemError::NotFound(format!(
            "existing entity {existing_id} not found"
        )));
    };

    // 候选实体：entity_id 路直接按 id 定位（文档实体提案）；xref 路经
    // (system_id, external_pk) 定位（register_instance 已为其建实体+xref）
    let candidate: Option<(String, String, String, String)> = match &candidate_entity_id {
        Some(cid) => conn
            .query_row(
                "SELECT id, canonical_name, aliases_json, match_keys_json FROM canonical_entities
                 WHERE workspace_id = ?1 AND id = ?2 AND id != ?3",
                params![workspace_id, cid, existing_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok(),
        None => conn
            .query_row(
                "SELECT x.canonical_entity_id, e.canonical_name, e.aliases_json, e.match_keys_json
                 FROM entity_xref x JOIN canonical_entities e
                   ON e.id = x.canonical_entity_id AND e.workspace_id = x.workspace_id
                 WHERE x.workspace_id = ?1 AND x.system_id = ?2 AND x.external_pk = ?3
                   AND x.canonical_entity_id != ?4
                 LIMIT 1",
                params![workspace_id, system_id.unwrap_or(""), external_pk.unwrap_or(""), existing_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok(),
    };
    let Some((candidate_id, candidate_name, candidate_aliases, candidate_keys)) = candidate else {
        return Err(CogMemError::Conflict(
            "candidate entity not found (already merged?)".into(),
        ));
    };

    // xref 重锚定
    conn.execute(
        "UPDATE entity_xref SET canonical_entity_id = ?3, verified = 1
         WHERE workspace_id = ?1 AND canonical_entity_id = ?2",
        params![workspace_id, candidate_id, existing_id],
    )?;
    // 别名并集（候选 canonical_name 与别名并入既有）
    let mut merged: Vec<String> = serde_json::from_str(&existing_aliases).unwrap_or_default();
    for name in [candidate_name.as_str()].into_iter().chain(
        serde_json::from_str::<Vec<String>>(&candidate_aliases)
            .unwrap_or_default()
            .iter()
            .map(|s| s.as_str()),
    ) {
        if !name.is_empty() && !merged.iter().any(|a| a == name) && name != existing_name {
            merged.push(name.to_string());
        }
    }
    // 匹配键并集（既有优先）
    let mut keys: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&existing_keys).unwrap_or_default();
    if let Ok(cand_keys) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&candidate_keys) {
        for (k, val) in cand_keys {
            keys.entry(k).or_insert(val);
        }
    }
    conn.execute(
        "UPDATE canonical_entities
         SET aliases_json = ?3, match_keys_json = ?4, updated_at = ?5
         WHERE workspace_id = ?1 AND id = ?2",
        params![
            workspace_id, existing_id,
            serde_json::to_string(&merged)?, serde_json::to_string(&keys)?, now(),
        ],
    )?;
    // 文档实体携带锚定边：候选的 ontology_anchor 边重锚到既有实体（connector
    // 路径候选无边 → no-op），重锚后同键边去重（保留 id 较小者），再删候选
    // 实体——删除后无悬空边。
    let mut edges_reanchored = conn.execute(
        "UPDATE cognitive_edges SET from_id = ?3
         WHERE workspace_id = ?1 AND from_id = ?2 AND edge_family = 'ontology_anchor'",
        params![workspace_id, candidate_id, existing_id],
    )?;
    edges_reanchored += conn.execute(
        "UPDATE cognitive_edges SET to_id = ?3
         WHERE workspace_id = ?1 AND to_id = ?2 AND edge_family = 'ontology_anchor'",
        params![workspace_id, candidate_id, existing_id],
    )?;
    let dupes_removed = conn.execute(
        "DELETE FROM cognitive_edges WHERE id IN (
           SELECT e.id FROM cognitive_edges e
           JOIN cognitive_edges d
             ON d.workspace_id = e.workspace_id AND d.edge_family = e.edge_family
            AND d.from_id = e.from_id AND d.to_id = e.to_id
            AND d.edge_kind = e.edge_kind AND d.id < e.id
           WHERE e.workspace_id = ?1 AND (e.from_id = ?2 OR e.to_id = ?2)
         )",
        params![workspace_id, existing_id],
    )?;
    // 候选实体删除（锚定边已重锚定/去重）
    conn.execute(
        "DELETE FROM canonical_entities WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, candidate_id],
    )?;

    Ok((
        serde_json::json!({
            "merged_candidate": candidate_id,
            "into_entity": existing_id,
            "aliases": merged,
            "edges_reanchored": edges_reanchored,
            "dupes_removed": dupes_removed,
        }),
        existing_id,
    ))
}

/// precondition 批准：追加到动作前置条件清单（去重，action_version +1）。
/// payload: {"action_id": "...", "precondition": "..."}
fn approve_precondition(
    conn: &mut Connection,
    workspace_id: &str,
    payload: &str,
) -> Result<(serde_json::Value, String)> {
    #[derive(serde::Deserialize)]
    struct P {
        action_id: String,
        precondition: String,
    }
    let p: P = serde_json::from_str(payload)
        .map_err(|e| CogMemError::Invalid(format!("precondition payload malformed: {e}")))?;
    let current: Option<String> = conn
        .query_row(
            "SELECT preconditions_json FROM world_actions WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, p.action_id],
            |r| r.get(0),
        )
        .ok();
    let Some(current) = current else {
        return Err(CogMemError::NotFound(format!(
            "action {} not found",
            p.action_id
        )));
    };
    let mut list: Vec<serde_json::Value> = serde_json::from_str(&current).unwrap_or_default();
    let added = !list
        .iter()
        .any(|v| v.as_str() == Some(p.precondition.as_str()));
    if added {
        list.push(serde_json::Value::String(p.precondition.clone()));
        conn.execute(
            "UPDATE world_actions SET preconditions_json = ?3, action_version = action_version + 1
             WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, p.action_id, serde_json::to_string(&list)?],
        )?;
    }
    Ok((
        serde_json::json!({"action_id": p.action_id, "added": added}),
        p.action_id,
    ))
}

/// 驳回提案（批审中心"不采纳"路径；仅 pending 可驳回）。
pub fn reject_proposal(conn: &mut Connection, workspace_id: &str, proposal_id: &str) -> Result<()> {
    let changed = conn.execute(
        "UPDATE world_proposals SET status = 'rejected', updated_at = ?3
         WHERE workspace_id = ?1 AND id = ?2 AND status = 'pending'",
        params![workspace_id, proposal_id, now()],
    )?;
    if changed == 0 {
        return Err(CogMemError::Conflict(format!(
            "proposal {proposal_id} is not pending"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct BatchDecision {
    pub proposal_id: String,
    /// "approve" | "reject"
    pub action: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct BatchRequest {
    #[serde(default)]
    pub workspace_id: Option<String>,
    pub idempotency_key: String,
    pub decisions: Vec<BatchDecision>,
}

/// 批审中心批量裁决（SPEC §4.2 `POST /v1/digest/batch`）。
/// 幂等：同 (workspace, idempotency_key) 重放直接返回既有结果；
/// 单项失败不中断整批（逐项报告，前端按 409 语义刷新）。
pub fn batch_review(
    conn: &mut Connection,
    workspace_id: &str,
    req: &BatchRequest,
) -> Result<serde_json::Value> {
    if req.idempotency_key.trim().is_empty() {
        return Err(CogMemError::Invalid("idempotency_key is required".into()));
    }
    // 重放：既有台账直接返回
    if let Some(saved) = conn
        .query_row(
            "SELECT result_json FROM batch_runs WHERE workspace_id = ?1 AND idempotency_key = ?2",
            params![workspace_id, req.idempotency_key],
            |r| r.get::<_, String>(0),
        )
        .ok()
    {
        let mut v: serde_json::Value = serde_json::from_str(&saved).unwrap_or_default();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("replayed".into(), serde_json::json!(true));
        }
        return Ok(v);
    }

    let mut results = Vec::with_capacity(req.decisions.len());
    let mut ok = 0usize;
    let mut failed = 0usize;
    for d in &req.decisions {
        let outcome = match d.action.as_str() {
            "approve" => approve_proposal(conn, workspace_id, &d.proposal_id)
                .map(|r| serde_json::json!({"status": "approved", "result": r.result})),
            "reject" => reject_proposal(conn, workspace_id, &d.proposal_id)
                .map(|()| serde_json::json!({"status": "rejected"})),
            other => Err(CogMemError::Invalid(format!("unknown action '{other}'"))),
        };
        match outcome {
            Ok(v) => {
                ok += 1;
                results.push(serde_json::json!({"proposal_id": d.proposal_id, "ok": true, "detail": v}));
            }
            Err(e) => {
                failed += 1;
                results.push(serde_json::json!({
                    "proposal_id": d.proposal_id, "ok": false,
                    "error": e.to_string(), "status_code": e.status_code(),
                }));
            }
        }
    }

    let report = serde_json::json!({
        "replayed": false,
        "workspace_id": workspace_id,
        "ok": ok,
        "failed": failed,
        "results": results,
    });
    conn.execute(
        "INSERT INTO batch_runs (id, workspace_id, idempotency_key, result_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            format!("bat_{}", ulid::Ulid::new()),
            workspace_id,
            req.idempotency_key,
            report.to_string(),
            now(),
        ],
    )?;
    Ok(report)
}

/// 审阅摘要（SPEC §4.2 `GET /v1/digest`）：待审提案 + 待处理中断 + 存量概览。
pub fn digest(conn: &Connection, workspace_id: &str) -> Result<serde_json::Value> {
    let proposals = list_proposals(conn, workspace_id)?;
    // 与 arbiter::list_pending_all 同口径：惰性过期（expires_at 过期的不再计入），
    // 否则徽章会把已过期但 status 仍为 'pending' 的僵局算进去 → 批量审阅显示幽灵数字。
    let interventions: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pending_interventions
             WHERE workspace_id = ?1 AND status = 'pending' AND expires_at > ?2",
            params![workspace_id, now()],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let draft_memories: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM semantic_units WHERE workspace_id = ?1 AND lifecycle_state = 'draft'",
            params![workspace_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let skills_needs_reverify: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM procedural_skills WHERE workspace_id = ?1 AND state = 'needs_reverify'",
            params![workspace_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    // 蒸馏分诊待裁决数（与 distill_queue::queue_status 同口径）：首页聚合
    // 通知条要一处看全五类待办，摘要端点必须把这条漏斗阶段也带上。
    let distill_candidates_pending: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM distill_candidates WHERE workspace_id = ?1 AND state = 'pending'",
            params![workspace_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Ok(serde_json::json!({
        "workspace_id": workspace_id,
        "pending_proposals": proposals,
        "pending_interventions": interventions,
        "draft_memories": draft_memories,
        "skills_needs_reverify": skills_needs_reverify,
        "distill_candidates_pending": distill_candidates_pending,
    }))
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
    fn malformed_payloads_are_rejected() {
        let mut c = conn();
        // alias 缺 object_id → Invalid（不再一概拒绝非 policy kind）
        let pid = insert_proposal(
            &mut c, "ws", "alias", "obj_x", &serde_json::json!({"alias": "鹅厂"}), "r", "o", 0.5,
        )
        .unwrap();
        let err = approve_proposal(&mut c, "ws", &pid).unwrap_err();
        assert!(matches!(err, CogMemError::Invalid(_)));
    }

    fn seed_object(c: &mut Connection, id: &str) {
        c.execute(
            "INSERT INTO world_objects (id, workspace_id, system_id, name, display_name, primary_key, fields_json, updated_at)
             VALUES (?1, 'ws', 'erp', ?2, ?2, 'id', '[]', 't')",
            params![id, format!("obj_{id}")],
        )
        .unwrap();
    }

    #[test]
    fn alias_approval_merges_and_is_idempotent() {
        let mut c = conn();
        seed_object(&mut c, "obj_a");
        let pid = insert_proposal(
            &mut c, "ws", "alias", "obj_a",
            &serde_json::json!({"object_id": "obj_a", "alias": "鹅厂"}), "r", "o", 0.5,
        )
        .unwrap();
        let rep = approve_proposal(&mut c, "ws", &pid).unwrap();
        assert_eq!(rep.result["added"], true);

        let aliases: String = c
            .query_row("SELECT aliases_json FROM world_objects WHERE id='obj_a'", [], |r| r.get(0))
            .unwrap();
        assert!(aliases.contains("鹅厂"));

        // 同别名再提案 → added=false（幂等）
        let pid2 = insert_proposal(
            &mut c, "ws", "alias", "obj_a",
            &serde_json::json!({"object_id": "obj_a", "alias": "鹅厂"}), "r", "o", 0.5,
        )
        .unwrap();
        let rep2 = approve_proposal(&mut c, "ws", &pid2).unwrap();
        assert_eq!(rep2.result["added"], false);
    }

    #[test]
    fn link_approval_inserts_once() {
        let mut c = conn();
        seed_object(&mut c, "obj_crm");
        seed_object(&mut c, "obj_erp");
        let payload = serde_json::json!({
            "from_object_id": "obj_crm", "to_object_id": "obj_erp",
            "relation": "same_customer", "from_field": "tax_id", "to_field": "tax_id"
        });
        let pid = insert_proposal(&mut c, "ws", "link", "", &payload, "r", "o", 0.5).unwrap();
        approve_proposal(&mut c, "ws", &pid).unwrap();
        // 重复批准同内容（新提案）→ created=false
        let pid2 = insert_proposal(&mut c, "ws", "link", "", &payload, "r", "o", 0.5).unwrap();
        let rep = approve_proposal(&mut c, "ws", &pid2).unwrap();
        assert_eq!(rep.result["created"], false);
        let n: i64 = c
            .query_row("SELECT COUNT(*) FROM world_links", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn entity_merge_approval_reanchors_xref() {
        let mut c = conn();
        // 既有实体 + 候选实体（各带 xref，模拟名称相似提案后的状态）
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_exist', 'ws', 'customer', '鹅厂', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_cand', 'ws', 'customer', '鹅厂科技', '[]', '{\"tax_id\":\"91X\"}', 't')",
            [],
        )
        .unwrap();
        for (xid, ent, pk) in [("xrf_1", "ent_exist", "crm_1"), ("xrf_2", "ent_cand", "erp_9")] {
            c.execute(
                "INSERT INTO entity_xref (id, workspace_id, canonical_entity_id, system_id, object_id, external_pk, verified)
                 VALUES (?1, 'ws', ?2, 'sys', 'obj', ?3, 1)",
                params![xid, ent, pk],
            )
            .unwrap();
        }
        let payload = serde_json::json!({
            "candidate": {"canonical_name": "鹅厂科技", "system_id": "sys", "external_pk": "erp_9", "object_type": "customer"},
            "existing_entity_id": "ent_exist",
        });
        let pid = insert_proposal(&mut c, "ws", "entity_merge", "ent_exist", &payload, "r", "o", 0.6).unwrap();
        approve_proposal(&mut c, "ws", &pid).unwrap();

        // xref 重锚定 + 候选删除 + 别名并集 + 匹配键并集
        let ent: String = c
            .query_row("SELECT canonical_entity_id FROM entity_xref WHERE id='xrf_2'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ent, "ent_exist");
        let cand: i64 = c
            .query_row("SELECT COUNT(*) FROM canonical_entities WHERE id='ent_cand'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cand, 0);
        let (aliases, keys): (String, String) = c
            .query_row(
                "SELECT aliases_json, match_keys_json FROM canonical_entities WHERE id='ent_exist'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(aliases.contains("鹅厂科技"));
        assert!(keys.contains("91X"));

        // 再批准 → Conflict（候选已不存在）
        let pid2 = insert_proposal(&mut c, "ws", "entity_merge", "ent_exist", &payload, "r", "o", 0.6).unwrap();
        assert!(matches!(
            approve_proposal(&mut c, "ws", &pid2),
            Err(CogMemError::Conflict(_))
        ));
    }

    /// 文档实体提案（candidate.entity_id 路，无 xref）：锚定边重锚定 +
    /// 同键去重后删候选——无悬空边。
    #[test]
    fn entity_merge_approval_reanchors_doc_entity_edges() {
        let mut c = conn();
        for (id, name) in [("ent_a", "Claude Code"), ("ent_b", "Claude Codes")] {
            c.execute(
                "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
                 VALUES (?1, 'ws', '产品', ?2, '[]', '{}', 't')",
                params![id, name],
            )
            .unwrap();
        }
        // 锚定边：u1 同时提及两者（合并后重复），u2 仅提及候选
        for (eid, f, t) in [
            ("ce1", "u1", "ent_a"),
            ("ce2", "u1", "ent_b"),
            ("ce3", "u2", "ent_b"),
        ] {
            c.execute(
                "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
                 VALUES (?1, 'ws', ?2, ?3, 'ontology_anchor', 'mentions', 0.8, 't')",
                params![eid, f, t],
            )
            .unwrap();
        }
        let payload = serde_json::json!({
            "candidate": {"entity_id": "ent_b", "canonical_name": "Claude Codes", "object_type": "产品"},
            "existing_entity_id": "ent_a",
            "existing_name": "Claude Code",
            "similarity": 0.95,
            "basis": "name_similarity_only",
        });
        let pid = insert_proposal(&mut c, "ws", "entity_merge", "ent_a", &payload, "r", "o", 0.6).unwrap();
        let report = approve_proposal(&mut c, "ws", &pid).unwrap();
        assert!(report.applied);
        assert_eq!(report.result["merged_candidate"], "ent_b");
        assert_eq!(report.result["into_entity"], "ent_a");
        assert_eq!(report.result["edges_reanchored"], 2, "ce2/ce3 重锚");
        assert_eq!(report.result["dupes_removed"], 1, "ce1/ce2 重复 mentions 去重");
        // 候选实体已删、无悬空边
        let cand: i64 = c
            .query_row("SELECT COUNT(*) FROM canonical_entities WHERE id='ent_b'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cand, 0);
        let dangling: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges WHERE from_id='ent_b' OR to_id='ent_b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dangling, 0);
        // 剩余 mentions：ce1(u1→ent_a 保留)、ce3(u2→ent_a 重锚)
        let mut left: Vec<(String, String)> = c
            .prepare("SELECT id, from_id FROM cognitive_edges WHERE edge_kind='mentions' ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        left.sort();
        assert_eq!(
            left,
            vec![
                ("ce1".to_string(), "u1".to_string()),
                ("ce3".to_string(), "u2".to_string())
            ]
        );
        // 别名并集：候选规范名并入既有别名
        let aliases: String = c
            .query_row("SELECT aliases_json FROM canonical_entities WHERE id='ent_a'", [], |r| r.get(0))
            .unwrap();
        let av: Vec<String> = serde_json::from_str(&aliases).unwrap();
        assert!(av.iter().any(|a| a == "Claude Codes"), "{aliases}");
    }

    #[test]
    fn precondition_approval_appends_and_bumps_version() {
        let mut c = conn();
        c.execute(
            "INSERT INTO world_actions (id, workspace_id, object_id, action_name, risk_level, input_schema_json)
             VALUES ('act_x', 'ws', 'obj', 'submit', 'low', '{}')",
            [],
        )
        .unwrap();
        let pid = insert_proposal(
            &mut c, "ws", "precondition", "act_x",
            &serde_json::json!({"action_id": "act_x", "precondition": "必须有特批单号"}), "r", "o", 0.5,
        )
        .unwrap();
        approve_proposal(&mut c, "ws", &pid).unwrap();
        let (conds, ver): (String, i64) = c
            .query_row(
                "SELECT preconditions_json, action_version FROM world_actions WHERE id='act_x'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(conds.contains("特批单号"));
        assert_eq!(ver, 2);
    }

    #[test]
    fn auto_rule_and_unknown_kinds_not_approvable() {
        let mut c = conn();
        let pid = insert_proposal(
            &mut c, "ws", "auto_rule_from_impasse", "imp_1",
            &serde_json::json!({"resolution": {"pick": "abort"}}), "r", "o", 0.5,
        )
        .unwrap();
        assert!(matches!(
            approve_proposal(&mut c, "ws", &pid),
            Err(CogMemError::Invalid(_))
        ));
    }

    #[test]
    fn batch_review_idempotent_replay_and_reject() {
        let mut c = conn();
        seed_object(&mut c, "obj_b");
        let p1 = insert_proposal(
            &mut c, "ws", "alias", "obj_b",
            &serde_json::json!({"object_id": "obj_b", "alias": "别名一"}), "r", "o", 0.5,
        )
        .unwrap();
        let p2 = insert_proposal(
            &mut c, "ws", "alias", "obj_b",
            &serde_json::json!({"object_id": "obj_b", "alias": ""}), "r", "o", 0.5,
        )
        .unwrap();
        let req = BatchRequest {
            workspace_id: None,
            idempotency_key: "key-1".into(),
            decisions: vec![
                BatchDecision { proposal_id: p1.clone(), action: "approve".into() },
                BatchDecision { proposal_id: p2.clone(), action: "reject".into() },
            ],
        };
        let rep = batch_review(&mut c, "ws", &req).unwrap();
        assert_eq!(rep["replayed"], false);
        assert_eq!(rep["ok"], 2, "approve 与 reject 都应成功: {}", rep);
        assert_eq!(rep["failed"], 0);
        let status1: String = c
            .query_row("SELECT status FROM world_proposals WHERE id=?1", [&p1], |r| r.get(0))
            .unwrap();
        let status2: String = c
            .query_row("SELECT status FROM world_proposals WHERE id=?1", [&p2], |r| r.get(0))
            .unwrap();
        assert_eq!(status1, "approved");
        assert_eq!(status2, "rejected");

        // 同 key 重放 → replayed=true，结果不变
        let rep2 = batch_review(&mut c, "ws", &req).unwrap();
        assert_eq!(rep2["replayed"], true);
        assert_eq!(rep2["ok"], rep["ok"]);

        // 无 key → 拒绝
        let bad = BatchRequest {
            workspace_id: None,
            idempotency_key: "  ".into(),
            decisions: vec![],
        };
        assert!(batch_review(&mut c, "ws", &bad).is_err());
    }

    #[test]
    fn digest_aggregates_review_queue() {
        let mut c = conn();
        seed_object(&mut c, "obj_c");
        insert_proposal(
            &mut c, "ws", "alias", "obj_c",
            &serde_json::json!({"object_id": "obj_c", "alias": "x"}), "r", "o", 0.5,
        )
        .unwrap();
        let d = digest(&c, "ws").unwrap();
        assert_eq!(d["pending_proposals"].as_array().unwrap().len(), 1);
        assert_eq!(d["pending_interventions"], 0);
        assert_eq!(d["draft_memories"], 0);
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

    /// 批量审阅徽章与权威待审列表同口径：惰性过期的僵局（status 仍 'pending'
    /// 但 expires_at 已过）不得计入 digest 计数，否则侧栏徽章显示幽灵数字、
    /// 点进去却空无一物（用户真机反馈）。
    #[test]
    fn digest_excludes_expired_interventions() {
        let c = conn();
        let now = now();
        for (id, expires) in [
            ("iv-expired", "2020-01-01T00:00:00.000Z"),
            ("iv-live", "2099-01-01T00:00:00.000Z"),
        ] {
            c.execute(
                "INSERT INTO pending_interventions
                   (id, workspace_id, caller_id, session_id, kind, mode, payload_json,
                    status, expires_at, created_at, updated_at)
                 VALUES (?1, 'ws', '', '', 'impasse', 'breakdown', '{}', 'pending', ?2, ?3, ?3)",
                params![id, expires, now],
            )
            .unwrap();
        }
        let d = digest(&c, "ws").unwrap();
        assert_eq!(
            d["pending_interventions"].as_i64(),
            Some(1),
            "只有未过期的僵局应计入徽章（过期项被惰性排除）"
        );
    }
}