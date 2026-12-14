//! 会话 threads 模型（P3）：持久会话资产、转录、导入去重与导出 roundtrip。
//!
//! - 表结构见 `migrations/002_session_threads.sql`；
//! - 写函数（[`import_session`] / [`bulk_threads`] / [`delete_thread`]）只接受
//!   `&mut Connection`，由 server 层经 Writer Actor 闭包调用（单写者铁律）；
//! - 导入去重三级：转录哈希 → (host, path) 增量锚点 → 文件内容哈希；
//! - 导出为规范文档（serde 字段序固定），`transcript_sha256` 支撑 roundtrip 校验；
//! - 结果 chips 为既有表（pending_interventions / procedural_skills /
//!   cognitive_edges / semantic_units）的只读联结，零 LLM：
//!   - 僵局求证：`pending_interventions.session_id/caller_id` 对应线程来源；
//!   - 已验证技能：`procedural_skills.source_trace_ids_json` 命中该会话 stream 的 trace；
//!   - 结晶贡献 / 偏好提取：P4 蒸馏单元 `origin_uri = 'thread://<thread_id>'`
//!     约定（蒸馏写入见 `memory::distill_queue`）。

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::{CogMemError, Result};

use super::actor::now_rfc3339;
use super::redact::{redact_text, sha256_hex};

/// 解析出的一条消息（content 尚未脱敏）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedMessage {
    pub role: String,
    pub content: String,
    pub created_at: String,
}

/// 适配器产出的一条已解析会话。
#[derive(Debug, Clone)]
pub struct ParsedSession {
    pub session_id: String,
    pub title: String,
    pub project: String,
    pub first_at: String,
    pub last_at: String,
    pub messages: Vec<ParsedMessage>,
}

/// 导入入参（已解析并算好内容哈希）。
#[derive(Debug, Clone)]
pub struct ImportInput {
    pub host: String,
    pub session_id: String,
    /// 本地源文件路径（watcher 增量锚点）；空串 = 无路径导入。
    pub source_path: String,
    /// 源内容哈希（文件字节或规范转录）。
    pub content_sha256: String,
    pub title: String,
    pub project: String,
    pub first_at: String,
    pub last_at: String,
    pub messages: Vec<ParsedMessage>,
}

/// 导入结果（可序列化跨 Actor 边界）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportReport {
    pub thread_id: String,
    /// imported | updated | skipped
    pub status: String,
    /// imported | updated | unchanged | duplicate_transcript | duplicate_file
    pub reason: String,
    pub message_count: i64,
    pub redaction_hits: Vec<String>,
}

/// 导出文档中的消息行（规范序：seq/role/content/created_at）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportMessage {
    pub seq: i64,
    pub role: String,
    pub content: String,
    pub created_at: String,
}

/// 导出文档（roundtrip-safe：重新导入后转录哈希不变）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportDoc {
    pub cogmem_thread_export: u32,
    pub version: u32,
    pub source_host: String,
    pub source_session_id: String,
    pub title: String,
    pub project: String,
    pub first_message_at: String,
    pub last_message_at: String,
    pub transcript_sha256: String,
    pub messages: Vec<ExportMessage>,
}

/// 结果 chips（既有表只读联结）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub struct Outcomes {
    pub impasse: i64,
    pub verified_skills: i64,
    pub crystal_contributions: i64,
    pub preference_extractions: i64,
}

/// 列表/详情行。
#[derive(Debug, Clone, Serialize)]
pub struct ThreadRow {
    pub id: String,
    pub title: String,
    pub source_host: String,
    pub source_session_id: String,
    pub source_path: String,
    pub project: String,
    pub message_count: i64,
    pub first_message_at: String,
    pub last_message_at: String,
    pub imported_at: String,
    pub outcomes: Outcomes,
}

/// 转录消息行。
#[derive(Debug, Clone, Serialize)]
pub struct TranscriptMessage {
    pub seq: i64,
    pub role: String,
    pub content: String,
    pub created_at: String,
}

/// 批量操作报告（preview 与 commit 同构）。
#[derive(Debug, Clone, Serialize)]
pub struct BulkReport {
    pub action: String,
    pub dry_run: bool,
    pub affected: Vec<BulkItem>,
    pub target_workspace_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BulkItem {
    pub id: String,
    pub title: String,
}

/// 规范转录哈希：消息数组的确定性 JSON 序列化后 sha256。
pub fn transcript_sha256_of(messages: &[ExportMessage]) -> Result<String> {
    Ok(sha256_hex(serde_json::to_string(messages)?.as_bytes()))
}

fn skipped(thread_id: String, reason: &str, hits: Vec<String>) -> ImportReport {
    ImportReport {
        thread_id,
        status: "skipped".into(),
        reason: reason.into(),
        message_count: 0,
        redaction_hits: hits,
    }
}

/// 导入一条会话（写路径：须在 Writer Actor 内调用）。
///
/// 去重顺序：(host, path) 锚点（同哈希 = unchanged，异哈希 = 原地 updated）
/// → 转录哈希（导出重导/跨路径同内容）→ 文件内容哈希 → 新插入。
pub fn import_session(
    conn: &mut Connection,
    ws: &str,
    input: &ImportInput,
) -> Result<ImportReport> {
    // 写前脱敏（铁律 1）；占位符再脱敏幂等 → roundtrip 安全
    let mut hits: Vec<String> = Vec::new();
    let mut push_hits = |rep: super::redact::RedactionReport| {
        for h in rep.hits {
            if !hits.contains(&h) {
                hits.push(h);
            }
        }
    };
    let mut messages: Vec<ExportMessage> = Vec::with_capacity(input.messages.len());
    for (i, m) in input.messages.iter().enumerate() {
        let (content, rep) = redact_text(&m.content);
        push_hits(rep);
        messages.push(ExportMessage {
            seq: i as i64 + 1,
            role: m.role.clone(),
            content,
            created_at: m.created_at.clone(),
        });
    }
    let (title, title_rep) = redact_text(&input.title);
    push_hits(title_rep);

    let transcript_sha = transcript_sha256_of(&messages)?;

    // 1) (host, path) 增量锚点：同哈希未变；异哈希原地更新
    if !input.source_path.is_empty() {
        let existing: Option<(String, String)> = conn
            .query_row(
                "SELECT id, content_sha256 FROM threads
                  WHERE workspace_id = ?1 AND source_host = ?2 AND source_path = ?3",
                params![ws, input.host, input.source_path],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        if let Some((id, prev_sha)) = existing {
            if prev_sha == input.content_sha256 {
                return Ok(skipped(id, "unchanged", hits));
            }
            let n = replace_thread(conn, ws, &id, input, &title, &messages, &transcript_sha)?;
            return Ok(ImportReport {
                thread_id: id,
                status: "updated".into(),
                reason: "updated".into(),
                message_count: n,
                redaction_hits: hits,
            });
        }
    }

    // 2) 转录级去重（空转录不参与，避免空会话互撞）
    if !messages.is_empty() {
        let dup: Option<String> = conn
            .query_row(
                "SELECT id FROM threads
                  WHERE workspace_id = ?1 AND transcript_sha256 = ?2 LIMIT 1",
                params![ws, transcript_sha],
                |r| r.get(0),
            )
            .ok();
        if let Some(id) = dup {
            return Ok(skipped(id, "duplicate_transcript", hits));
        }
    }

    // 3) 文件内容哈希去重（同内容不同路径）
    let dup: Option<String> = conn
        .query_row(
            "SELECT id FROM threads
              WHERE workspace_id = ?1 AND source_host = ?2 AND content_sha256 = ?3 LIMIT 1",
            params![ws, input.host, input.content_sha256],
            |r| r.get(0),
        )
        .ok();
    if let Some(id) = dup {
        return Ok(skipped(id, "duplicate_file", hits));
    }

    // 4) 新插入
    let id = format!("thr_{}", ulid::Ulid::new());
    let now = now_rfc3339();
    insert_thread_and_messages(conn, ws, &id, input, &title, &messages, &transcript_sha, &now)?;
    Ok(ImportReport {
        thread_id: id,
        status: "imported".into(),
        reason: "imported".into(),
        message_count: messages.len() as i64,
        redaction_hits: hits,
    })
}

fn insert_thread_and_messages(
    conn: &mut Connection,
    ws: &str,
    id: &str,
    input: &ImportInput,
    title: &str,
    messages: &[ExportMessage],
    transcript_sha: &str,
    now: &str,
) -> Result<i64> {
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO threads
         (id, workspace_id, source_host, source_session_id, source_path, content_sha256,
          transcript_sha256, title, project, message_count, first_message_at,
          last_message_at, imported_at, origin_uri)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        params![
            id,
            ws,
            input.host,
            input.session_id,
            input.source_path,
            input.content_sha256,
            transcript_sha,
            title,
            input.project,
            messages.len() as i64,
            input.first_at,
            input.last_at,
            now,
            format!("file://{}", input.source_path),
        ],
    )?;
    insert_messages(&tx, ws, id, messages)?;
    tx.commit()?;
    Ok(messages.len() as i64)
}

fn replace_thread(
    conn: &mut Connection,
    ws: &str,
    id: &str,
    input: &ImportInput,
    title: &str,
    messages: &[ExportMessage],
    transcript_sha: &str,
) -> Result<i64> {
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE threads
            SET source_session_id = ?2, content_sha256 = ?3, transcript_sha256 = ?4,
                title = ?5, project = ?6, message_count = ?7, first_message_at = ?8,
                last_message_at = ?9, imported_at = ?10
          WHERE workspace_id = ?1 AND id = ?11",
        params![
            ws,
            input.session_id,
            input.content_sha256,
            transcript_sha,
            title,
            input.project,
            messages.len() as i64,
            input.first_at,
            input.last_at,
            now_rfc3339(),
            id,
        ],
    )?;
    tx.execute(
        "DELETE FROM thread_messages WHERE workspace_id = ?1 AND thread_id = ?2",
        params![ws, id],
    )?;
    insert_messages(&tx, ws, id, messages)?;
    tx.commit()?;
    Ok(messages.len() as i64)
}

fn insert_messages(
    tx: &rusqlite::Transaction,
    ws: &str,
    thread_id: &str,
    messages: &[ExportMessage],
) -> Result<()> {
    for m in messages {
        tx.execute(
            "INSERT INTO thread_messages
             (id, thread_id, workspace_id, seq, role, content, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                format!("tmsg_{}", ulid::Ulid::new()),
                thread_id,
                ws,
                m.seq,
                m.role,
                m.content,
                m.created_at,
            ],
        )?;
    }
    Ok(())
}

/// 列表：host 过滤 + 标题子串搜索 + 分页；返回 (页, 总数)。
/// 过滤条件用固定占位符 + 空串哨兵（避免动态 SQL 与可变绑定序）。
const LIST_WHERE: &str = "WHERE workspace_id = ?1
               AND (?2 = '' OR source_host = ?2)
               AND (?3 = '' OR title LIKE '%' || ?3 || '%')";

pub fn list_threads(
    conn: &Connection,
    ws: &str,
    host: Option<&str>,
    q: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ThreadRow>, i64)> {
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);
    let host = host.unwrap_or("");
    let q = q.unwrap_or("");
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM threads {LIST_WHERE}"),
        params![ws, host, q],
        |r| r.get(0),
    )?;
    let mut stmt = conn.prepare(&format!(
        "SELECT id, title, source_host, source_session_id, source_path, project,
                message_count, first_message_at, last_message_at, imported_at
           FROM threads {LIST_WHERE}
          ORDER BY COALESCE(NULLIF(last_message_at, ''), imported_at) DESC, id DESC
          LIMIT ?4 OFFSET ?5"
    ))?;
    let mut rows = stmt
        .query_map(params![ws, host, q, limit, offset], |r| {
            Ok(ThreadRow {
                id: r.get(0)?,
                title: r.get(1)?,
                source_host: r.get(2)?,
                source_session_id: r.get(3)?,
                source_path: r.get(4)?,
                project: r.get(5)?,
                message_count: r.get(6)?,
                first_message_at: r.get(7)?,
                last_message_at: r.get(8)?,
                imported_at: r.get(9)?,
                outcomes: Outcomes::default(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for row in rows.iter_mut() {
        row.outcomes = thread_outcomes(
            conn,
            ws,
            &row.id,
            &row.source_host,
            &row.source_session_id,
        )?;
    }
    Ok((rows, total))
}

/// 已导入的 host 列表（过滤下拉数据源）。
pub fn list_hosts(conn: &Connection, ws: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT source_host FROM threads
          WHERE workspace_id = ?1 ORDER BY source_host",
    )?;
    let rows = stmt
        .query_map(params![ws], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// 结果 chips：既有表只读联结（见模块头约定）。
pub fn thread_outcomes(
    conn: &Connection,
    ws: &str,
    thread_id: &str,
    source_host: &str,
    source_session_id: &str,
) -> Result<Outcomes> {
    let origin = format!("thread://{thread_id}");
    let impasse: i64 = if source_session_id.is_empty() {
        0
    } else {
        conn.query_row(
            "SELECT COUNT(*) FROM pending_interventions
              WHERE workspace_id = ?1 AND kind = 'impasse'
                AND session_id = ?2 AND caller_id = ?3",
            params![ws, source_session_id, source_host],
            |r| r.get(0),
        )?
    };
    let verified_skills: i64 = if source_session_id.is_empty() {
        0
    } else {
        conn.query_row(
            "SELECT COUNT(DISTINCT s.id) FROM procedural_skills s
              WHERE s.workspace_id = ?1 AND s.state = 'verified'
                AND EXISTS (
                  SELECT 1 FROM json_each(s.source_trace_ids_json) j
                  JOIN event_traces et ON et.id = j.value
                  WHERE et.stream_id = ?2
                )",
            params![ws, source_session_id],
            |r| r.get(0),
        )?
    };
    // 结晶贡献（P4 约定落地）：本线程蒸馏单元（origin_uri='thread://<id>'）
    // 经 crystallized_from 边贡献给结晶的去重条数
    let crystal_contributions: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT e.from_id) FROM cognitive_edges e
            JOIN semantic_units src ON src.id = e.from_id AND src.workspace_id = e.workspace_id
            JOIN semantic_units dst ON dst.id = e.to_id AND dst.workspace_id = e.workspace_id
           WHERE e.workspace_id = ?1 AND e.edge_family = 'crystal'
             AND dst.unit_type = 'crystal' AND src.origin_uri = ?2",
        params![ws, origin],
        |r| r.get(0),
    )?;
    let preference_extractions: i64 = conn.query_row(
        "SELECT COUNT(*) FROM semantic_units
          WHERE workspace_id = ?1 AND unit_type = 'preference' AND origin_uri = ?2",
        params![ws, origin],
        |r| r.get(0),
    )?;
    Ok(Outcomes {
        impasse,
        verified_skills,
        crystal_contributions,
        preference_extractions,
    })
}

/// 单条详情（含 chips）；不存在 → None。
pub fn get_thread(conn: &Connection, ws: &str, id: &str) -> Result<Option<ThreadRow>> {
    let row: Option<ThreadRow> = conn
        .query_row(
            "SELECT id, title, source_host, source_session_id, source_path, project,
                    message_count, first_message_at, last_message_at, imported_at
               FROM threads WHERE workspace_id = ?1 AND id = ?2",
            params![ws, id],
            |r| {
                Ok(ThreadRow {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    source_host: r.get(2)?,
                    source_session_id: r.get(3)?,
                    source_path: r.get(4)?,
                    project: r.get(5)?,
                    message_count: r.get(6)?,
                    first_message_at: r.get(7)?,
                    last_message_at: r.get(8)?,
                    imported_at: r.get(9)?,
                    outcomes: Outcomes::default(),
                })
            },
        )
        .ok();
    match row {
        Some(mut r) => {
            r.outcomes = thread_outcomes(conn, ws, &r.id, &r.source_host, &r.source_session_id)?;
            Ok(Some(r))
        }
        None => Ok(None),
    }
}

/// 转录（seq 升序）；线程不存在 → NotFound。
pub fn transcript(conn: &Connection, ws: &str, id: &str) -> Result<Vec<TranscriptMessage>> {
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM threads WHERE workspace_id = ?1 AND id = ?2",
        params![ws, id],
        |r| r.get(0),
    )?;
    if exists == 0 {
        return Err(CogMemError::NotFound(format!("thread {id}")));
    }
    let mut stmt = conn.prepare(
        "SELECT seq, role, content, created_at FROM thread_messages
          WHERE workspace_id = ?1 AND thread_id = ?2 ORDER BY seq",
    )?;
    let rows = stmt
        .query_map(params![ws, id], |r| {
            Ok(TranscriptMessage {
                seq: r.get(0)?,
                role: r.get(1)?,
                content: r.get(2)?,
                created_at: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// 导出规范文档（读路径）。
pub fn export_document(conn: &Connection, ws: &str, id: &str) -> Result<ExportDoc> {
    let row = conn
        .query_row(
            "SELECT source_host, source_session_id, title, project,
                    first_message_at, last_message_at, transcript_sha256
               FROM threads WHERE workspace_id = ?1 AND id = ?2",
            params![ws, id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            },
        )
        .map_err(|_| CogMemError::NotFound(format!("thread {id}")))?;
    let messages = transcript(conn, ws, id)?
        .into_iter()
        .map(|m| ExportMessage {
            seq: m.seq,
            role: m.role,
            content: m.content,
            created_at: m.created_at,
        })
        .collect();
    Ok(ExportDoc {
        cogmem_thread_export: 1,
        version: 1,
        source_host: row.0,
        source_session_id: row.1,
        title: row.2,
        project: row.3,
        first_message_at: row.4,
        last_message_at: row.5,
        transcript_sha256: row.6,
        messages,
    })
}

/// 从导出文档导入（roundtrip 入口）：内容哈希取转录哈希，无源路径。
pub fn import_export_document(
    conn: &mut Connection,
    ws: &str,
    doc: &ExportDoc,
) -> Result<ImportReport> {
    let input = ImportInput {
        host: doc.source_host.clone(),
        session_id: doc.source_session_id.clone(),
        source_path: String::new(),
        content_sha256: doc.transcript_sha256.clone(),
        title: doc.title.clone(),
        project: doc.project.clone(),
        first_at: doc.first_message_at.clone(),
        last_at: doc.last_message_at.clone(),
        messages: doc
            .messages
            .iter()
            .map(|m| ParsedMessage {
                role: m.role.clone(),
                content: m.content.clone(),
                created_at: m.created_at.clone(),
            })
            .collect(),
    };
    import_session(conn, ws, &input)
}

/// 单条删除（连带转录）；返回是否删除。
pub fn delete_thread(conn: &mut Connection, ws: &str, id: &str) -> Result<bool> {
    let tx = conn.transaction()?;
    let n = tx.execute(
        "DELETE FROM threads WHERE workspace_id = ?1 AND id = ?2",
        params![ws, id],
    )?;
    if n == 0 {
        tx.rollback()?;
        return Ok(false);
    }
    tx.execute(
        "DELETE FROM thread_messages WHERE workspace_id = ?1 AND thread_id = ?2",
        params![ws, id],
    )?;
    tx.commit()?;
    Ok(true)
}

/// 批量删除/移动（preview-then-commit）：`dry_run` 只报告不落库。
pub fn bulk_threads(
    conn: &mut Connection,
    ws: &str,
    ids: &[String],
    action: &str,
    target_ws: &str,
    dry_run: bool,
) -> Result<BulkReport> {
    if action != "delete" && action != "move" {
        return Err(CogMemError::Invalid(format!("unknown bulk action: {action}")));
    }
    if action == "move" && (target_ws.is_empty() || target_ws == ws) {
        return Err(CogMemError::Invalid(
            "move requires a target_workspace_id different from source".into(),
        ));
    }
    let affected: Vec<BulkItem> = {
        let ids_json = serde_json::to_string(ids)?;
        let mut stmt = conn.prepare(
            "SELECT id, title FROM threads
              WHERE workspace_id = ?1 AND id IN (SELECT value FROM json_each(?2))
              ORDER BY id",
        )?;
        stmt.query_map(params![ws, ids_json], |r| {
            Ok(BulkItem {
                id: r.get(0)?,
                title: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    if !dry_run && !affected.is_empty() {
        let ids_json = serde_json::to_string(&affected.iter().map(|a| &a.id).collect::<Vec<_>>())?;
        let tx = conn.transaction()?;
        if action == "delete" {
            tx.execute(
                "DELETE FROM thread_messages
                  WHERE workspace_id = ?1 AND thread_id IN (SELECT value FROM json_each(?2))",
                params![ws, ids_json],
            )?;
            tx.execute(
                "DELETE FROM threads
                  WHERE workspace_id = ?1 AND id IN (SELECT value FROM json_each(?2))",
                params![ws, ids_json],
            )?;
        } else {
            tx.execute(
                "UPDATE thread_messages SET workspace_id = ?3
                  WHERE workspace_id = ?1 AND thread_id IN (SELECT value FROM json_each(?2))",
                params![ws, ids_json, target_ws],
            )?;
            tx.execute(
                "UPDATE threads SET workspace_id = ?3
                  WHERE workspace_id = ?1 AND id IN (SELECT value FROM json_each(?2))",
                params![ws, ids_json, target_ws],
            )?;
        }
        tx.commit()?;
    }
    Ok(BulkReport {
        action: action.into(),
        dry_run,
        affected,
        target_workspace_id: target_ws.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::db::{MIGRATIONS, MIGRATIONS_THREADS};

    fn test_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS).unwrap();
        conn.execute_batch(MIGRATIONS_THREADS).unwrap();
        conn
    }

    /// 合成 Claude Code 风格 jsonl（n 条 user/assistant 交替文本消息）。
    fn fixture_jsonl(n: usize, tag: &str) -> String {
        let mut out = String::new();
        for i in 0..n {
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            out.push_str(&serde_json::json!({
                "type": role,
                "timestamp": format!("2026-12-0{:1}T10:00:{:02}.000Z", i % 9 + 1, i % 60),
                "sessionId": format!("sess-{tag}"),
                "message": { "role": role, "content": format!("{tag} message {i}") }
            })
            .to_string());
            out.push('\n');
        }
        out
    }

    fn parsed_from_fixture(content: &str, tag: &str) -> ImportInput {
        let messages: Vec<ParsedMessage> = content
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v["type"] == "user" || v["type"] == "assistant")
            .map(|v| ParsedMessage {
                role: v["message"]["role"].as_str().unwrap_or("").into(),
                content: v["message"]["content"].as_str().unwrap_or("").into(),
                created_at: v["timestamp"].as_str().unwrap_or("").into(),
            })
            .collect();
        ImportInput {
            host: "claude-code".into(),
            session_id: format!("sess-{tag}"),
            source_path: String::new(),
            content_sha256: sha256_hex(content.as_bytes()),
            title: format!("fixture {tag}"),
            project: "E--memory".into(),
            first_at: "2026-12-01T10:00:00.000Z".into(),
            last_at: "2026-12-09T10:00:00.000Z".into(),
            messages,
        }
    }

    #[test]
    fn import_dedup_and_incremental_update() {
        let mut conn = test_conn();
        let a = fixture_jsonl(6, "alpha");
        let mut input_a = parsed_from_fixture(&a, "alpha");
        input_a.source_path = "/tmp/proj/sess-alpha.jsonl".into();

        let rep = import_session(&mut conn, "default", &input_a).unwrap();
        assert_eq!(rep.status, "imported");
        assert_eq!(rep.message_count, 6);

        // 同路径同哈希 → unchanged
        let same = input_a.clone();
        let rep = import_session(&mut conn, "default", &same).unwrap();
        assert_eq!(rep.status, "skipped");
        assert_eq!(rep.reason, "unchanged");

        // 同内容无路径（副本语义）→ 转录去重
        let mut copy = input_a.clone();
        copy.source_path = String::new();
        let rep = import_session(&mut conn, "default", &copy).unwrap();
        assert_eq!(rep.status, "skipped");
        assert_eq!(rep.reason, "duplicate_transcript");

        // 同路径追加消息 → 原地更新
        let mut grown = input_a.clone();
        grown.source_path = "/tmp/proj/sess-alpha.jsonl".into();
        grown.messages.push(ParsedMessage {
            role: "assistant".into(),
            content: "alpha message 6".into(),
            created_at: "2026-12-09T11:00:00.000Z".into(),
        });
        grown.content_sha256 = sha256_hex("grown".as_bytes());
        let rep = import_session(&mut conn, "default", &grown).unwrap();
        assert_eq!(rep.status, "updated");
        assert_eq!(rep.message_count, 7);
        let rows = transcript(&conn, "default", &rep.thread_id).unwrap();
        assert_eq!(rows.len(), 7);
    }

    #[test]
    fn export_roundtrip_transcript_sha256_stable() {
        let mut conn = test_conn();
        let a = fixture_jsonl(20, "round");
        let rep = import_session(&mut conn, "default", &parsed_from_fixture(&a, "round")).unwrap();
        let doc1 = export_document(&conn, "default", &rep.thread_id).unwrap();

        // 第二个干净库导入导出文档 → 再导出，转录哈希与消息逐条一致
        let mut conn2 = test_conn();
        let rep2 = import_export_document(&mut conn2, "default", &doc1).unwrap();
        assert_eq!(rep2.status, "imported");
        let doc2 = export_document(&conn2, "default", &rep2.thread_id).unwrap();
        assert_eq!(doc1.transcript_sha256, doc2.transcript_sha256);
        assert_eq!(doc1.messages, doc2.messages);

        // 同库重导入导出文档 → 转录去重
        let rep = import_export_document(&mut conn, "default", &doc1).unwrap();
        assert_eq!(rep.status, "skipped");
        assert_eq!(rep.reason, "duplicate_transcript");
    }

    #[test]
    fn bulk_preview_then_commit() {
        let mut conn = test_conn();
        let mut ids = Vec::new();
        for tag in ["b1", "b2", "b3"] {
            let rep =
                import_session(&mut conn, "default", &parsed_from_fixture(&fixture_jsonl(2, tag), tag))
                    .unwrap();
            ids.push(rep.thread_id);
        }

        let preview = bulk_threads(&mut conn, "default", &ids, "delete", "", true).unwrap();
        assert!(preview.dry_run);
        assert_eq!(preview.affected.len(), 3);
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM threads", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );

        let committed = bulk_threads(&mut conn, "default", &ids, "delete", "", false).unwrap();
        assert!(!committed.dry_run);
        assert_eq!(committed.affected.len(), 3);
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM threads", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM thread_messages", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );

        // move：preview 不改库，commit 改 workspace
        let rep =
            import_session(&mut conn, "default", &parsed_from_fixture(&fixture_jsonl(2, "mv"), "mv"))
                .unwrap();
        let preview = bulk_threads(&mut conn, "default", &[rep.thread_id.clone()], "move", "ws2", true)
            .unwrap();
        assert_eq!(preview.affected.len(), 1);
        bulk_threads(&mut conn, "default", &[rep.thread_id.clone()], "move", "ws2", false).unwrap();
        let moved: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM threads WHERE workspace_id = 'ws2' AND id = ?1",
                params![rep.thread_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(moved, 1);
    }

    #[test]
    fn outcome_chips_join_existing_tables() {
        let mut conn = test_conn();
        let rep =
            import_session(&mut conn, "default", &parsed_from_fixture(&fixture_jsonl(4, "chip"), "chip"))
                .unwrap();
        let tid = &rep.thread_id;
        let origin = format!("thread://{tid}");

        conn.execute(
            "INSERT INTO pending_interventions
             (id, workspace_id, caller_id, session_id, kind, mode, payload_json, status,
              idempotency_key, revision, expires_at, created_at, updated_at)
             VALUES ('pi_1','default','claude-code','sess-chip','impasse','breakdown','{}','pending',
                     '',1,'2027-01-01T00:00:00.000Z','2026-12-01T00:00:00.000Z','2026-12-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO event_traces
             (id, stream_id, seq, workspace_id, caller_id, event_type, actor,
              origin_uri, created_at)
             VALUES ('evt_seed','sess-chip',1,'default','claude-code','turn','test','','2026-12-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO procedural_skills
             (id, workspace_id, name, trigger_description, skill_markdown, recipe_kind,
              source_trace_ids_json, state, updated_at)
             VALUES ('sk_1','default','chip skill','when','md','deterministic_steps',
                     '[\"evt_seed\"]','verified','2026-12-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, trust_tier, created_at, updated_at, last_accessed_at)
             VALUES ('su_pref','default','preference','prefers compact tables','x',?1,
                     'active','verified_memory','2026-12-01T00:00:00.000Z','2026-12-01T00:00:00.000Z','2026-12-01T00:00:00.000Z')",
            params![origin],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, trust_tier, created_at, updated_at, last_accessed_at)
             VALUES ('su_cry','default','crystal','table compactness rule','x',?1,
                     'active','verified_memory','2026-12-01T00:00:00.000Z','2026-12-01T00:00:00.000Z','2026-12-01T00:00:00.000Z')",
            params![origin],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cognitive_edges
             (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, reason, created_at)
             VALUES ('ce_1','default','su_pref','su_cry','crystal','crystallized_from',0.9,'','2026-12-01T00:00:00.000Z')",
            [],
        )
        .unwrap();

        let row = get_thread(&conn, "default", tid).unwrap().unwrap();
        assert_eq!(row.outcomes.impasse, 1);
        assert_eq!(row.outcomes.verified_skills, 1);
        assert_eq!(row.outcomes.crystal_contributions, 1);
        assert_eq!(row.outcomes.preference_extractions, 1);
    }

    #[test]
    fn list_filters_search_and_pagination() {
        let mut conn = test_conn();
        for tag in ["f1", "f2"] {
            let mut input = parsed_from_fixture(&fixture_jsonl(2, tag), tag);
            input.title = format!("报销单审批 {tag}");
            import_session(&mut conn, "default", &input).unwrap();
        }
        let (rows, total) = list_threads(&conn, "default", None, Some("报销"), 10, 0).unwrap();
        assert_eq!(total, 2);
        assert_eq!(rows.len(), 2);
        let (_rows, total) = list_threads(&conn, "default", None, Some("f2"), 10, 0).unwrap();
        assert_eq!(total, 1);
        let (rows, _) = list_threads(&conn, "default", None, Some("报销"), 1, 1).unwrap();
        assert_eq!(rows.len(), 1);
        let hosts = list_hosts(&conn, "default").unwrap();
        assert_eq!(hosts, vec!["claude-code".to_string()]);
    }
}