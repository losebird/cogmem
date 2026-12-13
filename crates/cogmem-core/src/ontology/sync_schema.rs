//! L1 本体自动同步（SPEC §3.2.1）：连接器 `describe` / OpenAPI / App Spec
//! 同步 `world_objects` / `world_links` / `world_actions`。
//!
//! 幂等语义：对象按 `(workspace_id, system_id, name)` upsert（id 稳定，
//! `schema_version` 递增）；links 按对象对+字段先删后插（origin='schema'）；
//! actions 按 `(object_id, action_name)` upsert（`action_version` 递增）。

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::{CogMemError, Result};

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn default_cardinality() -> String {
    "1:N".to_string()
}

fn default_true() -> bool {
    true
}

const RISK_LEVELS: &[&str] = &["low", "medium", "high", "critical"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldSchema {
    pub name: String,
    /// JSON 字段名保持 "type"（Rust 关键字规避）
    #[serde(default, rename = "type")]
    pub field_type: String,
    #[serde(default)]
    pub enum_values: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectSchema {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub primary_key: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub fields: Vec<FieldSchema>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkSchema {
    pub from_object: String,
    pub from_field: String,
    pub to_object: String,
    pub to_field: String,
    pub relation: String,
    #[serde(default = "default_cardinality")]
    pub cardinality: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionSchema {
    pub object: String,
    pub name: String,
    /// low | medium | high | critical
    pub risk_level: String,
    #[serde(default = "default_true")]
    pub requires_confirmation: bool,
    #[serde(default)]
    pub input_schema: serde_json::Value,
    #[serde(default)]
    pub rule_fields: Vec<String>,
    #[serde(default)]
    pub preconditions: Vec<serde_json::Value>,
    #[serde(default)]
    pub hateoas_hint: String,
}

/// 连接器一次 describe 的完整输入。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaSyncInput {
    pub system_id: String,
    #[serde(default)]
    pub account_fingerprint: String,
    pub objects: Vec<ObjectSchema>,
    #[serde(default)]
    pub links: Vec<LinkSchema>,
    #[serde(default)]
    pub actions: Vec<ActionSchema>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SyncReport {
    pub objects_created: i64,
    pub objects_updated: i64,
    pub links_upserted: i64,
    pub actions_upserted: i64,
    /// 跳过项（引用了不存在的对象名等），不阻断整体同步
    pub skipped: Vec<String>,
    /// 账号切换检测（PRD P0 L1「切换连接账号时自动刷新权限边界」）：
    /// 本次 account_fingerprint 非空且与该系统已存指纹不同。
    pub account_switched: bool,
    /// 切换时被拒绝的放宽（"action 名: 说明"）。受控刷新语义：
    /// 安全属性（risk_level / requires_confirmation）只升不降，
    /// 与「单调合并拒绝放宽」铁律同哲学。无切换时为空。
    pub relaxations_rejected: Vec<String>,
}

pub fn sync_schema(
    conn: &mut Connection,
    workspace_id: &str,
    input: &SchemaSyncInput,
) -> Result<SyncReport> {
    if input.system_id.is_empty() {
        return Err(CogMemError::Invalid("system_id is required".into()));
    }
    for act in &input.actions {
        if !RISK_LEVELS.contains(&act.risk_level.as_str()) {
            return Err(CogMemError::Invalid(format!(
                "invalid risk_level '{}' (expected low|medium|high|critical)",
                act.risk_level
            )));
        }
    }

    let mut report = SyncReport::default();
    let tx = conn.transaction()?;
    let now_s = now();

    // ── 账号切换检测（C22 受控刷新）──
    // 新旧指纹都非空才检测：空值 = 连接器未提供账号标识，维持原行为。
    // 描述性内容（对象/字段/关系/动作 schema）随新账号正常刷新；
    // 动作的安全属性在切换时只升不降（见下方 actions upsert）。
    let account_switched = !input.account_fingerprint.is_empty()
        && tx
            .query_row(
                "SELECT account_fingerprint FROM world_objects
                 WHERE workspace_id = ?1 AND system_id = ?2 AND account_fingerprint != ''
                 ORDER BY updated_at DESC LIMIT 1",
                params![workspace_id, input.system_id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .is_some_and(|stored| stored != input.account_fingerprint);
    report.account_switched = account_switched;

    // ── objects：按 (ws, system_id, name) upsert，id 跨同步稳定 ──
    for obj in &input.objects {
        if obj.name.is_empty() {
            report.skipped.push("object with empty name".into());
            continue;
        }
        let existing: Option<(String, i64)> = tx
            .query_row(
                "SELECT id, schema_version FROM world_objects
                 WHERE workspace_id = ?1 AND system_id = ?2 AND name = ?3",
                params![workspace_id, input.system_id, obj.name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let aliases = serde_json::to_string(&obj.aliases)?;
        let fields = serde_json::to_string(&obj.fields)?;
        match existing {
            Some((id, version)) => {
                tx.execute(
                    "UPDATE world_objects
                     SET display_name = ?1, aliases_json = ?2, primary_key = ?3,
                         fields_json = ?4, account_fingerprint = ?5,
                         schema_version = ?6, updated_at = ?7
                     WHERE id = ?8",
                    params![
                        obj.display_name,
                        aliases,
                        obj.primary_key,
                        fields,
                        input.account_fingerprint,
                        version + 1,
                        now_s,
                        id,
                    ],
                )?;
                report.objects_updated += 1;
            }
            None => {
                let id = format!("obj_{}", ulid::Ulid::new());
                tx.execute(
                    "INSERT INTO world_objects
                     (id, workspace_id, scope_tier, system_id, account_fingerprint,
                      name, display_name, aliases_json, primary_key, fields_json,
                      schema_version, updated_at)
                     VALUES (?1, ?2, 'workspace', ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10)",
                    params![
                        id,
                        workspace_id,
                        input.system_id,
                        input.account_fingerprint,
                        obj.name,
                        obj.display_name,
                        aliases,
                        obj.primary_key,
                        fields,
                        now_s,
                    ],
                )?;
                report.objects_created += 1;
            }
        }
    }

    // ── links：先删后插（origin='schema'），对象名解析失败则跳过 ──
    for link in &input.links {
        let resolve = |name: &str, tx: &Connection| -> Result<Option<String>> {
            Ok(tx.query_row(
                "SELECT id FROM world_objects
                 WHERE workspace_id = ?1 AND system_id = ?2 AND name = ?3",
                params![workspace_id, input.system_id, name],
                |r| r.get(0),
            )
            .ok())
        };
        let Some(from_id) = resolve(&link.from_object, &tx)? else {
            report
                .skipped
                .push(format!("link from_object '{}' not found", link.from_object));
            continue;
        };
        let Some(to_id) = resolve(&link.to_object, &tx)? else {
            report
                .skipped
                .push(format!("link to_object '{}' not found", link.to_object));
            continue;
        };
        tx.execute(
            "DELETE FROM world_links
             WHERE workspace_id = ?1 AND from_object_id = ?2 AND to_object_id = ?3
               AND from_field = ?4 AND to_field = ?5 AND origin = 'schema'",
            params![workspace_id, from_id, to_id, link.from_field, link.to_field],
        )?;
        tx.execute(
            "INSERT INTO world_links
             (id, workspace_id, from_object_id, to_object_id, relation, from_field, to_field, cardinality, origin, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'schema', 'active')",
            params![
                format!("lnk_{}", ulid::Ulid::new()),
                workspace_id,
                from_id,
                to_id,
                link.relation,
                link.from_field,
                link.to_field,
                link.cardinality,
            ],
        )?;
        report.links_upserted += 1;
    }

    // ── actions：按 (object_id, action_name) upsert ──
    for act in &input.actions {
        let obj_id: Option<String> = tx
            .query_row(
                "SELECT id FROM world_objects
                 WHERE workspace_id = ?1 AND system_id = ?2 AND name = ?3",
                params![workspace_id, input.system_id, act.object],
                |r| r.get(0),
            )
            .ok();
        let Some(obj_id) = obj_id else {
            report
                .skipped
                .push(format!("action object '{}' not found", act.object));
            continue;
        };
        let existing: Option<(String, i64, String, bool)> = tx
            .query_row(
                "SELECT id, action_version, risk_level, requires_confirmation FROM world_actions
                 WHERE workspace_id = ?1 AND object_id = ?2 AND action_name = ?3",
                params![workspace_id, obj_id, act.name],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get::<_, i64>(3)? != 0,
                    ))
                },
            )
            .ok();
        let input_schema = serde_json::to_string(&act.input_schema)?;
        let rule_fields = serde_json::to_string(&act.rule_fields)?;
        let preconditions = serde_json::to_string(&act.preconditions)?;
        match existing {
            Some((id, version, old_risk, old_confirm)) => {
                // 受控刷新（C22）：账号切换时安全属性只升不降——新账号更低
                // 就保留旧的更严值并记入拒绝明细；描述性字段照常刷新。
                // 非切换同步维持原行为（新值全量覆盖）。
                let (risk, confirm) = if account_switched {
                    let old_rank = RISK_LEVELS.iter().position(|r| *r == old_risk);
                    let new_rank = RISK_LEVELS.iter().position(|r| *r == act.risk_level);
                    let mut risk = act.risk_level.clone();
                    let mut confirm = act.requires_confirmation;
                    if let (Some(o), Some(n)) = (old_rank, new_rank) {
                        if n < o {
                            report.relaxations_rejected.push(format!(
                                "action '{}': risk_level {} -> {} 拒绝，保留 {}",
                                act.name, old_risk, act.risk_level, old_risk
                            ));
                            risk = old_risk;
                        }
                    }
                    if old_confirm && !confirm {
                        report.relaxations_rejected.push(format!(
                            "action '{}': requires_confirmation true -> false 拒绝，保留 true",
                            act.name
                        ));
                        confirm = true;
                    }
                    (risk, confirm)
                } else {
                    (act.risk_level.clone(), act.requires_confirmation)
                };
                tx.execute(
                    "UPDATE world_actions
                     SET risk_level = ?1, requires_confirmation = ?2, input_schema_json = ?3,
                         rule_fields_json = ?4, preconditions_json = ?5, hateoas_hint = ?6,
                         action_version = ?7
                     WHERE id = ?8",
                    params![
                        risk,
                        i64::from(confirm),
                        input_schema,
                        rule_fields,
                        preconditions,
                        act.hateoas_hint,
                        version + 1,
                        id,
                    ],
                )?;
            }
            None => {
                tx.execute(
                    "INSERT INTO world_actions
                     (id, workspace_id, object_id, action_name, risk_level, requires_confirmation,
                      input_schema_json, rule_fields_json, preconditions_json, hateoas_hint, action_version)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1)",
                    params![
                        format!("act_{}", ulid::Ulid::new()),
                        workspace_id,
                        obj_id,
                        act.name,
                        act.risk_level,
                        i64::from(act.requires_confirmation),
                        input_schema,
                        rule_fields,
                        preconditions,
                        act.hateoas_hint,
                    ],
                )?;
            }
        }
        report.actions_upserted += 1;
    }

    tx.commit()?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    fn sample_input() -> SchemaSyncInput {
        SchemaSyncInput {
            system_id: "crm".into(),
            account_fingerprint: String::new(),
            objects: vec![ObjectSchema {
                name: "customer".into(),
                display_name: "客户".into(),
                primary_key: "id".into(),
                aliases: vec!["客户".into(), "鹅厂".into()],
                fields: vec![FieldSchema {
                    name: "tax_id".into(),
                    field_type: "string".into(),
                    enum_values: vec![],
                }],
            }],
            links: vec![],
            actions: vec![ActionSchema {
                object: "customer".into(),
                name: "merge".into(),
                risk_level: "high".into(),
                requires_confirmation: true,
                input_schema: serde_json::json!({"required": ["tax_id"]}),
                rule_fields: vec!["tax_id".into()],
                preconditions: vec![],
                hateoas_hint: String::new(),
            }],
        }
    }

    #[test]
    fn sync_is_idempotent_with_stable_ids() {
        let mut c = conn();
        let r1 = sync_schema(&mut c, "ws", &sample_input()).unwrap();
        assert_eq!(r1.objects_created, 1);
        assert_eq!(r1.actions_upserted, 1);

        let id_before: String = c
            .query_row(
                "SELECT id FROM world_objects WHERE workspace_id='ws' AND name='customer'",
                [],
                |r| r.get(0),
            )
            .unwrap();

        let r2 = sync_schema(&mut c, "ws", &sample_input()).unwrap();
        assert_eq!(r2.objects_created, 0);
        assert_eq!(r2.objects_updated, 1);
        assert_eq!(r2.actions_upserted, 1);

        let (id_after, version): (String, i64) = c
            .query_row(
                "SELECT id, schema_version FROM world_objects WHERE workspace_id='ws' AND name='customer'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(id_before, id_after, "object id must be stable across syncs");
        assert_eq!(version, 2);

        let action_versions: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM world_actions WHERE workspace_id='ws'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(action_versions, 1, "no duplicate actions");
    }

    #[test]
    fn invalid_risk_level_rejected() {
        let mut c = conn();
        let mut input = sample_input();
        input.actions[0].risk_level = "catastrophic".into();
        assert!(sync_schema(&mut c, "ws", &input).is_err());
    }

    // ── C22 受控刷新：账号切换时安全属性只升不降 ──────────────────────

    /// 在 sample_input 基础上定制指纹与动作安全属性。
    fn input_for(fp: &str, risk: &str, confirm: bool) -> SchemaSyncInput {
        let mut input = sample_input();
        input.account_fingerprint = fp.into();
        input.actions[0].risk_level = risk.into();
        input.actions[0].requires_confirmation = confirm;
        input
    }

    fn action_state(c: &Connection) -> (String, i64, String) {
        c.query_row(
            "SELECT a.risk_level, a.requires_confirmation, o.display_name
             FROM world_actions a JOIN world_objects o ON o.id = a.object_id
             WHERE a.workspace_id = 'ws'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    }

    #[test]
    fn account_switch_never_relaxes_action_safety() {
        let mut c = conn();
        // 账号 A 建立 high + 需确认 的动作
        sync_schema(&mut c, "ws", &input_for("acct-A", "high", true)).unwrap();

        // 切换到账号 B，试图放宽：high -> low、确认 -> false，
        // 同时改描述性字段（应正常刷新）
        let mut b = input_for("acct-B", "low", false);
        b.objects[0].display_name = "客户（新账号视角）".into();
        let rep = sync_schema(&mut c, "ws", &b).unwrap();

        assert!(rep.account_switched, "fingerprint change must be detected");
        assert_eq!(
            rep.relaxations_rejected.len(),
            2,
            "both relaxations must be reported: {:?}",
            rep.relaxations_rejected
        );
        let (risk, confirm, display) = action_state(&c);
        assert_eq!(risk, "high", "risk_level 只升不降");
        assert_eq!(confirm, 1, "requires_confirmation 不得被静默关闭");
        assert_eq!(display, "客户（新账号视角）", "描述性内容照常刷新");
    }

    #[test]
    fn account_switch_can_raise_safety() {
        let mut c = conn();
        sync_schema(&mut c, "ws", &input_for("acct-A", "high", false)).unwrap();
        // 切换到账号 B 并收紧：high -> critical、确认补上——应被接受
        let rep = sync_schema(&mut c, "ws", &input_for("acct-B", "critical", true)).unwrap();
        assert!(rep.account_switched);
        assert!(rep.relaxations_rejected.is_empty());
        let (risk, confirm, _) = action_state(&c);
        assert_eq!(risk, "critical");
        assert_eq!(confirm, 1);
    }

    #[test]
    fn same_account_is_not_a_switch() {
        let mut c = conn();
        sync_schema(&mut c, "ws", &input_for("acct-A", "high", true)).unwrap();
        // 同账号重复同步：不触发保护，放宽照常生效（原行为）
        let rep = sync_schema(&mut c, "ws", &input_for("acct-A", "low", false)).unwrap();
        assert!(!rep.account_switched);
        assert!(rep.relaxations_rejected.is_empty());
        let (risk, confirm, _) = action_state(&c);
        assert_eq!(risk, "low");
        assert_eq!(confirm, 0);
    }

    #[test]
    fn empty_fingerprint_keeps_legacy_behavior() {
        let mut c = conn();
        sync_schema(&mut c, "ws", &input_for("acct-A", "high", true)).unwrap();
        // 连接器不提供账号标识（空指纹）：无法检测切换，维持原覆盖行为
        let rep = sync_schema(&mut c, "ws", &input_for("", "low", false)).unwrap();
        assert!(!rep.account_switched);
        let (risk, _, _) = action_state(&c);
        assert_eq!(risk, "low");
    }

    #[test]
    fn first_sync_never_switches() {
        let mut c = conn();
        // 首次同步（库里无该系统）：无旧指纹可比，不算切换
        let rep = sync_schema(&mut c, "ws", &input_for("acct-A", "high", true)).unwrap();
        assert!(!rep.account_switched);
    }
}