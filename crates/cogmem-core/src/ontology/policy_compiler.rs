//! 单调严格规则合并（SPEC §0.2 铁律 5、§3.2.3）。
//!
//! - 入库前 `rule_expr_json` 必须通过 `datalogic-rs` `compile_checked()`
//!   静态校验（恶意/未知操作符/深度炸弹一律拒绝），**严禁任何脚本 eval**；
//! - 三级作用域 `Company > Workspace > Personal`：下级只能追加限制（更严），
//!   **绝不能放宽或覆盖上级 Company 红线**——检测到放宽意图直接标红拒绝；
//! - 求值裁决优先级 `DENY > REQUIRE_CONFIRM > WARN`（见 policy_eval）。

use std::sync::OnceLock;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::{CogMemError, Result};

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 共享规则引擎（datalogic-rs 线程安全；Engine::new 默认关闭 templating，
/// 未知操作符即 Error 诊断 → compile_checked 拒绝）。
pub fn rule_engine() -> &'static datalogic_rs::Engine {
    static ENGINE: OnceLock<datalogic_rs::Engine> = OnceLock::new();
    ENGINE.get_or_init(datalogic_rs::Engine::new)
}

const SCOPE_TIERS: &[&str] = &["company", "workspace", "personal"];
const EFFECTS: &[&str] = &["deny", "require", "warn"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyInput {
    /// company | workspace | personal
    pub scope_tier: String,
    /// deny | require | warn
    pub effect: String,
    pub title: String,
    pub rule_text: String,
    /// JSONLogic 表达式；入库前强制 compile_checked
    #[serde(default)]
    pub rule_expr_json: Option<serde_json::Value>,
    #[serde(default)]
    pub target_object_id: Option<String>,
    #[serde(default)]
    pub target_action_id: Option<String>,
    #[serde(default)]
    pub doc_uri: String,
    #[serde(default)]
    pub effective_from: Option<String>,
    #[serde(default)]
    pub effective_to: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoredPolicy {
    pub id: String,
    pub policy_version: i64,
    pub lifecycle_state: String,
}

/// compile_checked 静态校验：语法错误、未知操作符、超深嵌套等 Error 级
/// 诊断一律拒绝（warnings 放行）。
pub fn validate_rule_expr(expr: &Option<serde_json::Value>) -> Result<()> {
    let Some(e) = expr else { return Ok(()) };
    let s = serde_json::to_string(e)?;
    rule_engine()
        .compile_checked(&s)
        .map_err(|cerr| {
            CogMemError::Invalid(format!(
                "rule_expr_json rejected by compileChecked: {cerr}"
            ))
        })?;
    Ok(())
}

/// 单调严格性门禁：存在**明确目标**的 Company 级 active deny 红线时，
/// 下级（workspace/personal）覆盖同目标域的 require/warn 提案一律拒绝
/// （只能追加 deny = 更严）。
///
/// 全通配红线（object/action 均 NULL）不参与编译期门禁：其约束由运行时
/// 裁决保证（deny > require > warn 恒压过下级），编译期拦截全通配会误伤
/// 无关的个人偏好类策略。
fn company_deny_blocking(conn: &Connection, workspace_id: &str, input: &PolicyInput) -> Result<bool> {
    if input.scope_tier == "company" || input.effect == "deny" {
        return Ok(false); // company 自身或追加 deny（更严）不受门禁
    }
    let mut stmt = conn.prepare(
        "SELECT target_object_id, target_action_id FROM world_policies
         WHERE workspace_id = ?1 AND scope_tier = 'company'
           AND effect = 'deny' AND lifecycle_state = 'active'",
    )?;
    let denies = stmt
        .query_map(params![workspace_id], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    for (d_obj, d_act) in denies {
        // 全通配红线跳过（运行时裁决兜底）
        if d_obj.is_none() && d_act.is_none() {
            continue;
        }
        // 明确目标维度的重叠判定：红线目标 Some(d) 与输入目标（None=更宽泛或 Some 相等）重叠
        let obj_overlap = match (&d_obj, &input.target_object_id) {
            (None, _) => true,                // 红线对象维通配 → 该维重叠
            (Some(d), Some(i)) => d == i,     // 双方明确 → 相等才重叠
            (Some(_), None) => true,          // 下级更宽泛 → 覆盖红线目标域
        };
        let act_overlap = match (&d_act, &input.target_action_id) {
            (None, _) => true,
            (Some(d), Some(i)) => d == i,
            (Some(_), None) => true,
        };
        if obj_overlap && act_overlap {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 校验 + 单调门禁 + 落库（lifecycle='active'，admin 路径）。
pub fn compile_and_store(
    conn: &mut Connection,
    workspace_id: &str,
    input: &PolicyInput,
) -> Result<StoredPolicy> {
    if !SCOPE_TIERS.contains(&input.scope_tier.as_str()) {
        return Err(CogMemError::Invalid(format!(
            "invalid scope_tier '{}' (expected company|workspace|personal)",
            input.scope_tier
        )));
    }
    if !EFFECTS.contains(&input.effect.as_str()) {
        return Err(CogMemError::Invalid(format!(
            "invalid effect '{}' (expected deny|require|warn)",
            input.effect
        )));
    }
    // 铁律 5：入库前静态校验，严禁 eval
    validate_rule_expr(&input.rule_expr_json)?;
    // 铁律 5：单调严格合并——下级不得放宽 Company 红线
    if company_deny_blocking(conn, workspace_id, input)? {
        return Err(CogMemError::Forbidden(
            "monotonic restrictiveness violation: lower tier cannot relax or shadow a Company-level deny red line (only additional deny allowed)".into(),
        ));
    }

    let id = format!("pol_{}", ulid::Ulid::new());
    let expr_str = input
        .rule_expr_json
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    conn.execute(
        "INSERT INTO world_policies
         (id, workspace_id, scope_tier, effect, title, rule_text, rule_expr_json,
          target_object_id, target_action_id, doc_uri, effective_from, effective_to,
          policy_version, lifecycle_state, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 1, 'active', ?13)",
        params![
            id,
            workspace_id,
            input.scope_tier,
            input.effect,
            input.title,
            input.rule_text,
            expr_str,
            input.target_object_id,
            input.target_action_id,
            input.doc_uri,
            input.effective_from,
            input.effective_to,
            now(),
        ],
    )?;
    Ok(StoredPolicy {
        id,
        policy_version: 1,
        lifecycle_state: "active".into(),
    })
}

/// agent 路径（`onto_propose`）：只进待审队列（world_proposals kind='policy'），
/// 不直接生效；恶意表达式同样在提案阶段就被 compile_checked 拒绝。
pub fn propose_policy(
    conn: &mut Connection,
    workspace_id: &str,
    input: &PolicyInput,
    reason: &str,
) -> Result<String> {
    if !SCOPE_TIERS.contains(&input.scope_tier.as_str()) || !EFFECTS.contains(&input.effect.as_str()) {
        return Err(CogMemError::Invalid("invalid scope_tier or effect".into()));
    }
    validate_rule_expr(&input.rule_expr_json)?;
    let id = format!("prop_{}", ulid::Ulid::new());
    let payload = serde_json::to_string(input)?;
    conn.execute(
        "INSERT INTO world_proposals
         (id, workspace_id, proposal_kind, target_id, payload_json, reason, origin_uri, confidence, status, created_at, updated_at)
         VALUES (?1, ?2, 'policy', '', ?3, ?4, 'ontology://policy-proposer', 0.5, 'pending', ?5, ?5)",
        params![id, workspace_id, payload, reason, now()],
    )?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    fn company_deny_red_line() -> PolicyInput {
        PolicyInput {
            scope_tier: "company".into(),
            effect: "deny".into(),
            title: "禁止跳过特批过审".into(),
            rule_text: "金额超过 5 万且缺特批单号时禁止过审".into(),
            // 注意：非 templating 模式下多键对象非法，复合条件必须显式 and
            rule_expr_json: Some(serde_json::json!({
                "and": [
                    {">": [{"var": "amount"}, 50000]},
                    {"==": [{"var": "special_approval_no"}, null]}
                ]
            })),
            target_object_id: Some("obj_order".into()),
            target_action_id: Some("act_approve".into()),
            doc_uri: "doc://采购制度#第12条".into(),
            effective_from: None,
            effective_to: None,
        }
    }

    #[test]
    fn malicious_expressions_rejected() {
        let mut c = conn();
        // 未知操作符
        let mut bad = company_deny_red_line();
        bad.rule_expr_json = Some(serde_json::json!({"rm_rf_eval": [{"var": "x"}]}));
        assert!(validate_rule_expr(&bad.rule_expr_json).is_err());
        assert!(compile_and_store(&mut c, "ws", &bad).is_err());

        // 非法 JSON 结构（操作符参数类型错误）
        let mut bad2 = company_deny_red_line();
        bad2.rule_expr_json = Some(serde_json::json!({"==": 42}));
        assert!(validate_rule_expr(&bad2.rule_expr_json).is_err());

        // 深度炸弹（MAX_COMPILE_DEPTH = 256；300 层超限但避免栈溢出）
        let mut deep = serde_json::json!({"var": "x"});
        for _ in 0..300 {
            deep = serde_json::json!({"and": [deep, true]});
        }
        let mut bad3 = company_deny_red_line();
        bad3.rule_expr_json = Some(deep);
        assert!(validate_rule_expr(&bad3.rule_expr_json).is_err());
    }

    #[test]
    fn valid_expression_accepted_and_stored() {
        let mut c = conn();
        let stored = compile_and_store(&mut c, "ws", &company_deny_red_line()).unwrap();
        assert_eq!(stored.lifecycle_state, "active");
        let n: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM world_policies WHERE id = ?1",
                [&stored.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn lower_tier_cannot_relax_company_deny() {
        let mut c = conn();
        compile_and_store(&mut c, "ws", &company_deny_red_line()).unwrap();

        // workspace 级 require（试图放宽：把红线变成"需确认"）→ 拒绝
        let mut relax = company_deny_red_line();
        relax.scope_tier = "workspace".into();
        relax.effect = "require".into();
        relax.title = "过审需确认即可".into();
        let err = compile_and_store(&mut c, "ws", &relax).unwrap_err();
        assert!(
            matches!(err, CogMemError::Forbidden(_)),
            "expected Forbidden, got {err:?}"
        );

        // workspace 级 warn → 同样拒绝
        let mut weaken = relax.clone();
        weaken.effect = "warn".into();
        assert!(compile_and_store(&mut c, "ws", &weaken).is_err());

        // workspace 级追加 deny（更严）→ 放行
        let mut tighten = company_deny_red_line();
        tighten.scope_tier = "workspace".into();
        tighten.effect = "deny".into();
        tighten.title = "本工作区同样禁止".into();
        assert!(compile_and_store(&mut c, "ws", &tighten).is_ok());

        // 不同目标（不受该红线覆盖）的 workspace require → 放行
        let mut other = company_deny_red_line();
        other.scope_tier = "workspace".into();
        other.effect = "require".into();
        other.target_object_id = Some("obj_other".into());
        other.target_action_id = Some("act_other".into());
        assert!(compile_and_store(&mut c, "ws", &other).is_ok());
    }

    #[test]
    fn propose_policy_goes_to_pending_queue() {
        let mut c = conn();
        let mut p = company_deny_red_line();
        p.scope_tier = "workspace".into();
        p.effect = "require".into();
        let pid = propose_policy(&mut c, "ws", &p, "agent 提案").unwrap();
        let (kind, status): (String, String) = c
            .query_row(
                "SELECT proposal_kind, status FROM world_proposals WHERE id = ?1",
                [&pid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(kind, "policy");
        assert_eq!(status, "pending");
    }
}