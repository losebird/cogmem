//! 索引重建与 BM25 检索降级（SPEC §0.2 铁律 1/8、§3.1.2、§7 KPI「删除索引后重建恢复率 100%」）。
//!
//! FTS5 虚拟表 `search_fts` 是纯投影：真相源永远是 `event_traces` / `semantic_units`。
//! 删除或损坏后 `rebuild()` 可从真相源 100% 重建；Zero-LLM/无向量模型时
//! BM25（FTS5 `bm25()`）即检索降级路径。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;

#[derive(Debug, Clone, Serialize)]
pub struct RebuildReport {
    pub semantic_units: i64,
    pub traces: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub kind: &'static str, // "semantic" | "trace"
    pub ref_id: String,
    pub workspace_id: String,
    pub snippet: String,
    pub rank: f64,
    /// 语义记忆的真实信任档（ingest 语料 = untrusted_corpus；
    /// trace 与自有记忆 = verified_memory）。防指令注入的透出面。
    pub trust_tier: String,
    /// 经 memory_bridges 跨区桥接命中的来源工作区（自有命中为 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_bridge: Option<String>,
}

const FTS_DDL: &str = "
CREATE VIRTUAL TABLE IF NOT EXISTS search_fts USING fts5(
  kind UNINDEXED,
  ref_id UNINDEXED,
  workspace_id UNINDEXED,
  content,
  tokenize = 'unicode61 remove_diacritics 2'
);
";

/// 仅保证 search_fts 表存在（不重建数据）。Engine::open 同步调用，
/// 消除"open 返回后立即读检索"与 actor 异步版本守卫重建之间的竞态窗口
/// （窗口期内读到空索引而非 no-such-table 500）。
pub fn ensure_search_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(FTS_DDL)?;
    Ok(())
}

/// 从真相源全量重建 FTS 投影（幂等：先 DROP 再 INSERT）。
pub fn rebuild(conn: &Connection) -> Result<RebuildReport> {
    conn.execute_batch("DROP TABLE IF EXISTS search_fts;")?;
    conn.execute_batch(FTS_DDL)?;

    let semantic = conn.execute(
        "INSERT INTO search_fts (kind, ref_id, workspace_id, content)
         SELECT 'semantic', id, workspace_id,
                gist || ' ' || delta || ' ' || labels_json
         FROM semantic_units
         WHERE lifecycle_state IN ('active', 'draft') AND muted = 0",
        [],
    )?;

    let traces = conn.execute(
        "INSERT INTO search_fts (kind, ref_id, workspace_id, content)
         SELECT 'trace', id, workspace_id,
                substr(
                  coalesce(nullif(actual_outcome, ''), nullif(expected_outcome, ''), input_json),
                  1, 2048
                )
         FROM event_traces
         WHERE event_type != 'tombstone'",
        [],
    )?;

    Ok(RebuildReport {
        semantic_units: semantic as i64,
        traces: traces as i64,
    })
}

/// BM25 检索（FTS5 内置排名；无模型降级路径）。
pub fn search(
    conn: &Connection,
    workspace_id: &str,
    query: &str,
    limit: Option<usize>,
) -> Result<Vec<SearchHit>> {
    if query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let limit = limit.unwrap_or(20).min(100);
    // FTS5 MATCH 需要安全转义：仅允许词元字符，双引号包裹各词
    let safe_query: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\""))
        .collect();
    if safe_query.is_empty() {
        return Ok(Vec::new());
    }
    let match_expr = safe_query.join(" AND ");

    let mut stmt = conn.prepare(
        "SELECT kind, ref_id, workspace_id,
                snippet(search_fts, 3, '[', ']', '…', 16) AS snip,
                bm25(search_fts, 0.1, 0.1, 0.1, 1.0) AS rank,
                CASE WHEN kind = 'semantic'
                     THEN COALESCE((SELECT s.trust_tier FROM semantic_units s
                                     WHERE s.id = search_fts.ref_id
                                       AND s.workspace_id = search_fts.workspace_id),
                                   'verified_memory')
                     ELSE 'verified_memory' END
         FROM search_fts
         WHERE search_fts MATCH ?1 AND workspace_id = ?2
         ORDER BY rank
         LIMIT ?3",
    )?;
    let hits = stmt
        .query_map(params![match_expr, workspace_id, limit as i64], |r| {
            Ok(SearchHit {
                kind: if r.get::<_, String>(0)? == "semantic" {
                    "semantic"
                } else {
                    "trace"
                },
                ref_id: r.get(1)?,
                workspace_id: r.get(2)?,
                snippet: r.get(3)?,
                rank: r.get(4)?,
                trust_tier: r.get(5)?,
                via_bridge: None,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebuild_is_idempotent_and_recovers() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(FTS_DDL).unwrap();

        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
             VALUES ('su_1', 'ws', 'fact', '鹅厂 紧急备件单 特批 流程', 'x', 'test', 't', 't', 't')",
            [],
        )
        .unwrap();

        let rep = rebuild(&conn).unwrap();
        assert_eq!(rep.semantic_units, 1);

        // 模拟索引损坏/删除后重建
        conn.execute_batch("DROP TABLE search_fts;").unwrap();
        let rep2 = rebuild(&conn).unwrap();
        assert_eq!(rep2.semantic_units, 1);

        // 注意：FTS5 unicode61 不做 CJK 分词，"紧急备件单" 是单一词元；
        // 中文检索质量优化（分词/embedding 重排）属 Phase 3 范围。
        let hits = search(&conn, "ws", "鹅厂", None).unwrap();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].ref_id, "su_1");
    }
}