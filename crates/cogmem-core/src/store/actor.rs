//! 单写者 Writer Actor（SPEC §1.3.1、§0.2 铁律 1/6）。
//!
//! 每个引擎实例一条专用阻塞线程独占 SQLite 写连接；所有写命令（observe、
//! working-memory PUT、redact commit、restore、rebuild）经 `std::sync::mpsc`
//! 排队顺序执行，保证 `seq` 原子单调递增与 RYOW 一致性。读路径不开 Actor。
//!
//! Projection Outbox（铁律 6）：写事务内收集 [`ProjectionEvent`]，commit 后
//! **同一线程内同步** drain 到全部投影（FTS5 / HawDB），保证"刚写入即刻可检索"。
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

use super::okf::{self, ImportReport};
use super::projection::{
    self, FtsProjection, ProjectionEngine, ProjectionEvent, ProjectionStatus,
};
use super::redact::{self, OFFLOAD_THRESHOLD, redact_text};
use super::working_memory::{WorkingMemory, WorkingMemoryPutReq, put as wm_put};
use crate::memory::retrieval::{MuteReport, mute_semantic, unmute_semantic};
use crate::memory::sleep_worker::{CycleReport, distinct_workspaces, run_cycle};
use crate::memory::surprise_gate::{self, GateInput, GateOutcome};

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
    /// `Surprise + Novelty` 双门控决策（Phase 3）
    pub gate: GateOutcome,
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
    pub projections: Vec<String>,
    pub rebuilt_at: String,
}

enum WriteCmd {
    Observe {
        req: ObserveRequest,
        resp: Sender<Result<ObserveResult>>,
    },
    ProposeMemory {
        workspace_id: String,
        gist: String,
        origin_uri: String,
        resp: Sender<Result<String>>,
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
    Restore {
        package: Vec<u8>,
        passphrase: String,
        resp: Sender<Result<ImportReport>>,
    },
    Rebuild {
        resp: Sender<Result<RebuildReport>>,
    },
    ProjectionStatus {
        resp: Sender<Result<ProjectionStatus>>,
    },
    /// 记忆静音/取消静音（ContextChips「不再召回」；RYOW：同步刷 FTS 投影）。
    MemoryMute {
        workspace_id: String,
        memory_id: String,
        mute: bool,
        resp: Sender<Result<MuteReport>>,
    },
    /// 治理级 supersede：旧记忆被新记忆取代（演化链留痕；RYOW Outbox）。
    MemorySupersede {
        workspace_id: String,
        memory_id: String,
        superseded_by: String,
        resp: Sender<Result<crate::memory::retrieval::SupersedeReport>>,
    },
    /// 睡眠巩固周期（结晶 + Skill 晋升 + AI 晨报；RYOW Outbox）。
    Consolidate {
        workspace_id: Option<String>,
        resp: Sender<Result<Vec<CycleReport>>>,
    },
    /// 文档摄取（解析 → 脱敏 → 分块落档 untrusted_corpus；RYOW Outbox）。
    /// `doc_meta`：文档级治理元数据（生效期/废止替代，PRD P0；None = 无治理）。
    IngestDocument {
        workspace_id: String,
        filename: String,
        content_b64: String,
        doc_meta: Option<crate::embed::doc_ingest::DocMeta>,
        resp: Sender<Result<crate::embed::doc_ingest::IngestReport>>,
    },
    /// 分诊裁决（P4）：蒸馏候选 accept/merge 入库或 reject（RYOW Outbox）。
    DistillDecide {
        workspace_id: String,
        candidate_id: String,
        decision: String,
        idempotency_key: String,
        expected_revision: i64,
        resp: Sender<Result<serde_json::Value>>,
    },
    /// LLM 判定蒸馏入库（issue #4）：候选落档 + 高置信自动入库（RYOW Outbox）。
    DistillLlmIngest {
        workspace_id: String,
        queue_id: String,
        model: String,
        verdicts: Vec<crate::memory::distill_queue::LlmVerdict>,
        resp: Sender<Result<serde_json::Value>>,
    },
    /// 再蒸馏：done → queued（限量；LLM 判定层重判，既有候选去重）。
    DistillRequeue {
        workspace_id: String,
        limit: usize,
        resp: Sender<Result<serde_json::Value>>,
    },
    /// digest 低风险清理（批审子流）：机器形态记忆批量静音/软删
    /// （RYOW Outbox；batch_runs 台账幂等）。
    DigestCleanup {
        workspace_id: String,
        ids: Vec<String>,
        action: String,
        idempotency_key: String,
        resp: Sender<Result<serde_json::Value>>,
    },
    /// 批审裁决（FX2）：草稿入档/丢弃/矛盾三选一（RYOW Outbox）。
    DigestDecide {
        workspace_id: String,
        draft_id: String,
        decision: String,
        idempotency_key: String,
        resp: Sender<Result<serde_json::Value>>,
    },
    /// 通用串行写命令（Phase 2 本体/认知写路径）：闭包在写者线程内
    /// 独占执行，保证单写者铁律。返回 JSON 值以跨线程传输。
    Closure {
        f: Box<dyn FnOnce(&mut Connection) -> Result<serde_json::Value> + Send>,
        resp: Sender<Result<serde_json::Value>>,
    },
    /// 通用串行写（带 outbox）：闭包可推 ProjectionEvent，执行后 Actor 统一
    /// drain（RYOW）——供改变记忆生命周期的治理路径（bulk 归档/删除/移回）；
    /// 不涉投影的纯写用 [`WriterHandle::write_json`]。
    ClosureWithEvents {
        f: Box<
            dyn FnOnce(&mut Connection, &mut Vec<ProjectionEvent>) -> Result<serde_json::Value>
                + Send,
        >,
        resp: Sender<Result<serde_json::Value>>,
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

    /// OKF 灾备恢复（经写者 Actor 串行化，恢复后全量重建投影）。
    pub fn restore(&self, package: Vec<u8>, passphrase: &str) -> Result<ImportReport> {
        self.call(|resp| WriteCmd::Restore {
            package,
            passphrase: passphrase.to_string(),
            resp,
        })
    }

    pub fn rebuild(&self) -> Result<RebuildReport> {
        self.call(|resp| WriteCmd::Rebuild { resp })
    }

    pub fn projection_status(&self) -> Result<ProjectionStatus> {
        self.call(|resp| WriteCmd::ProjectionStatus { resp })
    }

    /// 提案一条语义记忆（MCP memory_propose 路径）。draft 态、生效权归批审
    /// （SPEC §5.1 入档），但 RYOW 铁律 6 要求写返回即检索可见（lifecycle=draft 标记）。
    pub fn propose_memory(&self, workspace_id: &str, gist: &str, origin_uri: &str) -> Result<String> {
        self.call(|resp| WriteCmd::ProposeMemory {
            workspace_id: workspace_id.to_string(),
            gist: gist.to_string(),
            origin_uri: origin_uri.to_string(),
            resp,
        })
    }

    /// 静音/恢复召回一条语义记忆（RYOW：投影同步退出/回归检索）。
    pub fn mute_memory(&self, workspace_id: &str, memory_id: &str, mute: bool) -> Result<MuteReport> {
        self.call(|resp| WriteCmd::MemoryMute {
            workspace_id: workspace_id.to_string(),
            memory_id: memory_id.to_string(),
            mute,
            resp,
        })
    }

    /// 治理级 supersede：旧记忆被 superseded_by 取代（演化链 + RYOW）。
    pub fn supersede_memory(
        &self,
        workspace_id: &str,
        memory_id: &str,
        superseded_by: &str,
    ) -> Result<crate::memory::retrieval::SupersedeReport> {
        self.call(|resp| WriteCmd::MemorySupersede {
            workspace_id: workspace_id.to_string(),
            memory_id: memory_id.to_string(),
            superseded_by: superseded_by.to_string(),
            resp,
        })
    }

    /// 执行睡眠巩固周期（`None` = 全部工作区）。
    pub fn consolidate(&self, workspace_id: Option<&str>) -> Result<Vec<CycleReport>> {
        self.call(|resp| WriteCmd::Consolidate {
            workspace_id: workspace_id.map(str::to_string),
            resp,
        })
    }

    /// 文档摄取（`content_b64` 为原始文件内容的 base64）。
    pub fn ingest_document(
        &self,
        workspace_id: &str,
        filename: &str,
        content_b64: &str,
    ) -> Result<crate::embed::doc_ingest::IngestReport> {
        self.ingest_document_with_meta(workspace_id, filename, content_b64, None)
    }

    /// 文档摄取（带治理元数据：生效期/废止替代）。
    pub fn ingest_document_with_meta(
        &self,
        workspace_id: &str,
        filename: &str,
        content_b64: &str,
        doc_meta: Option<crate::embed::doc_ingest::DocMeta>,
    ) -> Result<crate::embed::doc_ingest::IngestReport> {
        self.call(|resp| WriteCmd::IngestDocument {
            workspace_id: workspace_id.to_string(),
            filename: filename.to_string(),
            content_b64: content_b64.to_string(),
            doc_meta,
            resp,
        })
    }

    /// 分诊裁决（P4）：`decision` ∈ accept | merge | reject；
    /// 同 (workspace, idempotency_key) 重放返回既有结果；revision 陈旧 → Conflict。
    pub fn distill_decide(
        &self,
        workspace_id: &str,
        candidate_id: &str,
        decision: &str,
        idempotency_key: &str,
        expected_revision: i64,
    ) -> Result<serde_json::Value> {
        self.call(|resp| WriteCmd::DistillDecide {
            workspace_id: workspace_id.to_string(),
            candidate_id: candidate_id.to_string(),
            decision: decision.to_string(),
            idempotency_key: idempotency_key.to_string(),
            expected_revision,
            resp,
        })
    }

    /// LLM 判定蒸馏入库（高置信自动入库 + 低置信进分诊；RYOW Outbox）。
    pub fn distill_llm_ingest(
        &self,
        workspace_id: &str,
        queue_id: &str,
        model: &str,
        verdicts: Vec<crate::memory::distill_queue::LlmVerdict>,
    ) -> Result<serde_json::Value> {
        self.call(|resp| WriteCmd::DistillLlmIngest {
            workspace_id: workspace_id.to_string(),
            queue_id: queue_id.to_string(),
            model: model.to_string(),
            verdicts,
            resp,
        })
    }

    /// 再蒸馏：done → queued（限量）。
    pub fn distill_requeue(&self, workspace_id: &str, limit: usize) -> Result<serde_json::Value> {
        self.call(|resp| WriteCmd::DistillRequeue {
            workspace_id: workspace_id.to_string(),
            limit,
            resp,
        })
    }

    /// digest 批审低风险清理：机器形态记忆批量静音/软删
    /// （幂等键重放返回既有结果；RYOW Outbox 投影退出）。
    pub fn digest_cleanup(
        &self,
        workspace_id: &str,
        ids: &[String],
        action: &str,
        idempotency_key: &str,
    ) -> Result<serde_json::Value> {
        self.call(|resp| WriteCmd::DigestCleanup {
            workspace_id: workspace_id.to_string(),
            ids: ids.to_vec(),
            action: action.to_string(),
            idempotency_key: idempotency_key.to_string(),
            resp,
        })
    }

    /// 批审裁决（FX2）：`decision` ∈ archive | discard | adopt_new | keep_old | keep_both；
    /// 同 (workspace, idempotency_key) 重放返回既有结果（RYOW：supersede/discard 同步刷投影）。
    pub fn digest_decide(
        &self,
        workspace_id: &str,
        draft_id: &str,
        decision: &str,
        idempotency_key: &str,
    ) -> Result<serde_json::Value> {
        self.call(|resp| WriteCmd::DigestDecide {
            workspace_id: workspace_id.to_string(),
            draft_id: draft_id.to_string(),
            decision: decision.to_string(),
            idempotency_key: idempotency_key.to_string(),
            resp,
        })
    }

    /// 通用串行写：闭包在写者线程独占执行（单写者铁律），结果为 JSON 值。
    pub fn write_json<F>(&self, f: F) -> Result<serde_json::Value>
    where
        F: FnOnce(&mut Connection) -> Result<serde_json::Value> + Send + 'static,
    {
        self.call(|resp| WriteCmd::Closure {
            f: Box::new(f),
            resp,
        })
    }

    /// 通用串行写（带投影事件）：闭包收 (连接, outbox)，推入的
    /// `ProjectionEvent` 由 Actor 执行后 drain（RYOW：检索即刻生效）。
    pub fn write_json_with_events<F>(&self, f: F) -> Result<serde_json::Value>
    where
        F: FnOnce(&mut Connection, &mut Vec<ProjectionEvent>) -> Result<serde_json::Value>
            + Send
            + 'static,
    {
        self.call(|resp| WriteCmd::ClosureWithEvents {
            f: Box::new(f),
            resp,
        })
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

pub(crate) fn spawn_writer(
    db_path: PathBuf,
    artifacts_dir: PathBuf,
    hawdb_dir: Option<PathBuf>,
) -> Result<ActorHandle> {
    let (tx, rx): (Sender<WriteCmd>, Receiver<WriteCmd>) = channel();
    let handle: JoinHandle<()> = thread::Builder::new()
        .name("cogmem-writer".into())
        .spawn(move || actor_loop(rx, db_path, artifacts_dir, hawdb_dir))
        .map_err(|e| CogMemError::Io(e))?;
    // Actor 线程 panic 时句柄发送会失败 → ChannelClosed，无需在此 join。
    std::mem::forget(handle);
    Ok(ActorHandle { tx })
}

fn actor_loop(
    rx: Receiver<WriteCmd>,
    db_path: PathBuf,
    artifacts_dir: PathBuf,
    hawdb_dir: Option<PathBuf>,
) {
    let mut conn = match open_writer_conn(&db_path) {
        Ok(c) => c,
        Err(_) => return, // 无法开写连接：发送端将收到 ChannelClosed
    };

    // 投影引擎初始化：FTS 必有；HawDB best-effort（打开失败降级为仅 FTS，
    // 真相源与检索不受影响 —— SPEC 铁律 8 降级精神）。
    let mut projections: Vec<Box<dyn ProjectionEngine>> = vec![Box::new(FtsProjection::open(&conn))];
    if let Some(hdir) = &hawdb_dir {
        let hawdb_path = hdir.join("cogmem.hawdb");
        match projection::hawdb::HawdbProjection::open(&hawdb_path, &conn) {
            Ok(p) => projections.push(Box::new(p)),
            Err(e) => {
                tracing::warn!(error = %e, "hawdb projection unavailable, degrading to fts-only");
            }
        }
    }
    // 版本守卫：低版本投影强制重建（含首启 FTS 建索引）
    if let Err(e) = projection::enforce_version_guard(&mut projections, &conn) {
        tracing::warn!(error = %e, "projection version guard failed");
    }

    while let Ok(cmd) = rx.recv() {
        // 顺序铁律：执行写命令 → drain outbox 刷投影 → **最后才回响应**。
        // 客户端收到成功响应时，检索必然可见（RYOW，铁律 6）。
        let mut outbox: Vec<ProjectionEvent> = Vec::new();
        match cmd {
            WriteCmd::Observe { req, resp } => {
                let r = handle_observe(&mut conn, &req, &artifacts_dir, &mut outbox);
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::ProposeMemory {
                workspace_id,
                gist,
                origin_uri,
                resp,
            } => {
                let r = handle_propose_memory(
                    &mut conn,
                    &workspace_id,
                    &gist,
                    &origin_uri,
                    &mut outbox,
                );
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::WorkingMemoryPut {
                workspace_id,
                req,
                resp,
            } => {
                let r = wm_put(&mut conn, &workspace_id, req);
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::RedactCommit {
                workspace_id,
                stream_id,
                resp,
            } => {
                let r = handle_redact_commit(
                    &mut conn,
                    &workspace_id,
                    &stream_id,
                    &artifacts_dir,
                    &mut outbox,
                );
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::Restore {
                package,
                passphrase,
                resp,
            } => {
                let r = (|| -> Result<ImportReport> {
                    let manifest = okf::decrypt_package(&package, &passphrase)?;
                    let report = okf::import_manifest(&mut conn, &manifest, &artifacts_dir)?;
                    // 恢复后全量重建全部投影（一键恢复语义）
                    for p in projections.iter_mut() {
                        p.rebuild_from_truth(&conn)?;
                    }
                    Ok(report)
                })();
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::Rebuild { resp } => {
                let r = handle_rebuild(&mut conn, &mut projections);
                let _ = resp.send(r);
            }
            WriteCmd::ProjectionStatus { resp } => {
                let refs: Vec<&dyn ProjectionEngine> =
                    projections.iter().map(|b| b.as_ref()).collect();
                let _ = resp.send(Ok(projection::status_of(&refs)));
            }
            WriteCmd::MemoryMute {
                workspace_id,
                memory_id,
                mute,
                resp,
            } => {
                let r = handle_mute(&mut conn, &workspace_id, &memory_id, mute, &mut outbox);
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::MemorySupersede {
                workspace_id,
                memory_id,
                superseded_by,
                resp,
            } => {
                let r = crate::memory::retrieval::supersede_semantic(
                    &mut conn,
                    &workspace_id,
                    &memory_id,
                    &superseded_by,
                    &mut outbox,
                );
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::Consolidate { workspace_id, resp } => {
                let r = handle_consolidate(&mut conn, workspace_id.as_deref(), &mut outbox);
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::IngestDocument {
                workspace_id,
                filename,
                content_b64,
                doc_meta,
                resp,
            } => {
                let r = (|| -> Result<crate::embed::doc_ingest::IngestReport> {
                    let now = now_rfc3339();
                    let tx = conn.transaction()?;
                    let rep = crate::embed::doc_ingest::ingest_document_b64_with_meta(
                        &tx,
                        &workspace_id,
                        &filename,
                        &content_b64,
                        &now,
                        &mut outbox,
                        doc_meta.as_ref(),
                    );
                    // 同文档链式关联：落档成功后按 chunk 顺序建链边（与落档
                    // 原子提交——确定性 SQL，失败则整批回滚如实报错，不静默
                    // 半落档；铁律 8）。文档单元此前在图谱中是孤立点。
                    if rep.is_ok() {
                        crate::store::graph::link_document_chains(&tx, &workspace_id, &now)?;
                    }
                    tx.commit()?;
                    rep
                })();
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::DistillDecide {
                workspace_id,
                candidate_id,
                decision,
                idempotency_key,
                expected_revision,
                resp,
            } => {
                let r = (|| -> Result<serde_json::Value> {
                    let rep = crate::memory::distill_queue::decide(
                        &conn,
                        &workspace_id,
                        &candidate_id,
                        &decision,
                        &idempotency_key,
                        expected_revision,
                        &mut outbox,
                    )?;
                    serde_json::to_value(rep).map_err(Into::into)
                })();
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::DistillLlmIngest {
                workspace_id,
                queue_id,
                model,
                verdicts,
                resp,
            } => {
                let r = (|| -> Result<serde_json::Value> {
                    let rep = crate::memory::distill_queue::ingest_verdicts(
                        &conn,
                        &workspace_id,
                        &queue_id,
                        &model,
                        &verdicts,
                        &mut outbox,
                    )?;
                    serde_json::to_value(rep).map_err(Into::into)
                })();
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::DistillRequeue {
                workspace_id,
                limit,
                resp,
            } => {
                let r = (|| -> Result<serde_json::Value> {
                    let n = crate::memory::distill_queue::requeue_done(&conn, &workspace_id, limit)?;
                    Ok(serde_json::json!({ "requeued": n }))
                })();
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::DigestCleanup {
                workspace_id,
                ids,
                action,
                idempotency_key,
                resp,
            } => {
                let r = (|| -> Result<serde_json::Value> {
                    let rep = crate::memory::cleanup::cleanup_apply(
                        &mut conn,
                        &workspace_id,
                        &ids,
                        &action,
                        &idempotency_key,
                        &mut outbox,
                    )?;
                    serde_json::to_value(rep).map_err(Into::into)
                })();
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            // FX2 批审裁决追加块（并发合并：新命令分支只加在本块内）
            WriteCmd::DigestDecide {
                workspace_id,
                draft_id,
                decision,
                idempotency_key,
                resp,
            } => {
                let r = crate::memory::digest_review::decide(
                    &mut conn,
                    &mut outbox,
                    &workspace_id,
                    &draft_id,
                    &decision,
                    &idempotency_key,
                );
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::Closure { f, resp } => {
                let _ = resp.send(f(&mut conn));
            }
            WriteCmd::ClosureWithEvents { f, resp } => {
                let r = f(&mut conn, &mut outbox);
                drain_projections(&mut projections, &conn, &outbox);
                let _ = resp.send(r);
            }
            WriteCmd::Shutdown => break,
        }
    }
    // 退出前释放 WAL（checkpoint）
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
}

/// RYOW Outbox drain：把事务内收集的投影事件同步刷进全部投影。
/// 失败仅告警不阻断（真相源已提交，投影可经 rebuild 恢复）。
fn drain_projections(
    projections: &mut [Box<dyn ProjectionEngine>],
    conn: &Connection,
    outbox: &[ProjectionEvent],
) {
    for ev in outbox {
        for p in projections.iter_mut() {
            if let Err(e) = p.apply(conn, ev) {
                tracing::warn!(projection = p.name(), error = %e, "projection apply failed");
            }
        }
    }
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

pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// trace 投影内容：三个内容列各分配预算后拼接。
///
/// 旧实现用 if/else 只取一列——`actual_outcome` 非空时 `input_json`
/// 完全不进索引（实测占生产库 2857 条 trace 的 2767 条）。
///
/// **预算按列切分而非共享总额**：单一 2048 拆给三列会让 actual 的可用
/// 预算减半，而"让列争抢共享池"正是原 bug 的成因。
///
/// 与 `backup::rebuild` 的 SQL 保持同口径。两处必须一致，否则全量重建与
/// 增量投影会给出不同的索引内容——2026-12-13 的修复就只改了 SQL 一侧，
/// 被行为性测试 `every_nonempty_content_column_is_retrievable` 抓到。
pub fn trace_projection_content(actual: &str, expected: &str, input: &str) -> String {
    let mut out = String::with_capacity(2560);
    for (text, budget) in [(input, 1024usize), (expected, 512), (actual, 1024)] {
        if !out.is_empty() {
            out.push(' ');
        }
        // 按字符边界截断，避免多字节字符中间切断
        let cut: String = text.chars().take(budget).collect();
        out.push_str(cut.trim_end());
    }
    out.trim().to_string()
}

/// 按 UTF-8 字符边界截断（字节偏移直切会在多字节字符中间 panic）。
fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// observe 主路径：脱敏 → >8KB 卸载 → 事务内原子分配 seq → 落库 → Outbox。
/// 工具链签名：同流最近 ≤3 个 tool_result 的工具名（含当前）按时间序以 '>'
/// 连接。窗口滑动——重复同一操作序列时 sig 稳定，台账据此累计 success_count。
/// current 为空 = 不推导（保持旧行为）。
fn derive_chain_sig(conn: &Connection, ws: &str, stream: &str, current: &str) -> Result<String> {
    if current.is_empty() {
        return Ok(String::new());
    }
    let mut stmt = conn.prepare(
        "SELECT json_extract(input_json, '$.tool') FROM event_traces
         WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type = 'tool_result'
         ORDER BY seq DESC LIMIT 2",
    )?;
    let past: Vec<String> = stmt
        .query_map(params![ws, stream], |r| r.get::<_, Option<String>>(0))?
        .filter_map(|r| r.ok())
        .flatten()
        .collect(); // 新→旧
    let mut tools: Vec<String> = past.into_iter().rev().collect(); // 旧→新
    tools.push(current.to_string());
    Ok(tools.join(">"))
}

fn handle_observe(
    conn: &mut Connection,
    req: &ObserveRequest,
    artifacts_dir: &std::path::Path,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<ObserveResult> {
    if req.workspace_id.is_empty() || req.stream_id.is_empty() {
        return Err(CogMemError::Invalid(
            "workspace_id and stream_id are required".into(),
        ));
    }
    let input_str = serde_json::to_string(&req.input_json)?;
    // 结构化脱敏优先：按键名识别凭据（递归进嵌套 JSON 字符串），正则兜底。
    // 纯跑正则会漏掉短口令/特殊字符凭据，且被 JSON 二次转义绕过。
    let (input_red, h1) = redact::redact_structured(&input_str);
    let (expected_red, h2) = redact::redact_structured(&req.expected_outcome);
    let (actual_red, h3) = redact::redact_structured(&req.actual_outcome);
    let mut hits = h1.hits;
    hits.extend(h2.hits);
    hits.extend(h3.hits);
    hits.sort();
    hits.dedup();

    // >8KB 载荷卸载（铁律 1）
    let (actual_stored, artifact_sha) =
        match redact::offload_if_large(artifacts_dir, &actual_red)? {
            Some((sha, _)) => (String::new(), Some(sha)),
            None => (actual_red.clone(), None),
        };
    let offloaded = artifact_sha.is_some();
    // input 超限对称卸载（C7/铁律 1）：全量进 .artifacts/<sha256>，列内保留
    // 截断摘要供检索/展示；截断按 UTF-8 字符边界（字节偏移切多字节会 panic）。
    let (input_stored, input_artifact_sha) =
        match redact::offload_if_large(artifacts_dir, &input_red)? {
            Some((sha, _)) => (
                format!(
                    "{}...[offloaded:{}:{}B]",
                    truncate_utf8(&input_red, OFFLOAD_THRESHOLD),
                    sha,
                    input_red.len()
                ),
                Some(sha),
            ),
            None => (input_red.clone(), None),
        };

    let mut tx = conn.transaction()?;
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM event_traces WHERE stream_id = ?1",
        params![req.stream_id],
        |r| r.get(0),
    )?;
    let id = format!("evt_{}", ulid::Ulid::new());
    let now = now_rfc3339();
    // 工具链签名生产者（第一公里，2026-12-14）：客户端/hook 从不送 sig，
    // 台账饿死零行，技能晋升（success_count≥3）在 hook-only 部署里数学上
    // 永不触发。服务端从同流最近工具序列推导：至多末 3 个工具名以 '>'
    // 连接。推导为空（无 tool 字段）保持旧行为——不 bump。
    let mut chain_sig = req.tool_chain_sig.clone();
    if chain_sig.is_empty() && req.event_type == "tool_result" {
        let current = req.input_json.get("tool").and_then(|v| v.as_str()).unwrap_or("");
        chain_sig = derive_chain_sig(&tx, &req.workspace_id, &req.stream_id, current)?;
    }

    tx.execute(
        "INSERT INTO event_traces
         (id, stream_id, seq, workspace_id, caller_id, event_type, actor, tool_chain_sig,
          input_json, expected_outcome, actual_outcome, artifact_sha256, input_artifact_sha256,
          surprise_score, novelty_flag, causal_parents_json, redacted, origin_uri, created_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
        params![
            id,
            req.stream_id,
            seq,
            req.workspace_id,
            req.caller_id,
            req.event_type,
            req.actor,
            chain_sig.clone(),
            input_stored,
            expected_red,
            actual_stored,
            artifact_sha.clone().unwrap_or_default(),
            input_artifact_sha.clone().unwrap_or_default(),
            req.surprise_score,
            i64::from(req.novelty_flag),
            serde_json::to_string(&req.causal_parents)?,
            i64::from(!hits.is_empty()),
            req.origin_uri,
            now,
        ],
    )?;

    // Phase 3 双门控：与 trace 同事务评估/落档（RYOW：commit 后即刻可检索）
    let gate = surprise_gate::apply_gate(
        &mut tx,
        &GateInput {
            workspace_id: &req.workspace_id,
            trace_id: &id,
            event_type: &req.event_type,
            tool_chain_sig: &chain_sig,
            input_stored: &input_stored,
            expected_stored: &expected_red,
            actual_stored: &actual_stored,
            artifact_offloaded: offloaded,
            caller_surprise: req.surprise_score,
            novelty_flag: req.novelty_flag,
            origin_uri: &req.origin_uri,
            now: &now,
        },
        outbox,
    )?;

    tx.commit()?;

    outbox.push(ProjectionEvent::TraceUpsert {
        workspace_id: req.workspace_id.clone(),
        id: id.clone(),
        content: trace_projection_content(
            &actual_stored,
            &expected_red,
            &input_stored,
        ),
    });

    Ok(ObserveResult {
        id,
        seq,
        artifact_sha256: artifact_sha,
        redacted: !hits.is_empty(),
        redaction_hits: hits,
        offloaded,
        gate,
    })
}

/// 静音/恢复召回（ContextChips「不再召回」）：RYOW 同步刷 FTS 投影。
/// 记忆提案（MCP memory_propose）：draft 态落真相源 + 投影 outbox。
/// 不经此路径的直插会绕过 FTS 投影，draft 对检索不可见（RYOW 铁律 6 破口）。
fn handle_propose_memory(
    conn: &mut Connection,
    workspace_id: &str,
    gist: &str,
    origin_uri: &str,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<String> {
    let id = format!("su_{}", ulid::Ulid::new());
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let sha = redact::sha256_hex(gist.as_bytes());
    // L1 认识论归因：快记捕获 = note/proposed（批审转正时升 digest_promoted）
    let metadata = crate::memory::retrieval::set_epistemics(
        "{}",
        &crate::memory::retrieval::epistemics(
            "note",
            "proposed",
            serde_json::json!({ "origin": origin_uri }),
        ),
    );
    conn.execute(
        "INSERT INTO semantic_units
         (id, workspace_id, unit_type, gist, content_sha256, origin_uri, metadata_json,
          lifecycle_state, trust_tier, created_at, updated_at, last_accessed_at)
         VALUES (?1, ?2, 'learning', ?3, ?4, ?5, ?6, 'draft', 'verified_memory', ?7, ?7, ?7)",
        params![id, workspace_id, gist, sha, origin_uri, metadata, now],
    )?;
    // 记忆↔文档实体桥接（与 gate 路径同实现；fail-soft——提案主目标是 draft 落档）
    if let Err(e) = crate::ontology::entity_extract::anchor_memory_entities(
        conn, workspace_id, &id, gist, &now,
    ) {
        tracing::warn!("memory entity anchoring failed (fail-soft): {e}");
    }
    outbox.push(ProjectionEvent::SemanticUpsert {
        workspace_id: workspace_id.to_string(),
        id: id.clone(),
        gist: gist.to_string(),
        delta: String::new(),
        labels_json: "{}".into(),
    });
    Ok(id)
}

fn handle_mute(
    conn: &mut Connection,
    workspace_id: &str,
    memory_id: &str,
    mute: bool,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<MuteReport> {
    if mute {
        let report = mute_semantic(conn, workspace_id, memory_id)?;
        outbox.push(ProjectionEvent::SemanticRemove {
            workspace_id: workspace_id.to_string(),
            id: memory_id.to_string(),
        });
        return Ok(report);
    }
    // 取消静音：读回内容重新投入检索（RYOW）
    let report = unmute_semantic(conn, workspace_id, memory_id)?;
    if let Ok((gist, delta, labels)) = conn.query_row(
        "SELECT gist, delta, labels_json FROM semantic_units WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, memory_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
    ) {
        outbox.push(ProjectionEvent::SemanticUpsert {
            workspace_id: workspace_id.to_string(),
            id: memory_id.to_string(),
            gist,
            delta,
            labels_json: labels,
        });
    }
    Ok(report)
}

/// 睡眠巩固：指定工作区或全部；每区一个 CycleReport。
fn handle_consolidate(
    conn: &mut Connection,
    workspace_id: Option<&str>,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<Vec<CycleReport>> {
    let workspaces: Vec<String> = match workspace_id {
        Some(ws) => vec![ws.to_string()],
        None => distinct_workspaces(conn)?,
    };
    let mut reports = Vec::with_capacity(workspaces.len());
    for ws in &workspaces {
        reports.push(run_cycle(conn, ws, outbox)?);
    }
    Ok(reports)
}

/// 级联擦除预览（只读，走 read_conn 由上层调用）。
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

    let derived: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT e.to_id)
         FROM cognitive_edges e
         WHERE e.workspace_id = ?1
           AND e.edge_family = 'lineage'
           AND e.from_id IN (
             SELECT id FROM event_traces WHERE workspace_id = ?1 AND stream_id = ?2
           )",
        params![workspace_id, stream_id],
        |r| r.get(0),
    )?;

    // 结晶经由两级血缘受级联影响：trace --lineage--> unit --crystallized_from--> crystal
    let crystals: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT e2.to_id)
         FROM cognitive_edges e2
         JOIN semantic_units s ON s.id = e2.to_id AND s.workspace_id = e2.workspace_id
         WHERE e2.workspace_id = ?1
           AND e2.edge_family = 'crystal'
           AND s.unit_type = 'crystal'
           AND e2.from_id IN (
             SELECT e.to_id FROM cognitive_edges e
             WHERE e.workspace_id = ?1 AND e.edge_family = 'lineage'
               AND e.from_id IN (
                 SELECT id FROM event_traces WHERE workspace_id = ?1 AND stream_id = ?2
               )
           )",
        params![workspace_id, stream_id],
        |r| r.get(0),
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
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<RedactCommitReport> {
    // 0) 先收集 artifact 哈希与受影响 ID（UPDATE 会清空字段，必须在 Tombstone 前）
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
    let event_ids: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT id FROM event_traces
             WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type != 'tombstone'",
        )?;
        stmt.query_map(params![workspace_id, stream_id], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect()
    };
    let derived_semantic_ids: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT e.to_id FROM cognitive_edges e
             WHERE e.workspace_id = ?1 AND e.edge_family = 'lineage'
               AND e.from_id IN (
                 SELECT id FROM event_traces
                 WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type != 'tombstone'
               )",
        )?;
        stmt.query_map(params![workspace_id, stream_id], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect()
    };
    // 受级联影响的结晶（隐私优先：任一来源被擦除 → 结晶整体移除）。
    // 必须在 Tombstone 之前收集（UPDATE 会改写 event_type）。
    let crystal_ids: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT e2.to_id FROM cognitive_edges e2
             JOIN semantic_units s ON s.id = e2.to_id AND s.workspace_id = e2.workspace_id
             WHERE e2.workspace_id = ?1 AND e2.edge_family = 'crystal' AND s.unit_type = 'crystal'
               AND e2.from_id IN (
                 SELECT e.to_id FROM cognitive_edges e
                 WHERE e.workspace_id = ?1 AND e.edge_family = 'lineage'
                   AND e.from_id IN (
                     SELECT id FROM event_traces
                     WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type != 'tombstone'
                   )
               )",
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

    // 关联边级联（隐私优先）：被擦除衍生单位参与的 associate 边一并移除，
    // 不留指向已擦除记忆的悬边（结晶边已按 crystal 逐个删除）。
    // 必须在血缘边删除之前：子查询依赖 lineage 边定位衍生单位。
    tx.execute(
        "DELETE FROM cognitive_edges
         WHERE workspace_id = ?1 AND edge_family = 'associate' AND (
           from_id IN (
             SELECT e.to_id FROM cognitive_edges e
             WHERE e.workspace_id = ?1 AND e.edge_family = 'lineage'
               AND e.from_id IN (
                 SELECT id FROM event_traces
                 WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type = 'tombstone'
               )
           )
           OR to_id IN (
             SELECT e.to_id FROM cognitive_edges e
             WHERE e.workspace_id = ?1 AND e.edge_family = 'lineage'
               AND e.from_id IN (
                 SELECT id FROM event_traces
                 WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type = 'tombstone'
               )
           )
         )",
        params![workspace_id, stream_id],
    )?;

    tx.execute(
        "DELETE FROM cognitive_edges
         WHERE workspace_id = ?1 AND from_id IN (
           SELECT id FROM event_traces
           WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type = 'tombstone'
         )",
        params![workspace_id, stream_id],
    )?;

    // 级联移除受影响结晶（单元 + crystallized_from 边）
    for cid in &crystal_ids {
        tx.execute(
            "DELETE FROM semantic_units WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, cid],
        )?;
        tx.execute(
            "DELETE FROM cognitive_edges WHERE workspace_id = ?1 AND (from_id = ?2 OR to_id = ?2)",
            params![workspace_id, cid],
        )?;
    }

    tx.commit()?;

    // 3) 删除已卸载的 artifact 文件（best-effort）
    let mut artifacts_deleted = 0;
    for sha in &artifact_shas {
        if std::fs::remove_file(artifacts_dir.join(sha)).is_ok() {
            artifacts_deleted += 1;
        }
    }

    // 4) Outbox：投影同步清除被擦除内容（RYOW）
    for id in &event_ids {
        outbox.push(ProjectionEvent::TraceRemove {
            workspace_id: workspace_id.to_string(),
            id: id.clone(),
        });
    }
    for id in &derived_semantic_ids {
        outbox.push(ProjectionEvent::SemanticRemove {
            workspace_id: workspace_id.to_string(),
            id: id.clone(),
        });
    }
    for id in &crystal_ids {
        outbox.push(ProjectionEvent::SemanticRemove {
            workspace_id: workspace_id.to_string(),
            id: id.clone(),
        });
    }

    Ok(RedactCommitReport {
        events_tombstoned: tombstoned as i64,
        semantic_removed: removed_semantic as i64,
        crystals_removed: crystal_ids.len() as i64,
        artifacts_deleted,
    })
}

fn handle_rebuild(
    conn: &mut Connection,
    projections: &mut [Box<dyn ProjectionEngine>],
) -> Result<RebuildReport> {
    // 计数口径与全量重建一致
    let rep = super::backup::rebuild(conn)?;
    let mut names = Vec::new();
    for p in projections.iter_mut() {
        p.rebuild_from_truth(conn)?;
        names.push(p.name().to_string());
    }
    Ok(RebuildReport {
        semantic_indexed: rep.semantic_units,
        traces_indexed: rep.traces,
        projections: names,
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