//! 程序性技能目录治理（P8）：手动创建/更新、curator 提案、outcome 与
//! Dry-run 记录、依赖失效重验。
//!
//! 写路径一律经 Writer Actor（单写者铁律）；读路径用只读连接。
//! 依赖指纹（bound_deps）形如 `[{"kind":"object|action|policy","id":…,"version":?}]`：
//! `version` 为绑定时记录的实体版本，重验时与本体当前版本对照，
//! 缺失或版本漂移即失效（SPEC §1「依赖变更自动置 needs_reverify」）。

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{CogMemError, Result};

pub const RECIPE_KINDS: &[&str] = &["deterministic_steps", "prompt_playbook"];

// ── 依赖指纹 ───────────────────────────────────────────────────────────

/// 单条依赖的对照状态：bound_deps 条目 vs 本体当前实体。
#[derive(Debug, Clone, Serialize)]
pub struct DepStatus {
    pub kind: String,
    pub id: String,
    pub valid: bool,
    /// 失效原因（缺失 / 版本漂移 / 未知 kind）；有效时为空串。
    pub reason: String,
    /// 本体当前版本（object=schema_version, action/policy=各自 version）。
    pub current_version: Option<i64>,
}

fn dep_row(conn: &Connection, ws: &str, kind: &str, id: &str) -> Option<(i64, i64)> {
    // (存在性计数, 当前版本)
    let q = match kind {
        "object" => {
            "SELECT COUNT(*), schema_version FROM world_objects WHERE workspace_id = ?1 AND id = ?2"
        }
        "action" => {
            "SELECT COUNT(*), action_version FROM world_actions WHERE workspace_id = ?1 AND id = ?2"
        }
        "policy" => {
            "SELECT COUNT(*), policy_version FROM world_policies WHERE workspace_id = ?1 AND id = ?2 AND lifecycle_state = 'active'"
        }
        _ => return None,
    };
    conn.query_row(q, params![ws, id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
        .ok()
}

/// 逐条对照依赖指纹；条目缺 `version` 时只校验存在性（兼容旧数据）。
pub fn dep_status(conn: &Connection, ws: &str, deps: &[Value]) -> Vec<DepStatus> {
    deps.iter()
        .map(|d| {
            let kind = d.get("kind").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let id = d.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let recorded = d.get("version").and_then(|v| v.as_i64());
            let mut status = DepStatus {
                kind: kind.clone(),
                id: id.clone(),
                valid: false,
                reason: String::new(),
                current_version: None,
            };
            if id.is_empty() {
                status.reason = "依赖缺少 id".into();
                return status;
            }
            match dep_row(conn, ws, &kind, &id) {
                None => status.reason = format!("{kind}:{id} 未知 kind 或不存在"),
                Some((_, current)) => {
                    status.current_version = Some(current);
                    match recorded {
                        None => status.valid = true,
                        Some(v) if v != current => {
                            status.reason =
                                format!("{kind}:{id} 版本漂移 {v} → {current}");
                        }
                        Some(_) => status.valid = true,
                    }
                }
            }
            status
        })
        .collect()
}

/// 校验并记录当前版本：不存在即报错（手动创建/更新不接受悬空依赖）。
fn stamp_deps(conn: &Connection, ws: &str, deps: &[Value]) -> Result<Vec<Value>> {
    let mut out = Vec::with_capacity(deps.len());
    for d in deps {
        let kind = d.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let id = d.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if id.is_empty() {
            return Err(CogMemError::Invalid("bound_deps 条目缺少 id".into()));
        }
        let (_, version) = dep_row(conn, ws, kind, id).ok_or_else(|| {
            CogMemError::Invalid(format!("bound_deps 依赖不存在: {kind}:{id}"))
        })?;
        let mut stamped = d.clone();
        if let Some(obj) = stamped.as_object_mut() {
            obj.insert("version".into(), Value::from(version));
        }
        out.push(stamped);
    }
    Ok(out)
}

/// 从 target 绑定推导依赖指纹（手动创建缺省 bound_deps 时）。
fn derive_deps(conn: &Connection, ws: &str, object_id: &str, action_id: &str) -> Result<Vec<Value>> {
    let mut raw = Vec::new();
    if !object_id.is_empty() {
        raw.push(serde_json::json!({"kind": "object", "id": object_id}));
    }
    if !action_id.is_empty() {
        raw.push(serde_json::json!({"kind": "action", "id": action_id}));
    }
    stamp_deps(conn, ws, &raw)
}

// ── 依赖失效重验 ───────────────────────────────────────────────────────

/// 当前 verified 技能中依赖已失效者（纯检查，不写）。
pub fn stale_verified(conn: &Connection, ws: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT id, bound_deps_json FROM procedural_skills
         WHERE workspace_id = ?1 AND state = 'verified'",
    )?;
    let rows = stmt
        .query_map(params![ws], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    let mut stale = Vec::new();
    for (id, deps_json) in rows {
        let deps: Vec<Value> = serde_json::from_str(&deps_json).unwrap_or_default();
        let statuses = dep_status(conn, ws, &deps);
        if statuses.iter().any(|s| !s.valid) {
            stale.push(id);
        }
    }
    Ok(stale)
}

/// 把失效的 verified 技能翻转为 needs_reverify（SPEC §1 自动失效）。
pub fn revalidate(conn: &mut Connection, ws: &str) -> Result<Vec<String>> {
    let stale = stale_verified(conn, ws)?;
    let now = crate::store::actor::now_rfc3339();
    for id in &stale {
        conn.execute(
            "UPDATE procedural_skills SET state = 'needs_reverify', updated_at = ?3
             WHERE workspace_id = ?1 AND id = ?2",
            params![ws, id, now],
        )?;
    }
    Ok(stale)
}

// ── 详情与 outcome 记录 ────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct OutcomeRow {
    pub id: String,
    /// skill_dry_run（沙箱回放）| skill_outcome（人工记录）
    pub eval_kind: String,
    pub passed: bool,
    pub score: f64,
    pub details: Value,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillDetail {
    pub id: String,
    pub name: String,
    pub trigger_description: String,
    pub target_object_id: String,
    pub target_action_id: String,
    pub tool_chain_sig: String,
    pub skill_markdown: String,
    pub recipe_kind: String,
    pub steps_json: Value,
    pub bound_deps: Vec<Value>,
    pub dep_status: Vec<DepStatus>,
    pub source_trace_ids: Vec<String>,
    pub state: String,
    pub success_count: i64,
    pub failure_count: i64,
    pub version: i64,
    pub updated_at: String,
    pub outcomes: Vec<OutcomeRow>,
}

pub fn list_outcomes(conn: &Connection, ws: &str, skill_id: &str) -> Result<Vec<OutcomeRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, eval_kind, passed, score, details_json, created_at FROM eval_runs
         WHERE workspace_id = ?1 AND target_id = ?2
           AND eval_kind IN ('skill_dry_run', 'skill_outcome')
         ORDER BY created_at DESC",
    )?;
    let rows = stmt
        .query_map(params![ws, skill_id], |r| {
            Ok(OutcomeRow {
                id: r.get(0)?,
                eval_kind: r.get(1)?,
                passed: r.get::<_, i64>(2)? != 0,
                score: r.get(3)?,
                details: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                created_at: r.get(5)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

pub fn get_skill(conn: &Connection, ws: &str, id: &str) -> Result<Option<SkillDetail>> {
    let row = conn
        .query_row(
            "SELECT id, name, trigger_description, target_object_id, target_action_id,
                    tool_chain_sig, skill_markdown, recipe_kind, steps_json, bound_deps_json,
                    source_trace_ids_json, state, success_count, failure_count, version, updated_at
             FROM procedural_skills WHERE workspace_id = ?1 AND id = ?2",
            params![ws, id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, String>(11)?,
                    r.get::<_, i64>(12)?,
                    r.get::<_, i64>(13)?,
                    r.get::<_, i64>(14)?,
                    r.get::<_, String>(15)?,
                ))
            },
        )
        .ok();
    let Some(f) = row else { return Ok(None) };
    let bound_deps: Vec<Value> = serde_json::from_str(&f.9).unwrap_or_default();
    let dep_status = dep_status(conn, ws, &bound_deps);
    Ok(Some(SkillDetail {
        id: f.0,
        name: f.1,
        trigger_description: f.2,
        target_object_id: f.3,
        target_action_id: f.4,
        tool_chain_sig: f.5,
        skill_markdown: f.6,
        recipe_kind: f.7,
        steps_json: serde_json::from_str(&f.8).unwrap_or(Value::Array(Vec::new())),
        dep_status,
        bound_deps,
        source_trace_ids: serde_json::from_str(&f.10).unwrap_or_default(),
        state: f.11,
        success_count: f.12,
        failure_count: f.13,
        version: f.14,
        updated_at: f.15,
        outcomes: list_outcomes(conn, ws, id)?,
    }))
}

// ── 手动创建 / 更新 ────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillInput {
    pub name: String,
    pub trigger_description: String,
    #[serde(default)]
    pub skill_markdown: String,
    #[serde(default)]
    pub recipe_kind: Option<String>,
    #[serde(default)]
    pub target_object_id: Option<String>,
    #[serde(default)]
    pub target_action_id: Option<String>,
    #[serde(default)]
    pub bound_deps: Option<Vec<Value>>,
    #[serde(default)]
    pub steps_json: Option<Value>,
}

fn validate_input(input: &SkillInput) -> Result<()> {
    if input.name.trim().is_empty() {
        return Err(CogMemError::Invalid("skill name is required".into()));
    }
    if input.trigger_description.trim().is_empty() {
        return Err(CogMemError::Invalid("trigger_description is required".into()));
    }
    if let Some(k) = &input.recipe_kind {
        if !RECIPE_KINDS.contains(&k.as_str()) {
            return Err(CogMemError::Invalid(format!(
                "unsupported recipe_kind: {k}"
            )));
        }
    }
    Ok(())
}

pub fn create_skill(conn: &mut Connection, ws: &str, input: &SkillInput) -> Result<String> {
    validate_input(input)?;
    let object_id = input.target_object_id.clone().unwrap_or_default();
    let action_id = input.target_action_id.clone().unwrap_or_default();
    let deps = match &input.bound_deps {
        Some(d) => stamp_deps(conn, ws, d)?,
        None => derive_deps(conn, ws, &object_id, &action_id)?,
    };
    let id = format!("sk_{}", ulid::Ulid::new());
    let now = crate::store::actor::now_rfc3339();
    conn.execute(
        "INSERT INTO procedural_skills
         (id, workspace_id, name, trigger_description, target_object_id, target_action_id,
          skill_markdown, recipe_kind, steps_json, bound_deps_json,
          source_trace_ids_json, state, version, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, '[]', 'draft', 1, ?11)",
        params![
            id,
            ws,
            input.name,
            input.trigger_description,
            object_id,
            action_id,
            input.skill_markdown,
            input.recipe_kind.as_deref().unwrap_or("deterministic_steps"),
            input.steps_json.as_ref().map(Value::to_string).unwrap_or_else(|| "[]".into()),
            serde_json::to_string(&deps)?,
            now,
        ],
    )?;
    Ok(id)
}

#[derive(Debug, Clone, Deserialize)]
pub struct SkillPatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub trigger_description: Option<String>,
    #[serde(default)]
    pub skill_markdown: Option<String>,
    #[serde(default)]
    pub recipe_kind: Option<String>,
    #[serde(default)]
    pub target_object_id: Option<String>,
    #[serde(default)]
    pub target_action_id: Option<String>,
    #[serde(default)]
    pub bound_deps: Option<Vec<Value>>,
    #[serde(default)]
    pub steps_json: Option<Value>,
}

/// 更新技能：内容字段（markdown/steps/deps/targets）变化时 version+1，
/// 且 verified → needs_reverify（验证证据已不匹配新内容）。
pub fn update_skill(conn: &mut Connection, ws: &str, id: &str, patch: &SkillPatch) -> Result<()> {
    let cur = get_skill(conn, ws, id)?.ok_or_else(|| CogMemError::NotFound(format!("skill {id}")))?;
    let name = patch.name.clone().unwrap_or(cur.name.clone());
    let trigger = patch
        .trigger_description
        .clone()
        .unwrap_or(cur.trigger_description.clone());
    let markdown = patch.skill_markdown.clone().unwrap_or(cur.skill_markdown.clone());
    let recipe = patch.recipe_kind.clone().unwrap_or(cur.recipe_kind.clone());
    validate_input(&SkillInput {
        name: name.clone(),
        trigger_description: trigger.clone(),
        skill_markdown: markdown.clone(),
        recipe_kind: Some(recipe.clone()),
        target_object_id: None,
        target_action_id: None,
        bound_deps: None,
        steps_json: None,
    })?;

    let object_id = patch
        .target_object_id
        .clone()
        .unwrap_or(cur.target_object_id.clone());
    let action_id = patch
        .target_action_id
        .clone()
        .unwrap_or(cur.target_action_id.clone());
    let deps = match &patch.bound_deps {
        Some(d) => stamp_deps(conn, ws, d)?,
        None => cur.bound_deps.clone(),
    };
    let steps = patch
        .steps_json
        .clone()
        .unwrap_or(cur.steps_json.clone());

    let content_changed = markdown != cur.skill_markdown
        || steps != cur.steps_json
        || deps != cur.bound_deps
        || object_id != cur.target_object_id
        || action_id != cur.target_action_id;
    let now = crate::store::actor::now_rfc3339();
    if content_changed {
        let next_state = if cur.state == "verified" {
            "needs_reverify"
        } else {
            cur.state.as_str()
        };
        conn.execute(
            "UPDATE procedural_skills
             SET name = ?3, trigger_description = ?4, skill_markdown = ?5, recipe_kind = ?6,
                 target_object_id = ?7, target_action_id = ?8, bound_deps_json = ?9,
                 steps_json = ?10, state = ?11, version = version + 1, updated_at = ?12
             WHERE workspace_id = ?1 AND id = ?2",
            params![
                ws,
                id,
                name,
                trigger,
                markdown,
                recipe,
                object_id,
                action_id,
                serde_json::to_string(&deps)?,
                steps.to_string(),
                next_state,
                now,
            ],
        )?;
    } else {
        conn.execute(
            "UPDATE procedural_skills
             SET name = ?3, trigger_description = ?4, updated_at = ?5
             WHERE workspace_id = ?1 AND id = ?2",
            params![ws, id, name, trigger, now],
        )?;
    }
    Ok(())
}

// ── outcome 记录与 Dry-run 沙箱 ────────────────────────────────────────

/// 人工 outcome 记录：计数 + eval_runs 台账（与 Dry-run 记录同列展示）。
pub fn record_outcome(
    conn: &mut Connection,
    ws: &str,
    id: &str,
    success: bool,
    note: &str,
) -> Result<Value> {
    let cur = get_skill(conn, ws, id)?.ok_or_else(|| CogMemError::NotFound(format!("skill {id}")))?;
    let now = crate::store::actor::now_rfc3339();
    if success {
        conn.execute(
            "UPDATE procedural_skills SET success_count = success_count + 1, updated_at = ?3
             WHERE workspace_id = ?1 AND id = ?2",
            params![ws, id, now],
        )?;
    } else {
        conn.execute(
            "UPDATE procedural_skills SET failure_count = failure_count + 1, updated_at = ?3
             WHERE workspace_id = ?1 AND id = ?2",
            params![ws, id, now],
        )?;
    }
    let eval_id = format!("ev_{}", ulid::Ulid::new());
    conn.execute(
        "INSERT INTO eval_runs (id, workspace_id, eval_kind, target_id, passed, score, metrics_json, details_json, created_at)
         VALUES (?1, ?2, 'skill_outcome', ?3, ?4, ?5, '{}', ?6, ?7)",
        params![
            eval_id,
            ws,
            id,
            i64::from(success),
            if success { 1.0 } else { 0.0 },
            serde_json::json!({"source": "manual", "note": note}).to_string(),
            now,
        ],
    )?;
    Ok(serde_json::json!({
        "skill_id": id,
        "success": success,
        "eval_id": eval_id,
        "success_count": cur.success_count + i64::from(success),
        "failure_count": cur.failure_count + i64::from(!success),
    }))
}

fn fetch_traces<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    p: P,
) -> Result<Vec<(String, String, String, String)>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(p, |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    Ok(rows)
}

/// 录像轨迹（成功轨迹，按 seq 序）：源 trace id 优先，其次工具链签名。
fn dry_run_traces(
    conn: &Connection,
    ws: &str,
    source_ids: &[String],
    tool_chain_sig: &str,
) -> Result<Vec<(String, String, String, String)>> {
    let mut traces = if !source_ids.is_empty() {
        let placeholders = source_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        fetch_traces(
            conn,
            &format!(
                "SELECT id, input_json, expected_outcome, actual_outcome FROM event_traces
                 WHERE workspace_id = ?1 AND id IN ({placeholders}) AND event_type != 'tombstone'
                 ORDER BY seq"
            ),
            rusqlite::params_from_iter(
                std::iter::once(ws).chain(source_ids.iter().map(|s| s.as_str())),
            ),
        )?
    } else if !tool_chain_sig.is_empty() {
        fetch_traces(
            conn,
            "SELECT id, input_json, expected_outcome, actual_outcome FROM event_traces
             WHERE workspace_id = ?1 AND tool_chain_sig = ?2 AND event_type != 'tombstone'
             ORDER BY seq",
            params![ws, tool_chain_sig],
        )?
    } else {
        Vec::new()
    };
    // 与睡眠巩固同口径：错误轨迹不参与回放
    traces.retain(|(_, _, expected, actual)| {
        !crate::memory::surprise_gate::local_surprise("tool_result", &[actual.as_str(), expected.as_str()]).1
    });
    Ok(traces)
}

/// Dry-run 沙箱回放（离线、零 live write）：有录像则逐步回放，
/// 无录像则静态校验（依赖指纹全有效 + 触发文本非空）。通过即晋升 verified，
/// 两种模式都写 eval_runs 台账（晋升证据链，SPEC §3.4）。
pub fn dry_run(conn: &mut Connection, ws: &str, id: &str) -> Result<Value> {
    let cur = get_skill(conn, ws, id)?.ok_or_else(|| CogMemError::NotFound(format!("skill {id}")))?;
    let traces = dry_run_traces(conn, ws, &cur.source_trace_ids, &cur.tool_chain_sig)?;
    let (steps_json, passed_steps, total_steps, mode) = if traces.is_empty() {
        let deps_ok = cur.dep_status.iter().all(|d| d.valid);
        let ok = deps_ok && !cur.trigger_description.trim().is_empty();
        let issues: Vec<Value> = cur
            .dep_status
            .iter()
            .filter(|d| !d.valid)
            .map(|d| serde_json::json!(d.reason))
            .collect();
        (
            serde_json::json!({"static": true, "deps_valid": deps_ok, "issues": issues}),
            usize::from(ok),
            1,
            "static",
        )
    } else {
        let (sj, passed, total) =
            crate::memory::sleep_worker::dry_run_replay(conn, ws, &traces)?;
        (
            serde_json::from_str(&sj).unwrap_or_default(),
            passed,
            total,
            "replay",
        )
    };
    let passed = total_steps > 0 && passed_steps == total_steps;
    let score = if total_steps == 0 {
        0.0
    } else {
        passed_steps as f64 / total_steps as f64
    };
    let now = crate::store::actor::now_rfc3339();
    let eval_id = format!("ev_{}", ulid::Ulid::new());
    let details = serde_json::json!({
        "sandbox": "dry-run",
        "mode": mode,
        "steps": total_steps,
        "passed_steps": passed_steps,
    });
    conn.execute(
        "INSERT INTO eval_runs (id, workspace_id, eval_kind, target_id, passed, score, metrics_json, details_json, created_at)
         VALUES (?1, ?2, 'skill_dry_run', ?3, ?4, ?5, '{}', ?6, ?7)",
        params![
            eval_id,
            ws,
            id,
            i64::from(passed),
            score,
            details.to_string(),
            now,
        ],
    )?;
    let state = if passed {
        conn.execute(
            "UPDATE procedural_skills SET state = 'verified', updated_at = ?3
             WHERE workspace_id = ?1 AND id = ?2",
            params![ws, id, now],
        )?;
        "verified"
    } else {
        cur.state.as_str()
    };
    Ok(serde_json::json!({
        "skill_id": id,
        "passed": passed,
        "mode": mode,
        "steps": total_steps,
        "passed_steps": passed_steps,
        "state": state,
        "eval_id": eval_id,
        "steps_detail": steps_json,
    }))
}

// ── curator 提案 ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
pub struct SkillProposalInput {
    #[serde(flatten)]
    pub skill: SkillInput,
    /// 非空 = 更新既有技能；空 = 新建。
    #[serde(default)]
    pub target_skill_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// 入队一条技能提案（幂等：同 target + 同 payload 的 pending 提案直接复用）。
pub fn propose_skill(
    conn: &mut Connection,
    ws: &str,
    input: &SkillProposalInput,
) -> Result<String> {
    let payload = serde_json::to_value(&input.skill)
        .map_err(|e| CogMemError::Invalid(format!("skill payload malformed: {e}")))?;
    let target_id = input.target_skill_id.clone().unwrap_or_default();
    if let Some(existing) = conn
        .query_row(
            "SELECT id FROM world_proposals
             WHERE workspace_id = ?1 AND proposal_kind = 'skill' AND status = 'pending'
               AND target_id = ?2 AND payload_json = ?3",
            params![ws, target_id, payload.to_string()],
            |r| r.get::<_, String>(0),
        )
        .ok()
    {
        return Ok(existing);
    }
    crate::ontology::proposal::insert_proposal(
        conn,
        ws,
        "skill",
        &target_id,
        &payload,
        input.reason.as_deref().unwrap_or(""),
        "host://curator",
        0.5,
    )
}

/// 批准技能提案：target_skill_id 非空 → 更新，否则创建。返回 (result, target_id)。
pub fn apply_skill_proposal(
    conn: &mut Connection,
    ws: &str,
    proposal_id: &str,
) -> Result<(Value, String)> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT proposal_kind, payload_json FROM world_proposals
             WHERE workspace_id = ?1 AND id = ?2",
            params![ws, proposal_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let (kind, payload) = row.ok_or_else(|| {
        CogMemError::NotFound(format!("proposal {proposal_id} not found"))
    })?;
    if kind != "skill" {
        return Err(CogMemError::Invalid(format!(
            "proposal {proposal_id} is kind '{kind}', not skill"
        )));
    }
    let input: SkillProposalInput = serde_json::from_str(&payload)
        .map_err(|e| CogMemError::Invalid(format!("skill proposal payload malformed: {e}")))?;
    let target = input.target_skill_id.clone().unwrap_or_default();
    if target.is_empty() {
        let id = create_skill(conn, ws, &input.skill)?;
        Ok((serde_json::json!({"skill_id": id, "created": true}), id))
    } else {
        update_skill(conn, ws, &target, &SkillPatch {
            name: Some(input.skill.name.clone()),
            trigger_description: Some(input.skill.trigger_description.clone()),
            skill_markdown: Some(input.skill.skill_markdown.clone()),
            recipe_kind: input.skill.recipe_kind.clone(),
            target_object_id: input.skill.target_object_id.clone(),
            target_action_id: input.skill.target_action_id.clone(),
            bound_deps: input.skill.bound_deps.clone(),
            steps_json: input.skill.steps_json.clone(),
        })?;
        Ok((serde_json::json!({"skill_id": target, "created": false}), target))
    }
}

/// E5（2026-12-14 用户拍板）：把 LLM 综合出的带意图程序写入技能正文。
/// 服务端睡眠周期后 pass 调用（fail-soft：无 LLM 或调用失败时保留确定性
/// markdown 兜底）；写路径经 Writer Actor。
pub fn apply_synthesis(
    conn: &Connection,
    workspace_id: &str,
    skill_id: &str,
    markdown: &str,
) -> Result<()> {
    let now = crate::store::actor::now_rfc3339();
    conn.execute(
        "UPDATE procedural_skills SET skill_markdown = ?3, updated_at = ?4
          WHERE id = ?1 AND workspace_id = ?2",
        params![skill_id, workspace_id, markdown, now],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c.execute(
            "INSERT INTO world_objects (id, workspace_id, system_id, name, display_name, primary_key, fields_json, updated_at)
             VALUES ('obj_order', 'ws', 'erp', 'order', '单据', 'id', '[]', 't')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO world_actions (id, workspace_id, object_id, action_name, risk_level, requires_confirmation, input_schema_json)
             VALUES ('act_submit', 'ws', 'obj_order', 'submit', 'low', 0, '{\"required\": [\"amount\"]}')",
            [],
        )
        .unwrap();
        c
    }

    fn input() -> SkillInput {
        SkillInput {
            name: "提交单据".into(),
            trigger_description: "提交紧急备件单".into(),
            skill_markdown: "# 提交单据\n\n- 检查金额\n".into(),
            recipe_kind: None,
            target_object_id: Some("obj_order".into()),
            target_action_id: Some("act_submit".into()),
            bound_deps: None,
            steps_json: None,
        }
    }

    #[test]
    fn create_stamps_dep_versions_and_dry_run_promotes() {
        let mut c = conn();
        let id = create_skill(&mut c, "ws", &input()).unwrap();
        let deps: String = c
            .query_row(
                "SELECT bound_deps_json FROM procedural_skills WHERE id = ?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(deps.contains("\"version\":1"), "deps must record version: {deps}");

        // 静态 Dry-run：依赖有效 + 触发非空 → 通过并晋升 verified
        let rep = dry_run(&mut c, "ws", &id).unwrap();
        assert_eq!(rep["passed"], true);
        assert_eq!(rep["mode"], "static");
        assert_eq!(rep["state"], "verified");
        let outcomes = list_outcomes(&c, "ws", &id).unwrap();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].eval_kind, "skill_dry_run");
    }

    #[test]
    fn dep_version_change_flips_verified_to_needs_reverify() {
        let mut c = conn();
        let id = create_skill(&mut c, "ws", &input()).unwrap();
        dry_run(&mut c, "ws", &id).unwrap();
        assert_eq!(
            c.query_row::<String, _, _>(
                "SELECT state FROM procedural_skills WHERE id = ?1",
                [&id],
                |r| r.get(0),
            ).unwrap(),
            "verified"
        );
        // 动作版本漂移 → 依赖失效 → 重验翻转
        c.execute(
            "UPDATE world_actions SET action_version = action_version + 1 WHERE id = 'act_submit'",
            [],
        )
        .unwrap();
        let flipped = revalidate(&mut c, "ws").unwrap();
        assert_eq!(flipped, vec![id.clone()]);
        let state: String = c
            .query_row(
                "SELECT state FROM procedural_skills WHERE id = ?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state, "needs_reverify");
        // 失效原因可见
        let detail = get_skill(&c, "ws", &id).unwrap().unwrap();
        assert!(detail.dep_status.iter().any(|d| !d.valid && d.reason.contains("版本漂移")));
    }

    #[test]
    fn missing_dep_rejected_at_create() {
        let mut c = conn();
        let mut bad = input();
        bad.target_action_id = Some("act_ghost".into());
        assert!(matches!(
            create_skill(&mut c, "ws", &bad),
            Err(CogMemError::Invalid(_))
        ));
    }

    #[test]
    fn outcome_recording_increments_and_tallies() {
        let mut c = conn();
        let id = create_skill(&mut c, "ws", &input()).unwrap();
        let rep = record_outcome(&mut c, "ws", &id, true, "一次通过").unwrap();
        assert_eq!(rep["success_count"], 1);
        record_outcome(&mut c, "ws", &id, false, "参数缺失").unwrap();
        let detail = get_skill(&c, "ws", &id).unwrap().unwrap();
        assert_eq!(detail.success_count, 1);
        assert_eq!(detail.failure_count, 1);
        assert_eq!(detail.outcomes.len(), 2);
    }

    #[test]
    fn propose_is_idempotent_and_apply_creates() {
        let mut c = conn();
        let inp = SkillProposalInput {
            skill: input(),
            target_skill_id: None,
            reason: Some("curator 候选".into()),
        };
        let p1 = propose_skill(&mut c, "ws", &inp).unwrap();
        let p2 = propose_skill(&mut c, "ws", &inp).unwrap();
        assert_eq!(p1, p2, "identical pending proposal must reuse");
        let (result, target) = apply_skill_proposal(&mut c, "ws", &p1).unwrap();
        assert_eq!(result["created"], true);
        let detail = get_skill(&c, "ws", &target).unwrap().unwrap();
        assert_eq!(detail.name, "提交单据");
    }
}