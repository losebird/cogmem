//! 因果血缘切片（SPEC §3.4：仅沿 `lineage` 边做运行时污点/依赖切片；
//! 表格数据定量因果另接可选 DoWhy 工具，不在底座内）。
//!
//! 从一条事件出发给出完整切片：
//! - **上游**：沿 `event_traces.causal_parents_json` 传递闭包回溯
//!   （多步污点注入轨迹 = 每个事件引用其父事件）；
//! - **下游**：切片内事件的 `lineage` 边派生记忆（semantic_units），
//!   以及由派生记忆 `crystallized_from` 的知识结晶（两级血缘，
//!   与 redact 级联擦除同口径）。
//!
//! 确定性、只读、无 LLM；visited 集防环。

use std::collections::{BTreeSet, HashSet};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::{CogMemError, Result};

#[derive(Debug, Clone, Serialize)]
pub struct CausalEvent {
    pub id: String,
    pub seq: i64,
    pub stream_id: String,
    pub event_type: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DerivedMemory {
    pub id: String,
    pub unit_type: String,
    pub gist: String,
    /// 经由哪条事件（lineage from_id）派生
    pub via_event_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CausalSlice {
    pub root_event_id: String,
    /// 上游因果闭包（含 root，按 seq 升序）
    pub events: Vec<CausalEvent>,
    /// 下游派生记忆（semantic + crystal）
    pub derived: Vec<DerivedMemory>,
}

/// 从 `event_id` 提取完整因果切片。事件不存在 → NotFound。
pub fn slice(conn: &Connection, workspace_id: &str, event_id: &str) -> Result<CausalSlice> {
    // ── 上游：causal_parents 传递闭包（BFS + visited 防环） ──
    let mut events: Vec<CausalEvent> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: Vec<String> = vec![event_id.to_string()];
    while let Some(id) = queue.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        let row: Option<(i64, String, String, String)> = conn
            .query_row(
                "SELECT seq, stream_id, event_type, created_at FROM event_traces
                 WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id, id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok();
        let Some((seq, stream_id, event_type, created_at)) = row else {
            continue; // 悬空父引用（如已级联擦除）：跳过不报错
        };
        let parents: Vec<String> = conn
            .query_row(
                "SELECT causal_parents_json FROM event_traces WHERE id = ?1",
                [&id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        events.push(CausalEvent {
            id: id.clone(),
            seq,
            stream_id,
            event_type,
            created_at,
        });
        queue.extend(parents);
    }
    if events.is_empty() {
        return Err(CogMemError::NotFound(format!(
            "event {event_id} not found in workspace {workspace_id}"
        )));
    }
    events.sort_by_key(|e| e.seq);

    // ── 下游：lineage 派生记忆 + crystallized_from 结晶（两级） ──
    let mut derived: Vec<DerivedMemory> = Vec::new();
    let mut seen_units: BTreeSet<String> = BTreeSet::new();
    let ids: Vec<&str> = events.iter().map(|e| e.id.as_str()).collect();
    if !ids.is_empty() {
        // 一级：trace --lineage--> unit
        let mut stmt = conn.prepare(
            "SELECT e.from_id, s.id, s.unit_type, s.gist FROM cognitive_edges e
             JOIN semantic_units s ON s.id = e.to_id AND s.workspace_id = e.workspace_id
             WHERE e.workspace_id = ?1 AND e.edge_family = 'lineage'
               AND e.from_id IN (SELECT value FROM json_each(?2))",
        )?;
        let params_json = serde_json::to_string(&ids)?;
        let units: Vec<(String, String, String, String)> = stmt
            .query_map(params![workspace_id, params_json], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .filter_map(|r| r.ok())
            .collect();
        for (via, id, unit_type, gist) in &units {
            if seen_units.insert(id.clone()) {
                derived.push(DerivedMemory {
                    id: id.clone(),
                    unit_type: unit_type.clone(),
                    gist: gist.clone(),
                    via_event_id: via.clone(),
                });
            }
        }
        // 二级：unit --crystallized_from--> crystal
        if !units.is_empty() {
            let unit_ids: Vec<&str> = units.iter().map(|u| u.1.as_str()).collect();
            let ujson = serde_json::to_string(&unit_ids)?;
            let mut cstmt = conn.prepare(
                "SELECT e.from_id, s.id, s.unit_type, s.gist FROM cognitive_edges e
                 JOIN semantic_units s ON s.id = e.to_id AND s.workspace_id = e.workspace_id
                 WHERE e.workspace_id = ?1 AND e.edge_family = 'crystal'
                   AND e.from_id IN (SELECT value FROM json_each(?2))",
            )?;
            let crystals: Vec<(String, String, String, String)> = cstmt
                .query_map(params![workspace_id, ujson], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .filter_map(|r| r.ok())
                .collect();
            for (via, id, unit_type, gist) in crystals {
                if seen_units.insert(id.clone()) {
                    derived.push(DerivedMemory {
                        id,
                        unit_type,
                        gist,
                        via_event_id: via,
                    });
                }
            }
        }
    }

    Ok(CausalSlice {
        root_event_id: event_id.to_string(),
        events,
        derived,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    fn seed_event(c: &Connection, id: &str, seq: i64, parents: serde_json::Value) {
        c.execute(
            "INSERT INTO event_traces
             (id, stream_id, seq, workspace_id, event_type, actor, input_json,
              causal_parents_json, origin_uri, created_at)
             VALUES (?1, 'st', ?2, 'ws', 'tool_call', 'agent', '{}', ?3, 'o', 't')",
            params![id, seq, parents.to_string()],
        )
        .unwrap();
    }

    #[test]
    fn multi_step_causal_chain_and_derived_slice() {
        let c = conn();
        // 三步污点注入链：e1 → e2 → e3
        seed_event(&c, "e1", 1, serde_json::json!([]));
        seed_event(&c, "e2", 2, serde_json::json!(["e1"]));
        seed_event(&c, "e3", 3, serde_json::json!(["e2"]));
        // e2 派生一条语义记忆（lineage），该记忆再结晶（crystal 边）
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state,
              created_at, updated_at, last_accessed_at)
             VALUES ('su_d1', 'ws', 'learning', '派生记忆', 'x', 'o', 'active', 't', 't', 't')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES ('ce1', 'ws', 'e2', 'su_d1', 'lineage', 'confirms', 't')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state,
              created_at, updated_at, last_accessed_at)
             VALUES ('su_cr', 'ws', 'crystal', '结晶', 'x', 'crystal://auto', 'active', 't', 't', 't')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES ('ce2', 'ws', 'su_d1', 'su_cr', 'crystal', 'crystallized_from', 't')",
            [],
        )
        .unwrap();

        let s = slice(&c, "ws", "e3").unwrap();
        // 上游闭包精确定位：e1,e2,e3 全在（多步污点注入轨迹）
        let ids: Vec<&str> = s.events.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["e1", "e2", "e3"]);
        // 下游两级派生：记忆 + 结晶
        let d: Vec<&str> = s.derived.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(d, vec!["su_d1", "su_cr"]);
    }

    #[test]
    fn cycles_and_dangling_parents_are_safe() {
        let c = conn();
        seed_event(&c, "a", 1, serde_json::json!(["b"]));
        seed_event(&c, "b", 2, serde_json::json!(["a", "ghost"])); // 环 + 悬空引用
        let s = slice(&c, "ws", "a").unwrap();
        assert_eq!(s.events.len(), 2);
        assert!(slice(&c, "ws", "missing").is_err());
    }
}