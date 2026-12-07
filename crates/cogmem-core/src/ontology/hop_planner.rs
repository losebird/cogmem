//! 跨系统多跳查询规划（SPEC §3.2.2）：跨系统查询前先经 `entity_xref`
//! 把外部主键翻译成 canonical entity，再沿实体扩展到其他系统的实例。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;

use super::entity_resolver;

#[derive(Debug, Clone, Serialize)]
pub struct HopLeg {
    pub system_id: String,
    pub object_id: String,
    pub external_pk: String,
    pub canonical_entity_id: String,
    pub verified: bool,
}

/// 单跳翻译：(system_id, external_pk) → canonical entity 锚点。
pub fn translate(
    conn: &Connection,
    workspace_id: &str,
    system_id: &str,
    external_pk: &str,
) -> Result<Option<HopLeg>> {
    let leg = conn
        .query_row(
            "SELECT canonical_entity_id, system_id, object_id, external_pk, verified
             FROM entity_xref
             WHERE workspace_id = ?1 AND system_id = ?2 AND external_pk = ?3",
            params![workspace_id, system_id, external_pk],
            |r| {
                Ok(HopLeg {
                    canonical_entity_id: r.get(0)?,
                    system_id: r.get(1)?,
                    object_id: r.get(2)?,
                    external_pk: r.get(3)?,
                    verified: r.get::<_, i64>(4)? != 0,
                })
            },
        )
        .ok();
    Ok(leg)
}

/// 多跳规划：从 (from_system, from_pk) 出发，经 canonical entity 找到
/// `to_object_type` 类型实体在其他系统的全部已验证实例。
///
/// 返回 `None` = 不可达（起点无 xref 或目标类型无实例）；
/// `Some(legs)` = legs[0] 为起点锚定，其余为目标系统实例（100% 连通即
/// 验收门禁：同一 tax_id 的 CRM 客户与 ERP 客户必须互相可达）。
pub fn plan_multi_hop(
    conn: &Connection,
    workspace_id: &str,
    from_system: &str,
    from_pk: &str,
    to_object_type: &str,
) -> Result<Option<Vec<HopLeg>>> {
    // hop 1：起点 (system, pk) → canonical entity 翻译
    let Some(start) = translate(conn, workspace_id, from_system, from_pk)? else {
        return Ok(None);
    };

    // hop 2：沿实体扩展，找目标类型的其他系统实例
    let xrefs = entity_resolver::xrefs_for_entity(conn, workspace_id, &start.canonical_entity_id)?;
    let mut found = Vec::new();
    for x in xrefs {
        if !x.verified || x.system_id == from_system {
            continue; // 跨系统才有"多跳"意义
        }
        let t = entity_resolver::entity_type_of(conn, workspace_id, &x.canonical_entity_id)?;
        if t.as_deref() == Some(to_object_type) {
            found.push(HopLeg {
                system_id: x.system_id,
                object_id: x.object_id,
                external_pk: x.external_pk,
                canonical_entity_id: x.canonical_entity_id,
                verified: x.verified,
            });
        }
    }

    if found.is_empty() {
        // 无跨系统实例：起点自身即目标类型也算连通（单系统场景）
        let start_type =
            entity_resolver::entity_type_of(conn, workspace_id, &start.canonical_entity_id)?;
        return Ok(if start_type.as_deref() == Some(to_object_type) {
            Some(vec![start])
        } else {
            None
        });
    }

    let mut legs = vec![start];
    legs.extend(found);
    Ok(Some(legs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::entity_resolver::{InstanceRegistration, register_instance};
    use std::collections::BTreeMap;

    fn setup() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        // 两个系统的 customer 对象
        c.execute(
            "INSERT INTO world_objects (id, workspace_id, system_id, name, display_name, primary_key, fields_json, updated_at)
             VALUES ('obj_crm', 'ws', 'crm', 'customer', '客户', 'id', '[]', 't')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO world_objects (id, workspace_id, system_id, name, display_name, primary_key, fields_json, updated_at)
             VALUES ('obj_erp', 'ws', 'erp', 'customer', '客户', 'id', '[]', 't')",
            [],
        )
        .unwrap();
        c
    }

    fn reg(system: &str, obj: &str, pk: &str, tax: &str) -> InstanceRegistration {
        let mut keys = BTreeMap::new();
        keys.insert("tax_id".to_string(), tax.to_string());
        InstanceRegistration {
            system_id: system.into(),
            object_id: obj.into(),
            object_type: "customer".into(),
            canonical_name: "鹅厂".into(),
            external_pk: pk.into(),
            aliases: vec![],
            match_keys: keys,
        }
    }

    #[test]
    fn multihop_connects_crm_and_erp_via_tax_id() {
        let mut c = setup();
        let r1 = register_instance(&mut c, "ws", &reg("crm", "obj_crm", "crm_881", "91440300TXY")).unwrap();
        let r2 = register_instance(&mut c, "ws", &reg("erp", "obj_erp", "erp_204", "91440300TXY")).unwrap();
        assert_eq!(r1.canonical_entity_id, r2.canonical_entity_id, "same tax_id must merge");
        assert!(!r2.created_entity);

        let plan = plan_multi_hop(&c, "ws", "crm", "crm_881", "customer").unwrap();
        let plan = plan.expect("plan must connect");
        assert!(plan.iter().any(|l| l.system_id == "crm" && l.external_pk == "crm_881"));
        assert!(plan.iter().any(|l| l.system_id == "erp" && l.external_pk == "erp_204"));
        assert!(plan.iter().all(|l| l.verified));
    }

    #[test]
    fn multihop_unreachable_returns_none() {
        let mut c = setup();
        register_instance(&mut c, "ws", &reg("crm", "obj_crm", "crm_881", "91111111")).unwrap();
        let plan = plan_multi_hop(&c, "ws", "crm", "crm_881", "supplier").unwrap();
        assert!(plan.is_none());
        let plan2 = plan_multi_hop(&c, "ws", "unknown-sys", "x", "customer").unwrap();
        assert!(plan2.is_none());
    }
}