//! 蒸馏队列与分诊（P4）：会话 → 蒸馏候选 → 三选一裁决 → 记忆入库。
//!
//! 状态机（表结构见 `migrations/003_distill_queue.sql`）：
//! - `distill_queue`：queued →（消费）done | failed；failed 再入队 → queued（重试）；
//!   同 (workspace, thread, msg_seq) 唯一，重复入队幂等。
//! - `distill_candidates`：pending →（裁决）accepted | merged | rejected；
//!   同 (workspace, thread, msg_seq, 内容哈希) 唯一，再蒸馏去重。
//!
//! Zero-LLM：蒸馏是确定性启发式抽取（标记词分类，与 [`super::surprise_gate`]
//! 同源），无模型依赖；无模型 Key 时队列照常消费，状态如实（不假装失败）。
//! 裁决产生的语义记忆携带 `origin_uri='thread://<thread_id>'`（P3 结果 chips
//! 联结约定）；入库经 Outbox 推送（RYOW）。
//!
//! 让路：[`process_queued`] 逐项检查 [`SleepGate`]——前台会话活跃或静默期
//! 不足即停（队列保持 queued，如实呈现）；日预算只约束睡眠巩固，不约束
//! 用户触发的蒸馏。写路径一律经 Writer Actor（单写者铁律）。

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::{CogMemError, Result};
use crate::memory::evolves;
use crate::memory::sleep_worker::{GateCheck, SleepGate};
use crate::store::actor::now_rfc3339;
use crate::store::projection::ProjectionEvent;
use crate::store::redact::sha256_hex;

/// 单次处理上限（worker tick 与手动 process 共用）。
pub const BATCH_LIMIT: usize = 20;

/// 可蒸馏的最短内容字符数（低于视为噪声）。
const MIN_CONTENT_CHARS: usize = 8;
/// gist 截断长度。
const GIST_MAX: usize = 160;
/// 源文摘录截断长度（分诊对照用；LLM 判定提示词同口径）。
pub const SOURCE_MAX: usize = 240;

/// 偏好标记词（小写子串匹配）。
const PREFERENCE_MARKERS: &[&str] = &[
    "偏好", "喜欢", "习惯", "一律", "倾向", "prefer", "always use", "i like", "i prefer",
];
/// 规则/规约标记词（小写子串匹配）。
const RULE_MARKERS: &[&str] = &[
    "必须", "不要", "禁止", "一定", "规则", "规范", "记得", "must", "never", "don't", "always", "remember",
];

// ──────────────────────────── 入队 ────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct EnqueueReport {
    pub queue_id: String,
    /// queued | existing | requeued
    pub status: String,
    pub thread_id: String,
    pub msg_seq: i64,
}

/// 入队一条蒸馏请求（写路径：Writer Actor 内调用）。
///
/// 幂等：同 (thread, msg_seq) 已有 queued/done 行 → `existing`（不重复）；
/// failed 行 → 重置 queued（重试语义，attempts 保留）。
pub fn enqueue(conn: &Connection, ws: &str, thread_id: &str, msg_seq: i64) -> Result<EnqueueReport> {
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM threads WHERE workspace_id = ?1 AND id = ?2",
        params![ws, thread_id],
        |r| r.get(0),
    )?;
    if exists == 0 {
        return Err(CogMemError::NotFound(format!("thread {thread_id}")));
    }
    if msg_seq > 0 {
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM thread_messages
              WHERE workspace_id = ?1 AND thread_id = ?2 AND seq = ?3",
            params![ws, thread_id, msg_seq],
            |r| r.get(0),
        )?;
        if n == 0 {
            return Err(CogMemError::NotFound(format!(
                "message seq {msg_seq} in thread {thread_id}"
            )));
        }
    }

    let now = now_rfc3339();
    if let Some((id, state)) = conn
        .query_row(
            "SELECT id, state FROM distill_queue
              WHERE workspace_id = ?1 AND thread_id = ?2 AND msg_seq = ?3",
            params![ws, thread_id, msg_seq],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .ok()
    {
        if state == "failed" {
            conn.execute(
                "UPDATE distill_queue
                    SET state = 'queued', last_error = '', revision = revision + 1, updated_at = ?3
                  WHERE id = ?1 AND workspace_id = ?2",
                params![id, ws, now],
            )?;
            return Ok(EnqueueReport {
                queue_id: id,
                status: "requeued".into(),
                thread_id: thread_id.into(),
                msg_seq,
            });
        }
        return Ok(EnqueueReport {
            queue_id: id,
            status: "existing".into(),
            thread_id: thread_id.into(),
            msg_seq,
        });
    }

    let id = format!("dq_{}", ulid::Ulid::new());
    conn.execute(
        "INSERT INTO distill_queue
         (id, workspace_id, thread_id, msg_seq, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?5)",
        params![id, ws, thread_id, msg_seq, now],
    )?;
    Ok(EnqueueReport {
        queue_id: id,
        status: "queued".into(),
        thread_id: thread_id.into(),
        msg_seq,
    })
}

// ──────────────────────────── 队列状态 ────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct QueueItem {
    pub id: String,
    pub thread_id: String,
    pub thread_title: String,
    pub msg_seq: i64,
    pub state: String,
    pub attempts: i64,
    pub last_error: String,
    pub candidate_count: i64,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueueCounts {
    pub queued: i64,
    pub done: i64,
    pub failed: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueueStatus {
    pub items: Vec<QueueItem>,
    pub counts: QueueCounts,
    /// 待分诊候选数（面板角标）。
    pub candidates_pending: i64,
}

/// 队列状态（读路径）：最近 200 项 + 状态计数 + 待分诊数。
pub fn queue_status(conn: &Connection, ws: &str) -> Result<QueueStatus> {
    let mut stmt = conn.prepare(
        "SELECT q.id, q.thread_id, COALESCE(t.title, ''), q.msg_seq, q.state,
                q.attempts, q.last_error, q.revision, q.created_at, q.updated_at,
                (SELECT COUNT(*) FROM distill_candidates c WHERE c.queue_id = q.id)
           FROM distill_queue q
           LEFT JOIN threads t ON t.id = q.thread_id AND t.workspace_id = q.workspace_id
          WHERE q.workspace_id = ?1
          ORDER BY q.created_at DESC, q.id DESC
          LIMIT 200",
    )?;
    let items = stmt
        .query_map(params![ws], |r| {
            Ok(QueueItem {
                id: r.get(0)?,
                thread_id: r.get(1)?,
                thread_title: r.get(2)?,
                msg_seq: r.get(3)?,
                state: r.get(4)?,
                attempts: r.get(5)?,
                last_error: r.get(6)?,
                revision: r.get(7)?,
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
                candidate_count: r.get(10)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();

    let count_of = |state: &str| -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM distill_queue WHERE workspace_id = ?1 AND state = ?2",
            params![ws, state],
            |r| r.get(0),
        )
        .unwrap_or(0)
    };
    let candidates_pending: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM distill_candidates WHERE workspace_id = ?1 AND state = 'pending'",
            params![ws],
            |r| r.get(0),
        )
        .unwrap_or(0);

    Ok(QueueStatus {
        items,
        counts: QueueCounts {
            queued: count_of("queued"),
            done: count_of("done"),
            failed: count_of("failed"),
        },
        candidates_pending,
    })
}

// ──────────────────────────── 队列消费 ────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct ProcessReport {
    pub queue_id: String,
    pub thread_id: String,
    pub msg_seq: i64,
    /// done | failed
    pub state: String,
    pub created: usize,
    pub skipped: usize,
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProcessSummary {
    pub processed: usize,
    /// null = 未让路；foreground_active | recent_activity（队列保持 queued）。
    pub yielded: Option<String>,
    pub reports: Vec<ProcessReport>,
}

/// 消费队列（写路径：Writer Actor 内调用）。逐项检查让路门：
/// 前台活跃/静默期不足即停；日预算不影响（蒸馏是用户触发的确定任务）。
pub fn process_queued(
    conn: &mut Connection,
    ws: &str,
    gate: &SleepGate,
    limit: usize,
) -> Result<ProcessSummary> {
    process_queued_inner(conn, ws, Some(gate), limit)
}

/// 手动触发路径（用户点「立即处理」）：显式意图优先于让路门——
/// 让路门只约束后台 worker；手动调用还让路在体验上等于「点了没反应」。
pub fn process_queued_manual(
    conn: &mut Connection,
    ws: &str,
    limit: usize,
) -> Result<ProcessSummary> {
    process_queued_inner(conn, ws, None, limit)
}

fn process_queued_inner(
    conn: &mut Connection,
    ws: &str,
    gate: Option<&SleepGate>,
    limit: usize,
) -> Result<ProcessSummary> {
    let mut summary = ProcessSummary {
        processed: 0,
        yielded: None,
        reports: Vec::new(),
    };
    for _ in 0..limit {
        if let Some(gate) = gate {
            match gate.check() {
                GateCheck::ForegroundActive => {
                    summary.yielded = Some("foreground_active".into());
                    break;
                }
                GateCheck::TooRecentActivity => {
                    summary.yielded = Some("recent_activity".into());
                    break;
                }
                GateCheck::Allowed | GateCheck::DailyBudgetExhausted => {}
            }
        }
        match process_next(conn, ws)? {
            Some(rep) => {
                summary.processed += 1;
                summary.reports.push(rep);
            }
            None => break,
        }
    }
    Ok(summary)
}

/// 处理最旧的一条 queued 项；无 queued → None。
/// 失败不抛错：置 failed + last_error（重试经再入队）。
fn process_next(conn: &mut Connection, ws: &str) -> Result<Option<ProcessReport>> {
    let item: Option<(String, String, i64)> = conn
        .query_row(
            "SELECT id, thread_id, msg_seq FROM distill_queue
              WHERE workspace_id = ?1 AND state = 'queued'
              ORDER BY created_at, id LIMIT 1",
            params![ws],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let Some((qid, thread_id, msg_seq)) = item else {
        return Ok(None);
    };

    // attempts 先行落账：进程崩溃后重试计数不丢
    conn.execute(
        "UPDATE distill_queue SET attempts = attempts + 1, updated_at = ?3
          WHERE id = ?1 AND workspace_id = ?2",
        params![qid, ws, now_rfc3339()],
    )?;

    let outcome = process_item(conn, ws, &qid, &thread_id, msg_seq);
    let now = now_rfc3339();
    match outcome {
        Ok((ids, created, skipped)) => {
            conn.execute(
                "UPDATE distill_queue
                    SET state = 'done', last_error = '', candidate_ids_json = ?3,
                        revision = revision + 1, updated_at = ?4
                  WHERE id = ?1 AND workspace_id = ?2",
                params![
                    qid,
                    ws,
                    serde_json::to_string(&ids)?,
                    now
                ],
            )?;
            Ok(Some(ProcessReport {
                queue_id: qid,
                thread_id,
                msg_seq,
                state: "done".into(),
                created,
                skipped,
                error: String::new(),
            }))
        }
        Err(e) => {
            conn.execute(
                "UPDATE distill_queue
                    SET state = 'failed', last_error = ?3, revision = revision + 1, updated_at = ?4
                  WHERE id = ?1 AND workspace_id = ?2",
                params![qid, ws, e.to_string(), now],
            )?;
            Ok(Some(ProcessReport {
                queue_id: qid,
                thread_id,
                msg_seq,
                state: "failed".into(),
                created: 0,
                skipped: 0,
                error: e.to_string(),
            }))
        }
    }
}

/// 单项蒸馏：取消息 → 确定性抽取 → 候选去重落库。返回 (候选 ids, 新增, 跳过)。
fn process_item(
    conn: &mut Connection,
    ws: &str,
    queue_id: &str,
    thread_id: &str,
    msg_seq: i64,
) -> Result<(Vec<String>, usize, usize)> {
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM threads WHERE workspace_id = ?1 AND id = ?2",
        params![ws, thread_id],
        |r| r.get(0),
    )?;
    if exists == 0 {
        return Err(CogMemError::NotFound(format!(
            "thread {thread_id} no longer exists"
        )));
    }

    // 整段蒸馏只看 user 消息（偏好/纠偏出自用户）；单条显式蒸馏不限角色
    let messages: Vec<(i64, String, String)> = {
        let sql = if msg_seq > 0 {
            "SELECT seq, role, content FROM thread_messages
              WHERE workspace_id = ?1 AND thread_id = ?2 AND seq = ?3 ORDER BY seq"
        } else {
            "SELECT seq, role, content FROM thread_messages
              WHERE workspace_id = ?1 AND thread_id = ?2 ORDER BY seq"
        };
        let mut stmt = conn.prepare(sql)?;
        if msg_seq > 0 {
            stmt.query_map(params![ws, thread_id, msg_seq], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .filter_map(|r| r.ok())
            .collect()
        } else {
            stmt.query_map(params![ws, thread_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .filter_map(|r| r.ok())
            .filter(|(_, role, _)| role == "user")
            .collect()
        }
    };

    let explicit = msg_seq > 0;
    let now = now_rfc3339();
    let mut ids = Vec::new();
    let mut created = 0usize;
    let mut skipped = 0usize;

    let tx = conn.transaction()?;
    for (seq, role, content) in &messages {
        let Some(draft) = extract(content, explicit) else {
            continue;
        };
        let sha = sha256_hex(content.as_bytes());
        // 去重：同 (thread, msg, 内容) 已有候选（任意状态）→ 跳过，
        // rejected 不复活（用户已裁决过该内容）
        if let Some(existing) = tx
            .query_row(
                "SELECT id FROM distill_candidates
                  WHERE workspace_id = ?1 AND thread_id = ?2 AND msg_seq = ?3
                    AND content_sha256 = ?4 LIMIT 1",
                params![ws, thread_id, seq, sha],
                |r| r.get::<_, String>(0),
            )
            .ok()
        {
            ids.push(existing);
            skipped += 1;
            continue;
        }
        let cid = format!("dc_{}", ulid::Ulid::new());
        tx.execute(
            "INSERT INTO distill_candidates
             (id, workspace_id, queue_id, thread_id, msg_seq, role, content_sha256,
              source_text, gist, unit_type, confidence, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'pending', ?12, ?12)",
            params![
                cid,
                ws,
                queue_id,
                thread_id,
                seq,
                role,
                sha,
                content.chars().take(SOURCE_MAX).collect::<String>(),
                draft.gist,
                draft.unit_type,
                draft.confidence,
                now,
            ],
        )?;
        ids.push(cid);
        created += 1;
    }
    tx.commit()?;
    Ok((ids, created, skipped))
}

/// 确定性抽取（Zero-LLM）：标记词分类，无模型依赖。
/// `explicit`（单条显式蒸馏）时无标记词也成候选（用户已拍板）。
///
/// 机器形态内容（工具 stdout JSON 转储 / 字面转义序列）一律不成候选
/// （含 explicit）：蒸馏只收人话；判定与 wiki 净化、digest 清理共用
/// [`crate::textshape::is_machine_shaped`]。
fn extract(content: &str, explicit: bool) -> Option<Draft> {
    let trimmed = content.trim();
    if trimmed.chars().count() < MIN_CONTENT_CHARS {
        return None;
    }
    if crate::textshape::is_machine_shaped(trimmed) {
        return None;
    }
    let lower = trimmed.to_lowercase();
    let gist: String = trimmed
        .chars()
        .filter(|c| !c.is_control())
        .take(GIST_MAX)
        .collect();
    let has = |markers: &[&str]| markers.iter().any(|m| lower.contains(m));
    if has(PREFERENCE_MARKERS) {
        return Some(Draft {
            gist,
            unit_type: "preference",
            confidence: 0.7,
        });
    }
    if has(RULE_MARKERS) || crate::memory::surprise_gate::has_error_marker(&lower) {
        return Some(Draft {
            gist,
            unit_type: "learning",
            confidence: 0.6,
        });
    }
    if explicit {
        return Some(Draft {
            gist,
            unit_type: "learning",
            confidence: 0.5,
        });
    }
    None
}

struct Draft {
    gist: String,
    unit_type: &'static str,
    confidence: f64,
}

// ──────────────────────────── LLM 判定蒸馏（issue #4） ────────────────────────────
//
// 词表启发式（[`extract`]）降级为无模型 fallback：reflex 模型可用时由编排层
// （cogmem-server::distill）批量送判 → [`ingest_verdicts`] 落候选。高置信
// （≥ [`AUTO_ACCEPT_CONFIDENCE`]）自动入库（复用 [`decide`] 的 accept 路径：
// 内容去重、RYOW Outbox、关联边链接），低置信留 pending 走人工三选一。
// 显式单条蒸馏（msg_seq>0）不过 LLM：用户已拍板，词表路径（explicit 语义）足够。

/// 高置信自动入库阈值：LLM 判定 confidence ≥ 此值直接入库（操作者决策
/// 2026-12-10：高置信自动入库、低置信进裁决）；以下留 pending 人工分诊。
pub const AUTO_ACCEPT_CONFIDENCE: f64 = 0.9;
/// 单次判定送判消息上限（提示词规模保护；超出部分留给下一轮再蒸馏）。
pub const MAX_JUDGE_MESSAGES: usize = 60;

/// LLM 判定结论（编排层由 [`crate::cognition::llm::DistillVerdict`] 映射
/// msg_seq 后经写者 Actor 送达；跨线程 Send）。
#[derive(Debug, Clone)]
pub struct LlmVerdict {
    pub msg_seq: i64,
    pub unit_type: String,
    pub gist: String,
    pub confidence: f64,
    pub reason: String,
}

/// LLM 入库报告。
#[derive(Debug, Clone, serde::Serialize)]
pub struct LlmIngestReport {
    pub queue_id: String,
    /// done | skipped（并发已被消费）| failed
    pub state: String,
    /// 新落 pending 候选数
    pub created: usize,
    /// 高置信自动入库数
    pub auto_accepted: usize,
    /// 去重跳过数（已有候选，任意状态；rejected 不复活）
    pub skipped: usize,
    pub model: String,
    pub error: String,
}

/// 可送 LLM 判定的消息（与 [`process_item`] 同过滤口径：整会话只看 user，
/// 机器形态/过短过滤）。返回 (seq, role, 完整内容)——sha 与提示词截断分别
/// 由入库/编排层负责。显式单条（msg_seq>0）不限角色。
pub fn judgeable_messages(
    conn: &Connection,
    ws: &str,
    thread_id: &str,
    msg_seq: i64,
) -> Result<Vec<(i64, String, String)>> {
    let sql = if msg_seq > 0 {
        "SELECT seq, role, content FROM thread_messages
          WHERE workspace_id = ?1 AND thread_id = ?2 AND seq = ?3 ORDER BY seq"
    } else {
        "SELECT seq, role, content FROM thread_messages
          WHERE workspace_id = ?1 AND thread_id = ?2 ORDER BY seq"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows: Vec<(i64, String, String)> = if msg_seq > 0 {
        stmt.query_map(params![ws, thread_id, msg_seq], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .filter_map(|r| r.ok())
        .collect()
    } else {
        stmt.query_map(params![ws, thread_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .filter_map(|r| r.ok())
        .filter(|(_, role, _)| role == "user")
        .collect()
    };
    Ok(rows
        .into_iter()
        .filter(|(_, _, content)| {
            let t = content.trim();
            t.chars().count() >= MIN_CONTENT_CHARS && !crate::textshape::is_machine_shaped(t)
        })
        .take(MAX_JUDGE_MESSAGES)
        .collect())
}

/// LLM 判定结果入库（写路径：Writer Actor 内调用）。逐项：消息回读 →
/// 内容去重 → 落候选（pending）+ 判定留痕 → 高置信复用 [`decide`] accept
/// 自动入库（RYOW Outbox + 关联边链接）。完成后队列项置 done；任何错误
/// 置 failed + last_error（重试经 retry/requeue，候选去重防重复入库）。
pub fn ingest_verdicts(
    conn: &Connection,
    ws: &str,
    queue_id: &str,
    model: &str,
    verdicts: &[LlmVerdict],
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<LlmIngestReport> {
    let item: Option<(String, String)> = conn
        .query_row(
            "SELECT state, thread_id FROM distill_queue
              WHERE workspace_id = ?1 AND id = ?2",
            params![ws, queue_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let Some((state, thread_id)) = item else {
        return Err(CogMemError::NotFound(format!("queue item {queue_id}")));
    };
    if state != "queued" {
        // 并发消费（手动 process 抢先）：无操作，如实报告
        return Ok(LlmIngestReport {
            queue_id: queue_id.to_string(),
            state: "skipped".into(),
            created: 0,
            auto_accepted: 0,
            skipped: 0,
            model: model.to_string(),
            error: String::new(),
        });
    }

    // attempts 先行落账（与 process_next 同语义：崩溃后重试计数不丢）
    conn.execute(
        "UPDATE distill_queue SET attempts = attempts + 1, updated_at = ?3
          WHERE id = ?1 AND workspace_id = ?2",
        params![queue_id, ws, now_rfc3339()],
    )?;

    let outcome = ingest_verdicts_inner(conn, ws, queue_id, model, &thread_id, verdicts, outbox);
    let now = now_rfc3339();
    match outcome {
        Ok((ids, created, auto_accepted, skipped)) => {
            conn.execute(
                "UPDATE distill_queue
                    SET state = 'done', last_error = '', candidate_ids_json = ?3,
                        revision = revision + 1, updated_at = ?4
                  WHERE id = ?1 AND workspace_id = ?2",
                params![queue_id, ws, serde_json::to_string(&ids)?, now],
            )?;
            Ok(LlmIngestReport {
                queue_id: queue_id.to_string(),
                state: "done".into(),
                created,
                auto_accepted,
                skipped,
                model: model.to_string(),
                error: String::new(),
            })
        }
        Err(e) => {
            conn.execute(
                "UPDATE distill_queue
                    SET state = 'failed', last_error = ?3, revision = revision + 1, updated_at = ?4
                  WHERE id = ?1 AND workspace_id = ?2",
                params![queue_id, ws, e.to_string(), now],
            )?;
            Ok(LlmIngestReport {
                queue_id: queue_id.to_string(),
                state: "failed".into(),
                created: 0,
                auto_accepted: 0,
                skipped: 0,
                model: model.to_string(),
                error: e.to_string(),
            })
        }
    }
}

fn ingest_verdicts_inner(
    conn: &Connection,
    ws: &str,
    queue_id: &str,
    model: &str,
    thread_id: &str,
    verdicts: &[LlmVerdict],
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<(Vec<String>, usize, usize, usize)> {
    let now = now_rfc3339();
    let mut ids = Vec::new();
    let (mut created, mut auto_accepted, mut skipped) = (0usize, 0usize, 0usize);
    for v in verdicts {
        // 消息回读（真相源单一口径：sha/摘录/角色都出自库内原文）
        let msg: Option<(String, String)> = conn
            .query_row(
                "SELECT role, content FROM thread_messages
                  WHERE workspace_id = ?1 AND thread_id = ?2 AND seq = ?3",
                params![ws, thread_id, v.msg_seq],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let Some((role, content)) = msg else { continue };
        let sha = sha256_hex(content.as_bytes());
        // 去重：同 (thread, msg, 内容) 已有候选（任意状态）→ 跳过，rejected 不复活
        if let Some(existing) = conn
            .query_row(
                "SELECT id FROM distill_candidates
                  WHERE workspace_id = ?1 AND thread_id = ?2 AND msg_seq = ?3
                    AND content_sha256 = ?4 LIMIT 1",
                params![ws, thread_id, v.msg_seq, sha],
                |r| r.get::<_, String>(0),
            )
            .ok()
        {
            ids.push(existing);
            skipped += 1;
            continue;
        }
        let cid = format!("dc_{}", ulid::Ulid::new());
        conn.execute(
            "INSERT INTO distill_candidates
             (id, workspace_id, queue_id, thread_id, msg_seq, role, content_sha256,
              source_text, gist, unit_type, confidence, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'pending', ?12, ?12)",
            params![
                cid,
                ws,
                queue_id,
                thread_id,
                v.msg_seq,
                role,
                sha,
                content.chars().take(SOURCE_MAX).collect::<String>(),
                v.gist,
                v.unit_type,
                v.confidence,
                now,
            ],
        )?;
        conn.execute(
            "INSERT INTO distill_judgments (candidate_id, workspace_id, judge, model, reason, created_at)
             VALUES (?1, ?2, 'llm', ?3, ?4, ?5)",
            params![cid, ws, model, v.reason, now],
        )?;
        ids.push(cid.clone());
        created += 1;

        // 高置信自动入库：复用 decide 的 accept 路径（内容去重、RYOW、关联边、台账）
        if v.confidence >= AUTO_ACCEPT_CONFIDENCE {
            decide(
                conn, ws, &cid, "accept",
                &format!("auto:{cid}"), 1, outbox,
            )?;
            auto_accepted += 1;
        }
    }
    Ok((ids, created, auto_accepted, skipped))
}

/// 再蒸馏：已消费（done）项重置回 queued（限量）。LLM 判定层重判后，
/// 既有候选按内容去重（rejected 不复活），只有新发现落候选。
pub fn requeue_done(conn: &Connection, ws: &str, limit: usize) -> Result<usize> {
    let n = conn.execute(
        "UPDATE distill_queue SET state = 'queued', last_error = '',
                revision = revision + 1, updated_at = ?3
          WHERE id IN (
            SELECT id FROM distill_queue
             WHERE workspace_id = ?1 AND state = 'done'
             ORDER BY created_at, id LIMIT ?2
          )",
        params![ws, limit as i64, now_rfc3339()],
    )?;
    Ok(n)
}

// ──────────────────────────── 分诊候选 ────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct CandidateRow {
    pub id: String,
    pub queue_id: String,
    pub thread_id: String,
    pub thread_title: String,
    pub msg_seq: i64,
    pub role: String,
    pub source_text: String,
    pub gist: String,
    pub unit_type: String,
    pub confidence: f64,
    pub state: String,
    pub memory_id: String,
    pub revision: i64,
    pub created_at: String,
    /// 判定来源：llm | markers（LLM 判定候选有 distill_judgments 行）
    pub judge: String,
    /// LLM 判定所用 reflex 模型（markers 路径为空）
    pub judge_model: String,
    /// LLM 判定理由一句话（模型输出，视为不可信数据，仅呈现）
    pub judge_reason: String,
}

/// 候选列表（读路径）：state 过滤（pending | accepted | merged | rejected | 全部）。
/// 重试：failed → queued（清 last_error；attempts 留审计不清零）。
pub fn retry(conn: &Connection, ws: &str, id: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE distill_queue SET state = 'queued', last_error = ''
          WHERE workspace_id = ?1 AND id = ?2 AND state = 'failed'",
        params![ws, id],
    )?;
    Ok(n > 0)
}

/// 取消：queued → cancelled（终态；与 done 区分，不再被消费）。
pub fn cancel(conn: &Connection, ws: &str, id: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE distill_queue SET state = 'cancelled'
          WHERE workspace_id = ?1 AND id = ?2 AND state = 'queued'",
        params![ws, id],
    )?;
    Ok(n > 0)
}

pub fn list_candidates(
    conn: &Connection,
    ws: &str,
    state: Option<&str>,
) -> Result<Vec<CandidateRow>> {
    let state = state.unwrap_or("");
    let mut stmt = conn.prepare(
        "SELECT c.id, c.queue_id, c.thread_id, COALESCE(t.title, ''), c.msg_seq, c.role,
                c.source_text, c.gist, c.unit_type, c.confidence, c.state, c.memory_id,
                c.revision, c.created_at,
                COALESCE(j.judge, 'markers'), COALESCE(j.model, ''), COALESCE(j.reason, '')
           FROM distill_candidates c
           LEFT JOIN threads t ON t.id = c.thread_id AND t.workspace_id = c.workspace_id
           LEFT JOIN distill_judgments j ON j.candidate_id = c.id
          WHERE c.workspace_id = ?1 AND (?2 = '' OR c.state = ?2)
          ORDER BY c.created_at, c.id
          LIMIT 200",
    )?;
    let rows = stmt
        .query_map(params![ws, state], |r| {
            Ok(CandidateRow {
                id: r.get(0)?,
                queue_id: r.get(1)?,
                thread_id: r.get(2)?,
                thread_title: r.get(3)?,
                msg_seq: r.get(4)?,
                role: r.get(5)?,
                source_text: r.get(6)?,
                gist: r.get(7)?,
                unit_type: r.get(8)?,
                confidence: r.get(9)?,
                state: r.get(10)?,
                memory_id: r.get(11)?,
                revision: r.get(12)?,
                created_at: r.get(13)?,
                judge: r.get(14)?,
                judge_model: r.get(15)?,
                judge_reason: r.get(16)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

// ──────────────────────────── 三选一裁决 ────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionReport {
    pub candidate_id: String,
    pub decision: String,
    pub memory_id: String,
    pub merged_ids: Vec<String>,
    pub replayed: bool,
}

/// 分诊裁决（写路径：Writer Actor 内调用，Outbox 推送 RYOW）。
///
/// - `accept`：候选入库为 active 语义记忆（origin_uri='thread://<thread_id>'）；
/// - `merge`：入库并 supersede 同主题旧记忆（EVOLVES，新旧不打架）；
/// - `reject`：丢弃（候选留档，不复活）。
///
/// 幂等：同 (workspace, idempotency_key) 重放返回既有结果（batch_runs 台账，
/// `distill:` 前缀隔离）；expected_revision 陈旧或候选已裁决 → Conflict（409）。
pub fn decide(
    conn: &Connection,
    ws: &str,
    candidate_id: &str,
    decision: &str,
    idempotency_key: &str,
    expected_revision: i64,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<DecisionReport> {
    if !matches!(decision, "accept" | "merge" | "reject") {
        return Err(CogMemError::Invalid(format!(
            "unknown decision: {decision} (accept | merge | reject)"
        )));
    }
    if idempotency_key.trim().is_empty() {
        return Err(CogMemError::Invalid(
            "idempotency_key is required".into(),
        ));
    }
    let ledger_key = format!("distill:{idempotency_key}");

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
        let mut rep: DecisionReport = serde_json::from_str(&saved)?;
        rep.replayed = true;
        return Ok(rep);
    }

    let cand: Option<(
        String,
        i64,
        String,
        String,
        f64,
        String,
        i64,
    )> = conn
        .query_row(
            "SELECT thread_id, msg_seq, gist, unit_type, confidence, state, revision
               FROM distill_candidates WHERE workspace_id = ?1 AND id = ?2",
            params![ws, candidate_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .ok();
    let Some((thread_id, msg_seq, gist, unit_type, confidence, state, revision)) = cand else {
        return Err(CogMemError::NotFound(format!(
            "candidate {candidate_id}"
        )));
    };
    if state != "pending" {
        return Err(CogMemError::Conflict(format!(
            "candidate {candidate_id} already {state}"
        )));
    }
    if expected_revision != revision {
        return Err(CogMemError::Conflict(format!(
            "stale revision for candidate {candidate_id}"
        )));
    }

    let now = now_rfc3339();
    let (memory_id, merged_ids, new_state) = if decision == "reject" {
        (String::new(), Vec::new(), "rejected".to_string())
    } else {
        // 同内容记忆已存在 → 复用（收敛：同内容不重复入库）
        let sha = sha256_hex(gist.as_bytes());
        let existing: Option<String> = conn
            .query_row(
                "SELECT id FROM semantic_units
                  WHERE workspace_id = ?1 AND content_sha256 = ?2
                    AND lifecycle_state IN ('active','draft') AND muted = 0 LIMIT 1",
                params![ws, sha],
                |r| r.get(0),
            )
            .ok();
        let (memory_id, is_new) = match existing {
            Some(id) => (id, false),
            None => {
                let id = format!("su_{}", ulid::Ulid::new());
                let origin = format!("thread://{thread_id}");
                let metadata = serde_json::json!({
                    "distill": { "candidate_id": candidate_id, "msg_seq": msg_seq },
                    // L1 认识论归因：队列结构性只蒸 user 消息；分诊 accept/merge = 人工裁决
                    "epistemics": { "speaker": "user", "adoption": "human_accepted",
                                     "basis": { "candidate_id": candidate_id, "msg_seq": msg_seq } },
                })
                .to_string();
                conn.execute(
                    "INSERT INTO semantic_units
                     (id, workspace_id, unit_type, gist, delta, labels_json, metadata_json,
                      importance, confidence, lifecycle_state, trust_tier, origin_uri,
                      content_sha256, created_at, updated_at, last_accessed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, '[\"auto:distill\"]', ?6, 0.7, ?7,
                             'active', 'verified_memory', ?8, ?9, ?10, ?10, ?10)",
                    params![
                        id,
                        ws,
                        unit_type,
                        gist,
                        format!("蒸馏自会话消息 seq {msg_seq}"),
                        metadata,
                        confidence,
                        origin,
                        sha,
                        now,
                    ],
                )?;
                outbox.push(ProjectionEvent::SemanticUpsert {
                    workspace_id: ws.to_string(),
                    id: id.clone(),
                    gist: gist.clone(),
                    delta: String::new(),
                    labels_json: "[\"auto:distill\"]".into(),
                });
                (id, true)
            }
        };
        let mut merged = Vec::new();
        if decision == "merge" && is_new {
            for (old_id, _) in evolves::find_similar(conn, ws, &gist, None)? {
                evolves::supersede(conn, outbox, ws, &old_id, &memory_id, &now)?;
                merged.push(old_id);
            }
        }
        if is_new {
            // 关联边：同会话 / gist 相似的存活记忆建 unit↔unit 联结
            //（merge 之后：被取代单位已退出存活集，不会留悬边）。
            crate::store::graph::link_unit(conn, ws, &memory_id, &now)?;
            // 记忆↔文档实体桥接：确定性名匹配锚定（零 LLM，与 gate/回填同实现；
            // fail-soft——锚定失败不影响记忆落档，anchor-memories 回填可补）
            if let Err(e) =
                crate::ontology::entity_extract::anchor_memory_entities(conn, ws, &memory_id, &gist, &now)
            {
                tracing::warn!("memory entity anchoring failed (fail-soft): {e}");
            }
        }
        let state = if merged.is_empty() {
            "accepted"
        } else {
            "merged"
        };
        (memory_id, merged, state.to_string())
    };

    conn.execute(
        "UPDATE distill_candidates
            SET state = ?3, memory_id = ?4, revision = revision + 1, updated_at = ?5
          WHERE workspace_id = ?1 AND id = ?2",
        params![ws, candidate_id, new_state, memory_id, now],
    )?;

    let rep = DecisionReport {
        candidate_id: candidate_id.into(),
        decision: decision.into(),
        memory_id,
        merged_ids,
        replayed: false,
    };
    conn.execute(
        "INSERT INTO batch_runs (id, workspace_id, idempotency_key, result_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            format!("bat_{}", ulid::Ulid::new()),
            ws,
            ledger_key,
            serde_json::to_string(&rep)?,
            now,
        ],
    )?;
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::db::{
        MIGRATIONS, MIGRATIONS_DISTILL, MIGRATIONS_DISTILL_JUDGE, MIGRATIONS_THREADS,
    };
    use crate::store::threads::{self, ImportInput, ParsedMessage};
    use std::time::Duration;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(MIGRATIONS).unwrap();
        c.execute_batch(MIGRATIONS_THREADS).unwrap();
        c.execute_batch(MIGRATIONS_DISTILL).unwrap();
        c.execute_batch(MIGRATIONS_DISTILL_JUDGE).unwrap();
        c
    }

    /// 零静默期的门（活动心跳不阻断断言）。
    fn gate() -> SleepGate {
        SleepGate::with_limits(Duration::ZERO, 8)
    }

    fn import_thread(c: &mut Connection, tag: &str, contents: &[(&str, &str)]) -> String {
        let messages: Vec<ParsedMessage> = contents
            .iter()
            .enumerate()
            .map(|(i, (role, content))| ParsedMessage {
                role: role.to_string(),
                content: content.to_string(),
                created_at: format!("2026-12-01T10:{:02}:00.000Z", i),
            })
            .collect();
        let rep = threads::import_session(
            c,
            "ws",
            &ImportInput {
                host: "claude-code".into(),
                session_id: format!("sess-{tag}"),
                source_path: String::new(),
                content_sha256: sha256_hex(tag.as_bytes()),
                title: format!("fixture {tag}"),
                project: "E--memory".into(),
                first_at: "2026-12-01T10:00:00.000Z".into(),
                last_at: "2026-12-01T11:00:00.000Z".into(),
                messages,
            },
        )
        .unwrap();
        rep.thread_id
    }

    const FIXTURE: &[(&str, &str)] = &[
        ("user", "我偏好 PDF 报表，一律用 PDF 格式"),
        ("assistant", "好的，已按 PDF 格式生成报表"),
        ("user", "创建单据失败：库存不足，必须补货后再提交"),
        ("user", "好的"),
    ];

    #[test]
    fn enqueue_dedups_and_requeues_failed() {
        let mut c = conn();
        let tid = import_thread(&mut c, "enq", FIXTURE);

        // 首次入队 → queued
        let r1 = enqueue(&c, "ws", &tid, 0).unwrap();
        assert_eq!(r1.status, "queued");
        // 重复入队 → existing（不产生第二行）
        let r2 = enqueue(&c, "ws", &tid, 0).unwrap();
        assert_eq!(r2.status, "existing");
        assert_eq!(r2.queue_id, r1.queue_id);
        let n: i64 = c
            .query_row("SELECT COUNT(*) FROM distill_queue", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);

        // failed → 再入队 = requeued（重试语义）
        c.execute(
            "UPDATE distill_queue SET state = 'failed', last_error = 'boom'",
            [],
        )
        .unwrap();
        let r3 = enqueue(&c, "ws", &tid, 0).unwrap();
        assert_eq!(r3.status, "requeued");
        let st: String = c
            .query_row("SELECT state FROM distill_queue", [], |r| r.get(0))
            .unwrap();
        assert_eq!(st, "queued");

        // done 再入队 → existing（不重复消费）
        c.execute("UPDATE distill_queue SET state = 'done'", []).unwrap();
        assert_eq!(enqueue(&c, "ws", &tid, 0).unwrap().status, "existing");

        // 不存在的线程 / 消息 → NotFound
        assert!(matches!(
            enqueue(&c, "ws", "thr_ghost", 0),
            Err(CogMemError::NotFound(_))
        ));
        assert!(matches!(
            enqueue(&c, "ws", &tid, 999),
            Err(CogMemError::NotFound(_))
        ));
    }

    #[test]
    fn process_extracts_candidates_deterministically() {
        let mut c = conn();
        let tid = import_thread(&mut c, "proc", FIXTURE);
        enqueue(&c, "ws", &tid, 0).unwrap();

        let sum = process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        assert_eq!(sum.processed, 1);
        assert!(sum.yielded.is_none());
        let rep = &sum.reports[0];
        assert_eq!(rep.state, "done");
        // 偏好消息 → preference；报错/规则消息 → learning；「好的」与 assistant → 无
        assert_eq!(rep.created, 2);
        assert_eq!(rep.skipped, 0);

        let cands = list_candidates(&c, "ws", Some("pending")).unwrap();
        assert_eq!(cands.len(), 2);
        let pref = cands.iter().find(|x| x.unit_type == "preference").unwrap();
        assert!(pref.gist.contains("PDF"));
        let learn = cands.iter().find(|x| x.unit_type == "learning").unwrap();
        assert!(learn.gist.contains("库存不足"));

        // 再蒸馏（requeue 后消费）→ 内容去重：0 新增、2 跳过
        c.execute("UPDATE distill_queue SET state = 'queued'", []).unwrap();
        let sum2 = process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        assert_eq!(sum2.reports[0].created, 0);
        assert_eq!(sum2.reports[0].skipped, 2);
        let all = list_candidates(&c, "ws", None).unwrap();
        assert_eq!(all.len(), 2, "再蒸馏不产生重复候选");
    }

    /// 机器形态消息（工具 stdout JSON 转储 / 字面转义序列）不成候选
    /// （含显式单条蒸馏）；人话消息照常抽取。
    #[test]
    fn machine_shaped_messages_never_produce_candidates() {
        let mut c = conn();
        let fixture: &[(&str, &str)] = &[
            ("user", "我偏好 PDF 报表，一律用 PDF 格式"),
            // 工具 stdout 转储：含报错/规则标记词，修复前会成 learning 候选
            ("user", "{\"stdout\": \"ERROR health 200\\nmust restart service\"}"),
            // 字面 \n 转义 + 规则标记词：同为机器形态
            ("user", "构建失败\\n必须检查日志再提交"),
            ("assistant", "好的，已按 PDF 格式生成报表"),
        ];
        let tid = import_thread(&mut c, "mach", fixture);
        enqueue(&c, "ws", &tid, 0).unwrap();

        let sum = process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        assert_eq!(sum.reports[0].state, "done");
        // 仅人话偏好消息成候选
        assert_eq!(sum.reports[0].created, 1);
        let cands = list_candidates(&c, "ws", None).unwrap();
        assert_eq!(cands.len(), 1);
        assert!(cands[0].gist.contains("PDF"));

        // 显式单条蒸馏机器形态消息（seq 3 = 字面转义消息）同样被挡
        enqueue(&c, "ws", &tid, 3).unwrap();
        let sum2 = process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        assert_eq!(sum2.reports[0].created, 0);
        assert_eq!(list_candidates(&c, "ws", None).unwrap().len(), 1);
    }

    #[test]
    fn per_message_distill_accepts_any_role_and_validates_seq() {
        let mut c = conn();
        let tid = import_thread(&mut c, "perm", FIXTURE);
        // seq 2 是 assistant 消息（无标记词）：显式蒸馏也成候选
        enqueue(&c, "ws", &tid, 2).unwrap();
        let sum = process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        assert_eq!(sum.reports[0].created, 1);
        let cands = list_candidates(&c, "ws", None).unwrap();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].role, "assistant");
        assert_eq!(cands[0].unit_type, "learning");
    }

    #[test]
    fn yields_to_foreground_and_keeps_items_queued() {
        let mut c = conn();
        let tid = import_thread(&mut c, "yield", FIXTURE);
        enqueue(&c, "ws", &tid, 0).unwrap();

        // 前台会话活跃 → 让路，队列原样
        let g = gate();
        g.set_foreground(true);
        let sum = process_queued(&mut c, "ws", &g, BATCH_LIMIT).unwrap();
        assert_eq!(sum.processed, 0);
        assert_eq!(sum.yielded.as_deref(), Some("foreground_active"));
        let st: String = c
            .query_row("SELECT state FROM distill_queue", [], |r| r.get(0))
            .unwrap();
        assert_eq!(st, "queued", "让路后队列保持排队（不是失败）");

        // 静默期不足 → 同样让路（零静默期门下用显式心跳构造）
        g.set_foreground(false);
        let g2 = SleepGate::with_limits(Duration::from_secs(3600), 8);
        g2.note_activity();
        let sum2 = process_queued(&mut c, "ws", &g2, BATCH_LIMIT).unwrap();
        assert_eq!(sum2.processed, 0);
        assert_eq!(sum2.yielded.as_deref(), Some("recent_activity"));

        // 让路解除 → 正常消费
        let sum3 = process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        assert_eq!(sum3.processed, 1);
        assert_eq!(sum3.reports[0].state, "done");
    }

    #[test]
    fn deleted_thread_fails_item_with_error_recorded() {
        let mut c = conn();
        let tid = import_thread(&mut c, "retry", FIXTURE);
        enqueue(&c, "ws", &tid, 0).unwrap();

        // 线程被删 → 消费失败（真实失败路径：attempts 落账 + last_error）
        threads::delete_thread(&mut c, "ws", &tid).unwrap();
        let sum = process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        assert_eq!(sum.reports[0].state, "failed");
        let (attempts, last_error): (i64, String) = c
            .query_row(
                "SELECT attempts, last_error FROM distill_queue",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(attempts, 1);
        assert!(last_error.contains("no longer exists"));
    }

    #[test]
    fn retry_requeues_failed_and_completes_without_duplicates() {
        let mut c = conn();
        let tid = import_thread(&mut c, "retry2", FIXTURE);
        enqueue(&c, "ws", &tid, 0).unwrap();
        assert_eq!(
            process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap().reports[0].state,
            "done"
        );

        // 模拟失败（attempts 保留）→ requeue → 再消费成功，候选去重不重复
        c.execute(
            "UPDATE distill_queue SET state = 'failed', last_error = 'simulated', attempts = 3",
            [],
        )
        .unwrap();
        let r = enqueue(&c, "ws", &tid, 0).unwrap();
        assert_eq!(r.status, "requeued");
        let sum = process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        assert_eq!(sum.reports[0].state, "done");
        assert_eq!(sum.reports[0].created, 0, "已有候选不重复产生");
        assert_eq!(sum.reports[0].skipped, 2);
        let attempts: i64 = c
            .query_row("SELECT attempts FROM distill_queue", [], |r| r.get(0))
            .unwrap();
        assert_eq!(attempts, 4, "attempts 跨重试累计");
    }

    #[test]
    fn decide_is_idempotent_and_rejects_stale_revision() {
        let mut c = conn();
        let tid = import_thread(&mut c, "dec", FIXTURE);
        enqueue(&c, "ws", &tid, 0).unwrap();
        process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        let cand = list_candidates(&c, "ws", Some("pending"))
            .unwrap()
            .into_iter()
            .find(|x| x.unit_type == "preference")
            .unwrap();

        let mut outbox = Vec::new();
        // 首次裁决 → accepted + 记忆入库
        let rep = decide(&c, "ws", &cand.id, "accept", "key-1", cand.revision, &mut outbox).unwrap();
        assert!(!rep.replayed);
        assert!(!rep.memory_id.is_empty());
        assert_eq!(outbox.iter().filter(|e| matches!(e, ProjectionEvent::SemanticUpsert { .. })).count(), 1);

        // 同 key 重放 → replayed，不再入库
        let rep2 = decide(&c, "ws", &cand.id, "accept", "key-1", 999, &mut outbox).unwrap();
        assert!(rep2.replayed);
        assert_eq!(rep2.memory_id, rep.memory_id);
        let units: i64 = c
            .query_row("SELECT COUNT(*) FROM semantic_units", [], |r| r.get(0))
            .unwrap();
        assert_eq!(units, 1);

        // 陈旧 revision（新 key）→ Conflict
        let err = decide(&c, "ws", &cand.id, "accept", "key-2", cand.revision, &mut outbox);
        assert!(matches!(err, Err(CogMemError::Conflict(_))));

        // 已裁决候选 + 新 key + 现行 revision → Conflict（不重复裁决）
        let err2 = decide(&c, "ws", &cand.id, "reject", "key-3", cand.revision + 1, &mut outbox);
        assert!(matches!(err2, Err(CogMemError::Conflict(_))));

        // 无 key → Invalid
        assert!(matches!(
            decide(&c, "ws", &cand.id, "accept", "  ", cand.revision, &mut outbox),
            Err(CogMemError::Invalid(_))
        ));
        // 未知 decision → Invalid
        assert!(matches!(
            decide(&c, "ws", &cand.id, "destroy", "key-4", cand.revision, &mut outbox),
            Err(CogMemError::Invalid(_))
        ));
    }

    #[test]
    fn merge_supersedes_similar_and_pushes_ryow() {
        let mut c = conn();
        // 旧记忆（与候选 gist 同主题，bigram Dice ≥ 0.85）
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES ('su_old', 'ws', 'learning', '我偏好 PDF 报表，一律用 PDF 格式输出', 'old', 'doc://old',
                     'active', 't', 't', 't')",
            [],
        )
        .unwrap();

        let tid = import_thread(&mut c, "mrg", FIXTURE);
        enqueue(&c, "ws", &tid, 0).unwrap();
        process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        let cand = list_candidates(&c, "ws", Some("pending"))
            .unwrap()
            .into_iter()
            .find(|x| x.unit_type == "preference")
            .unwrap();

        let mut outbox = Vec::new();
        let rep = decide(&c, "ws", &cand.id, "merge", "key-m", cand.revision, &mut outbox).unwrap();
        assert_eq!(rep.decision, "merge");
        // gist 相近 → supersede 旧记忆 + RYOW SemanticRemove
        assert!(!rep.merged_ids.is_empty(), "同主题旧记忆应被合入: {:?}", rep);
        let st: String = c
            .query_row("SELECT lifecycle_state FROM semantic_units WHERE id = 'su_old'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(st, "superseded");
        assert!(outbox.iter().any(|e| matches!(e, ProjectionEvent::SemanticRemove { .. })));
    }

    /// distill accept 落档钩子：gist 名命中既有实体 → mentions 边
    /// （与 gate/回填同实现，fail-soft）。
    #[test]
    fn decide_accept_anchors_entities_by_name() {
        let mut c = conn();
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_juanwu', 'ws', '组织', '卷屋科技', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO distill_candidates
             (id, workspace_id, queue_id, thread_id, msg_seq, role, content_sha256, source_text,
              gist, unit_type, confidence, state, memory_id, revision, created_at, updated_at)
             VALUES ('dc_anchor1', 'ws', 'dq_x', 'thr_x', 1, 'user', 'sha-anchor-1', '摘录',
                     '我偏好卷屋科技的报表格式', 'preference', 0.9, 'pending', '', 1, 't', 't')",
            [],
        )
        .unwrap();
        let mut outbox = Vec::new();
        let rep = decide(&c, "ws", "dc_anchor1", "accept", "key-anchor", 1, &mut outbox).unwrap();
        assert!(!rep.memory_id.is_empty());
        let n: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges
                  WHERE from_id = ?1 AND edge_kind = 'mentions' AND to_id = 'ent_juanwu'",
                params![&rep.memory_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "accept 落档钩子应名匹配锚定实体");
        // L1 认识论归因：分诊 accept 去范式化进 metadata（user/human_accepted + 溯源指涉）
        let meta: String = c
            .query_row(
                "SELECT metadata_json FROM semantic_units WHERE id = ?1",
                params![&rep.memory_id],
                |r| r.get(0),
            )
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&meta).unwrap();
        assert_eq!(v["epistemics"]["speaker"], "user");
        assert_eq!(v["epistemics"]["adoption"], "human_accepted");
        assert_eq!(v["epistemics"]["basis"]["candidate_id"], "dc_anchor1");
    }

    /// judgeable_messages 与 process_item 同过滤口径：整会话只看 user、
    /// 过短过滤；显式单条不限角色。FIXTURE seq（1 基）：1=user 偏好、
    /// 2=assistant、3=user 报错、4=user「好的」（过短）。
    #[test]
    fn judgeable_messages_filters_match_process_item() {
        let mut c = conn();
        let tid = import_thread(&mut c, "jm", FIXTURE);
        let whole = judgeable_messages(&c, "ws", &tid, 0).unwrap();
        let seqs: Vec<i64> = whole.iter().map(|(s, _, _)| *s).collect();
        assert_eq!(seqs, vec![1, 3], "整会话：仅 user 且过滤过短");
        let one = judgeable_messages(&c, "ws", &tid, 2).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].1, "assistant", "显式单条不限角色");
    }

    /// LLM 判定入库：高置信（≥0.9）自动入库（RYOW + 记忆落档 + 判定留痕），
    /// 低置信留 pending 走人工裁决；done 后再 ingest → skipped；
    /// requeue_done → queued 后重 ingest → 内容去重零新增。
    #[test]
    fn ingest_verdicts_auto_accepts_high_and_parks_low_confidence() {
        let mut c = conn();
        let tid = import_thread(&mut c, "llm-ing", FIXTURE);
        let enq = enqueue(&c, "ws", &tid, 0).unwrap();

        let verdicts = vec![
            LlmVerdict {
                msg_seq: 1,
                unit_type: "preference".into(),
                gist: "用户偏好 PDF 格式报表".into(),
                confidence: 0.95,
                reason: "持久格式偏好".into(),
            },
            LlmVerdict {
                msg_seq: 3,
                unit_type: "learning".into(),
                gist: "单据创建失败需补货后再提交".into(),
                confidence: 0.6,
                reason: "操作性规则".into(),
            },
        ];
        let mut outbox = Vec::new();
        let rep = ingest_verdicts(&c, "ws", &enq.queue_id, "test-reflex", &verdicts, &mut outbox).unwrap();
        assert_eq!(rep.state, "done");
        assert_eq!(rep.created, 2);
        assert_eq!(rep.auto_accepted, 1, "0.95 自动入库；0.6 留裁决");
        assert_eq!(rep.model, "test-reflex");

        // 高置信 → 记忆落档 + RYOW 投影事件
        assert!(
            outbox
                .iter()
                .any(|e| matches!(e, ProjectionEvent::SemanticUpsert { .. })),
            "自动入库应推 RYOW 投影"
        );
        let cands = list_candidates(&c, "ws", None).unwrap();
        assert_eq!(cands.len(), 2);
        let auto = cands.iter().find(|x| x.confidence >= 0.9).unwrap();
        assert_eq!(auto.state, "accepted");
        assert!(!auto.memory_id.is_empty());
        assert_eq!(auto.judge, "llm");
        assert_eq!(auto.judge_model, "test-reflex");
        assert_eq!(auto.judge_reason, "持久格式偏好");
        let parked = cands.iter().find(|x| x.confidence < 0.9).unwrap();
        assert_eq!(parked.state, "pending", "低置信留人工三选一");

        // 词表路径候选判定来源 = markers（LEFT JOIN 缺省）
        let st: String = c
            .query_row("SELECT state FROM distill_queue WHERE id = ?1", params![enq.queue_id], |r| r.get(0))
            .unwrap();
        assert_eq!(st, "done");

        // done 后再 ingest → skipped（并发已消费的无操作语义）
        let rep2 = ingest_verdicts(&c, "ws", &enq.queue_id, "test-reflex", &verdicts, &mut outbox).unwrap();
        assert_eq!(rep2.state, "skipped");
        assert_eq!(rep2.created, 0);

        // requeue_done → 重 ingest：既有候选去重（零新增），不重复入库
        assert_eq!(requeue_done(&c, "ws", 10).unwrap(), 1);
        let rep3 = ingest_verdicts(&c, "ws", &enq.queue_id, "test-reflex", &verdicts, &mut outbox).unwrap();
        assert_eq!(rep3.state, "done");
        assert_eq!(rep3.created, 0);
        assert_eq!(rep3.skipped, 2);
        let units: i64 = c
            .query_row("SELECT COUNT(*) FROM semantic_units", [], |r| r.get(0))
            .unwrap();
        assert_eq!(units, 1, "重蒸馏不重复入库");
    }

    /// 同会话裁决入库的两条记忆自动建 associate 边（图视图 unit↔unit 口径）。
    #[test]
    fn accepted_units_from_same_thread_get_associate_edge() {
        let mut c = conn();
        let tid = import_thread(&mut c, "assoc", FIXTURE);
        enqueue(&c, "ws", &tid, 0).unwrap();
        process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();
        let mut outbox = Vec::new();
        for key in ["as1", "as2"] {
            let cand = list_candidates(&c, "ws", Some("pending"))
                .unwrap()
                .into_iter()
                .next()
                .unwrap();
            decide(&c, "ws", &cand.id, "accept", key, cand.revision, &mut outbox).unwrap();
        }
        let edges: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges
                  WHERE workspace_id = 'ws' AND edge_family = 'associate'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edges, 1, "同会话两条记忆应链接一条 associate 边");
    }

    #[test]
    fn accepted_memory_carries_thread_origin_and_chips_join() {
        let mut c = conn();
        let tid = import_thread(&mut c, "chip", FIXTURE);
        enqueue(&c, "ws", &tid, 0).unwrap();
        process_queued(&mut c, "ws", &gate(), BATCH_LIMIT).unwrap();

        let mut outbox = Vec::new();
        // 偏好候选 → accepted
        let pref = list_candidates(&c, "ws", Some("pending"))
            .unwrap()
            .into_iter()
            .find(|x| x.unit_type == "preference")
            .unwrap();
        let rep = decide(&c, "ws", &pref.id, "accept", "k1", pref.revision, &mut outbox).unwrap();

        // 记忆携带 origin_uri='thread://<id>'（P3 chips 联结约定）
        let origin: String = c
            .query_row(
                "SELECT origin_uri FROM semantic_units WHERE id = ?1",
                params![rep.memory_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(origin, format!("thread://{tid}"));

        // 偏好提取 chip 即刻联结
        let row = threads::get_thread(&c, "ws", &tid).unwrap().unwrap();
        assert_eq!(row.outcomes.preference_extractions, 1);

        // 结晶贡献 chip：学习候选入库后与两个外来来源印证 → 结晶 → 边联结
        let learn = list_candidates(&c, "ws", Some("pending"))
            .unwrap()
            .into_iter()
            .find(|x| x.unit_type == "learning")
            .unwrap();
        decide(&c, "ws", &learn.id, "accept", "k2", learn.revision, &mut outbox).unwrap();
        // 外来印证来源（gist 与学习候选同主题，独立 origin）
        for (i, src) in ["doc://a", "doc://b"].iter().enumerate() {
            c.execute(
                "INSERT INTO semantic_units
                 (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
                  lifecycle_state, created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'ws', 'learning', ?2, ?1, ?3, 'active', 't', 't', 't')",
                params![
                    format!("su_ext_{i}"),
                    learn.gist.clone(),
                    src,
                ],
            )
            .unwrap();
        }
        let cryst = crate::memory::triage_distill::crystallize_scan(&c, "ws", "t2", &mut outbox)
            .unwrap();
        assert_eq!(cryst.crystals_created, 1, "三来源应结晶: {:?}", cryst);

        let row = threads::get_thread(&c, "ws", &tid).unwrap().unwrap();
        assert_eq!(row.outcomes.crystal_contributions, 1);
        assert_eq!(row.outcomes.preference_extractions, 1);
    }
}