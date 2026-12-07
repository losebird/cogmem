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
}