//! 批审增量（FX2）：草稿入档与矛盾三选一（原型「待审中心」的经验入档与
//! 演化冲突两类队列的后端）。
//!
//! - [`list_drafts`]：草稿（`semantic_units.lifecycle_state='draft'`）统一列出，
//!   并附 `conflicts_with`（同主题 active 记忆，[`evolves::find_similar`] 口径）；
//! - [`decide`]：五种裁决，写路径必须经 Writer Actor 并收集 Outbox（RYOW 铁律 6）：
//!   - `archive` / `keep_both`：draft → active（draft 本就在 FTS 投影内，无需投影变更）；
//!   - `discard` / `keep_old`：draft → removed 并同步退出检索（SemanticRemove）；
//!   - `adopt_new`：同主题 active 记忆逐一 supersede（退出检索 + evolves/replaces 边）
//!     且 draft → active；无冲突对象时如实报 Conflict（应走 archive）。
//! - 幂等：同 (workspace, idempotency_key) 重放返回既有结果（`batch_runs` 台账，
//!   键前缀 `digest:` 与 bulkmem/bat 隔离）。

use rusqlite::{Connection, params};
use serde_json::{json, Value};

use crate::error::{CogMemError, Result};
use crate::memory::evolves;
use crate::store::projection::ProjectionEvent;

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 裁决动作白名单（非法值直接拒绝，绝不静默）。
pub const DECISIONS: [&str; 5] = ["archive", "discard", "adopt_new", "keep_old", "keep_both"];

/// 草稿列表（含同主题冲突对）：`conflicts_with` 非空即「矛盾三选一」对象。
pub fn list_drafts(conn: &Connection, workspace_id: &str) -> Result<Value> {
    let mut stmt = conn.prepare(
        "SELECT id, unit_type, gist, origin_uri, trust_tier, confidence, created_at
         FROM semantic_units
         WHERE workspace_id = ?1 AND lifecycle_state = 'draft'
         ORDER BY created_at",
    )?;
    let rows = stmt
        .query_map(params![workspace_id], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "unit_type": r.get::<_, String>(1)?,
                "gist": r.get::<_, String>(2)?,
                "origin_uri": r.get::<_, String>(3)?,
                "trust_tier": r.get::<_, String>(4)?,
                "confidence": r.get::<_, f64>(5)?,
                "created_at": r.get::<_, String>(6)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<Value>>();

    let mut items = Vec::with_capacity(rows.len());
    for mut item in rows {
        let id = item["id"].as_str().unwrap_or("").to_string();
        let gist = item["gist"].as_str().unwrap_or("").to_string();
        let conflicts: Vec<Value> = evolves::find_similar(conn, workspace_id, &gist, Some(&id))?
            .into_iter()
            .map(|(oid, ogist)| json!({ "id": oid, "gist": ogist }))
            .collect();
        if let Some(obj) = item.as_object_mut() {
            obj.insert("conflicts_with".into(), json!(conflicts));
        }
        items.push(item);
    }
    Ok(json!({ "workspace_id": workspace_id, "items": items }))
}

/// 草稿裁决（写路径；Outbox 由 Writer Actor 收集并 drain）。
pub fn decide(
    conn: &mut Connection,
    outbox: &mut Vec<ProjectionEvent>,
    workspace_id: &str,
    draft_id: &str,
    decision: &str,
    idempotency_key: &str,
) -> Result<Value> {
    if !DECISIONS.contains(&decision) {
        return Err(CogMemError::Invalid(format!(
            "unknown decision '{decision}' (expected one of {:?})",
            DECISIONS
        )));
    }
    if idempotency_key.trim().is_empty() {
        return Err(CogMemError::Invalid(
            "idempotency_key is required".into(),
        ));
    }
    let ledger_key = format!("digest:{idempotency_key}");

    // 重放：既有台账直接返回
    if let Some(saved) = conn
        .query_row(
            "SELECT result_json FROM batch_runs WHERE workspace_id = ?1 AND idempotency_key = ?2",
            params![workspace_id, ledger_key],
            |r| r.get::<_, String>(0),
        )
        .ok()
    {
        let mut v: Value = serde_json::from_str(&saved).unwrap_or_default();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("replayed".into(), json!(true));
        }
        return Ok(v);
    }

    // 草稿必须在位且仍处 draft（已裁决/不存在 → 409，前端刷新后重试）
    let state: Option<String> = conn
        .query_row(
            "SELECT lifecycle_state FROM semantic_units WHERE id = ?1 AND workspace_id = ?2",
            params![draft_id, workspace_id],
            |r| r.get(0),
        )
        .ok();
    let Some(state) = state else {
        return Err(CogMemError::NotFound(format!(
            "draft memory {draft_id} not found in workspace {workspace_id}"
        )));
    };
    if state != "draft" {
        return Err(CogMemError::Conflict(format!(
            "memory {draft_id} is '{state}', not 'draft'"
        )));
    }

    let ts = now();
    let mut superseded: Vec<String> = Vec::new();

    match decision {
        "archive" | "keep_both" => {
            // draft → active：draft 本就在 FTS 投影内（active/draft 同权索引），无投影变更
            promote(conn, workspace_id, draft_id, &ts)?;
        }
        "discard" | "keep_old" => {
            // 拒绝新草稿：removed 并同步退出检索（RYOW）
            conn.execute(
                "UPDATE semantic_units SET lifecycle_state = 'removed', updated_at = ?3
                 WHERE id = ?1 AND workspace_id = ?2",
                params![draft_id, workspace_id, ts],
            )?;
            outbox.push(ProjectionEvent::SemanticRemove {
                workspace_id: workspace_id.to_string(),
                id: draft_id.to_string(),
            });
        }
        _ => {
            // adopt_new：同主题 active 逐一 supersede（退出检索 + 演化边），草稿转正
            let conflicts =
                evolves::find_similar(conn, workspace_id, &draft_gist(conn, draft_id)?, None)?;
            if conflicts.is_empty() {
                return Err(CogMemError::Conflict(
                    "no conflicting active memory found; use 'archive' instead".into(),
                ));
            }
            for (old_id, _old_gist) in &conflicts {
                evolves::supersede(conn, outbox, workspace_id, old_id, draft_id, &ts)?;
                superseded.push(old_id.clone());
            }
            promote(conn, workspace_id, draft_id, &ts)?;
        }
    }

    let report = json!({
        "id": draft_id,
        "workspace_id": workspace_id,
        "decision": decision,
        "superseded": superseded,
        "replayed": false,
    });
    conn.execute(
        "INSERT INTO batch_runs (id, workspace_id, idempotency_key, result_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            format!("bat_{}", ulid::Ulid::new()),
            workspace_id,
            ledger_key,
            report.to_string(),
            ts,
        ],
    )?;
    Ok(report)
}

/// draft → active（仅 draft 态可转正；0 行 = 状态已变，409）。
/// L1 认识论归因：批审转正 = 人工背书 → epistemics.adoption 升
/// `digest_promoted`（speaker/basis 保留；旧草稿无标注时按 note 底座补齐）。
fn promote(conn: &Connection, workspace_id: &str, draft_id: &str, ts: &str) -> Result<()> {
    let n = conn.execute(
        "UPDATE semantic_units SET lifecycle_state = 'active', updated_at = ?3
         WHERE id = ?1 AND workspace_id = ?2 AND lifecycle_state = 'draft'",
        params![draft_id, workspace_id, ts],
    )?;
    if n == 0 {
        return Err(CogMemError::Conflict(format!(
            "memory {draft_id} left draft state concurrently"
        )));
    }
    if let Ok(meta) = conn.query_row::<String, _, _>(
        "SELECT metadata_json FROM semantic_units WHERE id = ?1 AND workspace_id = ?2",
        params![draft_id, workspace_id],
        |r| r.get(0),
    ) {
        let prev = serde_json::from_str::<serde_json::Value>(&meta)
            .ok()
            .and_then(|m| m.get("epistemics").cloned())
            .unwrap_or_else(|| serde_json::json!({}));
        let speaker = prev
            .get("speaker")
            .and_then(|s| s.as_str())
            .unwrap_or("note");
        let basis = prev
            .get("basis")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let ep = crate::memory::retrieval::epistemics(speaker, "digest_promoted", basis);
        let merged = crate::memory::retrieval::set_epistemics(&meta, &ep);
        conn.execute(
            "UPDATE semantic_units SET metadata_json = ?3 WHERE id = ?1 AND workspace_id = ?2",
            params![draft_id, workspace_id, merged],
        )?;
    }
    Ok(())
}

/// 取草稿 gist（adopt_new 的冲突扫描输入）。
fn draft_gist(conn: &Connection, draft_id: &str) -> Result<String> {
    conn.query_row(
        "SELECT gist FROM semantic_units WHERE id = ?1",
        params![draft_id],
        |r| r.get(0),
    )
    .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::backup;
    use crate::store::projection::ProjectionEngine;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_CHAT).unwrap();
        backup::ensure_search_table(&c).unwrap();
        c
    }

    fn seed_unit(c: &Connection, id: &str, gist: &str, state: &str) {
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', 'learning', ?2, 'x', 'o', ?3, 't', 't', 't')",
            params![id, gist, state],
        )
        .unwrap();
    }

    #[test]
    fn list_drafts_reports_conflict_pairs() {
        let c = conn();
        seed_unit(&c, "su_old", "紧急备件采购特批上限 100000 元", "active");
        seed_unit(&c, "su_draft", "紧急备件采购特批上限 150000 元", "draft");
        seed_unit(&c, "su_other", "无关记忆：周报用简洁表格", "draft");

        let v = list_drafts(&c, "ws").unwrap();
        let items = v["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        let conflict_item = items.iter().find(|i| i["id"] == "su_draft").unwrap();
        let conflicts = conflict_item["conflicts_with"].as_array().unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0]["id"], "su_old");
        let plain = items.iter().find(|i| i["id"] == "su_other").unwrap();
        assert_eq!(plain["conflicts_with"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn archive_promotes_draft_without_projection_change() {
        let mut c = conn();
        seed_unit(&c, "su_draft", "工单驳回必须选择退回分类枚举", "draft");
        let mut outbox = Vec::new();
        let r = decide(&mut c, &mut outbox, "ws", "su_draft", "archive", "k1").unwrap();
        assert_eq!(r["decision"], "archive");
        assert_eq!(r["replayed"], false);
        assert!(outbox.is_empty(), "draft→active needs no FTS event");
        let st: String = c
            .query_row("SELECT lifecycle_state FROM semantic_units WHERE id='su_draft'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(st, "active");
        // L1：批审转正 = 人工背书 → epistemics.adoption 升 digest_promoted
        //（旧草稿无标注 → speaker 按 note 底座补齐）
        let meta: String = c
            .query_row("SELECT metadata_json FROM semantic_units WHERE id='su_draft'", [], |r| r.get(0))
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&meta).unwrap();
        assert_eq!(v["epistemics"]["speaker"], "note");
        assert_eq!(v["epistemics"]["adoption"], "digest_promoted");
        // 同键重放 → replayed，不二次迁移
        let r2 = decide(&mut c, &mut outbox, "ws", "su_draft", "archive", "k1").unwrap();
        assert_eq!(r2["replayed"], true);
        // 异键再裁 → 409（已非 draft）
        let err = decide(&mut c, &mut outbox, "ws", "su_draft", "archive", "k2");
        assert!(err.is_err());
    }

    #[test]
    fn discard_removes_draft_and_exits_search() {
        let mut c = conn();
        seed_unit(&c, "su_draft", "测试环境临时网关地址", "draft");
        // 先入投影（模拟 draft 已可见），裁决后必须退出（RYOW）
        backup::rebuild(&c).unwrap();
        let mut outbox = Vec::new();
        decide(&mut c, &mut outbox, "ws", "su_draft", "discard", "k1").unwrap();
        assert_eq!(outbox.len(), 1);
        let st: String = c
            .query_row("SELECT lifecycle_state FROM semantic_units WHERE id='su_draft'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(st, "removed");
        // drain 后检索不可见
        let mut fts = crate::store::projection::FtsProjection::default();
        for ev in &outbox {
            fts.apply(&c, ev).unwrap();
        }
        let hits = backup::search(&c, "ws", "临时网关", None).unwrap();
        assert!(hits.is_empty(), "discarded draft must exit search: {hits:?}");
    }

    #[test]
    fn adopt_new_supersedes_conflicts_and_promotes() {
        let mut c = conn();
        seed_unit(&c, "su_old", "紧急备件采购特批上限 100000 元", "active");
        seed_unit(&c, "su_draft", "紧急备件采购特批上限 150000 元", "draft");
        let mut outbox = Vec::new();
        let r = decide(&mut c, &mut outbox, "ws", "su_draft", "adopt_new", "k1").unwrap();
        assert_eq!(r["decision"], "adopt_new");
        assert_eq!(r["superseded"], json!(["su_old"]));
        let (st_old, by): (String, Option<String>) = c
            .query_row(
                "SELECT lifecycle_state, superseded_by FROM semantic_units WHERE id='su_old'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(st_old, "superseded");
        assert_eq!(by.as_deref(), Some("su_draft"));
        let st_new: String = c
            .query_row("SELECT lifecycle_state FROM semantic_units WHERE id='su_draft'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(st_new, "active");
        // 旧版退出检索 + 演化边在位
        assert!(outbox.iter().any(|e| matches!(
            e,
            ProjectionEvent::SemanticRemove { id, .. } if id == "su_old"
        )));
        let edges: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges WHERE edge_family='evolves' AND from_id='su_old' AND to_id='su_draft'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edges, 1);
    }

    #[test]
    fn keep_old_discards_draft_keep_both_promotes() {
        let mut c = conn();
        seed_unit(&c, "su_old", "紧急备件采购特批上限 100000 元", "active");
        seed_unit(&c, "su_d1", "紧急备件采购特批上限 150000 元", "draft");
        seed_unit(&c, "su_d2", "紧急备件采购特批上限 160000 元", "draft");
        let mut outbox = Vec::new();
        decide(&mut c, &mut outbox, "ws", "su_d1", "keep_old", "k1").unwrap();
        decide(&mut c, &mut outbox, "ws", "su_d2", "keep_both", "k2").unwrap();
        let st1: String = c
            .query_row("SELECT lifecycle_state FROM semantic_units WHERE id='su_d1'", [], |r| r.get(0))
            .unwrap();
        let st2: String = c
            .query_row("SELECT lifecycle_state FROM semantic_units WHERE id='su_d2'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(st1, "removed");
        assert_eq!(st2, "active");
        // keep_both 不动旧版
        let st_old: String = c
            .query_row("SELECT lifecycle_state FROM semantic_units WHERE id='su_old'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(st_old, "active");
    }

    #[test]
    fn adopt_new_without_conflict_is_honest_conflict() {
        let mut c = conn();
        seed_unit(&c, "su_lonely", "完全独立的记忆内容", "draft");
        let mut outbox = Vec::new();
        let err = decide(&mut c, &mut outbox, "ws", "su_lonely", "adopt_new", "k1");
        assert!(err.is_err(), "no-conflict adopt_new must not silently pass");
        // 非法裁决与空键拒绝
        assert!(decide(&mut c, &mut outbox, "ws", "su_lonely", "explode", "k2").is_err());
        assert!(decide(&mut c, &mut outbox, "ws", "su_lonely", "archive", "  ").is_err());
    }
}