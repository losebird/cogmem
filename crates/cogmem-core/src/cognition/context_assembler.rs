//! `ContextPack 2.0`（SPEC §3.3.1）：确定性定轨 + `world_policies`
//! **100% 全量注入** + 混合检索（Phase 1/2 为 BM25；DiskANN/图锚点重排
//! 属 Phase 3 fastembed 启用后接入）+ `match_reason` 归因标签 + 三档围栏。

use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::ontology::{entity_extract, entity_resolver};
use crate::store::{bridges, vfs::READ_BUDGET_BYTES};

/// 上下文组装意图。
#[derive(Debug, Clone, Deserialize, Default)]
pub struct Intent {
    pub workspace_id: String,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub object_id: Option<String>,
    #[serde(default)]
    pub action_id: Option<String>,
    /// 实体锚点匹配键（tax_id/email/phone…）
    #[serde(default)]
    pub match_keys: BTreeMap<String, String>,
    #[serde(default)]
    pub caller_id: String,
    #[serde(default)]
    pub session_id: String,
}

/// 制度注入（`[TRUSTED_POLICY]` 锁定不可剔除；company 级恒 locked）。
#[derive(Debug, Clone, Serialize)]
pub struct PolicyInjection {
    pub policy_id: String,
    pub scope_tier: String,
    pub effect: String,
    pub title: String,
    pub rule_text: String,
    pub doc_uri: String,
    pub locked: bool,
    pub trust_tier: &'static str,
}

/// 记忆命中（带归因标签）。
#[derive(Debug, Clone, Serialize)]
pub struct MemoryHit {
    pub id: String,
    pub kind: &'static str, // "semantic" | "trace"
    pub snippet: String,
    pub match_reason: String,
    /// 真相源信任档：自有记忆 verified_memory / 摄取语料 untrusted_corpus
    pub trust_tier: String,
    /// 经 memory_bridges 跨区桥接命中的来源工作区（自有命中为 null）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_bridge: Option<String>,
}

/// 实体锚点（跨系统 xref 摘要）。
#[derive(Debug, Clone, Serialize)]
pub struct EntityAnchor {
    pub canonical_entity_id: String,
    pub object_type: String,
    pub canonical_name: String,
    pub xrefs: Vec<entity_resolver::XrefView>,
}

/// 文档实体上下文（实体辅助检索）：查询命中的文档实体 + 关系 + top 锚定单元。
#[derive(Debug, Clone, Serialize)]
pub struct DocEntityContext {
    pub canonical_entity_id: String,
    pub object_type: String,
    pub canonical_name: String,
    pub relations: Vec<RelationView>,
    pub anchored_units: Vec<AnchoredUnitRef>,
}

/// 实体间关系视图（ontology_anchor 关系边，双向均收）。
#[derive(Debug, Clone, Serialize)]
pub struct RelationView {
    pub rel: String,
    pub peer_id: String,
    pub peer_name: String,
}

/// 实体锚定单元引用（top N，gist 截断）。
#[derive(Debug, Clone, Serialize)]
pub struct AnchoredUnitRef {
    pub id: String,
    pub gist: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Fence {
    /// 存在 company 级红线 → 上下文胶囊锁定不可剔除
    pub trusted_policy_locked: bool,
    pub read_budget_bytes: usize,
    pub max_memories: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextPack {
    /// Phase 2 恒为 "ready"（元认知仲裁在 precheck/arbiter）
    pub mode: &'static str,
    pub policies: Vec<PolicyInjection>,
    pub memories: Vec<MemoryHit>,
    pub entities: Vec<EntityAnchor>,
    /// 文档实体上下文（查询命中文档实体时非空；无命中不序列化）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub doc_entities: Vec<DocEntityContext>,
    pub fence: Fence,
}

const MAX_MEMORIES: usize = 20;

pub fn assemble(conn: &Connection, intent: &Intent) -> Result<ContextPack> {
    assemble_with_query_embedding(conn, intent, None)
}

/// 向量增强组装（A2 API embeddings 档）：qvec=None → 与 [`assemble`] 完全一致。
pub fn assemble_with_query_embedding(
    conn: &Connection,
    intent: &Intent,
    qvec: Option<&crate::embed::embedder::QueryEmbedding>,
) -> Result<ContextPack> {
    // ── 1) 制度 100% 全量注入（确定性定轨，不参与检索排序） ──
    let mut stmt = conn.prepare(
        "SELECT id, scope_tier, effect, title, rule_text, doc_uri
         FROM world_policies
         WHERE workspace_id = ?1 AND lifecycle_state = 'active'
         ORDER BY CASE scope_tier WHEN 'company' THEN 0 WHEN 'workspace' THEN 1 ELSE 2 END,
                  CASE effect WHEN 'deny' THEN 0 WHEN 'require' THEN 1 ELSE 2 END",
    )?;
    let policies = stmt
        .query_map(params![intent.workspace_id], |r| {
            let tier: String = r.get(1)?;
            Ok(PolicyInjection {
                policy_id: r.get(0)?,
                locked: tier == "company",
                scope_tier: tier,
                effect: r.get(2)?,
                title: r.get(3)?,
                rule_text: r.get(4)?,
                doc_uri: r.get(5)?,
                trust_tier: "trusted_policy",
            })
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();

    // ── 2) 记忆混合检索（BM25 + 显式桥接；过滤 muted/superseded 由 search 内部保证；
    // qvec 在时为 RRF 融合——match_reason 保留 bm25 前缀，融合模式下代表混合召回） ──
    let mut memories = Vec::new();
    if let Some(q) = intent.query.as_deref().filter(|q| !q.trim().is_empty()) {
        let hits = bridges::search_bridged(
            conn,
            &intent.workspace_id,
            q,
            Some(MAX_MEMORIES),
            qvec,
        )?;
        for h in hits {
            memories.push(MemoryHit {
                id: h.ref_id,
                kind: if h.kind == "semantic" { "semantic" } else { "trace" },
                snippet: h.snippet,
                match_reason: format!("bm25:{q}"),
                // 信任档透出真相源标注（ingest 语料 = untrusted_corpus，防指令注入）
                trust_tier: h.trust_tier,
                via_bridge: h.via_bridge,
            });
        }
    }

    // ── 3) 实体锚点（match_keys → canonical entity → xrefs） ──
    let mut entities = Vec::new();
    if let Some((entity_id, _keys)) =
        entity_resolver::resolve_by_keys(conn, &intent.workspace_id, &intent.match_keys)?
    {
        if let Some(anchor) = load_anchor(conn, &intent.workspace_id, &entity_id)? {
            entities.push(anchor);
        }
    }

    // ── 4) 文档实体上下文（实体辅助检索）：查询命中的文档实体 + 关系 + top 锚定单元 ──
    let mut doc_entities = Vec::new();
    if let Some(q) = intent.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        for ent in entity_extract::match_entities(conn, &intent.workspace_id, q)? {
            let mut rs = conn.prepare(
                "SELECT e.edge_kind,
                        CASE WHEN e.from_id = ?2 THEN e.to_id ELSE e.from_id END,
                        c.canonical_name
                   FROM cognitive_edges e
                   JOIN canonical_entities c
                     ON c.id = CASE WHEN e.from_id = ?2 THEN e.to_id ELSE e.from_id END
                  WHERE e.workspace_id = ?1 AND e.edge_family = 'ontology_anchor'
                    AND e.edge_kind <> 'mentions' AND (e.from_id = ?2 OR e.to_id = ?2)
                  ORDER BY e.id LIMIT 8",
            )?;
            let relations: Vec<RelationView> = rs
                .query_map(params![&intent.workspace_id, &ent.id], |r| {
                    Ok(RelationView {
                        rel: r.get::<_, String>(0)?,
                        peer_id: r.get::<_, String>(1)?,
                        peer_name: r.get::<_, String>(2)?,
                    })
                })?
                .filter_map(|r| r.ok())
                .collect();
            let anchored_units = entity_extract::anchored_units(
                conn,
                &intent.workspace_id,
                &ent.id,
                3,
            )?
            .into_iter()
            .map(|(id, gist, _, _)| AnchoredUnitRef { id, gist })
            .collect();
            doc_entities.push(DocEntityContext {
                canonical_entity_id: ent.id,
                object_type: ent.object_type,
                canonical_name: ent.name,
                relations,
                anchored_units,
            });
        }
    }

    let trusted_policy_locked = policies.iter().any(|p| p.locked);
    Ok(ContextPack {
        mode: "ready",
        policies,
        memories,
        entities,
        doc_entities,
        fence: Fence {
            trusted_policy_locked,
            read_budget_bytes: READ_BUDGET_BYTES,
            max_memories: MAX_MEMORIES,
        },
    })
}

fn load_anchor(
    conn: &Connection,
    workspace_id: &str,
    entity_id: &str,
) -> Result<Option<EntityAnchor>> {
    let row = conn
        .query_row(
            "SELECT object_type, canonical_name FROM canonical_entities
             WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, entity_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .ok();
    let Some((object_type, canonical_name)) = row else {
        return Ok(None);
    };
    Ok(Some(EntityAnchor {
        canonical_entity_id: entity_id.to_string(),
        object_type,
        canonical_name,
        xrefs: entity_resolver::xrefs_for_entity(conn, workspace_id, entity_id)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::policy_compiler::{PolicyInput, compile_and_store};

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        c
    }

    #[test]
    fn policies_are_fully_injected_with_lock_flags() {
        let mut c = conn();
        compile_and_store(
            &mut c,
            "ws",
            &PolicyInput {
                scope_tier: "company".into(),
                effect: "deny".into(),
                title: "红线".into(),
                rule_text: "禁止跳过特批".into(),
                rule_expr_json: None,
                target_object_id: None,
                target_action_id: None,
                doc_uri: "doc://采购制度#12".into(),
                effective_from: None,
                effective_to: None,
            },
        )
        .unwrap();
        compile_and_store(
            &mut c,
            "ws",
            &PolicyInput {
                scope_tier: "personal".into(),
                effect: "warn".into(),
                title: "个人偏好".into(),
                rule_text: "早报里带上待办".into(),
                rule_expr_json: None,
                target_object_id: None,
                target_action_id: None,
                doc_uri: String::new(),
                effective_from: None,
                effective_to: None,
            },
        )
        .unwrap();

        let pack = assemble(
            &c,
            &Intent {
                workspace_id: "ws".into(),
                ..Default::default()
            },
        )
        .unwrap();
        // 100% 全量注入：两条都进，与检索无关
        assert_eq!(pack.policies.len(), 2);
        assert!(pack.policies.iter().any(|p| p.locked && p.scope_tier == "company"));
        assert!(!pack.policies.iter().any(|p| p.scope_tier == "personal" && p.locked));
        assert!(pack.fence.trusted_policy_locked);
        assert_eq!(pack.mode, "ready");
    }

    #[test]
    fn entity_anchor_resolved_via_match_keys() {
        use crate::ontology::entity_resolver::{InstanceRegistration, register_instance};
        let mut c = conn();
        let mut keys = BTreeMap::new();
        keys.insert("tax_id".to_string(), "91440300TXY".to_string());
        register_instance(
            &mut c,
            "ws",
            &InstanceRegistration {
                system_id: "crm".into(),
                object_id: "obj_crm".into(),
                object_type: "customer".into(),
                canonical_name: "鹅厂".into(),
                external_pk: "crm_881".into(),
                aliases: vec![],
                match_keys: keys.clone(),
            },
        )
        .unwrap();

        let pack = assemble(
            &c,
            &Intent {
                workspace_id: "ws".into(),
                match_keys: keys,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(pack.entities.len(), 1);
        assert_eq!(pack.entities[0].canonical_name, "鹅厂");
        assert_eq!(pack.entities[0].xrefs.len(), 1);
    }

    /// 文档实体上下文：查询命中文档实体 → doc_entities 带关系 + 锚定单元；
    /// 无查询 → 空（不序列化）。
    #[test]
    fn doc_entities_populated_for_matched_query() {
        let c = conn();
        // 带查询的 assemble 走 BM25 检索路径 → 需要 search_fts
        crate::store::backup::ensure_search_table(&c).unwrap();
        c.execute(
            "INSERT INTO semantic_units (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES ('u0', 'ws', 'context', 'ACME 发布说明', 'x', 'ingest://doc.md#0', 'active', 't', 't', 't')",
            [],
        )
        .unwrap();
        for (id, name, ty) in [("e1", "ACME", "组织"), ("e2", "Beta", "组织")] {
            c.execute(
                "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
                 VALUES (?1, 'ws', ?2, ?3, '[]', '{}', 't')",
                params![id, ty, name],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
             VALUES ('ce1', 'ws', 'u0', 'e1', 'ontology_anchor', 'mentions', 0.8, 't')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
             VALUES ('ce2', 'ws', 'e1', 'e2', 'ontology_anchor', '创立', 0.7, 't')",
            [],
        )
        .unwrap();
        let pack = assemble(
            &c,
            &Intent {
                workspace_id: "ws".into(),
                query: Some("ACME".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(pack.doc_entities.len(), 1);
        let de = &pack.doc_entities[0];
        assert_eq!(de.canonical_name, "ACME");
        assert_eq!(de.relations.len(), 1);
        assert_eq!(de.relations[0].rel, "创立");
        assert_eq!(de.relations[0].peer_name, "Beta");
        assert_eq!(de.anchored_units.len(), 1);
        assert_eq!(de.anchored_units[0].id, "u0");
        let pack2 = assemble(&c, &Intent { workspace_id: "ws".into(), ..Default::default() }).unwrap();
        assert!(pack2.doc_entities.is_empty(), "无查询 → 空");
    }
}