//! 知识图谱分析作业（P5）：关联边链接 + 社区检测 + 重要度评分。
//!
//! 图视图口径（唯一定义见 [`GRAPH_EDGE_FAMILIES`]）：
//! 节点 = `semantic_units` 中 active/draft 且未静音；边 = `cognitive_edges`
//! lineage/evolves/crystal/associate 家族且两端点都在节点集内。HawDB 投影
//! （[`super::projection::hawdb`]）保持 Phase-1 的 lineage/evolves 不变；
//! 图视图在其上追加 crystal（源单位 → 结晶单位）与 associate
//! （unit↔unit 语义关联，[`link_unit`] / [`link_associations`] 生成，
//! 两端点按构造都是存活单位——生产图中唯一常态点亮的边家族）。
//! 真相源是 SQLite（投影可丢弃重建，铁律 1），作业输出落 `graph_node_stats`
//! 派生表，REST 图视图直读（cogmem-server::graph），重算动作经写者 Actor
//! 串行执行。

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};

use crate::error::{CogMemError, Result};
use crate::memory::evolves::mask_digits;
use crate::ontology::entity_resolver::{bigram_dice, normalize_name};

/// 图视图边口径：`cognitive_edges.edge_family` 白名单（SQL 片段）。
///
/// 图视图 = HawDB 投影的 Phase-1 lineage/evolves + crystal + associate
/// + ontology_anchor（知识图谱实体层：unit↔canonical_entity 锚定边，见
/// [`crate::ontology::entity_extract`]）。crystal/associate 两端点都是存活
/// semantic_unit；lineage 的 from 端是 trace 事件、evolves 的旧单位端会变为
/// SemanticRemoved（两端点可离开 active/draft 节点集）；ontology_anchor 的
/// to 端是 canonical_entity（非 semantic_unit）——overview/node-detail 据此
/// 把「被锚定实体」纳入节点集、端点解析扩到 unit∪entity。recompute 的社区
/// 聚类仍只以 semantic_unit 为节点（entity 端点不在 unit 索引 → 锚定边自然
/// 跳过，实体暂不聚类）。总览、重算与节点详情三处查询共用此常量防口径漂移；
/// 投影本身不受影响（仍为 Phase-1 口径）。
pub const GRAPH_EDGE_FAMILIES: &str =
    "'lineage','evolves','crystal','associate','ontology_anchor'";

/// 关联边相似度阈值：gist 的 bigram Dice（数字抹除 + 归一化后，与
/// [`evolves::EVOLVES_SIMILARITY`] 同口径）≥ 此值视为语义相关。
/// 低于 0.85 的同主题取代线——取代走 evolves，泛主题关联走 associate。
pub const ASSOCIATE_SIMILARITY: f64 = 0.35;
/// 同会话关联的边置信度（文本无关，来源相同即相关）。
const ASSOCIATE_THREAD_CONFIDENCE: f64 = 0.9;
/// 同文档链式关联边的置信度（同文档来源的确定性信号；略低于同会话
/// 0.9——同会话是更强的「同源」证据，同文档次之）。
const DOCUMENT_CHAIN_CONFIDENCE: f64 = 0.8;
/// 同文档链式关联边的原因标签（区别于「同会话蒸馏关联」/「gist 相似度」）。
const DOCUMENT_CHAIN_REASON: &str = "同文档链式关联";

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

// ──────────────────────────── 关联边（unit↔unit） ────────────────────────────

/// `origin_uri` 的会话键：`thread://<id>` → `Some(<id>)`，其余 None。
fn thread_key(origin_uri: &str) -> Option<&str> {
    origin_uri.strip_prefix("thread://").filter(|s| !s.is_empty())
}

/// 两单位是否相关，返回 (是否相关, 置信度, 原因)。
/// 信号一：同会话蒸馏（origin 同为 `thread://<id>`）；信号二：gist
/// bigram Dice ≥ [`ASSOCIATE_SIMILARITY`]（数字抹除 + 归一化，与
/// [`evolves::find_similar`] 同口径）。
fn related(a: (Option<&str>, &str), b: (Option<&str>, &str)) -> Option<(f64, String)> {
    if a.0.is_some() && a.0 == b.0 {
        return Some((
            ASSOCIATE_THREAD_CONFIDENCE,
            "同会话蒸馏关联".to_string(),
        ));
    }
    let dice = bigram_dice(&normalize_name(&mask_digits(a.1)), &normalize_name(&mask_digits(b.1)));
    if dice >= ASSOCIATE_SIMILARITY {
        return Some((dice, format!("gist 相似度 {dice:.2}")));
    }
    None
}

/// 写入时链接：新语义单位落档后（surprise 门控 / 蒸馏裁决路径），
/// 与既有存活单位建立 associate 边。方向 = 旧单位 → 新单位（方向无
/// 语义权重，仅稳定呈现）。返回新增边数。
///
/// Zero-LLM：确定性信号（会话来源 / 字符 bigram），无模型依赖。
/// 成本 = 一次全量扫描（与 [`evolves::find_similar`] 同阶，写路径已有）。
pub fn link_unit(conn: &Connection, workspace_id: &str, unit_id: &str, now: &str) -> Result<usize> {
    let (gist, origin): (String, String) = conn
        .query_row(
            "SELECT gist, origin_uri FROM semantic_units
              WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, unit_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => {
                CogMemError::NotFound(format!("semantic unit {unit_id}"))
            }
            other => other.into(),
        })?;
    let mine = (thread_key(&origin), gist.as_str());
    let mut stmt = conn.prepare(
        "SELECT id, gist, origin_uri FROM semantic_units
         WHERE workspace_id = ?1 AND id != ?2
           AND lifecycle_state IN ('active','draft') AND muted = 0
           AND unit_type != 'crystal'",
    )?;
    let peers = stmt
        .query_map(params![workspace_id, unit_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    let mut linked = 0usize;
    for (pid, pgist, porigin) in &peers {
        if let Some((confidence, reason)) = related(mine, (thread_key(porigin), pgist.as_str())) {
            insert_associate_edge(conn, workspace_id, pid, unit_id, confidence, &reason, now)?;
            linked += 1;
        }
    }
    Ok(linked)
}

/// 全量回填：为既有存活单位对补建 associate 边（幂等：已连的对跳过，
/// 方向按 id 序规范化）。历史数据与重算前存量单位由此点亮。
/// 返回新增边数。
///
/// 成本 = O(n²) bigram（n = 存活非结晶单位数）：重算是 admin 显式动作，
/// 千级单位秒级；万级需先按会话分组裁剪（设计目标 10k 总览见
/// cogmem-server::graph::MAX_OVERVIEW_NODES，回填不在热路径）。
pub fn link_associations(conn: &Connection, workspace_id: &str, now: &str) -> Result<usize> {
    let mut stmt = conn.prepare(
        "SELECT id, gist, origin_uri FROM semantic_units
         WHERE workspace_id = ?1
           AND lifecycle_state IN ('active','draft') AND muted = 0
           AND unit_type != 'crystal'
         ORDER BY id",
    )?;
    let units = stmt
        .query_map(params![workspace_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();

    // 既有 associate 边对（无序）→ 幂等跳过
    let mut existing: HashSet<(String, String)> = HashSet::new();
    let mut es = conn.prepare(
        "SELECT from_id, to_id FROM cognitive_edges
         WHERE workspace_id = ?1 AND edge_family = 'associate'",
    )?;
    for row in es.query_map(params![workspace_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        if let Ok((f, t)) = row {
            let mut pair = (f.clone(), t.clone());
            if pair.0 > pair.1 {
                std::mem::swap(&mut pair.0, &mut pair.1);
            }
            existing.insert(pair);
        }
    }

    let mut linked = 0usize;
    for i in 0..units.len() {
        for j in (i + 1)..units.len() {
            let (id_a, gist_a, origin_a) = &units[i];
            let (id_b, gist_b, origin_b) = &units[j];
            let mut pair = (id_a.clone(), id_b.clone());
            if pair.0 > pair.1 {
                std::mem::swap(&mut pair.0, &mut pair.1);
            }
            if existing.contains(&pair) {
                continue;
            }
            if let Some((confidence, reason)) =
                related((thread_key(origin_a), gist_a), (thread_key(origin_b), gist_b))
            {
                insert_associate_edge(conn, workspace_id, id_a, id_b, confidence, &reason, now)?;
                existing.insert(pair);
                linked += 1;
            }
        }
    }
    Ok(linked)
}

/// 同文档链式关联：把同一文档的存活单位按 chunk 顺序串成链（每文档
/// n-1 条边，方向 = 前块 → 后块）。文档单位 origin_uri =
/// `ingest://{filename}#{chunk_index}`（doc_ingest），按最后一个 `#` 切出
/// 文档前缀分组、`#` 后数字排序（乱序插入也能正确成链）。幂等：已连的
/// 相邻对（任意方向已有 associate 边）跳过。返回新增边数。
///
/// Zero-LLM：确定性信号（文档来源），无模型依赖。成本 = 一次扫全部
/// ingest:// 单位 + 一次既有 associate 边对集合；摄取写路径与重算共用。
/// 分组在 Rust 做（不用 `LIKE 'ingest://{filename}%'`）：文件名常含 `_`
/// （LIKE 单字符通配）会误配，前缀扫描 + Rust 精确过滤规避转义坑。
pub fn link_document_chains(
    conn: &Connection,
    workspace_id: &str,
    now: &str,
) -> Result<usize> {
    // 1. 扫存活文档单位，按文档前缀分组 → (chunk_index, id)
    let mut stmt = conn.prepare(
        "SELECT id, origin_uri FROM semantic_units
         WHERE workspace_id = ?1
           AND lifecycle_state IN ('active','draft') AND muted = 0
           AND origin_uri LIKE 'ingest://%'",
    )?;
    let mut docs: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for row in stmt.query_map(params![workspace_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (id, origin) = row?;
        if let Some((prefix, suffix)) = origin.rsplit_once('#') {
            if let Ok(idx) = suffix.parse::<i64>() {
                docs.entry(prefix.to_string()).or_default().push((idx, id));
            }
        }
    }

    // 2. 既有 associate 边对（无序）→ 幂等跳过
    let mut existing: HashSet<(String, String)> = HashSet::new();
    let mut es = conn.prepare(
        "SELECT from_id, to_id FROM cognitive_edges
         WHERE workspace_id = ?1 AND edge_family = 'associate'",
    )?;
    for row in es.query_map(params![workspace_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        if let Ok((f, t)) = row {
            let mut pair = (f, t);
            if pair.0 > pair.1 {
                std::mem::swap(&mut pair.0, &mut pair.1);
            }
            existing.insert(pair);
        }
    }

    // 3. 每文档按 chunk_index 排序，链相邻对
    let mut linked = 0usize;
    for (_, mut units) in docs {
        if units.len() < 2 {
            continue;
        }
        units.sort_by_key(|(idx, _)| *idx);
        for w in units.windows(2) {
            let (from_id, to_id) = (&w[0].1, &w[1].1);
            let mut pair = (from_id.clone(), to_id.clone());
            if pair.0 > pair.1 {
                std::mem::swap(&mut pair.0, &mut pair.1);
            }
            if existing.contains(&pair) {
                continue;
            }
            insert_associate_edge(
                conn,
                workspace_id,
                from_id,
                to_id,
                DOCUMENT_CHAIN_CONFIDENCE,
                DOCUMENT_CHAIN_REASON,
                now,
            )?;
            existing.insert(pair);
            linked += 1;
        }
    }
    Ok(linked)
}

fn insert_associate_edge(
    conn: &Connection,
    workspace_id: &str,
    from_id: &str,
    to_id: &str,
    confidence: f64,
    reason: &str,
    now: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO cognitive_edges
         (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, reason, created_at)
         VALUES (?1, ?2, ?3, ?4, 'associate', 'related', ?5, ?6, ?7)",
        params![
            format!("ce_{}", ulid::Ulid::new()),
            workspace_id,
            from_id,
            to_id,
            confidence,
            reason,
            now,
        ],
    )?;
    Ok(())
}

/// 重算作业报告。
#[derive(Debug, Clone, serde::Serialize)]
pub struct GraphRecomputeReport {
    pub nodes: usize,
    pub edges: usize,
    /// 本次重算前新链接的 associate 边数（回填）。
    pub linked: usize,
    pub communities: usize,
    pub computed_at: String,
}

/// 关联边链接 + 社区聚类 + 重要度重算（写路径：经写者 Actor 调用）。
/// 先 [`link_associations`]（gist/会话回填）+ [`link_document_chains`]
/// （同文档链式）再聚类（幂等）；聚类全量 DELETE+INSERT。
pub fn recompute(conn: &mut Connection, workspace_id: &str) -> Result<GraphRecomputeReport> {
    let now = crate::store::actor::now_rfc3339();
    let linked = link_associations(conn, workspace_id, &now)?
        + link_document_chains(conn, workspace_id, &now)?;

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
        linked,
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

    /// gist 须互不相关（Dice < [`ASSOCIATE_SIMILARITY`]）：recompute 的
    /// 关联边回填不会给口径测试添加计划外边。注意 gist 不能只含数字差异
    /// （mask_digits 会把「n0」「n9」抹成同一主题键）。
    fn insert_unit(conn: &Connection, id: &str, gist: &str) {
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', 'fact', ?2, 'x', 't', 'active', 't', 't', 't')",
            params![id, gist],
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
        let gists = [
            ("n0", "采购付款红线制度"),
            ("n1", "物流跟踪节点说明"),
            ("n2", "发票税率计算规则"),
            ("n3", "仓库盘点作业指导"),
            ("n4", "供应商资质审查"),
            ("n5", "设备维护计划"),
            ("n9", "毫不相关话题"),
        ];
        for (id, gist) in gists {
            insert_unit(&conn, id, gist);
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
        insert_unit(&conn, "src", "采购付款红线制度");
        insert_unit(&conn, "crys", "物流跟踪节点说明");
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

    fn insert_unit_full(conn: &Connection, id: &str, gist: &str, origin: &str) {
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', 'learning', ?2, 'x', ?3, 'active', 't', 't', 't')",
            params![id, gist, origin],
        )
        .unwrap();
    }

    fn edge_count(conn: &Connection, family: &str) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id = 'ws' AND edge_family = ?1",
            params![family],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// 写入时链接：同会话来源 + gist 相似两个信号都成立；无关单位不连。
    #[test]
    fn link_unit_connects_same_thread_and_similar_gists() {
        let mut conn = conn_with_schema();
        insert_unit_full(&conn, "a1", "采购付款红线制度", "thread://t1");
        insert_unit_full(&conn, "b1", "物流跟踪流程说明", "doc://x");
        insert_unit_full(&conn, "c1", "供应商资质审查规则", "thread://t1");
        insert_unit_full(&conn, "s1", "采购付款红线制度细则", "doc://y");
        // 新单位：与 a1/c1 同会话；gist 与 s1 相似（Dice ≥ 0.35）
        insert_unit_full(&conn, "n1", "采购付款红线补充条款", "thread://t1");

        let linked = link_unit(&conn, "ws", "n1", "t2").unwrap();
        assert_eq!(linked, 3, "同会话 a1/c1 + 相似 s1，无关 b1 不连");

        let has = |f: &str, t: &str| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM cognitive_edges
                  WHERE workspace_id = 'ws' AND edge_family = 'associate'
                    AND from_id = ?1 AND to_id = ?2",
                params![f, t],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(has("a1", "n1"), 1, "方向 = 旧单位 → 新单位");
        assert_eq!(has("c1", "n1"), 1);
        assert_eq!(has("s1", "n1"), 1);
        assert_eq!(has("b1", "n1"), 0);
        assert_eq!(has("n1", "a1"), 0);
    }

    /// 全量回填：同会话成团 + 幂等（二次运行零新增、无重复边）。
    #[test]
    fn link_associations_backfills_and_is_idempotent() {
        let mut conn = conn_with_schema();
        insert_unit_full(&conn, "t_a", "第一条会话记忆", "thread://t9");
        insert_unit_full(&conn, "t_b", "第二条会话记忆", "thread://t9");
        insert_unit_full(&conn, "t_c", "第三条会话记忆", "thread://t9");
        insert_unit_full(&conn, "lonely", "毫不相关的另一主题", "doc://z");

        assert_eq!(link_associations(&conn, "ws", "t2").unwrap(), 3, "同会话 3 单位成完全图");
        assert_eq!(edge_count(&conn, "associate"), 3);
        assert_eq!(link_associations(&conn, "ws", "t3").unwrap(), 0, "幂等：二次零新增");
        assert_eq!(edge_count(&conn, "associate"), 3);

        // removed / muted / crystal 不参与
        conn.execute(
            "UPDATE semantic_units SET lifecycle_state = 'removed' WHERE id = 't_c'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, muted, created_at, updated_at, last_accessed_at)
             VALUES ('t_d', 'ws', 'learning', '第四条会话记忆', 'x', 'thread://t9',
                     'active', 1, 't', 't', 't')",
            [],
        )
        .unwrap();
        assert_eq!(link_associations(&conn, "ws", "t4").unwrap(), 0, "removed/静音不连");
    }

    /// 重算 = 先链接再聚类：无手工边的同会话单位对，recompute 点亮图。
    #[test]
    fn recompute_links_associations_before_clustering() {
        let mut conn = conn_with_schema();
        insert_unit_full(&conn, "r1", "会话记忆甲", "thread://rt");
        insert_unit_full(&conn, "r2", "会话记忆乙", "thread://rt");
        insert_unit_full(&conn, "r3", "独立主题记忆", "doc://q");

        let rep = recompute(&mut conn, "ws").unwrap();
        assert_eq!(rep.linked, 1);
        assert_eq!(rep.edges, 1, "associate 边计入图视图口径");
        assert_eq!(rep.communities, 1, "相连对聚成一个社区");
        assert_eq!(rep.nodes, 3);
        // r3 孤立 → 度 0 未聚类
        let (deg, comm): (i64, i64) = conn
            .query_row(
                "SELECT degree, community_id FROM graph_node_stats WHERE node_id = 'r3'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((deg, comm), (0, -1));
    }

    /// 同文档链式边：按文档前缀分组、`#chunk_index` 数字排序（非插入序/ID 序）
    /// 链相邻对，方向 = 前块 → 后块；幂等（二次零新增）。单块文档与
    /// 非 ingest:// 单位不成链、不跨文档串。
    #[test]
    fn link_document_chains_orders_by_chunk_and_is_idempotent() {
        let conn = conn_with_schema();
        // 乱序插入 + chunk_index 与 id 不对应：验证排序按 #chunk_index
        insert_unit_full(&conn, "u_b", "第二章节", "ingest://doc.md#1");
        insert_unit_full(&conn, "u_a", "第一章节", "ingest://doc.md#0");
        insert_unit_full(&conn, "u_c", "第三章节", "ingest://doc.md#2");
        // 另一文档（单块）+ 会话记忆：都不应被链式牵连
        insert_unit_full(&conn, "o_0", "别的文档唯一块", "ingest://other.md#0");
        insert_unit_full(&conn, "m_0", "会话记忆单元", "thread://t1");

        let linked = link_document_chains(&conn, "ws", "t").unwrap();
        assert_eq!(linked, 2, "doc.md 3 块 → 2 条链边；单块文档/会话单位不成链");

        let edge = |f: &str, t: &str| -> Option<(f64, String)> {
            conn.query_row(
                "SELECT confidence, reason FROM cognitive_edges
                  WHERE workspace_id='ws' AND edge_family='associate'
                    AND from_id=?1 AND to_id=?2",
                params![f, t],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()
        };
        // 方向 = 前块 → 后块（按 chunk_index 排序，非 id/插入序）
        assert!(edge("u_a", "u_b").is_some(), "u_a(#0) → u_b(#1)");
        assert!(edge("u_b", "u_c").is_some(), "u_b(#1) → u_c(#2)");
        assert!(edge("u_b", "u_a").is_none(), "反向不建边");
        let (conf, reason) = edge("u_a", "u_b").unwrap();
        assert!((conf - 0.8).abs() < 1e-9, "confidence = {conf}");
        assert_eq!(reason, "同文档链式关联");

        // 幂等：二次运行零新增、无重复边
        assert_eq!(link_document_chains(&conn, "ws", "t").unwrap(), 0);
        assert_eq!(edge_count(&conn, "associate"), 2);
    }

    /// 重算回填同文档链式边：此前孤立的文档单位经 recompute 成连通簇
    /// （gist 互不相关，linked 纯由链式贡献）。
    #[test]
    fn recompute_chains_same_document_units() {
        let mut conn = conn_with_schema();
        insert_unit_full(&conn, "p0", "采购红线制度", "ingest://guide.md#0");
        insert_unit_full(&conn, "p1", "物流跟踪流程", "ingest://guide.md#1");
        insert_unit_full(&conn, "p2", "发票税率规则", "ingest://guide.md#2");

        let rep = recompute(&mut conn, "ws").unwrap();
        assert_eq!(rep.linked, 2, "recompute 回填 2 条链边（gist 无关，纯链式）");
        assert_eq!(rep.edges, 2, "链边计入图视图口径");
        assert_eq!(rep.communities, 1, "3 相连单位聚成一个社区");
    }
}