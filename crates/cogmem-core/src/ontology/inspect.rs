//! 本体检视（`onto_inspect`，SPEC §4.2）：只读查询 world_* / entity_xref，
//! 供宿主 BusinessConnectors / Memory 面板展示。

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::Result;

use super::entity_resolver;

#[derive(Debug, Clone, Deserialize, Default)]
pub struct InspectParams {
    pub workspace_id: String,
    #[serde(default)]
    pub system_id: Option<String>,
    #[serde(default)]
    pub object_id: Option<String>,
    #[serde(default)]
    pub entity_id: Option<String>,
}

pub fn inspect(conn: &Connection, p: &InspectParams) -> Result<serde_json::Value> {
    let ws = &p.workspace_id;

    // 实体检视：entity + 全部 xref
    if let Some(eid) = &p.entity_id {
        let entity: Option<(String, String, String)> = conn
            .query_row(
                "SELECT id, object_type, canonical_name FROM canonical_entities
                 WHERE workspace_id = ?1 AND id = ?2",
                params![ws, eid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();
        return Ok(serde_json::json!({
            "entity": entity,
            "xrefs": entity_resolver::xrefs_for_entity(conn, ws, eid)?,
        }));
    }

    // 对象检视：对象 + 动作
    if let Some(oid) = &p.object_id {
        let obj: Option<serde_json::Value> = conn
            .query_row(
                "SELECT id, system_id, name, display_name, primary_key, fields_json, schema_version
                 FROM world_objects WHERE workspace_id = ?1 AND id = ?2",
                params![ws, oid],
                |r| {
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "system_id": r.get::<_, String>(1)?,
                        "name": r.get::<_, String>(2)?,
                        "display_name": r.get::<_, String>(3)?,
                        "primary_key": r.get::<_, String>(4)?,
                        "fields": serde_json::from_str::<serde_json::Value>(
                            &r.get::<_, String>(5)?
                        ).unwrap_or_default(),
                        "schema_version": r.get::<_, i64>(6)?,
                    }))
                },
            )
            .ok();
        let mut actions = Vec::new();
        {
            let mut s = conn.prepare(
                "SELECT id, action_name, risk_level, requires_confirmation FROM world_actions
                 WHERE workspace_id = ?1 AND object_id = ?2 ORDER BY action_name",
            )?;
            let rows = s.query_map(params![ws, oid], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, String>(0)?,
                    "name": r.get::<_, String>(1)?,
                    "risk_level": r.get::<_, String>(2)?,
                    "requires_confirmation": r.get::<_, i64>(3)? != 0,
                }))
            })?;
            actions = rows.filter_map(|r| r.ok()).collect();
        }
        return Ok(serde_json::json!({ "object": obj, "actions": actions }));
    }

    // 系统级 / 全量摘要
    let mut objects = Vec::new();
    {
        let (sql, use_sys) = match &p.system_id {
            Some(_) => (
                "SELECT id, system_id, name, display_name FROM world_objects
                 WHERE workspace_id = ?1 AND system_id = ?2 ORDER BY name",
                true,
            ),
            None => (
                "SELECT id, system_id, name, display_name FROM world_objects
                 WHERE workspace_id = ?1 ORDER BY system_id, name",
                false,
            ),
        };
        let mut s = conn.prepare(sql)?;
        if use_sys {
            let rows = s.query_map(params![ws, p.system_id.as_deref().unwrap_or("")], object_row)?;
            objects = rows.filter_map(|r| r.ok()).collect();
        } else {
            let rows = s.query_map(params![ws], object_row)?;
            objects = rows.filter_map(|r| r.ok()).collect();
        }
    }
    let active_policies: i64 = conn.query_row(
        "SELECT COUNT(*) FROM world_policies WHERE workspace_id = ?1 AND lifecycle_state = 'active'",
        params![ws],
        |r| r.get(0),
    )?;
    let pending_proposals: i64 = conn.query_row(
        "SELECT COUNT(*) FROM world_proposals WHERE workspace_id = ?1 AND status = 'pending'",
        params![ws],
        |r| r.get(0),
    )?;
    let canonical_entities: i64 = conn.query_row(
        "SELECT COUNT(*) FROM canonical_entities WHERE workspace_id = ?1",
        params![ws],
        |r| r.get(0),
    )?;
    Ok(serde_json::json!({
        "objects": objects,
        "active_policies": active_policies,
        "pending_proposals": pending_proposals,
        "canonical_entities": canonical_entities,
    }))
}

fn object_row(r: &rusqlite::Row) -> rusqlite::Result<serde_json::Value> {
    Ok(serde_json::json!({
        "id": r.get::<_, String>(0)?,
        "system_id": r.get::<_, String>(1)?,
        "name": r.get::<_, String>(2)?,
        "display_name": r.get::<_, String>(3)?,
    }))
}
