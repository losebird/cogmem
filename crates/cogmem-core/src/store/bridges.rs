//! 跨工作区显式记忆桥接（SPEC §4.2 `GET/POST/DELETE /v1/bridges`、
//! `memory_bridges` 表）。
//!
//! 语义：`source` 工作区**只读**看到 `target` 工作区的记忆；
//! `scope_filter`：
//! - `beliefs_only`（默认）：仅语义信念（semantic），情景流水账（trace）不出区；
//! - `all`：语义 + 情景全量。
//!
//! 桥接命中一律带 `via_bridge = Some(target)` 归因（检索/ContextPack 透出），
//! 且信任档沿用来源工作区真相源标注（untrusted_corpus 不因桥接洗白）。
//! 写路径永不跨桥（单写者铁律按工作区不变）。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::{CogMemError, Result};
use crate::store::backup::{SearchHit, search_with_query_embedding};

pub const SCOPE_FILTERS: &[&str] = &["beliefs_only", "all"];

#[derive(Debug, Clone, Serialize)]
pub struct Bridge {
    pub id: String,
    pub source_workspace_id: String,
    pub target_workspace_id: String,
    pub scope_filter: String,
    pub created_at: String,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 列出 source 工作区的出向桥接。
pub fn list(conn: &Connection, workspace_id: &str) -> Result<Vec<Bridge>> {
    let mut stmt = conn.prepare(
        "SELECT id, source_workspace_id, target_workspace_id, scope_filter, created_at
         FROM memory_bridges WHERE source_workspace_id = ?1 ORDER BY created_at",
    )?;
    let rows = stmt
        .query_map(params![workspace_id], |r| {
            Ok(Bridge {
                id: r.get(0)?,
                source_workspace_id: r.get(1)?,
                target_workspace_id: r.get(2)?,
                scope_filter: r.get(3)?,
                created_at: r.get(4)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

/// 建立桥接（幂等：同 (source, target) 重复创建返回既有行）。
pub fn create(
    conn: &Connection,
    source: &str,
    target: &str,
    scope_filter: Option<&str>,
) -> Result<Bridge> {
    if source.is_empty() || target.is_empty() {
        return Err(CogMemError::Invalid(
            "source and target workspace_id are required".into(),
        ));
    }
    if source == target {
        return Err(CogMemError::Invalid(
            "a workspace cannot bridge to itself".into(),
        ));
    }
    let scope = scope_filter.unwrap_or("beliefs_only");
    if !SCOPE_FILTERS.contains(&scope) {
        return Err(CogMemError::Invalid(format!(
            "invalid scope_filter '{scope}' (expected beliefs_only|all)"
        )));
    }
    conn.execute(
        "INSERT OR IGNORE INTO memory_bridges
         (id, source_workspace_id, target_workspace_id, scope_filter, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            format!("br_{}", ulid::Ulid::new()),
            source,
            target,
            scope,
            now(),
        ],
    )?;
    conn.query_row(
        "SELECT id, source_workspace_id, target_workspace_id, scope_filter, created_at
         FROM memory_bridges WHERE source_workspace_id = ?1 AND target_workspace_id = ?2",
        params![source, target],
        |r| {
            Ok(Bridge {
                id: r.get(0)?,
                source_workspace_id: r.get(1)?,
                target_workspace_id: r.get(2)?,
                scope_filter: r.get(3)?,
                created_at: r.get(4)?,
            })
        },
    )
    .map_err(Into::into)
}

/// 删除桥接；返回是否删掉了行。
pub fn delete(conn: &Connection, source: &str, target: &str) -> Result<bool> {
    let changed = conn.execute(
        "DELETE FROM memory_bridges WHERE source_workspace_id = ?1 AND target_workspace_id = ?2",
        params![source, target],
    )?;
    Ok(changed > 0)
}

/// 桥接感知检索：自有命中在前（via_bridge=None），桥接命中按
/// scope_filter 过滤并打 `via_bridge` 归因标。总量截断到 limit。
/// `qvec`：查询向量（A2 API embeddings 档；None = 纯 BM25，行为不变）。
pub fn search_bridged(
    conn: &Connection,
    workspace_id: &str,
    query: &str,
    limit: Option<usize>,
    qvec: Option<&crate::embed::embedder::QueryEmbedding>,
) -> Result<Vec<SearchHit>> {
    let limit = limit.unwrap_or(20).min(100);
    let mut hits = search_with_query_embedding(conn, workspace_id, query, Some(limit), qvec)?;
    if hits.len() >= limit {
        return Ok(hits);
    }
    for bridge in list(conn, workspace_id)? {
        if hits.len() >= limit {
            break;
        }
        let mut bridged =
            search_with_query_embedding(conn, &bridge.target_workspace_id, query, Some(limit), qvec)?;
        if bridge.scope_filter == "beliefs_only" {
            bridged.retain(|h| h.kind == "semantic");
        }
        for mut h in bridged {
            h.via_bridge = Some(bridge.target_workspace_id.clone());
            hits.push(h);
            if hits.len() >= limit {
                break;
            }
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        crate::store::backup::ensure_search_table(&c).unwrap();
        c
    }

    fn seed(c: &Connection, ws: &str, id: &str, unit_type: &str, gist: &str) {
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state,
              created_at, updated_at, last_accessed_at)
             VALUES (?1, ?2, ?3, ?4, 'x', 'o', 'active', 't', 't', 't')",
            params![id, ws, unit_type, gist],
        )
        .unwrap();
        c.execute(
            "INSERT INTO search_fts (kind, ref_id, workspace_id, content)
             VALUES ('semantic', ?1, ?2, ?3)",
            params![id, ws, gist],
        )
        .unwrap();
    }

    fn seed_trace(c: &Connection, ws: &str, id: &str, content: &str) {
        c.execute(
            "INSERT INTO event_traces
             (id, stream_id, seq, workspace_id, event_type, actor, input_json, origin_uri, created_at)
             VALUES (?1, 's', 1, ?2, 'turn', 'a', '{}', 'o', 't')",
            params![id, ws],
        )
        .unwrap();
        c.execute(
            "INSERT INTO search_fts (kind, ref_id, workspace_id, content)
             VALUES ('trace', ?1, ?2, ?3)",
            params![id, ws, content],
        )
        .unwrap();
    }

    #[test]
    fn bridge_crud_and_idempotent_create() {
        let c = conn();
        let b = create(&c, "wsA", "wsB", None).unwrap();
        assert_eq!(b.scope_filter, "beliefs_only");
        // 幂等：重复创建返回既有行（同 id）
        let b2 = create(&c, "wsA", "wsB", Some("all")).unwrap();
        assert_eq!(b.id, b2.id);
        assert_eq!(b2.scope_filter, "beliefs_only", "重复创建不改 scope");
        assert_eq!(list(&c, "wsA").unwrap().len(), 1);
        // 自桥/非法 scope 拒绝
        assert!(create(&c, "wsA", "wsA", None).is_err());
        assert!(create(&c, "wsA", "wsC", Some("everything")).is_err());
        assert!(delete(&c, "wsA", "wsB").unwrap());
        assert!(!delete(&c, "wsA", "wsB").unwrap());
    }

    #[test]
    fn bridged_search_respects_scope_and_attributes() {
        let mut c = conn();
        seed(&c, "wsB", "su_b1", "learning", "跨区 桥接 知识");
        seed_trace(&c, "wsB", "evt_b1", "跨区 桥接 流水账");
        seed(&c, "wsA", "su_a1", "fact", "自有 知识");

        // 无桥：只看到自有
        let hits = search_bridged(&c, "wsA", "跨区", None, None).unwrap();
        assert!(hits.is_empty());

        create(&c, "wsA", "wsB", Some("beliefs_only")).unwrap();
        let hits = search_bridged(&c, "wsA", "跨区", None, None).unwrap();
        assert_eq!(hits.len(), 1, "beliefs_only 不得带出 trace");
        assert_eq!(hits[0].via_bridge.as_deref(), Some("wsB"));
        assert_eq!(hits[0].kind, "semantic");

        // all：trace 也过桥
        delete(&c, "wsA", "wsB").unwrap();
        create(&c, "wsA", "wsB", Some("all")).unwrap();
        let hits = search_bridged(&c, "wsA", "跨区", None, None).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|h| h.via_bridge.as_deref() == Some("wsB")));

        // 自有命中不带桥标、排前
        let hits = search_bridged(&c, "wsA", "自有", None, None).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].via_bridge, None);
    }
}