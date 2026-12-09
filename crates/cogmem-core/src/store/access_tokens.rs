//! 多接入令牌生命周期（颁发/列表/吊销/查验）：
//! 明文仅颁发时一次性返回，库内只存 sha256；lookup 供 auth 中间件
//! 对 bearer 做 DB 查验（与 tokens.json 三档本地令牌并列）。
use rusqlite::{params, Connection};
use serde::Serialize;

use crate::error::{CogMemError, Result};
use crate::store::redact::sha256_hex;

#[derive(Debug, Clone, Serialize)]
pub struct AccessTokenRow {
    pub id: String,
    pub scope: String,
    pub label: String,
    pub created_at: String,
    pub revoked_at: Option<String>,
}

/// 颁发：返回 (id, 明文)；明文不落库，重发只能重新颁发。
pub fn issue(
    conn: &Connection,
    ws: &str,
    scope: &str,
    label: &str,
    now: &str,
) -> Result<(String, String)> {
    if !matches!(scope, "read_only" | "agent_standard" | "admin") {
        return Err(CogMemError::Invalid(format!(
            "unknown scope: {scope} (read_only | agent_standard | admin)"
        )));
    }
    let id = format!("at_{}", ulid::Ulid::new());
    // 80-bit 随机熵的 ULID 明文：本地回环守护场景足够
    let plaintext = format!("cgm_{}", ulid::Ulid::new());
    conn.execute(
        "INSERT INTO access_tokens (id, workspace_id, token_hash, scope, label, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id,
            ws,
            sha256_hex(plaintext.as_bytes()),
            scope,
            label,
            now,
        ],
    )?;
    Ok((id, plaintext))
}

pub fn list(conn: &Connection, ws: &str) -> Result<Vec<AccessTokenRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, scope, label, created_at, revoked_at FROM access_tokens
          WHERE workspace_id = ?1 ORDER BY created_at DESC",
    )?;
    let rows = stmt
        .query_map(params![ws], |r| {
            Ok(AccessTokenRow {
                id: r.get(0)?,
                scope: r.get(1)?,
                label: r.get(2)?,
                created_at: r.get(3)?,
                revoked_at: r.get(4)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

/// 吊销（幂等：已吊销再吊返回 false）。
pub fn revoke(conn: &Connection, ws: &str, id: &str, now: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE access_tokens SET revoked_at = ?3
          WHERE id = ?1 AND workspace_id = ?2 AND revoked_at IS NULL",
        params![id, ws, now],
    )?;
    Ok(n > 0)
}

/// bearer 查验：有效令牌 → (scope, id)。
pub fn lookup(conn: &Connection, token: &str) -> Option<(String, String)> {
    conn.query_row(
        "SELECT scope, id FROM access_tokens
          WHERE token_hash = ?1 AND revoked_at IS NULL",
        params![sha256_hex(token.as_bytes())],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_ACCESS).unwrap();
        c
    }

    #[test]
    fn issue_list_revoke_lookup_cycle() {
        let c = conn();
        let (id, plain) = issue(&c, "ws", "read_only", "测试脚本", "2026-12-09T00:00:00Z").unwrap();
        assert!(plain.starts_with("cgm_"));
        let hit = lookup(&c, &plain).unwrap();
        assert_eq!(hit.0, "read_only");
        assert_eq!(hit.1, id);
        assert_eq!(list(&c, "ws").unwrap().len(), 1);
        assert!(revoke(&c, "ws", &id, "2026-12-09T01:00:00Z").unwrap());
        assert!(!revoke(&c, "ws", &id, "2026-12-09T02:00:00Z").unwrap(), "幂等");
        assert!(lookup(&c, &plain).is_none(), "吊销后不可查验");
    }

    #[test]
    fn unknown_scope_rejected() {
        let c = conn();
        assert!(issue(&c, "ws", "god", "", "2026-12-09T00:00:00Z").is_err());
    }
}