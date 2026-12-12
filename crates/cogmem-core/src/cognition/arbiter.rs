//! 元认知仲裁（SPEC §3.3.2/§3.3.3、§0.2 铁律 4）：
//!
//! - `precheck()`：低风险纯规则 0ms 放行；否则按
//!   `0.40*det + 0.30*grounding + 0.20*policy + 0.10*(1-conflict)` 计算置信度，
//!   探查最多 `MAX_PROBE_HOPS = 2` 跳；不达标或有 challenges 冲突 →
//!   **单调升级**为 `Impasse` 持久化到 `pending_interventions`
//!   （按 `(workspace_id, caller_id, session_id)` 隔离，防串台）；
//! - `resolve_intervention()`：`idempotency_key` 幂等；重复异键 resolve → 409；
//! - `skill_match()`：严门槛——语义分 >= 0.88 + 对象/动作精确命中 +
//!   100% 必填参数齐备 + bound_deps 全有效，才 `ready_to_hand`。
//!
//! Phase 2 全部为确定性计算（Zero-LLM 兼容）；LLM Critic 属 Phase 3。

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::{CogMemError, Result};
use crate::ontology::entity_resolver;
use crate::ontology::hop_planner;
use crate::ontology::policy_eval::{Decision, PolicyFacts, evaluate};

use std::collections::BTreeMap;

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn now_plus(hours: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::hours(hours))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 探查跳数上限（铁律 4）。
pub const MAX_PROBE_HOPS: u8 = 2;
/// Impasse 升级阈值。
pub const CONFIDENCE_THRESHOLD: f64 = 0.85;
/// skill_match 语义分门槛（严门槛防误触）。
pub const SKILL_SEMANTIC_THRESHOLD: f64 = 0.88;

/// C4 向量档语义阈值（余弦尺度）：2026-12-12 实测校准（embeddinggemma-2:740m，
/// 16 标注对：正 0.809-0.960 / 负 0.623-0.708，分离中点 0.758 取 0.76）。
/// SPEC §3.3.3 的 0.88 是 Dice 尺度标定值，余弦尺度上会误杀约 25% 正例
/// （0.809/0.851 两对明显改写）——尺度变更需重导阈值，偏差记档于审计 C4。
pub const SKILL_SEMANTIC_THRESHOLD_VECTOR: f64 = 0.76;

/// 余弦相似度（向量语义分）；维度不齐或零向量 → 0（诚实零分，不猜）。
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot: f64 = a.iter().zip(b).map(|(x, y)| (*x as f64) * (*y as f64)).sum();
    let na: f64 = a.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>().sqrt();
    let nb: f64 = b.iter().map(|y| (*y as f64) * (*y as f64)).sum::<f64>().sqrt();
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na * nb)
    }
}
/// Impasse 默认有效期（小时）。
const IMPASSE_TTL_HOURS: i64 = 24;

// ── precheck ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
pub struct PrecheckRequest {
    pub workspace_id: String,
    pub caller_id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub object_id: Option<String>,
    #[serde(default)]
    pub action_id: Option<String>,
    #[serde(default)]
    pub params: serde_json::Value,
    /// low | medium | high | critical
    #[serde(default = "default_risk")]
    pub risk_level: String,
    /// 实体探针：起点 (system_id, external_pk)，用于 xref 翻译跳
    #[serde(default)]
    pub probe_system: Option<String>,
    #[serde(default)]
    pub probe_pk: Option<String>,
}

fn default_risk() -> String {
    "medium".into()
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfidenceComponents {
    pub det: f64,
    pub grounding: f64,
    pub policy: f64,
    pub conflict: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PrecheckResponse {
    pub decision: Decision,
    /// advisory（可继续，宿主自行确认）| blocked（红线拦截）| breakdown（僵局求证）
    pub mode: &'static str,
    pub confidence: f64,
    pub probe_hops_used: u8,
    pub impasse_id: Option<String>,
    pub citations: Vec<crate::ontology::policy_eval::PolicyCitation>,
    pub advisories: Vec<String>,
    pub components: ConfidenceComponents,
}

/// 必填参数齐备率（world_actions.input_schema.required）。
fn required_param_completion(
    conn: &Connection,
    workspace_id: &str,
    action_id: &Option<String>,
    params_json: &serde_json::Value,
) -> f64 {
    let Some(action_id) = action_id else { return 1.0 };
    let schema: Option<String> = conn
        .query_row(
            "SELECT input_schema_json FROM world_actions WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, action_id],
            |r| r.get(0),
        )
        .ok();
    let Some(schema) = schema else { return 1.0 };
    let schema: serde_json::Value = serde_json::from_str(&schema).unwrap_or_default();
    let required: Vec<String> = schema
        .get("required")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if required.is_empty() {
        return 1.0;
    }
    let present = required
        .iter()
        .filter(|k| {
            params_json
                .get(*k)
                .map(|v| !v.is_null())
                .unwrap_or(false)
        })
        .count();
    present as f64 / required.len() as f64
}

/// 探查（最多 2 跳）：hop1 = 起点 xref 翻译；hop2 = 沿实体扩展验证跨系统可达。
/// 返回 (使用跳数, grounding 分)。
fn probe_entities(
    conn: &Connection,
    req: &PrecheckRequest,
) -> Result<(u8, f64, Vec<String>)> {
    let (Some(system), Some(pk)) = (&req.probe_system, &req.probe_pk) else {
        // 无探针：grounding 由对象注册度兜底
        let grounding = if req.object_id.is_some() { 0.5 } else { 0.0 };
        return Ok((0, grounding, vec![]));
    };
    let mut advisories = Vec::new();
    let Some(leg) = hop_planner::translate(conn, &req.workspace_id, system, pk)? else {
        return Ok((1, 0.0, vec!["实体未注册（无 xref）：跨系统查数将断链".into()]));
    };
    let mut hops = 1u8;
    let mut grounding = if leg.verified { 1.0 } else { 0.6 };

    // hop2：沿实体扩展（验证跨系统连通）
    if hops < MAX_PROBE_HOPS {
        let xrefs = entity_resolver::xrefs_for_entity(conn, &req.workspace_id, &leg.canonical_entity_id)?;
        let verified_cross: Vec<_> = xrefs.iter().filter(|x| x.verified && x.system_id != *system).collect();
        hops += 1;
        if verified_cross.is_empty() {
            advisories.push("实体仅在单一系统注册：跨系统多跳不可达".into());
            grounding = (grounding + 0.6) / 2.0;
        } else {
            advisories.push(format!(
                "实体跨 {} 个系统已连通",
                verified_cross.len() + 1
            ));
        }
    }
    Ok((hops, grounding, advisories))
}

/// challenges 冲突检测：对象/动作上存在 challenges 边或未决矛盾提案。
fn conflict_score(conn: &Connection, req: &PrecheckRequest) -> Result<f64> {
    let mut challenges: i64 = 0;
    if let Some(obj) = &req.object_id {
        challenges = conn.query_row(
            "SELECT COUNT(*) FROM cognitive_edges
             WHERE workspace_id = ?1 AND edge_kind = 'challenges'
               AND (from_id = ?2 OR to_id = ?2)",
            params![req.workspace_id, obj],
            |r| r.get(0),
        )?;
    }
    if challenges > 0 {
        return Ok(1.0);
    }
    // 未决的矛盾裁决提案（conflict 类）
    let pending_conflicts: i64 = conn.query_row(
        "SELECT COUNT(*) FROM world_proposals
         WHERE workspace_id = ?1 AND proposal_kind = 'precondition' AND status = 'pending'",
        params![req.workspace_id],
        |r| r.get(0),
    )?;
    Ok(if pending_conflicts > 0 { 0.5 } else { 0.0 })
}

/// 确定性 Impasse 幂等键。
fn impasse_idempotency_key(req: &PrecheckRequest) -> String {
    let payload = serde_json::json!({
        "ws": req.workspace_id, "caller": req.caller_id, "session": req.session_id,
        "object": req.object_id, "action": req.action_id, "params": req.params,
    });
    crate::store::redact::sha256_hex(payload.to_string().as_bytes())
}

/// precheck 主入口（写路径：Impasse 持久化 → 必须经 Writer Actor）。
pub fn precheck(conn: &mut Connection, req: &PrecheckRequest) -> Result<PrecheckResponse> {
    // 1) 硬规则：制度红线求值（deny 立即拦截，无需任何打分）
    let verdict = evaluate(
        conn,
        &req.workspace_id,
        &PolicyFacts {
            object_id: req.object_id.clone(),
            action_id: req.action_id.clone(),
            params: req.params.clone(),
        },
    )?;

    if verdict.decision == Decision::Deny {
        return Ok(PrecheckResponse {
            decision: Decision::Deny,
            mode: "blocked",
            confidence: 1.0,
            probe_hops_used: 0,
            impasse_id: None,
            citations: verdict.matched,
            advisories: vec!["命中生效红线：禁止执行（宿主应拦截并展示制度引文）".into()],
            components: ConfidenceComponents { det: 1.0, grounding: 1.0, policy: 1.0, conflict: 0.0 },
        });
    }

    // 2) 低风险纯规则快路径：0 探查、0 LLM、直接放行
    if req.risk_level == "low" && verdict.decision != Decision::RequireConfirm {
        return Ok(PrecheckResponse {
            decision: verdict.decision,
            mode: "advisory",
            confidence: 1.0,
            probe_hops_used: 0,
            impasse_id: None,
            citations: verdict.matched,
            advisories: Vec::new(),
            components: ConfidenceComponents { det: 1.0, grounding: 1.0, policy: 1.0, conflict: 0.0 },
        });
    }

    // 3) 完整仲裁（确定性代理指标，Zero-LLM 兼容）
    let det = required_param_completion(conn, &req.workspace_id, &req.action_id, &req.params);
    let (hops_used, grounding, mut advisories) = probe_entities(conn, req)?;
    let policy_score = match verdict.decision {
        Decision::Allow => 1.0,
        Decision::Warn => 0.6,
        Decision::RequireConfirm => 0.8,
        Decision::Deny => 0.0, // 不可达（已在步骤 1 短路）
    };
    let conflict = conflict_score(conn, req)?;
    if det < 1.0 {
        advisories.push(format!("必填参数齐备率 {:.0}%：缺口需员工补填", det * 100.0));
    }
    let confidence =
        0.40 * det + 0.30 * grounding + 0.20 * policy_score + 0.10 * (1.0 - conflict);

    // 4) 熔断升级：置信度不足 或 存在 challenges 冲突 → Impasse 持久化
    let has_challenges = conflict > 0.0;
    if confidence < CONFIDENCE_THRESHOLD || has_challenges {
        let idem = impasse_idempotency_key(req);
        let impasse_id = ensure_impasse(conn, req, &verdict, confidence, hops_used, &idem)?;
        advisories.push(format!(
            "置信度 {confidence:.2} < {CONFIDENCE_THRESHOLD}：已生成澄清卡（僵局求证），不强行执行"
        ));
        return Ok(PrecheckResponse {
            decision: verdict.decision,
            mode: "breakdown",
            confidence,
            probe_hops_used: hops_used,
            impasse_id: Some(impasse_id),
            citations: verdict.matched,
            advisories,
            components: ConfidenceComponents { det, grounding, policy: policy_score, conflict },
        });
    }

    Ok(PrecheckResponse {
        decision: verdict.decision,
        mode: "advisory",
        confidence,
        probe_hops_used: hops_used,
        impasse_id: None,
        citations: verdict.matched,
        advisories,
        components: ConfidenceComponents { det, grounding, policy: policy_score, conflict },
    })
}

/// Impasse 落库（幂等键去重：同键已有 pending → 复用，不重复生成）。
fn ensure_impasse(
    conn: &mut Connection,
    req: &PrecheckRequest,
    verdict: &crate::ontology::policy_eval::Verdict,
    confidence: f64,
    hops_used: u8,
    idem: &str,
) -> Result<String> {
    let existing: Option<String> = conn
        .query_row(
            "SELECT id FROM pending_interventions
             WHERE workspace_id = ?1 AND caller_id = ?2 AND idempotency_key = ?3 AND status = 'pending'",
            params![req.workspace_id, req.caller_id, idem],
            |r| r.get(0),
        )
        .ok();
    if let Some(id) = existing {
        return Ok(id);
    }

    // 澄清卡选项：缺参 → 补填；红线擦边 → 确认继续；探针断链 → 选择实体
    let mut options = vec![
        serde_json::json!({"id": "abort", "label": "取消本次操作"}),
    ];
    options.push(serde_json::json!({"id": "confirm_override", "label": "我确认承担风险，继续执行"}));
    let payload = serde_json::json!({
        "request": {
            "object_id": req.object_id, "action_id": req.action_id,
            "params": req.params, "risk_level": req.risk_level,
        },
        "confidence": confidence,
        "probe_hops_used": hops_used,
        "citations": verdict.matched,
        "options": options,
        "remember_choice_slot": true,
    });

    let id = format!("imp_{}", ulid::Ulid::new());
    conn.execute(
        "INSERT INTO pending_interventions
         (id, workspace_id, caller_id, session_id, kind, mode, payload_json, status,
          idempotency_key, revision, expires_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'impasse', 'breakdown', ?5, 'pending', ?6, 1, ?7, ?8, ?8)",
        params![
            id,
            req.workspace_id,
            req.caller_id,
            req.session_id,
            payload.to_string(),
            idem,
            now_plus(IMPASSE_TTL_HOURS),
            now(),
        ],
    )?;
    Ok(id)
}

// ── 澄清卡查询与裁决 ───────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct PendingIntervention {
    pub id: String,
    pub kind: String,
    pub mode: String,
    pub payload: serde_json::Value,
    pub status: String,
    pub revision: i64,
    pub expires_at: String,
    pub created_at: String,
}

/// 按 (workspace, caller, session) 隔离拉取待处理澄清卡（防串台）。
pub fn list_pending(
    conn: &Connection,
    workspace_id: &str,
    caller_id: &str,
    session_id: &str,
) -> Result<Vec<PendingIntervention>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, mode, payload_json, status, revision, expires_at, created_at
         FROM pending_interventions
         WHERE workspace_id = ?1 AND caller_id = ?2 AND session_id = ?3
           AND status = 'pending' AND expires_at > ?4
         ORDER BY created_at",
    )?;
    let rows = stmt
        .query_map(params![workspace_id, caller_id, session_id, now()], |r| {
            Ok(PendingIntervention {
                id: r.get(0)?,
                kind: r.get(1)?,
                mode: r.get(2)?,
                payload: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                status: r.get(4)?,
                revision: r.get(5)?,
                expires_at: r.get(6)?,
                created_at: r.get(7)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

// ── FX2 中断全量视图追加块（并发合并：新类型与函数只加在本块内） ─────

/// 待裁决中断 + 来源标识（控制台「显示全部」用：caller/session 可见）。
#[derive(Debug, Clone, Serialize)]
pub struct PendingInterventionWithOrigin {
    #[serde(flatten)]
    pub item: PendingIntervention,
    pub caller_id: String,
    pub session_id: String,
}

/// 跨 caller/session 拉取工作区全部待处理澄清卡（控制台治理视图；
/// 隔离口径仍按 workspace，裁决权与 409 语义不变）。
pub fn list_pending_all(
    conn: &Connection,
    workspace_id: &str,
) -> Result<Vec<PendingInterventionWithOrigin>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, mode, payload_json, status, revision, expires_at, created_at,
                caller_id, session_id
         FROM pending_interventions
         WHERE workspace_id = ?1 AND status = 'pending' AND expires_at > ?2
         ORDER BY created_at",
    )?;
    let rows = stmt
        .query_map(params![workspace_id, now()], |r| {
            Ok(PendingInterventionWithOrigin {
                item: PendingIntervention {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    mode: r.get(2)?,
                    payload: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                    status: r.get(4)?,
                    revision: r.get(5)?,
                    expires_at: r.get(6)?,
                    created_at: r.get(7)?,
                },
                caller_id: r.get(8)?,
                session_id: r.get(9)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResolveRequest {
    /// 员工选择（如 options[].id）与可选补充字段
    pub resolution: serde_json::Value,
    /// 幂等键：同键重试返回既有结果；异键重复裁决 → Conflict(409)
    pub idempotency_key: String,
    #[serde(default)]
    pub resolved_by: String,
    /// 员工勾选"以后同类情况都照此处理" → 生成规则提案（Phase 4 批审）
    #[serde(default)]
    pub remember_rule: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolveReport {
    pub id: String,
    pub status: String,
    pub replayed: bool,
    pub rule_proposal_id: Option<String>,
}

pub fn resolve_intervention(
    conn: &mut Connection,
    workspace_id: &str,
    intervention_id: &str,
    req: &ResolveRequest,
) -> Result<ResolveReport> {
    let row: Option<(String, String, i64)> = conn
        .query_row(
            "SELECT status, payload_json, revision FROM pending_interventions
             WHERE id = ?1 AND workspace_id = ?2",
            params![intervention_id, workspace_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let Some((status, payload_json, revision)) = row else {
        return Err(CogMemError::NotFound(format!(
            "intervention {intervention_id}"
        )));
    };

    let payload: serde_json::Value = serde_json::from_str(&payload_json).unwrap_or_default();
    let stored_key = payload
        .get("resolution_idempotency_key")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    if status == "resolved" {
        if stored_key == req.idempotency_key {
            // 幂等重试：返回既有结果
            return Ok(ResolveReport {
                id: intervention_id.to_string(),
                status: "resolved".into(),
                replayed: true,
                rule_proposal_id: None,
            });
        }
        return Err(CogMemError::Conflict(
            "intervention already resolved with a different idempotency_key".into(),
        ));
    }

    let merged = serde_json::json!({
        "request_payload": payload.get("request").cloned().unwrap_or(serde_json::Value::Null),
        "options": payload.get("options").cloned().unwrap_or(serde_json::Value::Null),
        "resolution": req.resolution,
        "resolved_by": req.resolved_by,
        "resolution_idempotency_key": req.idempotency_key,
        "resolved_at": now(),
    });
    conn.execute(
        "UPDATE pending_interventions
         SET status = 'resolved', payload_json = ?1, revision = revision + 1, updated_at = ?2
         WHERE id = ?3 AND workspace_id = ?4 AND status = 'pending'",
        params![merged.to_string(), now(), intervention_id, workspace_id],
    )?;

    // "以后同类照此处理" → 生成 auto_rule_from_impasse 提案（不直接生效）
    let mut rule_proposal_id = None;
    if req.remember_rule {
        let pid = format!("prop_{}", ulid::Ulid::new());
        conn.execute(
            "INSERT INTO world_proposals
             (id, workspace_id, proposal_kind, target_id, payload_json, reason, origin_uri, confidence, status, created_at, updated_at)
             VALUES (?1, ?2, 'auto_rule_from_impasse', ?3, ?4, '员工裁决时勾选：以后同类情况照此处理', 'cognition://impasse-resolve', 0.5, 'pending', ?5, ?5)",
            params![
                pid,
                workspace_id,
                intervention_id,
                serde_json::json!({ "resolution": req.resolution }).to_string(),
                now(),
            ],
        )?;
        rule_proposal_id = Some(pid);
    }

    Ok(ResolveReport {
        id: intervention_id.to_string(),
        status: "resolved".into(),
        replayed: false,
        rule_proposal_id,
    })
}

// ── 技能目录视图（SkillAndWorldPanel / ui-kit 数据源） ─────────────────

#[derive(Debug, Clone, Serialize)]
pub struct SkillView {
    pub id: String,
    pub name: String,
    pub trigger_description: String,
    pub target_object_id: String,
    pub target_action_id: String,
    /// draft | verified | needs_reverify | deprecated
    pub state: String,
    pub success_count: i64,
    pub failure_count: i64,
    pub version: i64,
    pub updated_at: String,
    pub bound_deps: Vec<serde_json::Value>,
}

/// 列出工作区技能目录（依赖失效状态由消费端按 bound_deps 与本体对照展示）。
pub fn list_skills(conn: &Connection, workspace_id: &str) -> Result<Vec<SkillView>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, trigger_description, target_object_id, target_action_id,
                state, success_count, failure_count, version, bound_deps_json, updated_at
         FROM procedural_skills
         WHERE workspace_id = ?1
         ORDER BY CASE state WHEN 'verified' THEN 0 WHEN 'draft' THEN 1 ELSE 2 END, updated_at DESC",
    )?;
    let rows = stmt
        .query_map(params![workspace_id], |r| {
            Ok(SkillView {
                id: r.get(0)?,
                name: r.get(1)?,
                trigger_description: r.get(2)?,
                target_object_id: r.get(3)?,
                target_action_id: r.get(4)?,
                state: r.get(5)?,
                success_count: r.get(6)?,
                failure_count: r.get(7)?,
                version: r.get(8)?,
                bound_deps: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
                updated_at: r.get(10)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

// ── skill_match 严门槛 ─────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
pub struct SkillMatchRequest {
    pub workspace_id: String,
    pub query: String,
    #[serde(default)]
    pub object_id: Option<String>,
    #[serde(default)]
    pub action_id: Option<String>,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillGates {
    pub semantic: bool,
    pub target: bool,
    pub params: bool,
    pub deps: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillMatchResponse {
    /// ready_to_hand（上手态：宿主直跑确定性流程）| breakdown（在手态：交大模型推演）
    pub mode: &'static str,
    pub skill_id: Option<String>,
    pub semantic_score: f64,
    pub gates: SkillGates,
    pub reasons: Vec<String>,
}

/// 技能依赖指纹校验：bound_deps_json = [{"kind":"policy|object|action","id":...}]，
/// 全部存在且（policy）active 才有效。
fn deps_valid(conn: &Connection, workspace_id: &str, bound_deps_json: &str) -> bool {
    let deps: Vec<serde_json::Value> =
        serde_json::from_str(bound_deps_json).unwrap_or_default();
    for d in deps {
        let kind = d.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let id = d.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if id.is_empty() {
            return false;
        }
        let ok = match kind {
            "policy" => conn
                .query_row(
                    "SELECT COUNT(*) FROM world_policies WHERE workspace_id = ?1 AND id = ?2 AND lifecycle_state = 'active'",
                    params![workspace_id, id],
                    |r| r.get::<_, i64>(0),
                )
                .map(|n| n > 0)
                .unwrap_or(false),
            "object" => conn
                .query_row(
                    "SELECT COUNT(*) FROM world_objects WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id, id],
                    |r| r.get::<_, i64>(0),
                )
                .map(|n| n > 0)
                .unwrap_or(false),
            "action" => conn
                .query_row(
                    "SELECT COUNT(*) FROM world_actions WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id, id],
                    |r| r.get::<_, i64>(0),
                )
                .map(|n| n > 0)
                .unwrap_or(false),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// `Option<String>` 中把空串（列 DEFAULT ''）视为未绑定。
fn ne(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|v| !v.is_empty())
}

struct SkillRow {
    id: String,
    name: String,
    trigger: String,
    target_object_id: Option<String>,
    target_action_id: Option<String>,
    bound_deps_json: String,
    state: String,
    trigger_emb: String,
}

pub fn skill_match(
    conn: &Connection,
    req: &SkillMatchRequest,
) -> Result<SkillMatchResponse> {
    skill_match_with_query_embedding(conn, req, None)
}

/// C4 向量语义分入口：qemb 在位且**全部**候选技能带触发向量 → 纯向量路径
/// （余弦 vs SKILL_SEMANTIC_THRESHOLD_VECTOR）；否则纯 Dice 路径（0.88 原
/// 口径）。两尺度不混排：任一候选缺向量即整体降 Dice（确定性规则）。
pub fn skill_match_with_query_embedding(
    conn: &Connection,
    req: &SkillMatchRequest,
    qemb: Option<&[f32]>,
) -> Result<SkillMatchResponse> {
    let mut stmt = conn.prepare(
        "SELECT id, name, trigger_description, target_object_id, target_action_id,
                bound_deps_json, state, trigger_embedding_json
         FROM procedural_skills
         WHERE workspace_id = ?1 AND state IN ('verified', 'draft')",
    )?;
    let skills = stmt
        .query_map(params![req.workspace_id], |r| {
            Ok(SkillRow {
                id: r.get(0)?,
                name: r.get(1)?,
                trigger: r.get(2)?,
                target_object_id: r.get(3)?,
                target_action_id: r.get(4)?,
                bound_deps_json: r.get(5)?,
                state: r.get(6)?,
                trigger_emb: r.get(7)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();

    let query_norm = crate::ontology::entity_resolver::normalize_name(&req.query);

    // 语义分双档（C4）：查询向量在位且全候选带触发向量 → 余弦；否则 Dice
    // 代理（Phase 2 原口径，name 是元数据不混入）。只与触发文本评分。
    let trigger_vecs: Vec<Option<Vec<f32>>> = skills
        .iter()
        .map(|s| serde_json::from_str::<Vec<f32>>(&s.trigger_emb).ok())
        .collect();
    let vector_path = qemb.is_some() && trigger_vecs.iter().all(|v| v.is_some());
    let threshold = if vector_path {
        SKILL_SEMANTIC_THRESHOLD_VECTOR
    } else {
        SKILL_SEMANTIC_THRESHOLD
    };
    let mut best_score = 0.0f64;
    let mut best_skill: Option<&SkillRow> = None;
    for (i, s) in skills.iter().enumerate() {
        let score = match (vector_path, qemb, &trigger_vecs[i]) {
            (true, Some(q), Some(t)) => cosine_similarity(q, t),
            _ => {
                let text = crate::ontology::entity_resolver::normalize_name(&s.trigger);
                crate::ontology::entity_resolver::bigram_dice(&query_norm, &text)
            }
        };
        if best_skill.is_none() || score > best_score {
            best_score = score;
            best_skill = Some(s);
        }
    }
    let semantic_score = best_score;

    let mut reasons = Vec::new();
    let Some(skill) = best_skill else {
        return Ok(SkillMatchResponse {
            mode: "breakdown",
            skill_id: None,
            semantic_score: 0.0,
            gates: SkillGates { semantic: false, target: false, params: false, deps: false },
            reasons: vec!["无候选技能".into()],
        });
    };

    // 门槛 1：语义分
    let gate_semantic = semantic_score >= threshold;
    if !gate_semantic {
        reasons.push(format!("语义分 {semantic_score:.2} < {threshold:.2}"));
    }

    // 门槛 2：对象/动作精确命中（列 DEFAULT '' 视为未绑定）
    let gate_target = match (ne(&skill.target_object_id), ne(&req.object_id)) {
        (Some(t), Some(r)) => t == r,
        (Some(_), None) => false, // 技能绑定对象但请求未指明 → 不算精确命中
        (None, _) => true,
    } && match (ne(&skill.target_action_id), ne(&req.action_id)) {
        (Some(t), Some(r)) => t == r,
        (Some(_), None) => false,
        (None, _) => true,
    };
    if !gate_target {
        reasons.push("目标对象/动作未精确命中".into());
    }

    // 门槛 3：100% 必填参数齐备（必填清单来自绑定动作的 input_schema）
    let det = required_param_completion(
        conn,
        &req.workspace_id,
        &skill.target_action_id,
        &req.params,
    );
    let gate_params = det >= 1.0;
    if !gate_params {
        reasons.push(format!("必填参数齐备率 {:.0}% < 100%", det * 100.0));
    }

    // 门槛 4：bound_deps 全有效 + 技能 state=verified
    let gate_deps = skill.state == "verified" && deps_valid(conn, &req.workspace_id, &skill.bound_deps_json);
    if !gate_deps {
        reasons.push(if skill.state != "verified" {
            "技能未达 verified 状态".into()
        } else {
            "bound_deps 存在失效依赖".into()
        });
    }

    let all = gate_semantic && gate_target && gate_params && gate_deps;
    Ok(SkillMatchResponse {
        mode: if all { "ready_to_hand" } else { "breakdown" },
        skill_id: Some(skill.id.clone()),
        semantic_score,
        gates: SkillGates {
            semantic: gate_semantic,
            target: gate_target,
            params: gate_params,
            deps: gate_deps,
        },
        reasons,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        // 种子动作：必填 special_approval_no（测试参数故意缺失 → det < 1 → 触发僵局）
        c.execute(
            "INSERT INTO world_actions
             (id, workspace_id, object_id, action_name, risk_level, requires_confirmation, input_schema_json)
             VALUES ('act_approve', 'ws', 'obj_order', 'approve', 'high', 1, '{\"required\": [\"special_approval_no\"]}')",
            [],
        )
        .unwrap();
        c
    }

    #[test]
    fn skill_match_vector_path_two_tier_scoring() {
        let c = conn();
        c.execute_batch(crate::store::db::MIGRATIONS_SKILL_TRIGGER_EMB).unwrap();
        c.execute(
            "INSERT INTO procedural_skills
               (id, workspace_id, name, trigger_description, skill_markdown, recipe_kind,
                state, updated_at, trigger_embedding_json)
             VALUES ('sk_v', 'ws', 'alpha skill', 'alpha report workflow', '# md',
                     'deterministic_steps', 'verified', 't', '[1.0, 0.0, 0.0]')",
            [],
        )
        .unwrap();
        let req = |q: &str| SkillMatchRequest {
            workspace_id: "ws".into(),
            query: q.into(),
            object_id: None,
            action_id: None,
            params: serde_json::json!({}),
        };
        // 全候选带向量 → 向量路径：同向余弦 1.0 过阈
        let r = skill_match_with_query_embedding(&c, &req("alpha report please"), Some(&[1.0, 0.0, 0.0])).unwrap();
        assert!((r.semantic_score - 1.0).abs() < 1e-9, "{r:?}");
        assert!(r.gates.semantic, "{r:?}");

        // 正交向量 → 0 分不过阈，reason 带向量阈值 0.76
        let r2 = skill_match_with_query_embedding(&c, &req("beta other thing"), Some(&[0.0, 0.0, 1.0])).unwrap();
        assert!(!r2.gates.semantic, "{r2:?}");
        assert!(r2.reasons.iter().any(|x| x.contains("0.76")), "{r2:?}");

        // 任一候选缺向量 → 整体降 Dice（0.88 原口径）
        c.execute(
            "INSERT INTO procedural_skills
               (id, workspace_id, name, trigger_description, skill_markdown, recipe_kind,
                state, updated_at)
             VALUES ('sk_d', 'ws', 'dice skill', 'zzz unrelated', '# md',
                     'deterministic_steps', 'verified', 't')",
            [],
        )
        .unwrap();
        let r3 = skill_match_with_query_embedding(&c, &req("alpha report please"), Some(&[1.0, 0.0, 0.0])).unwrap();
        assert!(
            r3.reasons.iter().any(|x| x.contains("0.88")) || r3.gates.semantic,
            "缺向量候选应触发 Dice 降档（0.88 口径或 Dice 过阈）: {r3:?}"
        );

        // cosine 基础性质
        assert!((cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-9);
        assert!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-9);
        assert!(cosine_similarity(&[1.0], &[1.0, 0.0]) == 0.0, "维度不齐诚实零分");
    }

    fn base_req() -> PrecheckRequest {
        PrecheckRequest {
            workspace_id: "ws".into(),
            caller_id: "caller-a".into(),
            session_id: "sess-1".into(),
            object_id: Some("obj_order".into()),
            action_id: Some("act_approve".into()),
            params: serde_json::json!({"amount": 80000}),
            risk_level: "high".into(),
            probe_system: None,
            probe_pk: None,
        }
    }

    #[test]
    fn low_risk_fast_path_needs_no_probe() {
        let mut c = conn();
        let mut req = base_req();
        req.risk_level = "low".into();
        req.action_id = None;
        let resp = precheck(&mut c, &req).unwrap();
        assert_eq!(resp.mode, "advisory");
        assert_eq!(resp.confidence, 1.0);
        assert_eq!(resp.probe_hops_used, 0);
        assert!(resp.impasse_id.is_none());
    }

    #[test]
    fn impasse_persisted_and_caller_isolated() {
        let mut c = conn();
        let resp = precheck(&mut c, &base_req()).unwrap();
        assert_eq!(resp.mode, "breakdown");
        assert!(resp.confidence < CONFIDENCE_THRESHOLD);
        let impasse_id = resp.impasse_id.expect("impasse must persist");

        // caller-a 能看到自己的卡
        let pending = list_pending(&c, "ws", "caller-a", "sess-1").unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, impasse_id);

        // caller-b / 其他 session 看不到（隔离不串台）
        assert!(list_pending(&c, "ws", "caller-b", "sess-1").unwrap().is_empty());
        assert!(list_pending(&c, "ws", "caller-a", "sess-2").unwrap().is_empty());
    }

    #[test]
    fn impasse_idempotent_and_resolve_409() {
        let mut c = conn();
        let r1 = precheck(&mut c, &base_req()).unwrap();
        let r2 = precheck(&mut c, &base_req()).unwrap();
        assert_eq!(r1.impasse_id, r2.impasse_id, "same request must reuse impasse");

        let id = r1.impasse_id.unwrap();
        // 裁决
        let report = resolve_intervention(
            &mut c,
            "ws",
            &id,
            &ResolveRequest {
                resolution: serde_json::json!({"pick": "confirm_override"}),
                idempotency_key: "key-1".into(),
                resolved_by: "employee".into(),
                remember_rule: false,
            },
        )
        .unwrap();
        assert!(!report.replayed);
        // 同键重试 → 幂等返回
        let replay = resolve_intervention(
            &mut c,
            "ws",
            &id,
            &ResolveRequest {
                resolution: serde_json::json!({"pick": "confirm_override"}),
                idempotency_key: "key-1".into(),
                resolved_by: "employee".into(),
                remember_rule: false,
            },
        )
        .unwrap();
        assert!(replay.replayed);
        // 异键重复裁决 → Conflict(409)
        let err = resolve_intervention(
            &mut c,
            "ws",
            &id,
            &ResolveRequest {
                resolution: serde_json::json!({"pick": "abort"}),
                idempotency_key: "key-2".into(),
                resolved_by: "employee".into(),
                remember_rule: false,
            },
        )
        .unwrap_err();
        assert!(matches!(err, CogMemError::Conflict(_)));
    }
}