//! 首页只读聚合（P1b）：统计磁贴计数与按日活动日历。
//!
//! 全部查询走只读连接（`Engine::read_conn`），不触写者 Actor；
//! 日历固定返回 13 周（91 天）零填充序列，客户端无需自行补零。

use chrono::{Duration, Utc};
use cogmem_core::error::Result;
use cogmem_core::textshape::is_machine_shaped;
use rusqlite::{Connection, params, params_from_iter};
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

// ── P9 首页追加块（labs 隔离；并发合并：新代码只加在本块内） ───────────

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use cogmem_core::config::labs::LabsConfig;
use serde::Deserialize;

use crate::state::AppState;

/// 首页 feed 每侧配额：记忆与事件各取独立窗口再合并（至多 2×配额 条）。
/// 活跃宿主的 event_traces 会洪水般占据最近记录（真实 home 实测：42 分钟的
/// trace 就填满全局 20 条窗口），union 后全局 LIMIT 把记忆全部挤出窗口、
/// 机器形态事件又被整体过滤 → 阅读列恒空。分侧配额保证记忆恒有席位。
const FEED_PER_SIDE: i64 = 10;
/// 事件侧超采倍数：机器形态过滤后再截断到配额。
const EVENT_OVERFETCH: i64 = 5;

/// 记忆/事件两侧取条目（按 `at` 降序合并；至多 2×per_side 条）。
/// `before` = created_at 游标（排他；None = 最近页）。记忆侧口径 = feed
/// （active 且未静音）；事件侧超采后过滤机器形态（工具 stdout / JSON 转储，
/// 与 textshape 单一真相同口径）再截断到配额——过滤在窗口内完成，机器
/// 内容不再挤占席位。
/// 返回 (条目, has_more)：任一侧多取 1 条判定「还有更旧的」，游标翻页用。
fn fetch_merged_items(
    conn: &Connection,
    ws: &str,
    per_side: i64,
    before: Option<&str>,
) -> Result<(Vec<Value>, bool)> {
    let mut items: Vec<Value> = Vec::new();
    let mem_full;
    let ev_more;
    {
        let mut stmt = conn.prepare(
            "SELECT id, unit_type, gist, created_at, trust_tier FROM semantic_units
              WHERE workspace_id = ?1 AND lifecycle_state = 'active' AND muted = 0
                AND (?2 IS NULL OR created_at < ?2)
              ORDER BY created_at DESC LIMIT ?3",
        )?;
        let mut rows: Vec<Value> = stmt
            .query_map(params![ws, before, per_side + 1], |r| {
                Ok(json!({
                    "kind": "memory",
                    "id": r.get::<_, String>(0)?,
                    "unit_type": r.get::<_, String>(1)?,
                    "title": r.get::<_, String>(2)?,
                    "at": r.get::<_, String>(3)?,
                    "trust_tier": r.get::<_, String>(4)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        mem_full = rows.len() as i64 > per_side;
        rows.truncate(per_side.max(0) as usize);
        items.extend(rows);
    }
    {
        let mut stmt = conn.prepare(
            "SELECT id, event_type,
                    COALESCE(NULLIF(actual_outcome, ''), NULLIF(expected_outcome, ''),
                             substr(input_json, 1, 120)),
                    created_at, caller_id
               FROM event_traces
              WHERE workspace_id = ?1 AND event_type != 'tombstone'
                AND (?2 IS NULL OR created_at < ?2)
              ORDER BY created_at DESC LIMIT ?3",
        )?;
        let rows: Vec<Value> = stmt
            .query_map(params![ws, before, per_side * EVENT_OVERFETCH], |r| {
                Ok(json!({
                    "kind": "event",
                    "id": r.get::<_, String>(0)?,
                    "event_type": r.get::<_, String>(1)?,
                    "title": r.get::<_, String>(2)?,
                    "at": r.get::<_, String>(3)?,
                    "caller_id": r.get::<_, String>(4)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let kept = rows
            .into_iter()
            .filter(|v| !is_machine_shaped(v.get("title").and_then(Value::as_str).unwrap_or("")))
            .collect::<Vec<_>>();
        ev_more = kept.len() as i64 > per_side;
        items.extend(kept.into_iter().take(per_side.max(0) as usize));
    }
    items.sort_by(|a, b| {
        b.get("at")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(a.get("at").and_then(Value::as_str).unwrap_or(""))
    });
    items.truncate(per_side.max(0) as usize * 2);
    Ok((items, mem_full || ev_more))
}

/// 首页追加数据（labs 隔离门）：开关未开 → feed/briefing 为 null，
/// 默认面（P1b 首页）不受实验特性触及。
pub fn home_extras(conn: &Connection, ws: &str, labs: &LabsConfig) -> Result<Value> {
    let feed = if labs.enabled("home_feed") {
        Some(fetch_merged_items(conn, ws, FEED_PER_SIDE, None)?.0)
    } else {
        None
    };
    // 纯 SELECT（working_memory::get 会 ensure_row 写行，只读面不用它）
    let briefing = if labs.enabled("home_briefing") {
        conn.query_row(
            "SELECT ai_brief_md FROM working_memory
              WHERE workspace_id = ?1 AND space_id = 'default'",
            params![ws],
            |r| r.get::<_, String>(0),
        )
        .ok()
    } else {
        None
    };
    Ok(json!({ "feed": feed, "briefing": briefing }))
}

#[derive(Deserialize)]
pub struct ExtrasQuery {
    /// 工作区（与 /v1/stats、/v1/activity 同口径；缺省回落默认工作区）
    #[serde(default)]
    workspace_id: Option<String>,
}

/// `GET /v1/home-extras` — 首页追加只读聚合（read_only；labs 隔离）。
pub async fn home_extras_handler(
    State(state): State<AppState>,
    Query(q): Query<ExtrasQuery>,
) -> Response {
    let labs = LabsConfig::load(state.engine.home());
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<Value> {
        let conn = engine.read_conn()?;
        home_extras(&conn, &ws, &labs)
    });
    respond(fut).await
}

#[derive(Deserialize)]
pub struct PageQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    /// 每侧配额/条数上限（timeline clamp 1..50 默认 20；traces clamp 1..100 默认 30）
    #[serde(default)]
    limit: Option<i64>,
    /// created_at 游标（排他）：只返回比它更早的条目；缺省 = 最近页
    #[serde(default)]
    before: Option<String>,
}

/// `GET /v1/timeline` — 全部时间线：记忆 ∪ 事件按时间降序合并
///（read_only；首页「全部时间线」tab）。与首页 feed 同口径：active 未静音
/// 记忆、非 tombstone 事件，机器形态事件不进阅读列。
pub async fn timeline_handler(
    State(state): State<AppState>,
    Query(q): Query<PageQuery>,
) -> Response {
    let per_side = q.limit.unwrap_or(20).clamp(1, 50);
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let before = q.before.filter(|s| !s.trim().is_empty());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<Value> {
        let conn = engine.read_conn()?;
        let (items, more) = fetch_merged_items(&conn, &ws, per_side, before.as_deref())?;
        Ok(page_value(&items, more))
    });
    respond(fut).await
}

/// `GET /v1/traces` — 我的活动：事件流水明细（read_only；排除 tombstone；
/// 首页「我的活动」tab）。title 为结果摘要（输入兜底）500 字符截断；
/// 机器形态内容不过滤——明细面就是要看原文，呈现层负责折叠。
///
/// `redacted` 字段语义（2026-12-14 定档）：=1 表示该 trace 正文在写入时已脱敏
/// （密钥形态被掩码、原文不留存），仅留审计行；检索/FTS 只索引脱敏后文本；
/// UI 以「已脱敏」徽章可见化（Home.tsx ItemCard）。
///
/// `types`：逗号分隔 event_type 白名单（如 `turn,human_edit,breakdown,impasse`）；
/// 缺省/空 = 不过滤（全量明细，遗留行为）。首页「我的活动」默认只传
/// 人本事件——生产实测 tool_result 占 trace 96%（2997/3110），工具流水
/// 经前端开关按需展开。白名单与游标分页正交（过滤在 LIMIT 之前生效）。
#[derive(Deserialize)]
pub struct TracesQuery {
    #[serde(default)]
    workspace_id: Option<String>,
    /// 每页条数上限（clamp 1..100 默认 30）
    #[serde(default)]
    limit: Option<i64>,
    /// created_at 游标（排他）：只返回比它更早的条目；缺省 = 最近页
    #[serde(default)]
    before: Option<String>,
    /// event_type 白名单（CSV）；缺省 = 全量
    #[serde(default)]
    types: Option<String>,
}

pub async fn traces_handler(
    State(state): State<AppState>,
    Query(q): Query<TracesQuery>,
) -> Response {
    let limit = q.limit.unwrap_or(30).clamp(1, 100);
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let before = q.before.filter(|s| !s.trim().is_empty());
    let types: Vec<String> = q.types
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<Value> {
        let conn = engine.read_conn()?;
        // 动态占位符组装：types 非空才追加 IN (…) 白名单子句；参数按 SQL
        // 顺序绑定（ws → types… → before → limit+1）。绑定值走 Value 枚举，
        // LIMIT 保持整数类型。
        let mut sql = String::from(
            "SELECT id, event_type, caller_id, actor, tool_chain_sig,
                    substr(COALESCE(NULLIF(actual_outcome, ''), NULLIF(expected_outcome, ''),
                                    substr(input_json, 1, 500)), 1, 500),
                    created_at, surprise_score, novelty_flag, redacted
               FROM event_traces
              WHERE workspace_id = ? AND event_type != 'tombstone'",
        );
        // 注：input 兜底窗口 120→500（与文档化截断口径一致）——turn 事件的
        // title 走 input_json 兜底，120 字符把长 prompt 的 JSON 截半成非法
        // JSON，呈现层无法可读化（生产实测 71/104 条 turn 受影响）。
        let mut vals: Vec<rusqlite::types::Value> =
            vec![rusqlite::types::Value::Text(ws)];
        if !types.is_empty() {
            sql.push_str(" AND event_type IN (");
            for (i, ty) in types.iter().enumerate() {
                if i > 0 {
                    sql.push(',');
                }
                sql.push('?');
                vals.push(rusqlite::types::Value::Text(ty.clone()));
            }
            sql.push(')');
        }
        if let Some(b) = before.as_deref() {
            sql.push_str(" AND created_at < ?");
            vals.push(rusqlite::types::Value::Text(b.to_string()));
        }
        sql.push_str(" ORDER BY created_at DESC LIMIT ?");
        vals.push(rusqlite::types::Value::Integer(limit + 1));
        let mut stmt = conn.prepare(&sql)?;
        // 多取 1 条判定 has_more（经典 +1 法），再截断到 limit
        let mut items: Vec<Value> = stmt
            .query_map(params_from_iter(vals), |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "event_type": r.get::<_, String>(1)?,
                    "caller_id": r.get::<_, String>(2)?,
                    "actor": r.get::<_, String>(3)?,
                    "tool_chain_sig": r.get::<_, String>(4)?,
                    "title": r.get::<_, String>(5)?,
                    "at": r.get::<_, String>(6)?,
                    "surprise_score": r.get::<_, f64>(7)?,
                    "novelty_flag": r.get::<_, i64>(8)? != 0,
                    "redacted": r.get::<_, i64>(9)? != 0,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let more = items.len() as i64 > limit;
        items.truncate(limit.max(0) as usize);
        Ok(page_value(&items, more))
    });
    respond(fut).await
}

fn page_value(items: &[Value], has_more: bool) -> Value {
    json!({
        "items": items,
        "next_before": items.last().and_then(|v| v.get("at")).cloned(),
        "has_more": has_more,
    })
}

async fn respond(fut: tokio::task::JoinHandle<Result<Value>>) -> Response {
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, axum::Json(v)).into_response(),
        Ok(Err(e)) => (
            StatusCode::from_u16(e.status_code())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            axum::Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
        Err(join) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({ "error": format!("task join failed: {join}") })),
        )
            .into_response(),
    }
}

