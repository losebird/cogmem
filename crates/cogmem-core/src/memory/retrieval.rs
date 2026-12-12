//! 检索侧记忆治理（SPEC §5.1 `ContextChips`「不再召回 (/mute)」、§3.3.1
//! 混合检索过滤 `muted=1` 与 `superseded`）。
//!
//! 静音是**可逆**的用户偏好（区别于 redact 级联擦除的不可逆隐私删除）：
//! 只置 `muted=1`，真相保留；检索面立即生效（RYOW：经 Writer Actor
//! 推 `SemanticRemove` 退出 FTS 投影）。company 级红线不走记忆检索
//! （ContextPack 100% 全量注入且锁定），故静音无法屏蔽制度。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::{CogMemError, Result};
use crate::store::projection::ProjectionEvent;

#[derive(Debug, Clone, Serialize)]
pub struct MuteReport {
    pub memory_id: String,
    pub unit_type: String,
    pub muted: bool,
}

/// 静音一条语义记忆（ContextChips「不再召回」）。
/// 投影清理由调用方（Writer Actor 命令）负责推 Outbox。
pub fn mute_semantic(
    conn: &Connection,
    workspace_id: &str,
    memory_id: &str,
) -> Result<MuteReport> {
    let row: Option<(String,)> = conn
        .query_row(
            "SELECT unit_type FROM semantic_units
             WHERE workspace_id = ?1 AND id = ?2 AND lifecycle_state != 'removed'",
            params![workspace_id, memory_id],
            |r| Ok((r.get(0)?,)),
        )
        .ok();
    let Some((unit_type,)) = row else {
        return Err(CogMemError::NotFound(format!(
            "memory {memory_id} not found in workspace {workspace_id}"
        )));
    };
    let changed = conn.execute(
        "UPDATE semantic_units SET muted = 1, updated_at = ?3 WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, memory_id, crate::store::actor::now_rfc3339()],
    )?;
    Ok(MuteReport {
        memory_id: memory_id.to_string(),
        unit_type,
        muted: changed > 0,
    })
}

/// 取消静音（恢复召回）。
pub fn unmute_semantic(conn: &Connection, workspace_id: &str, memory_id: &str) -> Result<MuteReport> {
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM semantic_units WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, memory_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if exists == 0 {
        return Err(CogMemError::NotFound(format!(
            "memory {memory_id} not found in workspace {workspace_id}"
        )));
    }
    conn.execute(
        "UPDATE semantic_units SET muted = 0, updated_at = ?3 WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, memory_id, crate::store::actor::now_rfc3339()],
    )?;
    Ok(MuteReport {
        memory_id: memory_id.to_string(),
        unit_type: String::new(),
        muted: false,
    })
}

/// 静音状态查询（检索/ContextPack 前的过滤依据；FTS 投影经 Outbox 同步）。
pub fn is_muted(conn: &Connection, workspace_id: &str, memory_id: &str) -> Result<bool> {
    let muted: Option<i64> = conn
        .query_row(
            "SELECT muted FROM semantic_units WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, memory_id],
            |r| r.get(0),
        )
        .ok();
    Ok(muted.unwrap_or(0) != 0)
}

/// 治理级 supersede 报告（旧版退出检索、演化链留痕）。
#[derive(Debug, Clone, Serialize)]
pub struct SupersedeReport {
    pub memory_id: String,
    pub superseded_by: String,
    pub unit_type: String,
    pub superseded: bool,
}

/// 治理级 supersede（active-vs-active：旧记忆被新记忆取代，保留演化链）。
/// 校验——旧必须 active（非 active → Conflict，不存在 → NotFound）、新必须
/// 存在且 active/draft、自取代拒绝。投影清理由 [`evolves::supersede`] 推
/// `SemanticRemove`（RYOW：旧版即刻退出检索），调用方（Writer Actor）负责
/// drain。与 mute（可逆隐藏、无链）互补：本动作是带 superseded_by 指针 +
/// evolves/replaces 边的状态迁移，供去重/规则纠错类治理使用。
pub fn supersede_semantic(
    conn: &Connection,
    workspace_id: &str,
    old_id: &str,
    new_id: &str,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<SupersedeReport> {
    if old_id == new_id {
        return Err(CogMemError::Invalid(
            "memory cannot supersede itself".into(),
        ));
    }
    let old: Option<(String, String)> = conn
        .query_row(
            "SELECT unit_type, lifecycle_state FROM semantic_units
             WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, old_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let Some((old_type, old_state)) = old else {
        return Err(CogMemError::NotFound(format!(
            "memory {old_id} not found in workspace {workspace_id}"
        )));
    };
    if old_state != "active" {
        return Err(CogMemError::Conflict(format!(
            "memory {old_id} is '{old_state}', not 'active'"
        )));
    }
    let new_state: Option<String> = conn
        .query_row(
            "SELECT lifecycle_state FROM semantic_units
             WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, new_id],
            |r| r.get(0),
        )
        .ok();
    match new_state.as_deref() {
        Some("active") | Some("draft") => {}
        Some(s) => {
            return Err(CogMemError::Conflict(format!(
                "superseded_by target {new_id} is '{s}' (need active|draft)"
            )))
        }
        None => {
            return Err(CogMemError::NotFound(format!(
                "superseded_by target {new_id} not found in workspace {workspace_id}"
            )))
        }
    }
    crate::memory::evolves::supersede(
        conn,
        outbox,
        workspace_id,
        old_id,
        new_id,
        &crate::store::actor::now_rfc3339(),
    )?;
    Ok(SupersedeReport {
        memory_id: old_id.to_string(),
        superseded_by: new_id.to_string(),
        unit_type: old_type,
        superseded: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
             VALUES ('su_m1', 'ws', 'learning', '某 客户 偏好', 'x', 'o', 't', 't', 't')",
            [],
        )
        .unwrap();
        c
    }

    #[test]
    fn mute_then_unmute_roundtrip() {
        let mut c = conn();
        let rep = mute_semantic(&mut c, "ws", "su_m1").unwrap();
        assert!(rep.muted);
        assert!(is_muted(&c, "ws", "su_m1").unwrap());

        // FTS 重建口径：muted 单元不再入索引
        let indexed: i64 = {
            let rep = crate::store::backup::rebuild(&c).unwrap();
            rep.semantic_units
        };
        assert_eq!(indexed, 0);

        unmute_semantic(&mut c, "ws", "su_m1").unwrap();
        assert!(!is_muted(&c, "ws", "su_m1").unwrap());
        let rep = crate::store::backup::rebuild(&c).unwrap();
        assert_eq!(rep.semantic_units, 1);
    }

    #[test]
    fn mute_missing_memory_is_404() {
        let mut c = conn();
        let err = mute_semantic(&mut c, "ws", "su_nope").unwrap_err();
        assert!(matches!(err, CogMemError::NotFound(_)));
        // 跨工作区不可静音他人记忆
        let err = mute_semantic(&mut c, "other-ws", "su_m1").unwrap_err();
        assert!(matches!(err, CogMemError::NotFound(_)));
    }

    fn seed_states(c: &Connection) {
        for (id, lc) in [
            ("su_old", "active"),
            ("su_new", "active"),
            ("su_drf", "draft"),
            ("su_sup", "superseded"),
        ] {
            c.execute(
                "INSERT INTO semantic_units
                   (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state,
                    created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'ws', 'fact', ?1, 'x', 'o', ?2, 't', 't', 't')",
                params![id, lc],
            )
            .unwrap();
        }
    }

    /// 治理级 supersede：状态迁移 + superseded_by 指针 + evolves/replaces 边 +
    /// RYOW SemanticRemove；FTS 重建口径 superseded 不入索引。
    #[test]
    fn supersede_semantic_chains_and_removes_from_index() {
        let c = conn();
        seed_states(&c);
        let mut outbox = Vec::new();
        let rep = supersede_semantic(&c, "ws", "su_old", "su_new", &mut outbox).unwrap();
        assert!(rep.superseded);
        assert_eq!(rep.superseded_by, "su_new");
        assert_eq!(rep.unit_type, "fact");
        let (st, by): (String, Option<String>) = c
            .query_row(
                "SELECT lifecycle_state, superseded_by FROM semantic_units WHERE id='su_old'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(st, "superseded");
        assert_eq!(by.as_deref(), Some("su_new"));
        let edges: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges
                  WHERE from_id='su_old' AND to_id='su_new'
                    AND edge_family='evolves' AND edge_kind='replaces'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edges, 1, "演化链边");
        assert!(
            outbox
                .iter()
                .any(|e| matches!(e, ProjectionEvent::SemanticRemove { id, .. } if id == "su_old")),
            "RYOW：旧版必须推 SemanticRemove"
        );
        // FTS 重建口径：su_m1(draft)+su_new(active)+su_drf(draft) 入索引，
        // su_old/su_sup(superseded) 不入
        let indexed = crate::store::backup::rebuild(&c).unwrap().semantic_units;
        assert_eq!(indexed, 3, "superseded 不入索引");
    }

    /// 治理级 supersede 校验：自取代/旧不存在/跨区/旧非 active/新不存在/新非 active。
    #[test]
    fn supersede_semantic_validation() {
        let c = conn();
        seed_states(&c);
        let mut outbox = Vec::new();
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_old", "su_old", &mut outbox),
            Err(CogMemError::Invalid(_))
        ));
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_nope", "su_drf", &mut outbox),
            Err(CogMemError::NotFound(_))
        ));
        // 跨工作区看不到旧记忆
        assert!(matches!(
            supersede_semantic(&c, "other-ws", "su_old", "su_drf", &mut outbox),
            Err(CogMemError::NotFound(_))
        ));
        // 旧非 active → Conflict
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_drf", "su_old", &mut outbox),
            Err(CogMemError::Conflict(_))
        ));
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_sup", "su_old", &mut outbox),
            Err(CogMemError::Conflict(_))
        ));
        // 新不存在 → NotFound；新已 superseded → Conflict
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_old", "su_nope", &mut outbox),
            Err(CogMemError::NotFound(_))
        ));
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_old", "su_sup", &mut outbox),
            Err(CogMemError::Conflict(_))
        ));
        // draft 作新 allowed（draft 检索可见）；成功后旧退出
        let rep = supersede_semantic(&c, "ws", "su_old", "su_drf", &mut outbox).unwrap();
        assert_eq!(rep.superseded_by, "su_drf");
    }
}