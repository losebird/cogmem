//! 知识图谱 REST（P5）：总览节点/边、社区列表、节点详情、
//! 业务对象词表与跨系统实体消歧读取，以及五个动作触发器
//! （重算社区聚类 / 同步连接器结构 / 实体抽取回填 / 存量相似扫描 / 记忆锚定回填）。
//!
//! 图视图口径 = HawDB 投影的 Phase-1 lineage/evolves + crystal + associate，
//! 唯一定义在 [`cogmem_core::store::graph::GRAPH_EDGE_FAMILIES`]（总览/重算/
//! 节点详情共用，防止漂移）：active/draft 非静音节点 + 两端点都在节点集内
//! 的边。crystal（源单位 → 结晶单位）与 associate（unit↔unit 语义关联，
//! 写入时链接 + 重算回填）两端点始终存活，是点亮图视图的两个家族；
//! 投影本身保持 Phase-1 口径不变。
//! 社区与重要度读 `graph_node_stats` 派生表（由 [`cogmem_core::store::graph::recompute`]
//! 作业经写者 Actor 写入）。未重算时 community = -1，视图如实显示未聚类。

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Json;
use cogmem_core::error::{CogMemError, Result};
use cogmem_core::ontology::entity_extract;
use cogmem_core::ontology::entity_resolver;
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

/// 总览节点上限（防误传巨值；10k 量级为设计目标）。
const MAX_OVERVIEW_NODES: i64 = 20_000;
/// 总览携带的 gist 截断长度（悬停提示用，全文走节点详情）。
const GIST_CHARS: usize = 80;

fn err(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(json!({ "error": e.to_string() }))).into_response()
}

fn ok(v: Value) -> Response {
    (StatusCode::OK, Json(v)).into_response()
}

/// spawn_blocking + 收敛（与 memories.rs 同构）。
macro_rules! read_task {
    ($state:expr, $ws:expr, $body:expr) => {{
        let engine = $state.engine.clone();
        let ws = $ws;
        let fut = tokio::task::spawn_blocking(move || -> Result<Value> {
            let conn = engine.read_conn()?;
            ($body)(&conn, &ws)
        });
        match fut.await {
            Ok(Ok(v)) => ok(v),
            Ok(Err(e)) => err(e),
            Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
        }
    }};
}

// ── 总览：节点 + 边 ────────────────────────────────────────────────────

#[derive(Deserialize)]
struct OverviewQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// `GET /v1/graph/overview` — 图总览（read_only）。
/// 节点带社区/重要度/度（graph_node_stats 缺失时 community=-1、度=0）。
async fn overview(State(state): State<AppState>, Query(q): Query<OverviewQuery>) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    read_task!(state, ws, |conn: &Connection, ws: &str| -> Result<Value> {
        let mut stmt = conn.prepare(
            "SELECT s.id, s.unit_type, substr(s.gist, 1, ?2),
                    COALESCE(g.community_id, -1), COALESCE(g.importance, s.importance),
                    COALESCE(g.degree, 0)
             FROM semantic_units s
             LEFT JOIN graph_node_stats g ON g.node_id = s.id AND g.workspace_id = s.workspace_id
             WHERE s.workspace_id = ?1
               AND s.lifecycle_state IN ('active','draft') AND s.muted = 0
             ORDER BY s.id LIMIT ?3",
        )?;
        let limit = MAX_OVERVIEW_NODES;
        let nodes: std::result::Result<Vec<Value>, _> = stmt
            .query_map(params![ws, GIST_CHARS as i64, limit], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "unit_type": r.get::<_, String>(1)?,
                    "gist": r.get::<_, String>(2)?,
                    "community": r.get::<_, i64>(3)?,
                    "importance": r.get::<_, f64>(4)?,
                    "degree": r.get::<_, i64>(5)?,
                }))
            })?
            .collect();
        let nodes = nodes?;
        let truncated = (nodes.len() as i64) >= limit;

        // 知识图谱实体层：有任一 ontology_anchor 边的 canonical_entities 作为
        // 节点（unit_type="entity"、label=canonical_name）——active 单元的
        // mentions 入边，或任意方向的关系边（关系边两端都是实体，见下条查询
        // 的同口径保证）。实体端点不在 unit 节点集，单独查询合并
        // （degree=触及该实体的锚定边数、入+出；community=-1 暂不聚类）。
        let mut all_nodes = nodes;
        let mut ens = conn.prepare(
            "SELECT c.id, c.canonical_name,
                    (SELECT COUNT(*) FROM cognitive_edges e
                      WHERE e.workspace_id = c.workspace_id AND e.edge_family = 'ontology_anchor'
                        AND (e.to_id = c.id OR e.from_id = c.id))
             FROM canonical_entities c
             WHERE c.workspace_id = ?1
               AND (
                 EXISTS (
                   SELECT 1 FROM cognitive_edges e JOIN semantic_units u ON u.id = e.from_id
                    WHERE e.workspace_id = c.workspace_id AND e.edge_family = 'ontology_anchor'
                      AND e.edge_kind = 'mentions' AND e.to_id = c.id
                      AND u.lifecycle_state IN ('active','draft') AND u.muted = 0)
                 OR EXISTS (
                   SELECT 1 FROM cognitive_edges e
                    WHERE e.workspace_id = c.workspace_id AND e.edge_family = 'ontology_anchor'
                      AND e.edge_kind <> 'mentions'
                      AND (e.to_id = c.id OR e.from_id = c.id)))
             ORDER BY c.canonical_name LIMIT 500",
        )?;
        for row in ens.query_map(params![ws], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "unit_type": "entity",
                "gist": r.get::<_, String>(1)?,
                "community": -1,
                "importance": 0.5,
                "degree": r.get::<_, i64>(2)?,
            }))
        })? {
            all_nodes.push(row?);
        }

        let mut es = conn.prepare(&format!(
            "SELECT e.from_id, e.to_id, e.edge_family, e.edge_kind, e.confidence
             FROM cognitive_edges e
             JOIN semantic_units a ON a.id = e.from_id AND a.workspace_id = e.workspace_id
             JOIN semantic_units b ON b.id = e.to_id AND b.workspace_id = e.workspace_id
             WHERE e.workspace_id = ?1
               AND e.edge_family IN ({})
               AND a.lifecycle_state IN ('active','draft') AND a.muted = 0
               AND b.lifecycle_state IN ('active','draft') AND b.muted = 0",
            cogmem_core::store::graph::GRAPH_EDGE_FAMILIES,
        ))?;
        let mut all_edges: Vec<Value> = es
            .query_map(params![ws], |r| {
                Ok(json!({
                    "source": r.get::<_, String>(0)?,
                    "target": r.get::<_, String>(1)?,
                    "family": r.get::<_, String>(2)?,
                    "kind": r.get::<_, String>(3)?,
                    "confidence": r.get::<_, f64>(4)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        // 锚定边（unit→entity，ontology_anchor）：query 1 的 unit JOIN 接不住
        // 实体端点，单独查询合并（from=存活 unit、to=canonical_entity；与
        // query 1 互斥——后者 to 端是 unit，不会重复计数）。
        let mut aes = conn.prepare(
            "SELECT e.from_id, e.to_id, e.edge_family, e.edge_kind, e.confidence
             FROM cognitive_edges e
             JOIN semantic_units u ON u.id = e.from_id AND u.workspace_id = e.workspace_id
             JOIN canonical_entities c ON c.id = e.to_id AND c.workspace_id = e.workspace_id
             WHERE e.workspace_id = ?1 AND e.edge_family = 'ontology_anchor'
               AND u.lifecycle_state IN ('active','draft') AND u.muted = 0
             ORDER BY e.id",
        )?;
        for row in aes.query_map(params![ws], |r| {
            Ok(json!({
                "source": r.get::<_, String>(0)?,
                "target": r.get::<_, String>(1)?,
                "family": r.get::<_, String>(2)?,
                "kind": r.get::<_, String>(3)?,
                "confidence": r.get::<_, f64>(4)?,
            }))
        })? {
            all_edges.push(row?);
        }

        // 实体↔entity 关系边（ontology_anchor、kind≠mentions）：两端都是
        // canonical_entities，query 1/2 的 unit JOIN 接不住，单独查询合并。
        // 无需防悬空过滤：节点查询口径保证「有任一关系边的实体必在节点集」，
        // 关系边两端天然都在图内。
        let mut res = conn.prepare(
            "SELECT e.from_id, e.to_id, e.edge_family, e.edge_kind, e.confidence
             FROM cognitive_edges e
             JOIN canonical_entities a ON a.id = e.from_id AND a.workspace_id = e.workspace_id
             JOIN canonical_entities b ON b.id = e.to_id AND b.workspace_id = e.workspace_id
             WHERE e.workspace_id = ?1 AND e.edge_family = 'ontology_anchor'
               AND e.edge_kind <> 'mentions'
             ORDER BY e.id",
        )?;
        for row in res.query_map(params![ws], |r| {
            Ok(json!({
                "source": r.get::<_, String>(0)?,
                "target": r.get::<_, String>(1)?,
                "family": r.get::<_, String>(2)?,
                "kind": r.get::<_, String>(3)?,
                "confidence": r.get::<_, f64>(4)?,
            }))
        })? {
            all_edges.push(row?);
        }

        let community_count: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT community_id) FROM graph_node_stats
             WHERE workspace_id = ?1 AND community_id >= 0",
            params![ws],
            |r| r.get(0),
        )?;

        Ok(json!({
            "nodes": all_nodes,
            "edges": all_edges,
            "communities": community_count,
            "truncated": truncated,
        }))
    })
}

// ── 社区列表 ──────────────────────────────────────────────────────────

/// `GET /v1/graph/communities` — 社区规模列表（read_only）。
async fn communities(State(state): State<AppState>, Query(q): Query<OverviewQuery>) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    read_task!(state, ws, |conn: &Connection, ws: &str| -> Result<Value> {
        let mut stmt = conn.prepare(
            "SELECT community_id, COUNT(*), MAX(importance)
             FROM graph_node_stats
             WHERE workspace_id = ?1 AND community_id >= 0
             GROUP BY community_id ORDER BY community_id",
        )?;
        let items: std::result::Result<Vec<Value>, _> = stmt
            .query_map(params![ws], |r| {
                Ok(json!({
                    "community": r.get::<_, i64>(0)?,
                    "size": r.get::<_, i64>(1)?,
                    "top_importance": r.get::<_, f64>(2)?,
                }))
            })?
            .collect();
        Ok(json!({ "communities": items? }))
    })
}

// ── 节点详情（检查器数据源） ──────────────────────────────────────────

/// `GET /v1/graph/node/{id}` — 节点详情 + 出入边（read_only）。
async fn node_detail(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<OverviewQuery>,
) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    read_task!(state, ws, |conn: &Connection, ws: &str| -> Result<Value> {
        let node = match conn.query_row(
            "SELECT s.id, s.unit_type, s.gist, s.lifecycle_state, s.muted,
                    s.importance, s.confidence, s.created_at, s.updated_at,
                    COALESCE(g.community_id, -1), COALESCE(g.degree, 0)
             FROM semantic_units s
             LEFT JOIN graph_node_stats g ON g.node_id = s.id AND g.workspace_id = s.workspace_id
             WHERE s.workspace_id = ?1 AND s.id = ?2",
            params![ws, id],
            |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "unit_type": r.get::<_, String>(1)?,
                    "gist": r.get::<_, String>(2)?,
                    "lifecycle_state": r.get::<_, String>(3)?,
                    "muted": r.get::<_, i64>(4)? != 0,
                    "importance": r.get::<_, f64>(5)?,
                    "confidence": r.get::<_, f64>(6)?,
                    "created_at": r.get::<_, String>(7)?,
                    "updated_at": r.get::<_, String>(8)?,
                    "community": r.get::<_, i64>(9)?,
                    "degree": r.get::<_, i64>(10)?,
                }))
            },
        ) {
            Ok(v) => v,
            // 实体节点兜底：canonical_entities（知识图谱实体层 unit↔entity 锚定）。
            // 入边（锚定边，对端=unit）由下方 edges 查询正常接住（白名单含
            // ontology_anchor、对端 unit JOIN 命中）→ 实体详情可见相连文档单元。
            Err(rusqlite::Error::QueryReturnedNoRows) => conn
                .query_row(
                    "SELECT id, object_type, canonical_name, updated_at
                     FROM canonical_entities WHERE workspace_id = ?1 AND id = ?2",
                    params![ws, id],
                    |r| {
                        Ok(json!({
                            "id": r.get::<_, String>(0)?,
                            "unit_type": "entity",
                            "gist": r.get::<_, String>(2)?,
                            "lifecycle_state": "active",
                            "muted": false,
                            "importance": 0.5,
                            "confidence": 1.0,
                            "created_at": r.get::<_, String>(3)?,
                            "updated_at": r.get::<_, String>(3)?,
                            "community": -1,
                            "degree": 0,
                        }))
                    },
                )
                .map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => {
                        CogMemError::Invalid(format!("node not found: {id}"))
                    }
                    other => other.into(),
                })?,
            Err(other) => return Err(other.into()),
        };

        // filter_col = 本节点所在边端（from = 出边，to = 入边）；peer = 对端。
        // 与总览同口径：边家族白名单 + 对端 active/draft 非静音，保证本节点
        // 在图中时详情边集与总览关联边集一致（本节点自身状态不过滤：详情
        // 接口允许检查任意节点，含已移除节点）。
        let edges = |filter_col: &str| -> Result<Vec<Value>> {
            let peer = if filter_col == "from" { "to" } else { "from" };
            // UNION ALL 第二分支：实体↔entity 关系边（对端 = 实体、无生命周期
            // 过滤）；第三分支：mentions 边（对端 = 实体——单元侧详情可见它
            // 提及的实体）。第一分支的 unit JOIN 接不住实体端点；后两分支按
            // kind 互斥（关系词 vs mentions），不重复计数。
            let sql = format!(
                "SELECT * FROM (
                     SELECT e.{peer}_id, s.unit_type, substr(s.gist, 1, ?3),
                            e.edge_family, e.edge_kind, e.confidence
                     FROM cognitive_edges e
                     JOIN semantic_units s ON s.id = e.{peer}_id AND s.workspace_id = e.workspace_id
                     WHERE e.workspace_id = ?1 AND e.{filter_col}_id = ?2
                       AND e.edge_family IN ({})
                       AND s.lifecycle_state IN ('active','draft') AND s.muted = 0
                     UNION ALL
                     SELECT e.{peer}_id, 'entity', substr(c.canonical_name, 1, ?3),
                            e.edge_family, e.edge_kind, e.confidence
                     FROM cognitive_edges e
                     JOIN canonical_entities c ON c.id = e.{peer}_id AND c.workspace_id = e.workspace_id
                     WHERE e.workspace_id = ?1 AND e.{filter_col}_id = ?2
                       AND e.edge_family = 'ontology_anchor' AND e.edge_kind <> 'mentions'
                     UNION ALL
                     SELECT e.{peer}_id, 'entity', substr(c.canonical_name, 1, ?3),
                            e.edge_family, e.edge_kind, e.confidence
                     FROM cognitive_edges e
                     JOIN canonical_entities c ON c.id = e.{peer}_id AND c.workspace_id = e.workspace_id
                     WHERE e.workspace_id = ?1 AND e.{filter_col}_id = ?2
                       AND e.edge_family = 'ontology_anchor' AND e.edge_kind = 'mentions'
                 ) ORDER BY edge_family, edge_kind, 1",
                cogmem_core::store::graph::GRAPH_EDGE_FAMILIES
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![ws, id, GIST_CHARS as i64], |r| {
                Ok(json!({
                    "peer_id": r.get::<_, String>(0)?,
                    "peer_type": r.get::<_, String>(1)?,
                    "peer_gist": r.get::<_, String>(2)?,
                    "family": r.get::<_, String>(3)?,
                    "kind": r.get::<_, String>(4)?,
                    "confidence": r.get::<_, f64>(5)?,
                }))
            })?;
            rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
        };

        Ok(json!({
            "node": node,
            "outgoing": edges("from")?,
            "incoming": edges("to")?,
        }))
    })
}

// ── 子 tab：业务对象词表 / 跨系统实体消歧 ─────────────────────────────

/// `GET /v1/graph/objects` — world_objects 词表（read_only）。
async fn objects(State(state): State<AppState>, Query(q): Query<OverviewQuery>) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    read_task!(state, ws, |conn: &Connection, ws: &str| -> Result<Value> {
        let mut stmt = conn.prepare(
            "SELECT id, system_id, name, display_name, aliases_json, primary_key,
                    schema_version, updated_at, fields_json
             FROM world_objects WHERE workspace_id = ?1
             ORDER BY system_id, name",
        )?;
        let items: std::result::Result<Vec<Value>, _> = stmt
            .query_map(params![ws], |r| {
                let aliases: String = r.get(4)?;
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "system_id": r.get::<_, String>(1)?,
                    "name": r.get::<_, String>(2)?,
                    "display_name": r.get::<_, String>(3)?,
                    "aliases": serde_json::from_str::<Value>(&aliases).unwrap_or(json!([])),
                    "primary_key": r.get::<_, String>(5)?,
                    "schema_version": r.get::<_, i64>(6)?,
                    "updated_at": r.get::<_, String>(7)?,
                    "fields": r.get::<_, String>(8)?,
                }))
            })?
            .collect();
        // 本体关系（world_links，active）：UI 本体关系图的数据源
        let mut ls = conn.prepare(
            "SELECT from_object_id, to_object_id, relation, cardinality
             FROM world_links WHERE workspace_id = ?1 AND status = 'active'",
        )?;
        let links: std::result::Result<Vec<Value>, _> = ls
            .query_map(params![ws], |r| {
                Ok(json!({
                    "from": r.get::<_, String>(0)?,
                    "to": r.get::<_, String>(1)?,
                    "relation": r.get::<_, String>(2)?,
                    "cardinality": r.get::<_, String>(3)?,
                }))
            })?
            .collect();
        Ok(json!({ "objects": items?, "links": links? }))
    })
}

/// `GET /v1/graph/entities` — canonical_entities + entity_xref（read_only）。
async fn entities(State(state): State<AppState>, Query(q): Query<OverviewQuery>) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    read_task!(state, ws, |conn: &Connection, ws: &str| -> Result<Value> {
        let mut es = conn.prepare(
            "SELECT id, object_type, canonical_name, aliases_json,
                    (SELECT COUNT(*) FROM cognitive_edges e
                      WHERE e.workspace_id = c.workspace_id AND e.edge_family = 'ontology_anchor'
                        AND e.edge_kind <> 'mentions'
                        AND (e.from_id = c.id OR e.to_id = c.id))
             FROM canonical_entities c WHERE workspace_id = ?1 ORDER BY canonical_name",
        )?;
        let ents: std::result::Result<Vec<Value>, _> = es
            .query_map(params![ws], |r| {
                let aliases: String = r.get(3)?;
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "object_type": r.get::<_, String>(1)?,
                    "canonical_name": r.get::<_, String>(2)?,
                    "aliases": serde_json::from_str::<Value>(&aliases).unwrap_or(json!([])),
                    "relation_count": r.get::<_, i64>(4)?,
                }))
            })?
            .collect();
        let mut xs = conn.prepare(
            "SELECT id, canonical_entity_id, system_id, object_id, external_pk,
                    confidence, verified
             FROM entity_xref WHERE workspace_id = ?1 ORDER BY canonical_entity_id, id",
        )?;
        let xrefs: std::result::Result<Vec<Value>, _> = xs
            .query_map(params![ws], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "canonical_entity_id": r.get::<_, String>(1)?,
                    "system_id": r.get::<_, String>(2)?,
                    "object_id": r.get::<_, String>(3)?,
                    "external_pk": r.get::<_, String>(4)?,
                    "confidence": r.get::<_, f64>(5)?,
                    "verified": r.get::<_, i64>(6)? != 0,
                }))
            })?
            .collect();
        Ok(json!({ "entities": ents?, "xrefs": xrefs? }))
    })
}

/// `GET /v1/graph/relation-stats` — 关系词表统计（read_only）：各关系词计数
/// （entity↔entity 关系边，除 mentions）+ 不同实体对数。观察关系词开放集
/// 收敛：词表膨胀/重复先经此可见，再进 curated 表治理。
async fn relation_stats(State(state): State<AppState>, Query(q): Query<OverviewQuery>) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    read_task!(state, ws, |conn: &Connection, ws: &str| -> Result<Value> {
        let mut vs = conn.prepare(
            "SELECT edge_kind, COUNT(*) FROM cognitive_edges
             WHERE workspace_id = ?1 AND edge_family = 'ontology_anchor' AND edge_kind <> 'mentions'
             GROUP BY edge_kind ORDER BY COUNT(*) DESC, edge_kind",
        )?;
        let vocab: std::result::Result<Vec<Value>, _> = vs
            .query_map(params![ws], |r| {
                Ok(json!({ "kind": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)? }))
            })?
            .collect();
        let pairs: i64 = conn.query_row(
            "SELECT COUNT(*) FROM (SELECT DISTINCT from_id, to_id FROM cognitive_edges
              WHERE workspace_id = ?1 AND edge_family = 'ontology_anchor' AND edge_kind <> 'mentions')",
            params![ws],
            |r| r.get(0),
        )?;
        Ok(json!({ "vocab": vocab?, "pairs": pairs }))
    })
}

/// `POST /v1/graph/entities/merge-scan` — 存量实体一次性治理扫描（admin）：
/// 全库实体规范名相似对（≥ 阈值）→ entity_merge 提案入审阅队列。确定性幂等
/// （pending 提案已覆盖的对跳过）；**不动图**——图在批审中心批准时才变。
/// 幸存规则/ payload 形态见
/// [`cogmem_core::ontology::entity_resolver::propose_similar_entity_merges`]。
async fn merge_scan_entities(
    State(state): State<AppState>,
    Json(body): Json<Option<OverviewQuery>>,
) -> Response {
    let body = body.unwrap_or(OverviewQuery { workspace_id: None });
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let report = entity_resolver::propose_similar_entity_merges(conn, &ws)?;
            serde_json::to_value(report).map_err(Into::into)
        })
    });
    match fut.await {
        Ok(Ok(v)) => ok(v),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// `POST /v1/graph/entities/anchor-memories` — 存量记忆实体锚定回填（admin）：
/// 记忆类单元（fact/preference/learning）确定性名匹配锚定（零 LLM、幂等）。
/// gate/propose/distill 路径创建的记忆已在创建时锚定；本端点覆盖其他路径
/// （evolves 等）、钩子上线前的 distill 存量与桥接上线前的存量，实体集增长后
/// 重跑可补新命中。不动实体图（只增 mentions 边）；文档块（context）由文档
/// 路径自管，不扫。
async fn anchor_memories(
    State(state): State<AppState>,
    Json(body): Json<Option<OverviewQuery>>,
) -> Response {
    let body = body.unwrap_or(OverviewQuery { workspace_id: None });
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let now = cogmem_core::store::actor::now_rfc3339();
            let report = entity_extract::backfill_memory_anchors(conn, &ws, &now)?;
            serde_json::to_value(report).map_err(Into::into)
        })
    });
    match fut.await {
        Ok(Ok(v)) => ok(v),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

// ── 动作触发器 ────────────────────────────────────────────────────────

/// `POST /v1/graph/communities/recompute` — 先回填关联边再重算社区聚类 +
/// 重要度（admin）。回填幂等：历史单位与新单位共用同一关联口径，
/// 一键即可点亮图视图（报告 `linked` = 本次新链接边数）。
async fn recompute_communities(
    State(state): State<AppState>,
    Json(body): Json<Option<OverviewQuery>>,
) -> Response {
    let body = body.unwrap_or(OverviewQuery { workspace_id: None });
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| {
            let report = cogmem_core::store::graph::recompute(conn, &ws)?;
            serde_json::to_value(report).map_err(Into::into)
        })
    });
    match fut.await {
        Ok(Ok(v)) => ok(v),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// `POST /v1/graph/entities/backfill` — 存量文档实体抽取回填（admin）。
///
/// 实体特性上线前落档的文档没有实体：枚举全部已落档文档（[`entity_extract::distinct_documents`]），
/// 逐文档 fire-and-forget 后台抽取 + 锚定（复用摄取钩子的
/// [`crate::routes::spawn_entity_extraction`]；实体名去重 + 边幂等，可重复跑）。
/// 受理前先做关系边治理（[`entity_extract::normalize_relations`]：反义关系词
/// 双向边归并 + 同向同义关系词归并，确定性幂等）。无 LLM → 明确 400 拒绝（铁律 8：抽取依赖 LLM、
/// 零 LLM 模式无法回填；与摄取钩子的 fail-soft 静默跳过不同——回填是显式
/// 管理动作，必须如实告知做不了）。
async fn backfill_entities(
    State(state): State<AppState>,
    Json(body): Json<Option<OverviewQuery>>,
) -> Response {
    let body = body.unwrap_or(OverviewQuery { workspace_id: None });
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    if state.llm.is_none() {
        return err(CogMemError::Invalid(
            "entity backfill requires configured LLM credentials; zero-LLM mode cannot extract entities"
                .into(),
        ));
    }
    // 治理存量：反义关系词双向边归并（确定性、幂等；经写者 Actor）
    let merged = {
        let engine = state.engine.clone();
        let ws_n = ws.clone();
        let fut = tokio::task::spawn_blocking(move || -> Result<Value> {
            engine.writer().write_json(move |conn| {
                let n = entity_extract::normalize_relations(conn, &ws_n)?;
                Ok(json!({ "merged": n }))
            })
        });
        match fut.await {
            Ok(Ok(v)) => v["merged"].as_u64().unwrap_or(0) as usize,
            Ok(Err(e)) => return err(e),
            Err(join) => return err(CogMemError::Invalid(format!("task join failed: {join}"))),
        }
    };
    let engine = state.engine.clone();
    let ws_r = ws.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
        let conn = engine.read_conn()?;
        entity_extract::distinct_documents(&conn, &ws_r)
    });
    let docs = match fut.await {
        Ok(Ok(d)) => d,
        Ok(Err(e)) => return err(e),
        Err(join) => return err(CogMemError::Invalid(format!("task join failed: {join}"))),
    };
    let queued = docs.len();
    for doc in &docs {
        crate::routes::spawn_entity_extraction(&state, &ws, doc);
    }
    ok(json!({ "queued": queued, "documents": docs, "merged": merged }))
}

/// `POST /v1/graph/sync-connectors` — 连接器结构同步触发器（read_only 档）。
///
/// CogMem 连接器为推送式（`/v1/ontology/sync` 由宿主推送 schema，无拉取通道），
/// 本端点刷新图谱视图所见的结构清单：各系统对象数、链接/实体/映射总数。
async fn sync_connectors(
    State(state): State<AppState>,
    Json(body): Json<Option<OverviewQuery>>,
) -> Response {
    let body = body.unwrap_or(OverviewQuery { workspace_id: None });
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    read_task!(state, ws, |conn: &Connection, ws: &str| -> Result<Value> {
        let count = |sql: &str| -> Result<i64> {
            conn.query_row(sql, params![ws], |r| r.get(0)).map_err(Into::into)
        };
        let mut ms = conn.prepare(
            "SELECT system_id, COUNT(*) FROM world_objects
             WHERE workspace_id = ?1 GROUP BY system_id ORDER BY system_id",
        )?;
        let systems: std::result::Result<Vec<Value>, _> = ms
            .query_map(params![ws], |r| {
                Ok(json!({ "system_id": r.get::<_, String>(0)?, "objects": r.get::<_, i64>(1)? }))
            })?
            .collect();
        let links = count("SELECT COUNT(*) FROM world_links WHERE workspace_id = ?1")?;
        let ents = count("SELECT COUNT(*) FROM canonical_entities WHERE workspace_id = ?1")?;
        let xrefs = count("SELECT COUNT(*) FROM entity_xref WHERE workspace_id = ?1")?;
        Ok(json!({
            "systems": systems?,
            "links": links,
            "entities": ents,
            "xrefs": xrefs,
            "synced_at": cogmem_core::store::actor::now_rfc3339(),
        }))
    })
}

/// P5 路由面：merge 进 routes::router（auth 中间件按 `/v1/graph/` 前缀治理档）。
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/graph/overview", get(overview))
        .route("/v1/graph/communities", get(communities))
        .route("/v1/graph/node/{id}", get(node_detail))
        .route("/v1/graph/objects", get(objects))
        .route("/v1/graph/entities", get(entities))
        .route("/v1/graph/relation-stats", get(relation_stats))
        .route("/v1/graph/communities/recompute", post(recompute_communities))
        .route("/v1/graph/entities/backfill", post(backfill_entities))
        .route("/v1/graph/entities/merge-scan", post(merge_scan_entities))
        .route("/v1/graph/entities/anchor-memories", post(anchor_memories))
        .route("/v1/graph/sync-connectors", post(sync_connectors))
}