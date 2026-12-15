//! 投影引擎（SPEC §1.1 `ProjectionEngine` trait、§0.2 铁律 6 RYOW、§3.1.3 Projection Outbox）。
//!
//! - 真相源（SQLite）写入提交后，**同一写者线程内同步**把变更刷进所有投影
//!   （Outbox 语义：事务内收集、commit 后立即 drain），保证 RYOW——
//!   前台"刚批准即刻搜到"；
//! - 版本守卫：每个投影携带 `schema_version`，低于当前版本时强制 `rebuild_from_truth`；
//! - 一键重建：`rebuild_from_truth` 从真相源全量重投，幂等。
//!
//! Phase 1 投影实现：
//! - [`FtsProjection`]：FTS5 BM25 检索索引（Zero-LLM 降级路径）；
//! - [`hawdb`]：HawDB 图投影（semantic_units 节点 + cognitive_edges 边 + 版本守卫元节点），
//!   Phase 2 ContextPack 图锚点查询的基础。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;

/// 投影 schema 版本：任何投影结构变更 +1；低于它的投影强制重建。
/// v2：search_fts 增加 raw 列 + CJK bigram 化（中文子串检索）；
/// v3：labels 移出 FTS 投影面（溯源改由 SearchHit::source 结构化透出，
/// 不再混入正文污染 BM25 打分与 snippet）；
/// v4：索引内容先还原字面转义再分词（`\n` 粘连 token 修复），
/// 旧索引的 content 列形态已失效，需全量重投；
/// v5：历史 trace 乱码往返修复（2026-12-14，hook GBK 解码缺陷）后
/// kind='trace' 的 raw/content 形态已失效，需全量重投；
/// 版本守卫在守护进程启动时自动全量重投迁移旧库。
pub const PROJECTION_SCHEMA_VERSION: u64 = 5;

/// 投影变更事件（写者事务内收集，commit 后同步 drain 到各投影）。
#[derive(Debug, Clone)]
pub enum ProjectionEvent {
    SemanticUpsert {
        workspace_id: String,
        id: String,
        gist: String,
        delta: String,
        labels_json: String,
    },
    SemanticRemove {
        workspace_id: String,
        id: String,
    },
    TraceUpsert {
        workspace_id: String,
        id: String,
        content: String,
    },
    TraceRemove {
        workspace_id: String,
        id: String,
    },
}

/// 投影引擎契约。实现必须 `Send`（由写者 Actor 独占持有）。
pub trait ProjectionEngine: Send {
    fn name(&self) -> &'static str;
    /// 当前 schema 版本（版本守卫依据）。
    fn version(&self) -> u64;
    /// 应用单个增量事件。`conn` 为写者独占的 SQLite 写连接
    /// （FTS 投影需要；图投影可忽略）。RYOW：commit 后同步调用。
    fn apply(&mut self, conn: &Connection, ev: &ProjectionEvent) -> Result<()>;
    /// 从真相源全量重建，返回新的版本号。
    fn rebuild_from_truth(&mut self, conn: &Connection) -> Result<u64>;
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectionStatus {
    pub schema_version: u64,
    pub projections: Vec<ProjectionInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectionInfo {
    pub name: &'static str,
    pub version: u64,
    pub up_to_date: bool,
}

pub fn status_of(projections: &[&dyn ProjectionEngine]) -> ProjectionStatus {
    ProjectionStatus {
        schema_version: PROJECTION_SCHEMA_VERSION,
        projections: projections
            .iter()
            .map(|p| ProjectionInfo {
                name: p.name(),
                version: p.version(),
                up_to_date: p.version() >= PROJECTION_SCHEMA_VERSION,
            })
            .collect(),
    }
}

/// 版本守卫：对低于当前 schema 版本的投影执行重建。返回重建数量。
pub fn enforce_version_guard(
    projections: &mut [Box<dyn ProjectionEngine>],
    conn: &Connection,
) -> Result<usize> {
    let mut rebuilt = 0;
    for p in projections.iter_mut() {
        if p.version() < PROJECTION_SCHEMA_VERSION {
            p.rebuild_from_truth(conn)?;
            rebuilt += 1;
        }
    }
    Ok(rebuilt)
}

// ── FTS5 投影（BM25 检索索引） ─────────────────────────────────────────

pub struct FtsProjection {
    version: u64,
}

impl FtsProjection {
    pub fn new() -> Self {
        Self { version: 0 }
    }

    /// 以持久化版本打开：`PRAGMA user_version` 为 FTS 投影的版本锚
    /// （[`FtsProjection::rebuild_from_truth`] 重建后置位）。旧库/导出库
    /// （user_version=0）或 [`crate::store::backup::ensure_search_table`]
    /// 降级重建过的库 → 版本守卫照常全量重投；已最新库跳过每次启动的
    /// 无谓全量重建（规模化探针实测：10k 单元重建为秒级 release / ~24s debug，
    /// 且阻塞写者 Actor 进入命令循环）。
    pub fn open(conn: &Connection) -> Self {
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);
        Self {
            version: if v > 0 { v as u64 } else { 0 },
        }
    }

    fn upsert(
        conn: &Connection,
        kind: &str,
        workspace_id: &str,
        ref_id: &str,
        content: &str,
    ) -> Result<()> {
        conn.execute(
            "DELETE FROM search_fts WHERE kind = ?1 AND ref_id = ?2",
            params![kind, ref_id],
        )?;
        // content 经 CJK bigram 化匹配，raw 存原文（snippet 展示）
        conn.execute(
            "INSERT INTO search_fts (kind, ref_id, workspace_id, content, raw)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                kind,
                ref_id,
                workspace_id,
                super::backup::fts_content(content),
                content
            ],
        )?;
        Ok(())
    }

    fn remove(conn: &Connection, kind: &str, ref_id: &str) -> Result<()> {
        conn.execute(
            "DELETE FROM search_fts WHERE kind = ?1 AND ref_id = ?2",
            params![kind, ref_id],
        )?;
        Ok(())
    }
}

impl Default for FtsProjection {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectionEngine for FtsProjection {
    fn name(&self) -> &'static str {
        "fts5"
    }

    fn version(&self) -> u64 {
        self.version
    }

    fn apply(&mut self, conn: &Connection, ev: &ProjectionEvent) -> Result<()> {
        match ev {
            ProjectionEvent::SemanticUpsert {
                workspace_id,
                id,
                gist,
                delta,
                labels_json: _,
            } => Self::upsert(
                conn,
                "semantic",
                workspace_id,
                id,
                // 与 rebuild 同口径：labels 不进投影面（溯源由 SearchHit::source
                // 结构化透出，混入正文会污染 BM25 打分与 snippet）
                &format!("{gist} {delta}"),
            ),
            ProjectionEvent::SemanticRemove { workspace_id: _, id } => {
                Self::remove(conn, "semantic", id)
            }
            ProjectionEvent::TraceUpsert {
                workspace_id,
                id,
                content,
            } => Self::upsert(conn, "trace", workspace_id, id, content),
            ProjectionEvent::TraceRemove { workspace_id: _, id } => {
                Self::remove(conn, "trace", id)
            }
        }
    }

    fn rebuild_from_truth(&mut self, conn: &Connection) -> Result<u64> {
        super::backup::rebuild(conn)?;
        // 持久化版本锚：否则版本守卫每次守护进程启动都全量重投
        conn.execute_batch(&format!(
            "PRAGMA user_version = {};",
            PROJECTION_SCHEMA_VERSION
        ))?;
        self.version = PROJECTION_SCHEMA_VERSION;
        Ok(self.version)
    }
}

// ── HawDB 图投影 ───────────────────────────────────────────────────────

pub mod hawdb {
    //! HawDB 投影：semantic_units → `(:SemanticUnit)` 节点，
    //! cognitive_edges → 边，投影版本存于 `(:ProjectionMeta)` 元节点（版本守卫）。
    //!
    //! 图节点仅存**结构化标识 + 净化摘要**（去除控制字符/引号，截断 120 字符）；
    //! 全文真相始终在 SQLite（投影可丢弃重建，符合铁律 1）。
    //!
    //! 持久库关闭 hawdb 的后台维护能力，改由本模块自己起一条 checkpoint 线程
    //! （原因见 [`HawdbProjection::open`] 处的注释）。

    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use rusqlite::Connection;

    use crate::error::{CogMemError, Result};

    use super::{PROJECTION_SCHEMA_VERSION, ProjectionEngine, ProjectionEvent};

    /// 自驱 checkpoint 的间隔。hawdb 默认 60s，取值一致。
    const HAWDB_CHECKPOINT_TICK: Duration = Duration::from_secs(60);

    /// 取锁；panic 造成的投毒不阻断投影（一次 panic 不该让库永久不可用）。
    fn lock_db(db: &Mutex<hawdb::Database>) -> MutexGuard<'_, hawdb::Database> {
        db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub struct HawdbProjection {
        /// 与 checkpoint 线程共享：`Database::checkpoint` 取 `&mut self`，
        /// 而句柄归写者线程独占，故用锁在两者间让渡。
        db: Arc<Mutex<hawdb::Database>>,
        version: u64,
        /// 非 None 仅当打开了持久库（内存实例不 spawn）。Drop 时置位并 join，
        /// 否则守护进程退出会泄漏线程。
        stop: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
    }

    /// Cypher 字符串字面量净化：去控制字符，转义反斜杠与单引号，截断。
    fn sanitize(s: &str, max_chars: usize) -> String {
        let mut out = String::with_capacity(max_chars.min(s.len()));
        for c in s.chars() {
            if out.chars().count() >= max_chars {
                break;
            }
            match c {
                '\'' => out.push_str("\\'"),
                '\\' => out.push_str("\\\\"),
                '\n' | '\r' | '\t' => out.push(' '),
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        out
    }

    /// 参数值净化（UNWIND 批量路径）：去控制字符 + 截断。与字面量路径的
    /// sanitize 之差：参数化不经 Cypher 词法，转义反而会把反斜杠存成数据。
    fn sanitize_param(s: &str, max_chars: usize) -> String {
        let mut out = String::with_capacity(max_chars.min(s.len()));
        for c in s.chars() {
            if out.chars().count() >= max_chars {
                break;
            }
            match c {
                '\n' | '\r' | '\t' => out.push(' '),
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        out
    }

    /// 批量行数：单条 UNWIND 参数化投影。规模化复核（2026-12-12）：逐行
    /// Cypher ≈5ms/写（解析+计划占大头），10k 单元 + 20k 边 ≈145s 阻塞
    /// 写者 Actor 命令循环；批量后全量重投降为秒级。
    const REBUILD_BATCH: usize = 1000;

    const NODES_BATCH_CYPHER: &str =
        "UNWIND $rows AS r CREATE (:SemanticUnit {id: r.id, workspace_id: r.ws, gist: r.gist})";
    const EDGE_LINEAGE_CYPHER: &str = "UNWIND $rows AS r \
         MATCH (a:SemanticUnit {id: r.from}), (b:SemanticUnit {id: r.to}) \
         CREATE (a)-[:LINEAGE {kind: r.kind, workspace_id: r.ws}]->(b)";
    const EDGE_EVOLVES_CYPHER: &str = "UNWIND $rows AS r \
         MATCH (a:SemanticUnit {id: r.from}), (b:SemanticUnit {id: r.to}) \
         CREATE (a)-[:EVOLVES {kind: r.kind, workspace_id: r.ws}]->(b)";

    impl HawdbProjection {
        /// 打开 `<home>/hawdb/cogmem.hawdb`；版本低于当前 schema 时自动全量重建。
        pub fn open(path: &std::path::Path, conn: &Connection) -> Result<Self> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // 关闭后台维护：hawdb 的 `hawdb-checkpoint` 线程用 std 默认 1MB 栈
            // （automatic_checkpoint.rs:2049 未设 stack_size），debug 构建的大栈帧
            // 会溢出崩溃。改用下面的自驱线程（16MB 栈）承担 checkpoint。
            let mut config = hawdb::DatabaseConfig::default();
            config.runtime_capabilities.background_maintenance = false;
            let db = hawdb::Database::open_with_config(path, config)
                .map_err(|e| CogMemError::Invalid(format!("hawdb open failed: {e:?}")))?;
            let mut p = Self {
                db: Arc::new(Mutex::new(db)),
                version: 0,
                stop: None,
            };
            p.version = read_version(&p.db)?;
            if p.version < PROJECTION_SCHEMA_VERSION {
                p.rebuild_from_truth(conn)?;
            }
            // 线程在重建之后才起：重建要逐条写图，没必要和它抢锁。
            p.stop = Some(spawn_checkpoint_thread(Arc::clone(&p.db)));
            Ok(p)
        }

        /// 内存实例（测试用）。
        pub fn open_in_memory(conn: &Connection) -> Result<Self> {
            let mut p = Self {
                db: Arc::new(Mutex::new(hawdb::Database::new())),
                version: 0,
                stop: None,
            };
            p.version = read_version(&p.db)?;
            if p.version < PROJECTION_SCHEMA_VERSION {
                p.rebuild_from_truth(conn)?;
            }
            Ok(p)
        }

        fn query(&mut self, cypher: &str) -> Result<()> {
            lock_db(&self.db)
                .query(cypher)
                .map_err(|e| CogMemError::Invalid(format!("hawdb query failed: {e:?}")))?;
            Ok(())
        }

        /// UNWIND 批量写：`$rows` = 行 map 列表（列名即 map 键）。
        fn query_batch(&mut self, cypher: &str, rows: &[hawdb::Value]) -> Result<()> {
            let mut params = BTreeMap::new();
            params.insert("rows".to_string(), hawdb::Value::List(rows.to_vec()));
            lock_db(&self.db)
                .query_with_params(cypher, &params)
                .map_err(|e| CogMemError::Invalid(format!("hawdb batch query failed: {e:?}")))?;
            Ok(())
        }

        /// 验证用：图内关系总数（LINEAGE + EVOLVES，测试专用）。
        #[cfg(test)]
        pub fn rel_count(&mut self) -> Result<i64> {
            let rows = lock_db(&self.db)
                .query("MATCH ()-[r]->() RETURN count(r) AS c")
                .map_err(|e| CogMemError::Invalid(format!("hawdb count failed: {e:?}")))?
                .rows;
            if rows.is_empty() {
                return Ok(0);
            }
            match &rows[0]["c"] {
                hawdb::Value::Int(v) => Ok(*v),
                hawdb::Value::Float(f) => Ok(*f as i64),
                _ => Ok(0),
            }
        }

        /// G6② 量化用：执行一次 checkpoint 并返回持锁时长（测试专用）。
        /// checkpoint 线程持 `db` 锁整个 checkpoint 期，写者同走 `lock_db` 即被
        /// 阻塞——故此时长 = 单次 checkpoint 对写者的最大阻塞上界。
        #[cfg(test)]
        pub fn checkpoint_elapsed(&mut self) -> std::time::Duration {
            let t = std::time::Instant::now();
            {
                let mut guard = lock_db(&self.db);
                let _ = guard.checkpoint();
            }
            t.elapsed()
        }

        /// 验证用：图内 SemanticUnit 节点计数。
        pub fn semantic_count(&mut self) -> Result<i64> {
            let rows = lock_db(&self.db)
                .query("MATCH (s:SemanticUnit) RETURN count(s) AS c")
                .map_err(|e| CogMemError::Invalid(format!("hawdb count failed: {e:?}")))?
                .rows;
            if rows.is_empty() {
                return Ok(0);
            }
            match &rows[0]["c"] {
                hawdb::Value::Int(v) => Ok(*v),
                hawdb::Value::Float(f) => Ok(*f as i64),
                _ => Ok(0),
            }
        }
    }

    /// 起自驱 checkpoint 线程（16MB 栈，避开 hawdb 自带线程的默认 1MB 栈）。
    fn spawn_checkpoint_thread(
        db: Arc<Mutex<hawdb::Database>>,
    ) -> (Arc<AtomicBool>, JoinHandle<()>) {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("cogmem-hawdb-checkpoint".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    // 分片睡眠：stop 置位后最多 500ms 内退出，不必等满一个 tick。
                    if sleep_in_short_slices(&flag, HAWDB_CHECKPOINT_TICK) {
                        break;
                    }
                    let result = lock_db(&db).checkpoint();
                    match result {
                        Ok(()) => tracing::debug!("hawdb projection checkpoint ok"),
                        Err(e) => tracing::warn!(error = %e, "hawdb projection checkpoint failed"),
                    }
                }
            })
            .expect("spawn hawdb checkpoint thread");
        (stop, handle)
    }

    fn sleep_in_short_slices(flag: &AtomicBool, total: Duration) -> bool {
        const SLICE: Duration = Duration::from_millis(500);
        let mut left = total;
        while !flag.load(Ordering::Relaxed) && !left.is_zero() {
            let nap = SLICE.min(left);
            std::thread::sleep(nap);
            left = left.saturating_sub(nap);
        }
        flag.load(Ordering::Relaxed)
    }

    /// 读版本守卫元节点；不存在 → 0（触发重建）。
    fn read_version(db: &Mutex<hawdb::Database>) -> Result<u64> {
        let rows = lock_db(db)
            .query("MATCH (m:ProjectionMeta {id: 'cogmem'}) RETURN m.version AS v")
            .map_err(|e| CogMemError::Invalid(format!("hawdb meta read failed: {e:?}")))?
            .rows;
        if rows.is_empty() {
            return Ok(0);
        }
        match &rows[0]["v"] {
            hawdb::Value::Int(v) => Ok(*v as u64),
            hawdb::Value::Float(f) => Ok(*f as u64),
            _ => Ok(0),
        }
    }

    fn write_version(db: &Mutex<hawdb::Database>, version: u64) -> Result<()> {
        let mut db = lock_db(db);
        db.query("MATCH (m:ProjectionMeta {id: 'cogmem'}) DELETE m")
            .map_err(|e| CogMemError::Invalid(format!("hawdb meta del failed: {e:?}")))?;
        db.query(&format!(
            "CREATE (:ProjectionMeta {{id: 'cogmem', version: {version}}})"
        ))
        .map_err(|e| CogMemError::Invalid(format!("hawdb meta write failed: {e:?}")))?;
        Ok(())
    }

    impl Drop for HawdbProjection {
        fn drop(&mut self) {
            if let Some((stop, handle)) = self.stop.take() {
                stop.store(true, Ordering::Relaxed);
                let _ = handle.join();
            }
        }
    }

    impl ProjectionEngine for HawdbProjection {
        fn name(&self) -> &'static str {
            "hawdb"
        }

        fn version(&self) -> u64 {
            self.version
        }

        fn apply(&mut self, _conn: &Connection, ev: &ProjectionEvent) -> Result<()> {
            match ev {
                ProjectionEvent::SemanticUpsert {
                    workspace_id,
                    id,
                    gist,
                    ..
                } => {
                    let g = sanitize(gist, 120);
                    let w = sanitize(workspace_id, 64);
                    let i = sanitize(id, 64);
                    self.query(&format!(
                        "MATCH (s:SemanticUnit {{id: '{i}'}}) DELETE s"
                    ))?;
                    self.query(&format!(
                        "CREATE (:SemanticUnit {{id: '{i}', workspace_id: '{w}', gist: '{g}'}})"
                    ))?;
                }
                ProjectionEvent::SemanticRemove { id, .. } => {
                    let i = sanitize(id, 64);
                    self.query(&format!("MATCH (s:SemanticUnit {{id: '{i}'}}) DELETE s"))?;
                }
                ProjectionEvent::TraceUpsert { .. } | ProjectionEvent::TraceRemove { .. } => {
                    // Phase 1 图投影只承载语义节点；trace 图锚定属 Phase 2
                }
            }
            Ok(())
        }

        fn rebuild_from_truth(&mut self, conn: &Connection) -> Result<u64> {
            // 清空旧投影节点
            self.query("MATCH (n) DETACH DELETE n")?;

            // 重投 semantic_units（UNWIND 批量——逐行 Cypher 是规模化陷阱，
            // 见 REBUILD_BATCH；参数化路径用 sanitize_param，免字面量转义）
            let mut stmt = conn.prepare(
                "SELECT workspace_id, id, gist FROM semantic_units
                 WHERE lifecycle_state IN ('active','draft') AND muted = 0",
            )?;
            let mut count = 0i64;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            })?;
            let mut batch: Vec<hawdb::Value> = Vec::with_capacity(REBUILD_BATCH);
            for row in rows {
                let (ws, id, gist) = row?;
                let mut m = BTreeMap::new();
                m.insert("id".to_string(), hawdb::Value::String(sanitize_param(&id, 64)));
                m.insert("ws".to_string(), hawdb::Value::String(sanitize_param(&ws, 64)));
                m.insert("gist".to_string(), hawdb::Value::String(sanitize_param(&gist, 120)));
                batch.push(hawdb::Value::Map(m));
                count += 1;
                if batch.len() == REBUILD_BATCH {
                    self.query_batch(NODES_BATCH_CYPHER, &batch)?;
                    batch.clear();
                }
            }
            if !batch.is_empty() {
                self.query_batch(NODES_BATCH_CYPHER, &batch)?;
            }

            // 重投 cognitive_edges（仅 lineage/evolves 家族，Phase 1 图遍历基础）
            // ——按关系类型分批（关系类型不可参数化），跨批行各自凑满才刷
            let mut stmt = conn.prepare(
                "SELECT workspace_id, from_id, to_id, edge_family, edge_kind
                 FROM cognitive_edges
                 WHERE edge_family IN ('lineage','evolves')",
            )?;
            let edges = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?;
            let mut lineage: Vec<hawdb::Value> = Vec::with_capacity(REBUILD_BATCH);
            let mut evolves: Vec<hawdb::Value> = Vec::with_capacity(REBUILD_BATCH);
            for row in edges {
                let (ws, from, to, family, kind) = row?;
                let mut m = BTreeMap::new();
                m.insert("from".to_string(), hawdb::Value::String(sanitize_param(&from, 64)));
                m.insert("to".to_string(), hawdb::Value::String(sanitize_param(&to, 64)));
                m.insert("kind".to_string(), hawdb::Value::String(sanitize_param(&kind, 32)));
                m.insert("ws".to_string(), hawdb::Value::String(sanitize_param(&ws, 64)));
                let (target, cypher) = if family == "evolves" {
                    (&mut evolves, EDGE_EVOLVES_CYPHER)
                } else {
                    (&mut lineage, EDGE_LINEAGE_CYPHER)
                };
                target.push(hawdb::Value::Map(m));
                if target.len() == REBUILD_BATCH {
                    self.query_batch(cypher, target)?;
                    target.clear();
                }
            }
            if !lineage.is_empty() {
                self.query_batch(EDGE_LINEAGE_CYPHER, &lineage)?;
            }
            if !evolves.is_empty() {
                self.query_batch(EDGE_EVOLVES_CYPHER, &evolves)?;
            }

            write_version(&mut self.db, PROJECTION_SCHEMA_VERSION)?;
            self.version = PROJECTION_SCHEMA_VERSION;
            let _ = count;
            Ok(self.version)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_conn_with_schema() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        conn
    }

    #[test]
    fn fts_projection_rebuild_and_incremental_apply() {
        let conn = mem_conn_with_schema();
        let mut p = FtsProjection::new();
        assert_eq!(p.version(), 0);

        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
             VALUES ('su_1', 'ws', 'fact', '初始 知识', 'x', 't', 't', 't', 't')",
            [],
        )
        .unwrap();
        p.rebuild_from_truth(&conn).unwrap();
        assert_eq!(p.version(), PROJECTION_SCHEMA_VERSION);

        // 增量 upsert（RYOW：apply 后立即可检索）
        p.apply(
            &conn,
            &ProjectionEvent::SemanticUpsert {
                workspace_id: "ws".into(),
                id: "su_2".into(),
                gist: "增量 新知识".into(),
                delta: String::new(),
                labels_json: "[]".into(),
            },
        )
        .unwrap();
        let hits = super::super::backup::search(&conn, "ws", "增量", None).unwrap();
        assert!(hits.iter().any(|h| h.ref_id == "su_2"));

        // 增量删除
        p.apply(
            &conn,
            &ProjectionEvent::SemanticRemove {
                workspace_id: "ws".into(),
                id: "su_2".into(),
            },
        )
        .unwrap();
        let hits = super::super::backup::search(&conn, "ws", "增量", None).unwrap();
        assert!(!hits.iter().any(|h| h.ref_id == "su_2"));
    }

    #[test]
    fn version_guard_triggers_rebuild() {
        let conn = mem_conn_with_schema();
        let mut projections: Vec<Box<dyn ProjectionEngine>> =
            vec![Box::new(FtsProjection::new())];
        let rebuilt = enforce_version_guard(&mut projections, &conn).unwrap();
        assert_eq!(rebuilt, 1);
        assert!(projections[0].version() >= PROJECTION_SCHEMA_VERSION);

        // 再次检查：已最新 → 0 重建
        let rebuilt2 = enforce_version_guard(&mut projections, &conn).unwrap();
        assert_eq!(rebuilt2, 0);
    }

    #[test]
    fn fts_version_persists_across_restart() {
        let conn = mem_conn_with_schema();
        // 首启：版本 0 → 重建并持久化 user_version 锚
        let mut p1 = FtsProjection::new();
        p1.rebuild_from_truth(&conn).unwrap();
        let uv: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(uv as u64, PROJECTION_SCHEMA_VERSION);

        // 二启（模拟守护进程重启）：open 读持久化版本 → 守卫 0 重建
        let p2 = FtsProjection::open(&conn);
        assert_eq!(p2.version(), PROJECTION_SCHEMA_VERSION);
        let mut projections: Vec<Box<dyn ProjectionEngine>> = vec![Box::new(p2)];
        assert_eq!(enforce_version_guard(&mut projections, &conn).unwrap(), 0);
    }

    #[test]
    fn ensure_search_table_v1_reset_version_anchor() {
        let conn = mem_conn_with_schema();
        // 模拟旧库：v1 search_fts（无 raw 列）且 user_version 已误置 2
        conn.execute_batch("DROP TABLE IF EXISTS search_fts;").unwrap();
        conn.execute_batch(
            "CREATE TABLE search_fts (kind UNINDEXED, ref_id UNINDEXED, workspace_id UNINDEXED, content);",
        )
        .unwrap();
        conn.execute_batch("PRAGMA user_version = 2;").unwrap();
        crate::store::backup::ensure_search_table(&conn).unwrap();
        // 清空即归零：守卫必须全量重投
        let uv: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(uv, 0);
        let mut projections: Vec<Box<dyn ProjectionEngine>> =
            vec![Box::new(FtsProjection::open(&conn))];
        assert_eq!(enforce_version_guard(&mut projections, &conn).unwrap(), 1);
    }

    #[test]
    fn hawdb_projection_roundtrip() {
        let conn = mem_conn_with_schema();
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
             VALUES ('su_h1', 'ws', 'fact', '红线 规则', 'x', 't', 't', 't', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES ('ce_h1', 'ws', 'su_h1', 'su_h1', 'lineage', 'confirms', 't')",
            [],
        )
        .unwrap();

        let mut p = hawdb::HawdbProjection::open_in_memory(&conn).unwrap();
        assert_eq!(p.version(), PROJECTION_SCHEMA_VERSION);
        // 首启重建已把 su_h1 投入图中
        assert_eq!(p.semantic_count().unwrap(), 1);

        // 增量 upsert / remove
        p.apply(
            &conn,
            &ProjectionEvent::SemanticUpsert {
                workspace_id: "ws".into(),
                id: "su_h2".into(),
                gist: "新 知识 '带引号'".into(),
                delta: String::new(),
                labels_json: "[]".into(),
            },
        )
        .unwrap();
        assert_eq!(p.semantic_count().unwrap(), 2);

        p.apply(
            &conn,
            &ProjectionEvent::SemanticRemove {
                workspace_id: "ws".into(),
                id: "su_h2".into(),
            },
        )
        .unwrap();
        assert_eq!(p.semantic_count().unwrap(), 1);

        // 重建幂等
        p.rebuild_from_truth(&conn).unwrap();
        assert_eq!(p.semantic_count().unwrap(), 1);
    }

    #[test]
    fn hawdb_rebuild_batched_multi_chunk() {
        let conn = mem_conn_with_schema();
        // 2500 单元（> REBUILD_BATCH，跨多批）
        for i in 0..2500 {
            conn.execute(
                "INSERT INTO semantic_units
                 (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'ws', 'fact', '批量 节点', 'x', 't', 't', 't', 't')",
                params![format!("su_b{i}")],
            )
            .unwrap();
        }
        // 1500 边：两家族混合 + 目标跨批界（i 与 i+1200 取模回绕，含自环）
        for i in 0..1500 {
            let family = if i % 3 == 0 { "evolves" } else { "lineage" };
            conn.execute(
                "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
                 VALUES (?1, 'ws', ?2, ?3, ?4, 'confirms', 't')",
                params![
                    format!("ce_b{i}"),
                    format!("su_b{i}"),
                    format!("su_b{}", (i + 1200) % 2500),
                    family,
                ],
            )
            .unwrap();
        }

        let mut p = hawdb::HawdbProjection::open_in_memory(&conn).unwrap();
        assert_eq!(p.version(), PROJECTION_SCHEMA_VERSION);
        assert_eq!(p.semantic_count().unwrap(), 2500);
        assert_eq!(p.rel_count().unwrap(), 1500);

        // 重建幂等（清空 + 再批量重投）
        p.rebuild_from_truth(&conn).unwrap();
        assert_eq!(p.semantic_count().unwrap(), 2500);
        assert_eq!(p.rel_count().unwrap(), 1500);
    }

    /// G6① 收口：持久库 open+drop 路径的专项断言（此前仅代码审查 + Engine::open
    /// 隐式触及，无显式验证）。`HawdbProjection::open` 成功即证明持久 hawdb 可用
    /// （非降级——打开失败会返回 Err，actor 层才 best-effort 降级）；Drop 内
    /// `handle.join()` 阻塞至 checkpoint 线程结束，故 drop 限时返回即证明 join
    /// 完成、无线程挂起/泄漏。通道 + recv_timeout 兜底防测试挂死。
    #[test]
    fn hawdb_persistent_open_and_drop_joins_checkpoint_thread() {
        let conn = mem_conn_with_schema();
        let dir = std::env::temp_dir().join(format!("cogmem-hawdb-drop-{}", ulid::Ulid::new()));
        let path = dir.join("cogmem.hawdb");
        let p = hawdb::HawdbProjection::open(&path, &conn)
            .expect("持久 hawdb 打开必须成功（非降级）");
        let (tx, rx) = std::sync::mpsc::channel();
        let h = std::thread::spawn(move || {
            drop(p);
            tx.send(()).unwrap();
        });
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("Drop+join 应在 5s 内完成（checkpoint 线程已退出，无挂起）");
        h.join().unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// G6② 收口：量化 checkpoint 持锁时长（= 写者单次最大阻塞上界）——此前从未
    /// 测量。图规模 2500 单元 + 1500 边，**≥ 生产量级**（生产 ~305 semantic_units、
    /// cognitive_edges 数百），故测得上界对生产保守。取 5 次样本均值/最大并印出真实
    /// 数值供记档，另设宽松回归护栏（防 checkpoint 时长病态增长）。
    #[test]
    fn hawdb_checkpoint_duration_quantified() {
        let conn = mem_conn_with_schema();
        for i in 0..2500 {
            conn.execute(
                "INSERT INTO semantic_units
                 (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'ws', 'fact', '量化 节点', 'x', 't', 't', 't', 't')",
                params![format!("su_q{i}")],
            )
            .unwrap();
        }
        for i in 0..1500 {
            let family = if i % 3 == 0 { "evolves" } else { "lineage" };
            conn.execute(
                "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
                 VALUES (?1, 'ws', ?2, ?3, ?4, 'confirms', 't')",
                params![
                    format!("ce_q{i}"),
                    format!("su_q{i}"),
                    format!("su_q{}", (i + 1200) % 2500),
                    family,
                ],
            )
            .unwrap();
        }
        let dir = std::env::temp_dir().join(format!("cogmem-hawdb-ckpt-{}", ulid::Ulid::new()));
        let path = dir.join("cogmem.hawdb");
        let mut p = hawdb::HawdbProjection::open(&path, &conn).expect("持久 hawdb 打开");
        assert_eq!(p.semantic_count().unwrap(), 2500);
        assert_eq!(p.rel_count().unwrap(), 1500);

        let mut ms: Vec<f64> = Vec::new();
        for _ in 0..5 {
            ms.push(p.checkpoint_elapsed().as_secs_f64() * 1000.0);
        }
        let max = ms.iter().cloned().fold(0f64, f64::max);
        let mean = ms.iter().sum::<f64>() / ms.len() as f64;
        println!("CHECKPOINT_HOLD_MS mean={mean:.2} max={max:.2} samples={ms:?}");
        // 占空比：每 60s（HAWDB_CHECKPOINT_TICK）持锁 max ms → 写者阻塞占空比
        println!("DUTY_CYCLE_MAX_HOLD_OVER_60S = {:.4}%", max / 600.0);
        // 宽松回归护栏：生产量级图下 checkpoint 持锁不应病态增长（2s 上界极宽）
        assert!(
            max < 2000.0,
            "checkpoint 持锁 {max:.1}ms 病态（写者每 60s 阻塞此时长）"
        );
        drop(p);
        std::fs::remove_dir_all(&dir).ok();
    }
}