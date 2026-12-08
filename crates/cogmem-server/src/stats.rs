//! 首页只读聚合（P1b）：统计磁贴计数与按日活动日历。
//!
//! 全部查询走只读连接（`Engine::read_conn`），不触写者 Actor；
//! 日历固定返回 13 周（91 天）零填充序列，客户端无需自行补零。

use chrono::{Duration, Utc};
use cogmem_core::error::Result;
use rusqlite::{Connection, params};
use serde_json::{json, Value};

/// 日历窗口天数：13 周 × 7 行。
pub const CALENDAR_DAYS: i64 = 91;

/// `GET /v1/stats`：四枚统计磁贴。
///
/// 口径：
/// - `memories` = 活跃且未静音的语义单元；
/// - `keywords` = 活跃语义单元 labels_json 的去重标签数；
/// - `crystals` = 活跃结晶（unit_type='crystal'）；
/// - `wiki_topics` = 已生成的 Wiki 主题页数（P6；未生成时为 0）。
pub fn stats(conn: &Connection, ws: &str) -> Result<Value> {
    let memories: i64 = conn.query_row(
        "SELECT COUNT(*) FROM semantic_units
          WHERE workspace_id = ?1 AND lifecycle_state = 'active' AND muted = 0",
        params![ws],
        |r| r.get(0),
    )?;
    let keywords: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT j.value)
           FROM semantic_units s, json_each(s.labels_json) j
          WHERE s.workspace_id = ?1
            AND s.lifecycle_state = 'active' AND s.muted = 0",
        params![ws],
        |r| r.get(0),
    )?;
    let crystals: i64 = conn.query_row(
        "SELECT COUNT(*) FROM semantic_units
          WHERE workspace_id = ?1 AND unit_type = 'crystal'
            AND lifecycle_state = 'active'",
        params![ws],
        |r| r.get(0),
    )?;
    let wiki_topics: i64 = conn.query_row(
        "SELECT COUNT(*) FROM wiki_topics WHERE workspace_id = ?1",
        params![ws],
        |r| r.get(0),
    )?;
    Ok(json!({
        "memories": memories,
        "keywords": keywords,
        "crystals": crystals,
        "wiki_topics": wiki_topics,
    }))
}

/// `GET /v1/activity`：event_traces 按日分组的 91 天日历序列（零填充）。
pub fn activity(conn: &Connection, ws: &str) -> Result<Value> {
    let today = Utc::now().date_naive();
    let start = today - Duration::days(CALENDAR_DAYS - 1);
    let start_rfc = start
        .and_hms_opt(0, 0, 0)
        .expect("midnight is valid")
        .and_utc();
    let mut counts = std::collections::HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT substr(created_at, 1, 10), COUNT(*) FROM event_traces
              WHERE workspace_id = ?1 AND created_at >= ?2
              GROUP BY 1",
        )?;
        let rows = stmt.query_map(
            params![ws, start_rfc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )?;
        for row in rows {
            let (d, c) = row?;
            counts.insert(d, c);
        }
    }
    let days: Vec<Value> = (0..CALENDAR_DAYS)
        .map(|i| {
            let d = start + Duration::days(i);
            let key = d.format("%Y-%m-%d").to_string();
            json!({ "date": key, "count": counts.get(&key).copied().unwrap_or(0) })
        })
        .collect();
    Ok(json!({
        "start": start.format("%Y-%m-%d").to_string(),
        "end": today.format("%Y-%m-%d").to_string(),
        "days": days,
    }))
}

