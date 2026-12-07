//! 单写者 Writer Actor（SPEC §1.3.1、§0.2 铁律 1/6）。
//!
//! 每个引擎实例一条专用阻塞线程独占 SQLite 写连接；所有写命令（observe、
//! working-memory PUT、redact commit、rebuild）经 `std::sync::mpsc` 排队顺序执行，
//! 保证 `seq` 原子单调递增与 RYOW 一致性。读路径不开 Actor（WAL 并发读）。
//!
//! 注：SPEC 提及 `tokio::sync::mpsc` + `spawn_blocking`；此处用 std channel +
//! 专用线程语义等价（单写者、无锁竞争），且避免 core 库绑定异步运行时。

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::{CogMemError, Result};

use super::redact::{self, OFFLOAD_THRESHOLD, redact_text};
use super::working_memory::{WorkingMemory, WorkingMemoryPutReq, put as wm_put};

/// observe 入参（API `POST /v1/observe` 的 body）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObserveRequest {
    pub workspace_id: String,
    pub stream_id: String,
    #[serde(default)]
    pub caller_id: String,
    /// 'turn' | 'tool_call' | 'tool_result' | 'human_edit' | 'breakdown' | 'impasse'
    pub event_type: String,
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub input_json: serde_json::Value,
    #[serde(default)]
    pub expected_outcome: String,
    #[serde(default)]
    pub actual_outcome: String,
    #[serde(default)]
    pub origin_uri: String,
    #[serde(default)]
    pub surprise_score: f64,
    #[serde(default)]
    pub novelty_flag: bool,
    #[serde(default)]
    pub tool_chain_sig: String,
    #[serde(default)]
    pub causal_parents: Vec<String>,
}

/// observe 结果（服务端原子分配 seq 后返回）。
#[derive(Debug, Clone, Serialize)]
pub struct ObserveResult {
    pub id: String,
    pub seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_sha256: Option<String>,
    pub redacted: bool,
    pub redaction_hits: Vec<String>,
    /// actual_outcome 是否因 >8KB 被卸载
    pub offloaded: bool,
}

/// 级联擦除预览（redact/preview）。
#[derive(Debug, Clone, Serialize)]
pub struct RedactPreview {
    pub stream_id: String,
    pub events: i64,
    pub derived_semantic_units: i64,
    pub derived_crystals: i64,
    pub artifact_files: i64,
}

/// 级联擦除执行报告（redact/commit）。
#[derive(Debug, Clone, Serialize)]
pub struct RedactCommitReport {
    pub events_tombstoned: i64,
    pub semantic_removed: i64,
    pub crystals_removed: i64,
    pub artifacts_deleted: i64,
}

/// 索引重建报告（rebuild）。
#[derive(Debug, Clone, Serialize)]
pub struct RebuildReport {
    pub semantic_indexed: i64,
    pub traces_indexed: i64,
    pub rebuilt_at: String,
}

enum WriteCmd {
    Observe {
        req: ObserveRequest,
        resp: Sender<Result<ObserveResult>>,
    },
    WorkingMemoryPut {
        workspace_id: String,
        req: WorkingMemoryPutReq,
        resp: Sender<Result<WorkingMemory>>,
    },
    RedactCommit {
        workspace_id: String,
        stream_id: String,
        resp: Sender<Result<RedactCommitReport>>,
    },
    Rebuild {
        resp: Sender<Result<RebuildReport>>,
    },
    Shutdown,
}

/// Actor 句柄：可克隆、可跨线程发送写命令（阻塞式 recv 响应）。
#[derive(Clone)]
pub struct ActorHandle {
    tx: Sender<WriteCmd>,
}

impl ActorHandle {
    pub fn observe(&self, req: ObserveRequest) -> Result<ObserveResult> {
        self.call(|resp| WriteCmd::Observe { req, resp })
    }

    pub fn working_memory_put(
        &self,
        workspace_id: &str,
        req: WorkingMemoryPutReq,
    ) -> Result<WorkingMemory> {
        self.call(|resp| WriteCmd::WorkingMemoryPut {
            workspace_id: workspace_id.to_string(),
            req,
            resp,
        })
    }

    pub fn redact_commit(&self, workspace_id: &str, stream_id: &str) -> Result<RedactCommitReport> {
        self.call(|resp| WriteCmd::RedactCommit {
            workspace_id: workspace_id.to_string(),
            stream_id: stream_id.to_string(),
            resp,
        })
    }

    pub fn rebuild(&self) -> Result<RebuildReport> {
        self.call(|resp| WriteCmd::Rebuild { resp })
    }

    fn call<T, F>(&self, mk: F) -> Result<T>
    where
        F: FnOnce(Sender<Result<T>>) -> WriteCmd,
    {
        let (tx, rx) = channel();
        self.tx.send(mk(tx)).map_err(|_| CogMemError::ChannelClosed)?;
        rx.recv()
            .map_err(|_| CogMemError::ChannelClosed)?
    }

    /// 通知 Actor 线程退出（优雅关闭用；线程收到 Shutdown 后 checkpoint WAL 并结束）。
    pub fn shutdown(&self) {
        let _ = self.tx.send(WriteCmd::Shutdown);
    }
}

pub(crate) fn spawn_writer(db_path: PathBuf, artifacts_dir: PathBuf) -> Result<ActorHandle> {
    let (tx, rx): (Sender<WriteCmd>, Receiver<WriteCmd>) = channel();
    let handle: JoinHandle<()> = thread::Builder::new()
        .name("cogmem-writer".into())
        .spawn(move || actor_loop(rx, db_path, artifacts_dir))
        .map_err(|e| CogMemError::Io(e))?;
    // Actor 线程 panic 时句柄发送会失败 → ChannelClosed，无需在此 join。
    std::mem::forget(handle);
    Ok(ActorHandle { tx })
}

fn actor_loop(rx: Receiver<WriteCmd>, db_path: PathBuf, artifacts_dir: PathBuf) {
    let mut conn = match open_writer_conn(&db_path) {
        Ok(c) => c,
        Err(_) => return, // 无法开写连接：发送端将收到 ChannelClosed
    };
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WriteCmd::Observe { req, resp } => {
                let _ = resp.send(handle_observe(&mut conn, &req, &artifacts_dir));
            }
            WriteCmd::WorkingMemoryPut {
                workspace_id,
                req,
                resp,
            } => {
                let _ = resp.send(wm_put(&conn, &workspace_id, req));
            }
            WriteCmd::RedactCommit {
                workspace_id,
                stream_id,
                resp,
            } => {
                let _ = resp.send(handle_redact_commit(&mut conn, &workspace_id, &stream_id, &artifacts_dir));
            }
            WriteCmd::Rebuild { resp } => {
                let _ = resp.send(handle_rebuild(&conn));
            }
            WriteCmd::Shutdown => break,
        }
    }
    // 退出前释放 WAL（checkpoint）
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
}

fn open_writer_conn(db_path: &std::path::Path) -> Result<Connection> {
    let conn = Connection::open(db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(conn)
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// observe 主路径：脱敏 → >8KB 卸载 → 事务内原子分配 seq → 落库。
fn handle_observe(
    conn: &mut Connection,
    req: &ObserveRequest,
    artifacts_dir: &std::path::Path,
) -> Result<ObserveResult> {
    if req.workspace_id.is_empty() || req.stream_id.is_empty() {
        return Err(CogMemError::Invalid(
            "workspace_id and stream_id are required".into(),
        ));
    }
    let input_str = serde_json::to_string(&req.input_json)?;
    let (input_red, h1) = redact_text(&input_str);
    let (expected_red, h2) = redact_text(&req.expected_outcome);
    let (actual_red, h3) = redact_text(&req.actual_outcome);
    let mut hits = h1.hits;
    hits.extend(h2.hits);
    hits.extend(h3.hits);
    hits.sort();
    hits.dedup();

    // >8KB 载荷卸载（铁律 1）
    let (actual_stored, artifact_sha) = match redact::offload_if_large(artifacts_dir, &actual_red)? {
        Some((sha, _)) => (String::new(), Some(sha)),
        None => (actual_red.clone(), None),
    };
    let offloaded = artifact_sha.is_some();
    // input 超限则截断（DDL 仅一个 artifact 槽位，payload 以 actual_outcome 为准）
    let input_stored = if input_red.len() > OFFLOAD_THRESHOLD {
        format!("{}...[truncated:{}B]", &input_red[..OFFLOAD_THRESHOLD], input_red.len())
    } else {
        input_red
    };

    let tx = conn.transaction()?;
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM event_traces WHERE stream_id = ?1",
        params![req.stream_id],
        |r| r.get(0),
    )?;
    let id = format!("evt_{}", ulid::Ulid::new());
    let now = now_rfc3339();
    tx.execute(
        "INSERT INTO event_traces
         (id, stream_id, seq, workspace_id, caller_id, event_type, actor, tool_chain_sig,
          input_json, expected_outcome, actual_outcome, artifact_sha256, surprise_score,
          novelty_flag, causal_parents_json, redacted, origin_uri, created_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
        params![
            id,
            req.stream_id,
            seq,
            req.workspace_id,
            req.caller_id,
            req.event_type,
            req.actor,
            req.tool_chain_sig,
            input_stored,
            expected_red,
            actual_stored,
            artifact_sha.clone().unwrap_or_default(),
            req.surprise_score,
            i64::from(req.novelty_flag),
            serde_json::to_string(&req.causal_parents)?,
            i64::from(!hits.is_empty()),
            req.origin_uri,
            now,
        ],
    )?;
    tx.commit()?;

    Ok(ObserveResult {
        id,
        seq,
        artifact_sha256: artifact_sha,
        redacted: !hits.is_empty(),
        redaction_hits: hits,
        offloaded,
    })
}

/// 级联擦除：预览（只读，走 read_conn 由上层调用；此处为 commit 实现）。
pub fn redact_preview(
    conn: &Connection,
    workspace_id: &str,
    stream_id: &str,
) -> Result<RedactPreview> {
    let events: i64 = conn.query_row(
        "SELECT COUNT(*) FROM event_traces
         WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type != 'tombstone'",
        params![workspace_id, stream_id],
        |r| r.get(0),
    )?;

    let (derived, crystals): (i64, i64) = conn.query_row(
        "SELECT
           COUNT(DISTINCT e.to_id),
           COUNT(DISTINCT CASE WHEN s.unit_type = 'crystal' THEN s.id END)
         FROM cognitive_edges e
         LEFT JOIN semantic_units s ON s.id = e.to_id AND s.workspace_id = e.workspace_id
         WHERE e.workspace_id = ?1
           AND e.edge_family = 'lineage'
           AND e.from_id IN (
             SELECT id FROM event_traces WHERE workspace_id = ?1 AND stream_id = ?2
           )",
        params![workspace_id, stream_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    let artifact_files: i64 = conn.query_row(
        "SELECT COUNT(*) FROM event_traces
         WHERE workspace_id = ?1 AND stream_id = ?2 AND artifact_sha256 != ''",
        params![workspace_id, stream_id],
        |r| r.get(0),
    )?;

    Ok(RedactPreview {
        stream_id: stream_id.to_string(),
        events,
        derived_semantic_units: derived,
        derived_crystals: crystals,
        artifact_files,
    })
}

fn handle_redact_commit(
    conn: &mut Connection,
    workspace_id: &str,
    stream_id: &str,
    artifacts_dir: &std::path::Path,
) -> Result<RedactCommitReport> {
    let preview = redact_preview(conn, workspace_id, stream_id)?;

    // 0) 先收集 artifact 哈希（UPDATE 会清空该字段，必须在打 Tombstone 之前）
    let artifact_shas: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT artifact_sha256 FROM event_traces
             WHERE workspace_id = ?1 AND stream_id = ?2 AND artifact_sha256 != ''
               AND event_type != 'tombstone'",
        )?;
        stmt.query_map(params![workspace_id, stream_id], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect()
    };

    let tx = conn.transaction()?;

    // 1) 事件打 Tombstone（清空内容字段，保留流结构供审计计数）
    let tombstoned = tx.execute(
        "UPDATE event_traces
         SET event_type = 'tombstone', input_json = '{}', expected_outcome = '',
             actual_outcome = '', artifact_sha256 = '', redacted = 1
         WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type != 'tombstone'",
        params![workspace_id, stream_id],
    )?;

    // 2) 级联删除衍生 semantic_units（含 crystal）与血缘边
    let removed_semantic = tx.execute(
        "DELETE FROM semantic_units
         WHERE workspace_id = ?1 AND id IN (
           SELECT e.to_id FROM cognitive_edges e
           WHERE e.workspace_id = ?1 AND e.edge_family = 'lineage'
             AND e.from_id IN (
               SELECT id FROM event_traces
               WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type = 'tombstone'
             )
         )",
        params![workspace_id, stream_id],
    )?;

    let removed_edges = tx.execute(
        "DELETE FROM cognitive_edges
         WHERE workspace_id = ?1 AND from_id IN (
           SELECT id FROM event_traces
           WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type = 'tombstone'
         )",
        params![workspace_id, stream_id],
    )?;
    let _ = removed_edges;

    tx.commit()?;

    // 3) 删除已卸载的 artifact 文件（best-effort；哈希已在步骤 0 收集）
    let mut artifacts_deleted = 0;
    for sha in &artifact_shas {
        if std::fs::remove_file(artifacts_dir.join(sha)).is_ok() {
            artifacts_deleted += 1;
        }
    }

    Ok(RedactCommitReport {
        events_tombstoned: tombstoned as i64,
        semantic_removed: removed_semantic as i64,
        crystals_removed: preview.derived_crystals,
        artifacts_deleted,
    })
}

fn handle_rebuild(conn: &Connection) -> Result<RebuildReport> {
    let rep = super::backup::rebuild(conn)?;
    Ok(RebuildReport {
        semantic_indexed: rep.semantic_units,
        traces_indexed: rep.traces,
        rebuilt_at: now_rfc3339(),
    })
}

/// 供 server 层在阻塞线程中使用的超时包装（防止 Actor 卡死拖垮请求）。
pub fn recv_with_timeout<T>(rx: Receiver<T>, timeout: Duration) -> Result<T> {
    match rx.recv_timeout(timeout) {
        Ok(v) => Ok(v),
        Err(RecvTimeoutError::Timeout) => Err(CogMemError::Invalid("writer actor timeout".into())),
        Err(RecvTimeoutError::Disconnected) => Err(CogMemError::ChannelClosed),
    }
}