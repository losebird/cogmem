//! 知识图谱分析作业（P5）：社区检测 + 重要度评分。
//!
//! 图视图口径（唯一定义见 [`GRAPH_EDGE_FAMILIES`]）：
//! 节点 = `semantic_units` 中 active/draft 且未静音；边 = `cognitive_edges`
//! lineage/evolves/crystal 家族且两端点都在节点集内。HawDB 投影
//! （[`super::projection::hawdb`]）保持 Phase-1 的 lineage/evolves 不变；
//! 图视图在其上追加 crystal，因为它是生产中唯一两端点都存活的边家族。
//! 真相源是 SQLite（投影可丢弃重建，铁律 1），作业输出落 `graph_node_stats`
//! 派生表，REST 图视图直读（cogmem-server::graph），重算动作经写者 Actor
//! 串行执行。

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};

use crate::error::Result;

/// 图视图边口径：`cognitive_edges.edge_family` 白名单（SQL 片段）。
///
/// 图视图 = HawDB 投影的 Phase-1 lineage/evolves + crystal。理由：lineage
/// 的 from 端是 trace 事件（非 semantic_unit），evolves 的旧单位端会变为
/// SemanticRemoved，两端点都会离开 active/draft 节点集；唯 crystal
/// （源单位 → 结晶单位）两端点在生产中始终存活，是唯一能点亮图视图的家族。
/// 总览、重算（本文件）与节点详情三处查询共用此常量，防止口径漂移；
/// 投影本身不受影响（仍为 Phase-1 口径）。
pub const GRAPH_EDGE_FAMILIES: &str = "'lineage','evolves','crystal'";

/// 社区检测：同步标签传播（确定性； clique 类结构一轮收敛）。
///
/// 输入节点数与无向边索引对；返回每节点社区号（按首次出现顺序从 0 重编号）。
/// 孤立节点（度 0）恒为 -1（未聚类）。
pub fn detect_communities(node_count: usize, edges: &[(usize, usize)]) -> Vec<i64> {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); node_count];
    for &(a, b) in edges {
        adj[a].push(b);
        adj[b].push(a);
    }
    let connected: Vec<bool> = adj.iter().map(|a| !a.is_empty()).collect();
    let mut labels: Vec<i64> = (0..node_count as i64).collect();
    for _ in 0..32 {
        let mut changed = false;
        for i in 0..node_count {
            if !connected[i] {
                continue;
            }
            let mut m = labels[i];
            for &j in &adj[i] {
                if labels[j] < m {
                    m = labels[j];
                }
            }
            if m != labels[i] {
                labels[i] = m;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut remap: HashMap<i64, i64> = HashMap::new();
    let mut next = 0i64;
    let mut out = vec![-1i64; node_count];
    for (i, l) in labels.iter().enumerate() {
        if !connected[i] {
            continue;
        }
        let id = *remap.entry(*l).or_insert_with(|| {
            let v = next;
            next += 1;
            v
        });
        out[i] = id;
    }
    out
}

/// 重要度评分：度中心性归一到 [0.1, 1.0]（最大度节点 = 1.0），保留 4 位小数。
pub fn degree_importance(degree: &[usize]) -> Vec<f64> {
    let max = degree.iter().copied().max().unwrap_or(0);
    degree
        .iter()
        .map(|d| {
            let ratio = if max == 0 { 0.0 } else { *d as f64 / max as f64 };
            ((0.1 + 0.9 * ratio) * 10000.0).round() / 10000.0
        })
        .collect()
}

/// 重算作业报告。
#[derive(Debug, Clone, serde::Serialize)]
pub struct GraphRecomputeReport {
    pub nodes: usize,
    pub edges: usize,
    pub communities: usize,
    pub computed_at: String,
}

/// 社区聚类 + 重要度重算（写路径：经写者 Actor 调用）。
/// 全量 DELETE+INSERT，幂等。
pub fn recompute(conn: &mut Connection, workspace_id: &str) -> Result<GraphRecomputeReport> {
    let nodes: Vec<String> = {
        let mut s = conn.prepare(
            "SELECT id FROM semantic_units
             WHERE workspace_id = ?1 AND lifecycle_state IN ('active','draft') AND muted = 0
             ORDER BY id",
        )?;
        let rows = s.query_map(params![workspace_id], |r| r.get::<_, String>(0))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    let index: HashMap<String, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, id)| (id.clone(), i))
        .collect();

    let mut edges: Vec<(usize, usize)> = Vec::new();
    {
        let mut s = conn.prepare(&format!(
            "SELECT from_id, to_id FROM cognitive_edges
             WHERE workspace_id = ?1 AND edge_family IN ({GRAPH_EDGE_FAMILIES})",
        ))?;
        let rows = s.query_map(
            params![workspace_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?;
        for row in rows {
            let (f, t) = row?;
            if let (Some(&a), Some(&b)) = (index.get(&f), index.get(&t)) {
                edges.push((a, b));
            }
        }
    }

    let mut degree = vec![0usize; nodes.len()];
    for &(a, b) in &edges {
        degree[a] += 1;
        degree[b] += 1;
    }
    let communities = detect_communities(nodes.len(), &edges);
    let importance = degree_importance(&degree);
    let community_count: HashSet<i64> =
        communities.iter().copied().filter(|c| *c >= 0).collect();

    let now = crate::store::actor::now_rfc3339();
    let tx = conn.transaction()?;
    tx.execute(
        "DELETE FROM graph_node_stats WHERE workspace_id = ?1",
        params![workspace_id],
    )?;
    {
        let mut s = tx.prepare(
            "INSERT INTO graph_node_stats
             (workspace_id, node_id, community_id, degree, importance, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (i, id) in nodes.iter().enumerate() {
            s.execute(params![
                workspace_id,
                id,
                communities[i],
                degree[i] as i64,
                importance[i],
                now,
            ])?;
        }
    }
    tx.commit()?;

    Ok(GraphRecomputeReport {
        nodes: nodes.len(),
        edges: edges.len(),
        communities: community_count.len(),
        computed_at: now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    /// 合成图：三个互不相连的三角形（clique）→ 恰好三个社区。
    #[test]
    fn detect_communities_three_cliques() {
        // 节点 0-2 / 3-5 / 6-8 各成一个 clique
        let edges = [
            (0, 1), (1, 2), (0, 2),
            (3, 4), (4, 5), (3, 5),
            (6, 7), (7, 8), (6, 8),
        ];
        let c = detect_communities(9, &edges);
        assert_eq!(c[0], c[1]);
        assert_eq!(c[0], c[2]);
        assert_eq!(c[3], c[4]);
        assert_eq!(c[3], c[5]);
        assert_eq!(c[6], c[7]);
        assert_eq!(c[6], c[8]);
        assert_ne!(c[0], c[3]);
        assert_ne!(c[0], c[6]);
        assert_ne!(c[3], c[6]);
        let uniq: HashSet<i64> = c.iter().copied().collect();
        assert_eq!(uniq.len(), 3, "expected exactly 3 communities, got {uniq:?}");
    }

    #[test]
    fn detect_communities_isolated_unclustered_and_chain() {
        // 0-1-2 链 + 孤立 3
        let c = detect_communities(4, &[(0, 1), (1, 2)]);
        assert_eq!(c[0], 0);
        assert_eq!(c[1], 0);
        assert_eq!(c[2], 0);
        assert_eq!(c[3], -1);
    }

    #[test]
    fn degree_importance_normalized_and_monotonic() {
        let imp = degree_importance(&[0, 2, 10]);
        assert!((imp[0] - 0.1).abs() < 1e-9);
        assert!((imp[2] - 1.0).abs() < 1e-9);
        assert!(imp[0] < imp[1] && imp[1] < imp[2]);
    }

    fn conn_with_schema() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_GRAPH).unwrap();
        conn
    }

    fn insert_unit(conn: &Connection, id: &str) {
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', 'fact', ?1, 'x', 't', 'active', 't', 't', 't')",
            params![id],
        )
        .unwrap();
    }

    fn insert_edge(conn: &Connection, from: &str, to: &str, family: &str) {
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES (?1, 'ws', ?2, ?3, ?4, 'confirms', 't')",
            params![format!("ce_{from}_{to}"), from, to, family],
        )
        .unwrap();
    }

    #[test]
    fn recompute_persists_stats_and_is_idempotent() {
        let mut conn = conn_with_schema();
        // 两个 clique（0-1-2 / 3-4-5）+ 孤立 9
        for id in ["n0", "n1", "n2", "n3", "n4", "n5", "n9"] {
            insert_unit(&conn, id);
        }
        insert_edge(&conn, "n0", "n1", "lineage");
        insert_edge(&conn, "n1", "n2", "lineage");
        insert_edge(&conn, "n0", "n2", "lineage");
        insert_edge(&conn, "n3", "n4", "lineage");
        insert_edge(&conn, "n4", "n5", "lineage");
        insert_edge(&conn, "n3", "n5", "lineage");

        let rep = recompute(&mut conn, "ws").unwrap();
        assert_eq!(rep.nodes, 7);
        assert_eq!(rep.edges, 6);
        assert_eq!(rep.communities, 2);

        let row = |id: &str| -> (i64, i64, f64) {
            conn.query_row(
                "SELECT community_id, degree, importance FROM graph_node_stats
                 WHERE workspace_id = 'ws' AND node_id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
        };
        assert_eq!(row("n0"), (0, 2, 1.0));
        assert_eq!(row("n1"), (0, 2, 1.0));
        assert_eq!(row("n3"), (1, 2, 1.0));
        assert_eq!(row("n9"), (-1, 0, 0.1));

        // 幂等：重跑结果一致，无重复行
        let rep2 = recompute(&mut conn, "ws").unwrap();
        assert_eq!(rep2.communities, rep.communities);
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM graph_node_stats WHERE workspace_id = 'ws'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 7);
    }

    /// crystal 边两端都是 active 单位 → 计入重算（度/社区联动）；
    /// 一端不在节点集（removed）→ 仍被两端点规则排除。
    #[test]
    fn recompute_includes_crystal_family_edges() {
        let mut conn = conn_with_schema();
        insert_unit(&conn, "src");
        insert_unit(&conn, "crys");
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES ('old', 'ws', 'fact', 'old', 'x', 't', 'removed', 't', 't', 't')",
            [],
        )
        .unwrap();
        insert_edge(&conn, "src", "crys", "crystal");
        insert_edge(&conn, "old", "crys", "crystal");

        let rep = recompute(&mut conn, "ws").unwrap();
        assert_eq!(rep.edges, 1, "crystal 边应计入，removed 端点边应排除");

        let stats = |id: &str| -> (i64, i64) {
            conn.query_row(
                "SELECT community_id, degree FROM graph_node_stats
                 WHERE workspace_id = 'ws' AND node_id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        assert_eq!(stats("src"), stats("crys"), "两端点应同社区");
        assert!(stats("src").0 >= 0, "应已聚类");
        assert_eq!(stats("src").1, 1);
        assert_eq!(stats("crys").1, 1);
    }
}