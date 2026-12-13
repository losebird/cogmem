//! L2 跨系统关联提案（SPEC §3.2.1 的确定性启发式部分；LLM 增强提案
//! 经 `rig-core` 属 Zero-LLM 降级之上的增强路径，Phase 3 接入）。
//!
//! 启发式：不同系统的对象若共享同名字段（归一化后），提出
//! `world_proposals (kind='link')` 待审提案——如 CRM `customer.tax_id`
//! ↔ ERP `order.tax_id`。幂等：同签名提案存在即跳过。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[derive(Debug, Clone, Serialize)]
pub struct ProposalRow {
    pub proposal_id: String,
    pub from_object_id: String,
    pub from_system: String,
    pub to_object_id: String,
    pub to_system: String,
    pub field: String,
}

fn normalize_field(name: &str) -> String {
    name.trim().to_lowercase().replace(['-', ' '], "_")
}

/// 通用技术字段停列：跨系统必然同名但对业务对齐无意义（噪声提案）。
const FIELD_DENYLIST: &[&str] = &["id", "uuid", "key", "created_at", "updated_at", "row_id"];

/// 扫描跨系统同名共享字段，生成 link 提案（默认上限 50 条防刷屏）。
pub fn propose_cross_system_links(
    conn: &mut Connection,
    workspace_id: &str,
    limit: Option<usize>,
) -> Result<Vec<ProposalRow>> {
    let limit = limit.unwrap_or(50).min(200);

    // 载入全部对象及其字段
    let mut stmt = conn.prepare(
        "SELECT id, system_id, name, fields_json FROM world_objects WHERE workspace_id = ?1",
    )?;
    let objects = stmt
        .query_map(params![workspace_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();

    // 已存在的 link（任意状态）与待审提案签名
    let mut existing_links: Vec<(String, String)> = Vec::new();
    {
        let mut s = conn.prepare(
            "SELECT from_object_id, to_object_id FROM world_links WHERE workspace_id = ?1",
        )?;
        existing_links = s
            .query_map(params![workspace_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(|r| r.ok())
            .collect();
    }
    let mut pending_sigs: Vec<String> = Vec::new();
    {
        let mut s = conn.prepare(
            "SELECT payload_json FROM world_proposals
             WHERE workspace_id = ?1 AND proposal_kind = 'link' AND status = 'pending'",
        )?;
        pending_sigs = s
            .query_map(params![workspace_id], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .collect();
    }

    let mut out = Vec::new();
    'outer: for (i, (id_a, sys_a, name_a, fields_a)) in objects.iter().enumerate() {
        let fields_a: serde_json::Value = serde_json::from_str(fields_a).unwrap_or_default();
        let names_a: Vec<String> = fields_a
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|f| f.get("name").and_then(|v| v.as_str()).map(normalize_field))
                    .filter(|f| !FIELD_DENYLIST.contains(&f.as_str()))
                    .collect()
            })
            .unwrap_or_default();

        for (id_b, sys_b, _name_b, fields_b) in objects.iter().skip(i + 1) {
            if sys_a == sys_b {
                continue; // 仅跨系统
            }
            let fields_b: serde_json::Value = serde_json::from_str(fields_b).unwrap_or_default();
            let names_b: Vec<String> = fields_b
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|f| f.get("name").and_then(|v| v.as_str()).map(normalize_field))
                        .collect()
                })
                .unwrap_or_default();

            for field in &names_a {
                if !names_b.contains(field) || field.is_empty() {
                    continue;
                }
                // 幂等签名：对象对（有序）+ 字段
                let (from, to) = if id_a <= id_b { (id_a, id_b) } else { (id_b, id_a) };
                let sig = format!("{from}|{to}|{field}");
                let sig_rev = format!("{to}|{from}|{field}");
                if existing_links.contains(&(from.clone(), to.clone()))
                    || existing_links.contains(&(to.clone(), from.clone()))
                    || pending_sigs.iter().any(|p| p.contains(&sig) || p.contains(&sig_rev))
                {
                    continue;
                }
                let pid = format!("prop_{}", ulid::Ulid::new());
                let payload = serde_json::json!({
                    "sig": sig,
                    "from_object_id": from, "to_object_id": to, "field": field,
                    // 消费方契约（approve_link 反序列化要 from_field/to_field）：
                    // same_field_name 关系两端即同一共享字段。缺了这两个键，
                    // 派生出的提案批准时 400 "link payload malformed"——
                    // 生产/消费契约断裂，提案永远批不掉（2026-12-13 活体发现）。
                    "from_field": field, "to_field": field,
                    "relation": "same_field_name",
                });
                conn.execute(
                    "INSERT INTO world_proposals
                     (id, workspace_id, proposal_kind, target_id, payload_json, reason, origin_uri, confidence, status, created_at, updated_at)
                     VALUES (?1, ?2, 'link', ?3, ?4, ?5, 'ontology://link-proposer', 0.5, 'pending', ?6, ?6)",
                    params![
                        pid,
                        workspace_id,
                        from,
                        payload.to_string(),
                        format!("cross-system shared field '{field}'"),
                        now(),
                    ],
                )?;
                out.push(ProposalRow {
                    proposal_id: pid,
                    from_object_id: from.clone(),
                    from_system: sys_a.clone(),
                    to_object_id: to.clone(),
                    to_system: sys_b.clone(),
                    field: field.clone(),
                });
                if out.len() >= limit {
                    break 'outer;
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::sync_schema::{
        ActionSchema, FieldSchema, LinkSchema, ObjectSchema, SchemaSyncInput, sync_schema,
    };

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    fn sync_system(c: &mut Connection, system: &str, field: &str) {
        let input = SchemaSyncInput {
            system_id: system.into(),
            account_fingerprint: String::new(),
            objects: vec![ObjectSchema {
                name: "customer".into(),
                display_name: String::new(),
                primary_key: "id".into(),
                aliases: vec![],
                fields: vec![
                    FieldSchema { name: "id".into(), field_type: "string".into(), enum_values: vec![] },
                    FieldSchema { name: field.into(), field_type: "string".into(), enum_values: vec![] },
                ],
            }],
            links: vec![],
            actions: vec![],
        };
        sync_schema(c, "ws", &input).unwrap();
    }

    /// 生产/消费契约端到端：派生的 link 提案必须能被 approve_proposal 批准
    /// 并落成 world_links 行。旧测试只测推导不测批准，payload 缺
    /// from_field/to_field 的断裂就是这样活下来的（批准 400）。
    #[test]
    fn derived_link_proposal_is_approvable_end_to_end() {
        let mut c = conn();
        sync_system(&mut c, "crm", "tax_id");
        sync_system(&mut c, "erp", "tax_id");
        let proposals = propose_cross_system_links(&mut c, "ws", None).unwrap();
        assert_eq!(proposals.len(), 1);

        let report = crate::ontology::proposal::approve_proposal(
            &mut c,
            "ws",
            &proposals[0].proposal_id,
        )
        .expect("derived link proposal must be approvable");
        assert!(report.applied);
        assert_eq!(report.proposal_kind, "link");

        let (rel, ff, tf, origin): (String, String, String, String) = c
            .query_row(
                "SELECT relation, from_field, to_field, origin FROM world_links
                 WHERE workspace_id='ws'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .expect("world_links row must exist after approval");
        assert_eq!(rel, "same_field_name");
        assert_eq!(ff, "tax_id");
        assert_eq!(tf, "tax_id");
        assert_eq!(origin, "proposal");
    }

    #[test]
    fn proposes_and_is_idempotent() {
        let mut c = conn();
        sync_system(&mut c, "crm", "tax_id");
        sync_system(&mut c, "erp", "tax_id");

        let proposals = propose_cross_system_links(&mut c, "ws", None).unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].field, "tax_id");

        // 再跑一次：不重复提案
        let again = propose_cross_system_links(&mut c, "ws", None).unwrap();
        assert!(again.is_empty(), "proposal must be idempotent");
    }

    #[test]
    fn existing_link_suppresses_proposal() {
        let mut c = conn();
        sync_system(&mut c, "crm", "tax_id");
        sync_system(&mut c, "erp", "tax_id");
        // 手工建一条已有 link
        let (crm_id, erp_id): (String, String) = c
            .query_row(
                "SELECT (SELECT id FROM world_objects WHERE system_id='crm'), (SELECT id FROM world_objects WHERE system_id='erp')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        c.execute(
            "INSERT INTO world_links (id, workspace_id, from_object_id, to_object_id, relation, from_field, to_field, cardinality, origin, status)
             VALUES ('lnk_x', 'ws', ?1, ?2, 'manual', 'tax_id', 'tax_id', '1:1', 'manual', 'active')",
            params![&crm_id, &erp_id],
        )
        .unwrap();
        let proposals = propose_cross_system_links(&mut c, "ws", None).unwrap();
        assert!(proposals.is_empty());
    }
}