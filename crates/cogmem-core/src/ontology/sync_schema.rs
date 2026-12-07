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
        let existing: Option<(String, i64)> = tx
            .query_row(
                "SELECT id, action_version FROM world_actions
                 WHERE workspace_id = ?1 AND object_id = ?2 AND action_name = ?3",
                params![workspace_id, obj_id, act.name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let input_schema = serde_json::to_string(&act.input_schema)?;
        let rule_fields = serde_json::to_string(&act.rule_fields)?;
        let preconditions = serde_json::to_string(&act.preconditions)?;
        match existing {
            Some((id, version)) => {
                tx.execute(
                    "UPDATE world_actions
                     SET risk_level = ?1, requires_confirmation = ?2, input_schema_json = ?3,
                         rule_fields_json = ?4, preconditions_json = ?5, hateoas_hint = ?6,
                         action_version = ?7
                     WHERE id = ?8",
                    params![
                        act.risk_level,
                        i64::from(act.requires_confirmation),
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
}