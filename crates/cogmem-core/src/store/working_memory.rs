//! 分节工作记忆 `today.md`（SPEC §5.1 P0「共享工作记忆」、§3.4）。
//!
//! 严格分离两节：
//! - `human_pinned_md`：人工置顶区，**AI 禁改**（API 层仅 admin 可写，且上限 800 字）；
//! - `ai_brief_md`：AI 每日晨报区（sleep_worker 只更新此节）。
//!
//! 并发保护：`expected_revision` 乐观锁，不匹配 → [`CogMemError::Conflict`]（HTTP 409）。

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::{CogMemError, Result};

/// 人工置顶区字数上限（SPEC：上限 800 字）。
pub const HUMAN_PINNED_MAX_CHARS: usize = 800;

#[derive(Debug, Clone, Serialize)]
pub struct WorkingMemory {
    pub workspace_id: String,
    pub space_id: String,
    pub human_pinned_md: String,
    pub ai_brief_md: String,
    pub revision: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WorkingMemoryPutReq {
    #[serde(default)]
    pub space_id: Option<String>,
    /// 仅 admin（人工）可提交；`None` 表示本节不动（AI 路径永远为 None → 禁改置顶区）。
    #[serde(default)]
    pub human_pinned_md: Option<String>,
    #[serde(default)]
    pub ai_brief_md: Option<String>,
    /// 乐观锁：必须等于当前 revision，否则 409。
    pub expected_revision: i64,
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 确保 (workspace, space) 行存在（幂等）。
pub fn ensure_row(conn: &Connection, workspace_id: &str, space_id: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO working_memory
         (workspace_id, space_id, human_pinned_md, ai_brief_md, revision, updated_at)
         VALUES (?1, ?2, '', '', 1, ?3)",
        params![workspace_id, space_id, now_rfc3339()],
    )?;
    Ok(())
}

pub fn get(conn: &Connection, workspace_id: &str, space_id: &str) -> Result<WorkingMemory> {
    ensure_row(conn, workspace_id, space_id)?;
    conn.query_row(
        "SELECT workspace_id, space_id, human_pinned_md, ai_brief_md, revision, updated_at
         FROM working_memory WHERE workspace_id = ?1 AND space_id = ?2",
        params![workspace_id, space_id],
        |r| {
            Ok(WorkingMemory {
                workspace_id: r.get(0)?,
                space_id: r.get(1)?,
                human_pinned_md: r.get(2)?,
                ai_brief_md: r.get(3)?,
                revision: r.get(4)?,
                updated_at: r.get(5)?,
            })
        },
    ).map_err(Into::into)
}

/// 条件更新：revision 不匹配 → Conflict；返回更新后的完整行。
pub fn put(
    conn: &Connection,
    workspace_id: &str,
    req: WorkingMemoryPutReq,
) -> Result<WorkingMemory> {
    let space_id = req.space_id.as_deref().unwrap_or("default");

    if let Some(h) = &req.human_pinned_md {
        if h.chars().count() > HUMAN_PINNED_MAX_CHARS {
            return Err(CogMemError::Invalid(format!(
                "human_pinned_md exceeds {} chars (got {})",
                HUMAN_PINNED_MAX_CHARS,
                h.chars().count()
            )));
        }
    }

    ensure_row(conn, workspace_id, space_id)?;
    let now = now_rfc3339();
    let changed = conn.execute(
        "UPDATE working_memory
         SET human_pinned_md = COALESCE(?1, human_pinned_md),
             ai_brief_md = COALESCE(?2, ai_brief_md),
             revision = revision + 1,
             updated_at = ?3
         WHERE workspace_id = ?4 AND space_id = ?5 AND revision = ?6",
        params![req.human_pinned_md, req.ai_brief_md, now, workspace_id, space_id, req.expected_revision],
    )?;
    if changed == 0 {
        return Err(CogMemError::Conflict(format!(
            "working_memory revision mismatch (expected {})",
            req.expected_revision
        )));
    }
    get(conn, workspace_id, space_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn
    }

    #[test]
    fn put_conflicts_on_stale_revision() {
        let conn = temp_conn();
        let wm = put(&conn, "ws", WorkingMemoryPutReq {
            space_id: None,
            human_pinned_md: Some("目标 A".into()),
            ai_brief_md: None,
            expected_revision: 1,
        }).unwrap();
        assert_eq!(wm.revision, 2);
        let err = put(&conn, "ws", WorkingMemoryPutReq {
            space_id: None,
            human_pinned_md: Some("目标 B".into()),
            ai_brief_md: None,
            expected_revision: 1, // 过期
        }).unwrap_err();
        assert!(matches!(err, CogMemError::Conflict(_)));
    }

    #[test]
    fn ai_path_cannot_touch_pinned_section() {
        let conn = temp_conn();
        put(&conn, "ws", WorkingMemoryPutReq {
            space_id: None,
            human_pinned_md: Some("人工置顶".into()),
            ai_brief_md: None,
            expected_revision: 1,
        }).unwrap();
        // AI 只写 ai_brief（human_pinned_md = None → COALESCE 保旧值）
        let wm = put(&conn, "ws", WorkingMemoryPutReq {
            space_id: None,
            human_pinned_md: None,
            ai_brief_md: Some("晨报".into()),
            expected_revision: 2,
        }).unwrap();
        assert_eq!(wm.human_pinned_md, "人工置顶");
        assert_eq!(wm.ai_brief_md, "晨报");
    }

    #[test]
    fn pinned_section_enforces_800_char_cap() {
        let conn = temp_conn();
        let big = "字".repeat(HUMAN_PINNED_MAX_CHARS + 1);
        let err = put(&conn, "ws", WorkingMemoryPutReq {
            space_id: None,
            human_pinned_md: Some(big),
            ai_brief_md: None,
            expected_revision: 1,
        }).unwrap_err();
        assert!(matches!(err, CogMemError::Invalid(_)));
        // 边界：正好 800 字允许
        let ok = "字".repeat(HUMAN_PINNED_MAX_CHARS);
        put(&conn, "ws", WorkingMemoryPutReq {
            space_id: None,
            human_pinned_md: Some(ok),
            ai_brief_md: None,
            expected_revision: 1,
        }).unwrap();
    }
}