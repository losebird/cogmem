//! 本体检视（`onto_inspect`，SPEC §4.2）：只读查询 world_* / entity_xref，
//! 供宿主 BusinessConnectors / Memory 面板展示。

use rusqlite::{Connection, params};
use serde::Deserialize;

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
        let actions: Vec<serde_json::Value>;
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
    let objects: Vec<serde_json::Value>;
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
    // 文档实体层统计（实体辅助检索/调色板可见）：锚定实体数、mentions/关系边数、
    // 锚定度 top5（入+出锚定边）
    let (anchored_entities, mentions, relations): (i64, i64, i64) = conn.query_row(
        "SELECT (SELECT COUNT(DISTINCT e.to_id) FROM cognitive_edges e
                 WHERE e.workspace_id = ?1 AND e.edge_family = 'ontology_anchor'
                   AND e.edge_kind = 'mentions'),
                (SELECT COUNT(*) FROM cognitive_edges
                 WHERE workspace_id = ?1 AND edge_family = 'ontology_anchor'
                   AND edge_kind = 'mentions'),
                (SELECT COUNT(*) FROM cognitive_edges
                 WHERE workspace_id = ?1 AND edge_family = 'ontology_anchor'
                   AND edge_kind <> 'mentions')",
        params![ws],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut ts = conn.prepare(
        "SELECT c.id, c.canonical_name, c.object_type,
                (SELECT COUNT(*) FROM cognitive_edges e
                  WHERE e.workspace_id = c.workspace_id AND e.edge_family = 'ontology_anchor'
                    AND (e.to_id = c.id OR e.from_id = c.id)) AS deg
         FROM canonical_entities c
         WHERE c.workspace_id = ?1
           AND (SELECT COUNT(*) FROM cognitive_edges e
                 WHERE e.workspace_id = c.workspace_id AND e.edge_family = 'ontology_anchor'
                   AND (e.to_id = c.id OR e.from_id = c.id)) > 0
         ORDER BY deg DESC, c.canonical_name LIMIT 5",
    )?;
    let top: Vec<serde_json::Value> = ts
        .query_map(params![ws], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, String>(0)?,
                "name": r.get::<_, String>(1)?,
                "type": r.get::<_, String>(2)?,
                "degree": r.get::<_, i64>(3)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(serde_json::json!({
        "objects": objects,
        "active_policies": active_policies,
        "pending_proposals": pending_proposals,
        "canonical_entities": canonical_entities,
        "doc_entities": {
            "anchored_entities": anchored_entities,
            "mentions": mentions,
            "relations": relations,
            "top": top,
        },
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 默认检视含 doc_entities 块：锚定实体数/mentions/关系边计数 + 锚定度 top。
    #[test]
    fn inspect_default_includes_doc_entities_block() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        for (id, ty, name) in [("e1", "人", "伍培境"), ("e2", "组织", "卷屋科技")] {
            c.execute(
                "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
                 VALUES (?1, 'ws', ?2, ?3, '[]', '{}', 't')",
                rusqlite::params![id, ty, name],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO semantic_units (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES ('u1', 'ws', 'context', '伍培境演讲', 'x', 'ingest://t.md#0', 'active', 't', 't', 't')",
            [],
        )
        .unwrap();
        for (id, f, t, k) in [
            ("ce1", "u1", "e1", "mentions"),
            ("ce2", "u1", "e2", "mentions"),
            ("ce3", "e1", "e2", "创立"),
        ] {
            c.execute(
                "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
                 VALUES (?1, 'ws', ?2, ?3, 'ontology_anchor', ?4, 't')",
                rusqlite::params![id, f, t, k],
            )
            .unwrap();
        }
        let v = inspect(
            &c,
            &InspectParams { workspace_id: "ws".into(), ..Default::default() },
        )
        .unwrap();
        let de = &v["doc_entities"];
        assert_eq!(de["anchored_entities"], 2, "{de}");
        assert_eq!(de["mentions"], 2, "{de}");
        assert_eq!(de["relations"], 1, "{de}");
        let top = de["top"].as_array().unwrap();
        assert_eq!(top.len(), 2, "{de}");
        // 度并列（各 2）按名排序：伍培境(U+4F0D) < 卷屋(U+5377)
        assert_eq!(top[0]["name"], "伍培境", "{top:?}");
        assert_eq!(top[0]["degree"], 2, "{top:?}");
    }
}
