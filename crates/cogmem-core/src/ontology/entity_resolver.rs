//! 实例级实体消歧（SPEC §3.2.2）。
//!
//! - **确定性唯一键**（tax_id / email / phone 等）精确匹配 → 自动合入
//!   `canonical_entities` + `entity_xref (verified=1)`；
//! - **仅名称相似** → 不自动合并，写 `world_proposals (kind='entity_merge')`
//!   待人工裁决（批审中心，Phase 4 UI）。

use std::collections::{BTreeMap, HashSet};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::{CogMemError, Result};

/// 确定性匹配键白名单（这些键相等即视为同一实体）。
pub const DETERMINISTIC_KEYS: &[&str] = &[
    "tax_id",
    "email",
    "phone",
    "unified_social_code",
    "id_number",
    "iban",
];

/// 名称相似仅触发合并提案的阈值（bigram Dice 系数）。
pub const NAME_MERGE_PROPOSAL_THRESHOLD: f64 = 0.85;

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceRegistration {
    pub system_id: String,
    /// world_objects.id
    pub object_id: String,
    /// 实体类型（如 "customer"），跨系统对齐的类别锚点
    pub object_type: String,
    pub canonical_name: String,
    pub external_pk: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    /// 匹配键（tax_id/email/phone/…）；仅 DETERMINISTIC_KEYS 参与自动合并
    #[serde(default)]
    pub match_keys: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EntityResolution {
    pub canonical_entity_id: String,
    pub created_entity: bool,
    pub xref_verified: bool,
    pub matched_keys: Vec<String>,
    /// 仅名称相似时生成的待审合并提案 id（不自动合并）
    pub merge_proposal_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct XrefView {
    pub canonical_entity_id: String,
    pub system_id: String,
    pub object_id: String,
    pub external_pk: String,
    pub verified: bool,
    pub confidence: f64,
}

struct EntityRow {
    id: String,
    object_type: String,
    canonical_name: String,
    match_keys: BTreeMap<String, String>,
}

fn load_entities(conn: &Connection, workspace_id: &str) -> Result<Vec<EntityRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, object_type, canonical_name, match_keys_json FROM canonical_entities
         WHERE workspace_id = ?1 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![workspace_id], |r| {
            let keys_json: String = r.get(3)?;
            let match_keys: BTreeMap<String, String> =
                serde_json::from_str(&keys_json).unwrap_or_default();
            Ok(EntityRow {
                id: r.get(0)?,
                object_type: r.get(1)?,
                canonical_name: r.get(2)?,
                match_keys,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

/// 注册一个业务系统实例：确定性键命中 → 合入既有实体；否则新建实体；
/// 仅名称相似 → 额外生成待审合并提案。xref 一律 verified=1（确定性路径）
/// 或 0（新建实体的首个 xref 仍为 verified=1，因为它是该实体的锚点）。
pub fn register_instance(
    conn: &mut Connection,
    workspace_id: &str,
    reg: &InstanceRegistration,
) -> Result<EntityResolution> {
    if reg.system_id.is_empty() || reg.external_pk.is_empty() || reg.object_type.is_empty() {
        return Err(CogMemError::Invalid(
            "system_id, object_type and external_pk are required".into(),
        ));
    }

    let entities = load_entities(conn, workspace_id)?;

    // 1) 确定性唯一键精确匹配（键序固定 → 结果确定）
    let mut matched_entity: Option<&EntityRow> = None;
    let mut matched_keys: Vec<String> = Vec::new();
    'outer: for (key, val) in &reg.match_keys {
        if !DETERMINISTIC_KEYS.contains(&key.as_str()) || val.is_empty() {
            continue;
        }
        for e in &entities {
            if e.match_keys.get(key).map(|v| v == val).unwrap_or(false) {
                matched_entity = Some(e);
                matched_keys.push(key.clone());
                break 'outer;
            }
        }
    }

    let mut merge_proposal_id = None;
    let (entity_id, created_entity) = match matched_entity {
        Some(e) => (e.id.clone(), false),
        None => {
            // 2) 仅名称相似 → 提案（不自动合并）
            let norm_new = normalize_name(&reg.canonical_name);
            let mut best: Option<(f64, &EntityRow)> = None;
            for e in &entities {
                let sim = bigram_dice(&norm_new, &normalize_name(&e.canonical_name));
                if sim >= NAME_MERGE_PROPOSAL_THRESHOLD && best.map(|(s, _)| sim > s).unwrap_or(true) {
                    best = Some((sim, e));
                }
            }
            if let Some((sim, existing)) = best {
                let payload = serde_json::json!({
                    "candidate": {
                        "canonical_name": reg.canonical_name,
                        "system_id": reg.system_id,
                        "external_pk": reg.external_pk,
                        "object_type": reg.object_type,
                    },
                    "existing_entity_id": existing.id,
                    "existing_name": existing.canonical_name,
                    "similarity": sim,
                    "basis": "name_similarity_only",
                });
                let pid = format!("prop_{}", ulid::Ulid::new());
                conn.execute(
                    "INSERT INTO world_proposals
                     (id, workspace_id, proposal_kind, target_id, payload_json, reason, origin_uri, confidence, status, created_at, updated_at)
                     VALUES (?1, ?2, 'entity_merge', ?3, ?4, ?5, 'ontology://entity-resolver', ?6, 'pending', ?7, ?7)",
                    params![
                        pid,
                        workspace_id,
                        existing.id,
                        payload.to_string(),
                        format!("name similarity {sim:.2} >= {:.2} (no deterministic key match)", NAME_MERGE_PROPOSAL_THRESHOLD),
                        0.6,
                        now(),
                    ],
                )?;
                merge_proposal_id = Some(pid);
            }
            // 3) 新建 canonical entity
            let new_id = format!("ent_{}", ulid::Ulid::new());
            let keys_json = serde_json::to_string(&reg.match_keys)?;
            let aliases_json = serde_json::to_string(&reg.aliases)?;
            conn.execute(
                "INSERT INTO canonical_entities
                 (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![new_id, workspace_id, reg.object_type, reg.canonical_name, aliases_json, keys_json, now()],
            )?;
            (new_id, true)
        }
    };

    // 4) xref upsert（UNIQUE 冲突时重锚定到当前实体并置 verified）
    conn.execute(
        "INSERT INTO entity_xref
         (id, workspace_id, canonical_entity_id, system_id, object_id, external_pk, confidence, verified)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1.0, 1)
         ON CONFLICT(workspace_id, system_id, object_id, external_pk)
         DO UPDATE SET canonical_entity_id = excluded.canonical_entity_id,
                       confidence = 1.0, verified = 1",
        params![
            format!("xrf_{}", ulid::Ulid::new()),
            workspace_id,
            entity_id,
            reg.system_id,
            reg.object_id,
            reg.external_pk,
        ],
    )?;

    Ok(EntityResolution {
        canonical_entity_id: entity_id,
        created_entity,
        xref_verified: true,
        matched_keys,
        merge_proposal_id,
    })
}

/// 按键解析 canonical entity（hop_planner / context_assembler 复用）。
pub fn resolve_by_keys(
    conn: &Connection,
    workspace_id: &str,
    keys: &BTreeMap<String, String>,
) -> Result<Option<(String, Vec<String>)>> {
    let entities = load_entities(conn, workspace_id)?;
    for (key, val) in keys {
        if !DETERMINISTIC_KEYS.contains(&key.as_str()) || val.is_empty() {
            continue;
        }
        for e in &entities {
            if e.match_keys.get(key).map(|v| v == val).unwrap_or(false) {
                return Ok(Some((e.id.clone(), vec![key.clone()])));
            }
        }
    }
    Ok(None)
}

pub fn xrefs_for_entity(
    conn: &Connection,
    workspace_id: &str,
    canonical_entity_id: &str,
) -> Result<Vec<XrefView>> {
    let mut stmt = conn.prepare(
        "SELECT canonical_entity_id, system_id, object_id, external_pk, verified, confidence
         FROM entity_xref
         WHERE workspace_id = ?1 AND canonical_entity_id = ?2
         ORDER BY system_id, external_pk",
    )?;
    let rows = stmt
        .query_map(params![workspace_id, canonical_entity_id], |r| {
            Ok(XrefView {
                canonical_entity_id: r.get(0)?,
                system_id: r.get(1)?,
                object_id: r.get(2)?,
                external_pk: r.get(3)?,
                verified: r.get::<_, i64>(4)? != 0,
                confidence: r.get(5)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

/// 实体类型查询（hop_planner 目标过滤用）。
pub fn entity_type_of(
    conn: &Connection,
    workspace_id: &str,
    canonical_entity_id: &str,
) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT object_type FROM canonical_entities
             WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, canonical_entity_id],
            |r| r.get(0),
        )
        .ok())
}

// ── 名称相似度（确定性 bigram Dice，无 LLM 依赖） ─────────────────────

/// 归一化：小写、去空白与常见标点/企业后缀噪声。
pub fn normalize_name(s: &str) -> String {
    let lowered = s.to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    for c in lowered.chars() {
        if c.is_whitespace() {
            continue;
        }
        // 常见企业后缀不参与相似度（避免"XX有限公司" vs "XX" 全等误判）
        out.push(c);
    }
    for suffix in ["有限公司", "股份有限公司", "集团", "公司", "ltd.", "ltd", "inc.", "inc", "corp.", "corp"] {
        if out.ends_with(suffix) && out.chars().count() > suffix.chars().count() {
            out.truncate(out.len() - suffix.len());
        }
    }
    out
}

/// bigram Dice 系数（0.0–1.0）。CJK 按字符、拉丁按字符同样适用。
pub fn bigram_dice(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let grams = |s: &str| -> Vec<String> {
        let chars: Vec<char> = s.chars().collect();
        if chars.len() == 1 {
            return vec![chars[0].to_string()];
        }
        chars.windows(2).map(|w| format!("{}{}", w[0], w[1])).collect()
    };
    let ga = grams(a);
    let gb = grams(b);
    let mut intersection = 0usize;
    let mut gb_counts: BTreeMap<String, usize> = BTreeMap::new();
    for g in &gb {
        *gb_counts.entry(g.clone()).or_default() += 1;
    }
    for g in &ga {
        if let Some(c) = gb_counts.get_mut(g) {
            if *c > 0 {
                intersection += 1;
                *c -= 1;
            }
        }
    }
    (2.0 * intersection as f64) / (ga.len() + gb.len()) as f64
}

/// 存量实体一次性治理扫描报告。
#[derive(Debug, Clone, Serialize)]
pub struct SimilarMergeScanReport {
    /// 扫描的实体数。
    pub entities_scanned: usize,
    /// 相似名对数（≥ [`NAME_MERGE_PROPOSAL_THRESHOLD`]）。
    pub similar_pairs: usize,
    /// 本次新入队 entity_merge 提案数。
    pub proposed: usize,
    /// 已有 pending 提案覆盖而跳过的相似对数。
    pub skipped_pending: usize,
}

/// 存量实体一次性治理扫描（确定性、幂等、无 LLM）：全库实体规范名两两
/// （[`normalize_name`] 后 [`bigram_dice`] ≥ [`NAME_MERGE_PROPOSAL_THRESHOLD`]），
/// 对无 pending entity_merge 提案的对入队一条提案（payload 与锚定 pass /
/// register_instance 同形——candidate 经 entity_id 定位，批审中心 UI 直接渲染）。
///
/// **不动图**：只写审阅队列，图在批审中心批准时才变（[`crate::ontology::proposal`]
/// 的 entity_merge 批准路：边重锚定 + 别名并集 + 候选删除）。
/// 幸存规则（确定性）：锚定边（ontology_anchor 入+出）多者幸存；平手取
/// id 字典序小者（先创建）。pending 提案已覆盖的对跳过（重跑幂等）。
pub fn propose_similar_entity_merges(
    conn: &mut Connection,
    workspace_id: &str,
) -> Result<SimilarMergeScanReport> {
    // 1) 全实体 + 锚定度（id, object_type, canonical_name, degree）
    let ents: Vec<(String, String, String, i64)> = {
        let mut s = conn.prepare(
            "SELECT id, object_type, canonical_name,
                    (SELECT COUNT(*) FROM cognitive_edges e
                      WHERE e.workspace_id = c.workspace_id AND e.edge_family = 'ontology_anchor'
                        AND (e.from_id = c.id OR e.to_id = c.id)) AS deg
             FROM canonical_entities c WHERE workspace_id = ?1 ORDER BY id",
        )?;
        let rows = s.query_map(params![workspace_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        rows.filter_map(|r| r.ok()).collect()
    };
    let norms: Vec<String> = ents.iter().map(|e| normalize_name(&e.2)).collect();
    // 2) pending entity_merge 提案 → 已覆盖实体对集合（(min,max) id）；
    //    payload 缺 entity_id（旧 xref 路提案）无法映射实体 id，不入集合
    let mut pending: HashSet<(String, String)> = HashSet::new();
    {
        let mut s = conn.prepare(
            "SELECT payload_json FROM world_proposals
             WHERE workspace_id = ?1 AND proposal_kind = 'entity_merge' AND status = 'pending'",
        )?;
        let rows = s.query_map(params![workspace_id], |r| r.get::<_, String>(0))?;
        for pj in rows.filter_map(|r| r.ok()) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&pj) {
                if let (Some(c), Some(e)) = (
                    v["candidate"]["entity_id"].as_str(),
                    v["existing_entity_id"].as_str(),
                ) {
                    pending.insert(if c < e {
                        (c.to_string(), e.to_string())
                    } else {
                        (e.to_string(), c.to_string())
                    });
                }
            }
        }
    }
    // 3) 两两扫描 → 入队（幸存 = 度高者；平手 id 小者）
    let mut pairs = 0usize;
    let mut proposed = 0usize;
    let mut skipped = 0usize;
    for i in 0..ents.len() {
        for j in (i + 1)..ents.len() {
            let sim = bigram_dice(&norms[i], &norms[j]);
            if sim < NAME_MERGE_PROPOSAL_THRESHOLD {
                continue;
            }
            pairs += 1;
            let (a_id, a_type, a_name, a_deg) = &ents[i];
            let (b_id, b_type, b_name, b_deg) = &ents[j];
            let key = if a_id < b_id {
                (a_id.clone(), b_id.clone())
            } else {
                (b_id.clone(), a_id.clone())
            };
            if pending.contains(&key) {
                skipped += 1;
                continue;
            }
            // a 幸存当且仅当：度更高，或平手且 id 更小
            let (cand_id, cand_type, cand_name, exist_id, exist_name) =
                if a_deg > b_deg || (a_deg == b_deg && a_id < b_id) {
                    (b_id, b_type, b_name, a_id, a_name)
                } else {
                    (a_id, a_type, a_name, b_id, b_name)
                };
            let payload = serde_json::json!({
                "candidate": {
                    "entity_id": cand_id,
                    "canonical_name": cand_name,
                    "object_type": cand_type,
                },
                "existing_entity_id": exist_id,
                "existing_name": exist_name,
                "similarity": sim,
                "basis": "name_similarity_only",
            });
            conn.execute(
                "INSERT INTO world_proposals
                 (id, workspace_id, proposal_kind, target_id, payload_json, reason, origin_uri, confidence, status, created_at, updated_at)
                 VALUES (?1, ?2, 'entity_merge', ?3, ?4, ?5, 'ontology://entity-retro-scan', 0.6, 'pending', ?6, ?6)",
                params![
                    format!("prop_{}", ulid::Ulid::new()),
                    workspace_id,
                    exist_id,
                    payload.to_string(),
                    format!(
                        "name similarity {sim:.2} >= {NAME_MERGE_PROPOSAL_THRESHOLD:.2} (retro scan, existing entities)"
                    ),
                    now(),
                ],
            )?;
            pending.insert(key); // 同次扫描内同对不重复入队
            proposed += 1;
        }
    }
    Ok(SimilarMergeScanReport {
        entities_scanned: ents.len(),
        similar_pairs: pairs,
        proposed,
        skipped_pending: skipped,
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

    fn ins_entity(c: &Connection, id: &str, name: &str) {
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES (?1, 'ws', '产品', ?2, '[]', '{}', 't')",
            params![id, name],
        )
        .unwrap();
    }

    #[test]
    fn dice_basics() {
        assert_eq!(bigram_dice("abc", "abc"), 1.0);
        assert_eq!(bigram_dice("", "abc"), 0.0);
        let sim = bigram_dice("鹅厂科技", "鹅厂科技");
        assert_eq!(sim, 1.0);
        let sim2 = bigram_dice("深圳市鹅厂科技有限公司", "深圳鹅厂科技");
        assert!(sim2 > 0.5 && sim2 < 1.0, "sim={sim2}");
    }

    #[test]
    fn normalize_strips_suffix() {
        assert_eq!(normalize_name("深圳市鹅厂有限公司"), "深圳市鹅厂");
        assert_eq!(normalize_name("Acme Corp."), "acme");
    }

    #[test]
    fn retro_scan_proposes_similar_pairs_and_is_idempotent() {
        let mut c = conn();
        // "Agent编排"(度1) ~ "Agent编排器"(度0)：dice 12/13 ≈ 0.92 → 候选 = 度低者
        ins_entity(&c, "ent_a", "Agent编排");
        ins_entity(&c, "ent_b", "Agent编排器");
        c.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES ('ce1', 'ws', 'u1', 'ent_a', 'ontology_anchor', 'mentions', 't')",
            [],
        )
        .unwrap();
        let rep = propose_similar_entity_merges(&mut c, "ws").unwrap();
        assert_eq!(rep.entities_scanned, 2, "{rep:?}");
        assert_eq!(rep.similar_pairs, 1, "{rep:?}");
        assert_eq!(rep.proposed, 1, "{rep:?}");
        assert_eq!(rep.skipped_pending, 0, "{rep:?}");
        let payload: String = c
            .query_row(
                "SELECT payload_json FROM world_proposals WHERE proposal_kind='entity_merge'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let pv: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(pv["candidate"]["entity_id"], "ent_b", "度低者为候选");
        assert_eq!(pv["existing_entity_id"], "ent_a", "度高者幸存");
        assert_eq!(pv["candidate"]["canonical_name"], "Agent编排器");
        assert!(pv["similarity"].as_f64().unwrap() >= 0.85, "{pv}");
        assert_eq!(pv["basis"], "name_similarity_only");
        // 幂等：重跑跳过（pending 提案已覆盖该对）
        let rep2 = propose_similar_entity_merges(&mut c, "ws").unwrap();
        assert_eq!(rep2.proposed, 0, "{rep2:?}");
        assert_eq!(rep2.skipped_pending, 1, "{rep2:?}");
    }

    #[test]
    fn retro_scan_tie_breaks_by_smaller_id() {
        let mut c = conn();
        // 度平手（均 0）：id 字典序小者（ent_a）幸存 → 候选 = ent_z
        ins_entity(&c, "ent_z", "Claude Codes");
        ins_entity(&c, "ent_a", "Claude Code");
        let rep = propose_similar_entity_merges(&mut c, "ws").unwrap();
        assert_eq!(rep.proposed, 1, "{rep:?}");
        let payload: String = c
            .query_row(
                "SELECT payload_json FROM world_proposals WHERE proposal_kind='entity_merge'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let pv: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(pv["candidate"]["entity_id"], "ent_z");
        assert_eq!(pv["existing_entity_id"], "ent_a");
    }

    #[test]
    fn retro_scan_ignores_dissimilar_pairs() {
        let mut c = conn();
        ins_entity(&c, "ent_a", "伍培境");
        ins_entity(&c, "ent_b", "卷屋科技");
        let rep = propose_similar_entity_merges(&mut c, "ws").unwrap();
        assert_eq!(rep.similar_pairs, 0, "{rep:?}");
        assert_eq!(rep.proposed, 0, "{rep:?}");
        let n: i64 = c
            .query_row("SELECT COUNT(*) FROM world_proposals", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }
}