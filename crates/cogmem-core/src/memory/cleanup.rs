//! 数据质量批量治理（digest 批审「低风险清理」子流后端）：
//! 机器形态记忆扫描 + 批量静音/软删。
//!
//! Zero-LLM、确定性、幂等（[`batch_runs`] 台账，`digestcleanup:` 键前缀
//! 隔离，与 `distill:` / `bulkmem:` 先例一致）。RYOW：每个落账 id 推
//! `SemanticRemove` 投影事件（检索/图投影即刻退出，与单条静音同口径）。
//!
//! - [`machine_scan`]：读路径。活跃（lifecycle_state='active'）且非静音
//!   记忆中 gist 为机器形态者；判定共用 [`crate::textshape::is_machine_shaped`]
//!   （蒸馏闸门与 wiki 净化同一真相）。
//! - [`cleanup_apply`]：写路径（Writer Actor 内调用）。`mute` = 置
//!   muted=1（可逆，「不再召回」同语义）；`delete` = 软删
//!   lifecycle_state='removed'（P2 批量删除同语义，真相保留）。
//!   缺失/已处理 id 进 skipped 报告（再跑收敛到同一末态，不报错）。

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::{CogMemError, Result};
use crate::store::actor::now_rfc3339;
use crate::store::projection::ProjectionEvent;
use crate::textshape::is_machine_shaped;

/// gist 预览截断长度（按字符，CJK 安全）。
const GIST_PREVIEW: usize = 160;
/// 单次清理 ids 上限（防误传巨值；与 P2 批量同口径）。
pub const MAX_CLEANUP_IDS: usize = 500;

/// 机器形态扫描条目（REST `GET /v1/digest/machine-scan` 的 items 元素）。
#[derive(Debug, Clone, Serialize)]
pub struct MachineScanItem {
    pub id: String,
    pub gist_preview: String,
    pub unit_type: String,
    pub created_at: String,
}

/// 机器形态记忆扫描（读路径）：活跃非静音、gist 机器形态。
pub fn machine_scan(conn: &Connection, ws: &str) -> Result<Vec<MachineScanItem>> {
    let mut stmt = conn.prepare(
        "SELECT id, gist, unit_type, created_at FROM semantic_units
         WHERE workspace_id = ?1 AND lifecycle_state = 'active' AND muted = 0
         ORDER BY created_at DESC, id DESC",
    )?;
    let rows = stmt
        .query_map(params![ws], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .filter(|(_, gist, _, _)| is_machine_shaped(gist))
        .map(|(id, gist, unit_type, created_at)| MachineScanItem {
            gist_preview: preview(&gist),
            id,
            unit_type,
            created_at,
        })
        .collect();
    Ok(rows)
}

fn preview(gist: &str) -> String {
    let mut s: String = gist.chars().take(GIST_PREVIEW).collect();
    if gist.chars().count() > GIST_PREVIEW {
        s.push('…');
    }
    s
}

/// 跳过项（id + 原因）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkippedItem {
    pub id: String,
    /// missing | removed | already_muted
    pub reason: String,
}

/// 批量清理报告（REST `POST /v1/digest/cleanup/apply` 响应）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupReport {
    /// mute | delete
    pub action: String,
    /// 本次落账条数
    pub ok: usize,
    /// 落账 ids（输入序，去重后）
    pub ids: Vec<String>,
    pub skipped: Vec<SkippedItem>,
    pub replayed: bool,
}

/// 批量清理（写路径：Writer Actor 内调用；RYOW Outbox 推投影退出）。
///
/// 幂等：同 (workspace, idempotency_key) 重放返回既有结果（replayed=true）；
/// 逐 id 读当前态再决策（missing/removed/already_muted → skipped），
/// 任意次重跑收敛到同一末态。
pub fn cleanup_apply(
    conn: &mut Connection,
    ws: &str,
    ids: &[String],
    action: &str,
    idempotency_key: &str,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<CleanupReport> {
    if !matches!(action, "mute" | "delete") {
        return Err(CogMemError::Invalid(format!(
            "unknown action: {action} (mute | delete)"
        )));
    }
    if idempotency_key.trim().is_empty() {
        return Err(CogMemError::Invalid(
            "idempotency_key is required".into(),
        ));
    }
    if ids.is_empty() {
        return Err(CogMemError::Invalid("ids is empty".into()));
    }
    if ids.len() > MAX_CLEANUP_IDS {
        return Err(CogMemError::Invalid(format!(
            "too many ids (max {MAX_CLEANUP_IDS})"
        )));
    }
    let ledger_key = format!("digestcleanup:{idempotency_key}");

    // 重放：既有台账直接返回
    if let Some(saved) = conn
        .query_row(
            "SELECT result_json FROM batch_runs
              WHERE workspace_id = ?1 AND idempotency_key = ?2",
            params![ws, ledger_key],
            |r| r.get::<_, String>(0),
        )
        .ok()
    {
        let mut rep: CleanupReport = serde_json::from_str(&saved)?;
        rep.replayed = true;
        return Ok(rep);
    }

    // 去重保序，逐 id 读当前态 → 只落差额（幂等收敛）
    let mut uniq: Vec<&str> = Vec::with_capacity(ids.len());
    for id in ids.iter().map(|s| s.as_str()) {
        if !uniq.contains(&id) {
            uniq.push(id);
        }
    }

    let now = now_rfc3339();
    let mut applied: Vec<String> = Vec::new();
    let mut skipped: Vec<SkippedItem> = Vec::new();
    {
        let tx = conn.transaction()?;
        for id in &uniq {
            let row: Option<(i64, String)> = tx
                .query_row(
                    "SELECT muted, lifecycle_state FROM semantic_units
                      WHERE workspace_id = ?1 AND id = ?2",
                    params![ws, id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            let Some((muted, state)) = row else {
                skipped.push(SkippedItem {
                    id: id.to_string(),
                    reason: "missing".into(),
                });
                continue;
            };
            if state == "removed" {
                skipped.push(SkippedItem {
                    id: id.to_string(),
                    reason: "removed".into(),
                });
                continue;
            }
            if action == "mute" && muted != 0 {
                skipped.push(SkippedItem {
                    id: id.to_string(),
                    reason: "already_muted".into(),
                });
                continue;
            }
            if action == "delete" {
                tx.execute(
                    "UPDATE semantic_units SET lifecycle_state = 'removed', updated_at = ?3
                      WHERE workspace_id = ?1 AND id = ?2",
                    params![ws, id, now],
                )?;
            } else {
                tx.execute(
                    "UPDATE semantic_units SET muted = 1, updated_at = ?3
                      WHERE workspace_id = ?1 AND id = ?2",
                    params![ws, id, now],
                )?;
            }
            applied.push(id.to_string());
            // RYOW：检索/图投影即刻退出（与单条静音 MemoryMute 同口径）
            outbox.push(ProjectionEvent::SemanticRemove {
                workspace_id: ws.to_string(),
                id: id.to_string(),
            });
        }
        tx.commit()?;
    }

    let report = CleanupReport {
        action: action.into(),
        ok: applied.len(),
        ids: applied,
        skipped,
        replayed: false,
    };
    conn.execute(
        "INSERT INTO batch_runs (id, workspace_id, idempotency_key, result_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            format!("bat_{}", ulid::Ulid::new()),
            ws,
            ledger_key,
            serde_json::to_string(&report)?,
            now,
        ],
    )?;
    tracing::info!(
        workspace_id = ws,
        action,
        ok = report.ok,
        skipped = report.skipped.len(),
        "digest cleanup applied"
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    fn seed_mem(c: &Connection, id: &str, gist: &str, state: &str, muted: i64) {
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, muted, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', 'learning', ?2, 'x', 'o', ?3, ?4, 't', 't', 't')",
            params![id, gist, state, muted],
        )
        .unwrap();
    }

    #[test]
    fn machine_scan_lists_active_unmuted_machine_shaped_only() {
        let c = conn();
        seed_mem(&c, "su_j1", r#"{"stdout": "pid 33292\nhealth 200"}"#, "active", 0);
        seed_mem(&c, "su_j2", "构建失败\\n必须检查日志", "active", 0);
        seed_mem(&c, "su_h1", "我偏好 PDF 报表，一律用 PDF 格式", "active", 0);
        seed_mem(&c, "su_m1", r#"{"stdout": "muted junk"}"#, "active", 1);
        seed_mem(&c, "su_a1", r#"{"archived": true}"#, "archived", 0);

        let mut items = machine_scan(&c, "ws").unwrap();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["su_j1", "su_j2"], "人话/静音/归档不得入扫描");
        assert_eq!(items[0].unit_type, "learning");
        assert!(!items[0].gist_preview.is_empty());
        assert!(!items[0].created_at.is_empty());
    }

    #[test]
    fn cleanup_mute_applies_and_pushes_ryow_events() {
        let mut c = conn();
        seed_mem(&c, "su_j1", r#"{"stdout": "junk1"}"#, "active", 0);
        seed_mem(&c, "su_j2", r#"{"stdout": "junk2"}"#, "active", 0);
        let ids = vec!["su_j1".to_string(), "su_j2".to_string()];

        let mut outbox = Vec::new();
        let rep = cleanup_apply(&mut c, "ws", &ids, "mute", "k1", &mut outbox).unwrap();
        assert_eq!(rep.action, "mute");
        assert_eq!(rep.ok, 2);
        assert_eq!(rep.ids, ids);
        assert!(rep.skipped.is_empty());
        assert!(!rep.replayed);
        assert_eq!(
            outbox.iter().filter(|e| matches!(e, ProjectionEvent::SemanticRemove { .. })).count(),
            2,
            "每个落账 id 一条 RYOW 退出事件"
        );
        let muted: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM semantic_units WHERE muted = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(muted, 2);
    }

    #[test]
    fn cleanup_delete_soft_removes() {
        let mut c = conn();
        seed_mem(&c, "su_j1", r#"{"stdout": "junk"}"#, "active", 0);
        let mut outbox = Vec::new();
        let rep = cleanup_apply(&mut c, "ws", &["su_j1".to_string()], "delete", "k2", &mut outbox)
            .unwrap();
        assert_eq!(rep.ok, 1);
        let state: String = c
            .query_row("SELECT lifecycle_state FROM semantic_units WHERE id = 'su_j1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(state, "removed", "delete 为软删（P2 同语义，真相保留）");
        assert!(outbox
            .iter()
            .any(|e| matches!(e, ProjectionEvent::SemanticRemove { id, .. } if id == "su_j1")));
    }

    #[test]
    fn cleanup_is_idempotent_and_converges() {
        let mut c = conn();
        seed_mem(&c, "su_j1", r#"{"stdout": "junk"}"#, "active", 0);
        let ids = vec!["su_j1".to_string(), "su_ghost".to_string()];

        let mut outbox = Vec::new();
        let rep = cleanup_apply(&mut c, "ws", &ids, "mute", "k3", &mut outbox).unwrap();
        assert_eq!(rep.ok, 1);
        assert_eq!(rep.skipped.len(), 1);
        assert_eq!(rep.skipped[0].reason, "missing");

        // 同 key 重放 → replayed，不再落账
        let rep2 = cleanup_apply(&mut c, "ws", &ids, "mute", "k3", &mut outbox).unwrap();
        assert!(rep2.replayed);
        assert_eq!(rep2.ok, rep.ok);
        assert_eq!(rep2.ids, rep.ids);

        // 新 key 再跑已静音 id → skipped（收敛，不报错不重复）
        let rep3 = cleanup_apply(&mut c, "ws", &["su_j1".to_string()], "mute", "k4", &mut outbox)
            .unwrap();
        assert_eq!(rep3.ok, 0);
        assert_eq!(rep3.skipped[0].reason, "already_muted");
        assert_eq!(outbox.len(), 1, "重放/收敛不再推投影事件");
    }

    #[test]
    fn cleanup_validates_input() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let ids = vec!["su_x".to_string()];
        assert!(matches!(
            cleanup_apply(&mut c, "ws", &ids, "destroy", "k", &mut outbox),
            Err(CogMemError::Invalid(_))
        ));
        assert!(matches!(
            cleanup_apply(&mut c, "ws", &[], "mute", "k", &mut outbox),
            Err(CogMemError::Invalid(_))
        ));
        assert!(matches!(
            cleanup_apply(&mut c, "ws", &ids, "mute", "   ", &mut outbox),
            Err(CogMemError::Invalid(_))
        ));
        let many: Vec<String> = (0..=MAX_CLEANUP_IDS).map(|i| format!("su_{i}")).collect();
        assert!(matches!(
            cleanup_apply(&mut c, "ws", &many, "mute", "k", &mut outbox),
            Err(CogMemError::Invalid(_))
        ));
    }
}