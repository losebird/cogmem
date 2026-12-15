//! 真相源存储（SPEC §0.2 铁律 1/6、§1.3、§3.1.3）。
//!
//! - 单机 SQLite（`bundled`，WAL + FTS5）为唯一真相源（SoT）；
//! - 所有写操作必须经 [`actor::ActorHandle`]（单写者），读操作可开只读连接并发执行；
//! - 启动时执行 `migrations/001_cognitive_memory_core.sql`（幂等 DDL）。

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use crate::error::{CogMemError, Result};

use super::actor::{ActorHandle, spawn_writer};

/// 内嵌迁移 DDL（编译期焊入，保证二进制与 schema 一致）。
pub const MIGRATIONS: &str = include_str!("../../../../migrations/001_cognitive_memory_core.sql");
/// P3 增量迁移：会话 threads 表（幂等 DDL，随 001 一并执行）。
pub const MIGRATIONS_THREADS: &str =
    include_str!("../../../../migrations/002_session_threads.sql");
/// P4 增量迁移：蒸馏队列与分诊候选表（幂等 DDL，随 001 一并执行）。
pub const MIGRATIONS_DISTILL: &str =
    include_str!("../../../../migrations/003_distill_queue.sql");
/// P5 增量迁移：图谱分析派生表（幂等 DDL；编号 004 避让 P4 的 003_distill_queue）。
pub const MIGRATIONS_GRAPH: &str =
    include_str!("../../../../migrations/004_graph_stats.sql");
/// P6 增量迁移：Wiki 主题页派生表（幂等 DDL；编号 005）。
pub const MIGRATIONS_WIKI: &str =
    include_str!("../../../../migrations/005_wiki_topics.sql");
/// FX2 增量迁移：对话助手会话历史（幂等 DDL；编号 006）。
pub const MIGRATIONS_ACCESS: &str =
    include_str!("../../../../migrations/007_access_tokens.sql");

pub const MIGRATIONS_CHAT: &str =
    include_str!("../../../../migrations/006_chat_sessions.sql");

/// LLM Critic 蒸馏增量迁移：判定留痕表（幂等 DDL；编号 008）。
pub const MIGRATIONS_DISTILL_JUDGE: &str =
    include_str!("../../../../migrations/008_distill_judgments.sql");

/// 文档注册表增量迁移：生效期/废止替代（幂等 DDL；编号 009，PRD P0）。
/// 注意：`backup::search` 的过期屏蔽子查询依赖本表——内存库单测若走
/// search 路径需一并执行本常量。
pub const MIGRATIONS_DOCS: &str =
    include_str!("../../../../migrations/009_document_registry.sql");

/// 单元向量索引增量迁移：A2 API embeddings 档（幂等 DDL；编号 010）。
/// 派生数据不入导出清单（同 search_fts 口径）；向量召回/融合测试需执行本常量。
pub const MIGRATIONS_EMBED: &str =
    include_str!("../../../../migrations/010_unit_embeddings.sql");
/// 视觉 OCR 任务持久化（断点续跑，2026-12-11）：vision_tasks/vision_pages。
pub const MIGRATIONS_VISION: &str =
    include_str!("../../../../migrations/011_vision_tasks.sql");
pub const MIGRATIONS_INPUT_ARTIFACT: &str =
    include_str!("../../../../migrations/012_input_artifact.sql");
pub const MIGRATIONS_SKILL_TRIGGER_EMB: &str =
    include_str!("../../../../migrations/013_skill_trigger_embedding.sql");
/// 实体匹配索引增量迁移：v2 match_entities 索引化收口（幂等 DDL；编号 014）。
pub const MIGRATIONS_ENTITY_MATCH_INDEX: &str =
    include_str!("../../../../migrations/014_entity_match_index.sql");
/// 文档源路径增量迁移（2026-12-15 原文链接功能；编号 015）：ALTER ADD COLUMN
/// 非幂等——open() 以 pragma_table_info 守卫（同 012 口径）。
pub const MIGRATIONS_DOC_SOURCE_PATH: &str =
    include_str!("../../../../migrations/015_document_source_path.sql");

/// 引擎句柄：持有 home 目录、DB 路径、artifacts 目录与单写者 Actor。
#[derive(Clone)]
pub struct Engine {
    home: PathBuf,
    db_path: PathBuf,
    artifacts_dir: PathBuf,
    writer: ActorHandle,
}

impl Engine {
    /// 打开（或初始化）`<home>/cogmem.db`，spawn 单写者 Actor 并确保 FTS 索引存在。
    pub fn open(home: impl AsRef<Path>) -> Result<Engine> {
        let home = home.as_ref().to_path_buf();
        let artifacts_dir = home.join("artifacts");
        std::fs::create_dir_all(&home)?;
        std::fs::create_dir_all(&artifacts_dir)?;
        let db_path = home.join("cogmem.db");

        // 迁移必须在 spawn 写者之前用独立连接完成（随后立即释放，保证单写者）。
        // search_fts 表存在性也在此同步保证（数据重建由 actor 版本守卫负责）。
        {
            let conn = open_configured(&db_path)?;
            conn.execute_batch(MIGRATIONS)?;
            conn.execute_batch(MIGRATIONS_THREADS)?;
            conn.execute_batch(MIGRATIONS_DISTILL)?;
            conn.execute_batch(MIGRATIONS_GRAPH)?;
            conn.execute_batch(MIGRATIONS_WIKI)?;
            conn.execute_batch(MIGRATIONS_ACCESS)?;
            conn.execute_batch(MIGRATIONS_CHAT)?;
            conn.execute_batch(MIGRATIONS_DISTILL_JUDGE)?;
            conn.execute_batch(MIGRATIONS_DOCS)?;
            conn.execute_batch(MIGRATIONS_EMBED)?;
            conn.execute_batch(MIGRATIONS_VISION)?;
            // 012 为 ALTER ADD COLUMN（SQLite 无 IF NOT EXISTS，非幂等）：
            // 列在位则跳过，保证二次打开幂等。
            let has_input_artifact: i64 = conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('event_traces')
                 WHERE name = 'input_artifact_sha256'",
                [],
                |r| r.get(0),
            )?;
            if has_input_artifact == 0 {
                conn.execute_batch(MIGRATIONS_INPUT_ARTIFACT)?;
            }
            let has_skill_emb: i64 = conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('procedural_skills')
                 WHERE name = 'trigger_embedding_json'",
                [],
                |r| r.get(0),
            )?;
            if has_skill_emb == 0 {
                conn.execute_batch(MIGRATIONS_SKILL_TRIGGER_EMB)?;
            }
            // 014 CREATE INDEX IF NOT EXISTS（幂等）：实体匹配索引。
            conn.execute_batch(MIGRATIONS_ENTITY_MATCH_INDEX)?;
            // 015 为 ALTER ADD COLUMN（SQLite 无 IF NOT EXISTS，非幂等）：
            // 列在位则跳过，保证二次打开幂等（同 012 口径）。
            let has_doc_src: i64 = conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('ingested_documents')
                 WHERE name = 'source_path'",
                [],
                |r| r.get(0),
            )?;
            if has_doc_src == 0 {
                conn.execute_batch(MIGRATIONS_DOC_SOURCE_PATH)?;
            }
            super::backup::ensure_search_table(&conn)?;
        }

        // 写者 Actor 负责：打开 HawDB 投影（best-effort）+ 版本守卫重建
        let writer = spawn_writer(db_path.clone(), artifacts_dir.clone(), Some(home.join("hawdb")))?;

        Ok(Engine {
            home,
            db_path,
            artifacts_dir,
            writer,
        })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn artifacts_dir(&self) -> &Path {
        &self.artifacts_dir
    }

    pub fn writer(&self) -> &ActorHandle {
        &self.writer
    }

    /// 只读视图连接（WAL 下与写者并发安全）。RYOW：直读真相源。
    pub fn read_conn(&self) -> Result<Connection> {
        open_readonly_view(&self.db_path)
    }

    /// OKF 灾备恢复（经写者 Actor；恢复后全量重建投影）。
    pub fn restore(&self, package: &[u8], passphrase: &str) -> Result<super::okf::ImportReport> {
        self.writer.restore(package.to_vec(), passphrase)
    }

    /// 导出 OKF 灾备包（读路径，不需要 Actor）。
    pub fn export_package(
        &self,
        workspace_id: &str,
        opts: &super::okf::ExportOptions,
    ) -> Result<super::okf::OkfManifest> {
        let conn = self.read_conn()?;
        super::okf::export_package(&conn, workspace_id, &self.artifacts_dir, opts)
    }

    /// 投影引擎状态（版本守卫视图）。
    pub fn projection_status(&self) -> Result<super::projection::ProjectionStatus> {
        self.writer.projection_status()
    }

    /// 默认工作区标识（单用户本机底座）。
    pub fn default_workspace(&self) -> String {
        "default".to_string()
    }
}

/// 打开连接并施加统一 PRAGMA（WAL、busy 超时、外键、内存映射）。
fn open_configured(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    apply_pragmas(&conn)?;
    Ok(conn)
}

/// 只读视图连接：允许读已提交数据，写仍只经 Actor（busy 超时兜底）。
fn open_readonly_view(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    apply_pragmas(&conn)?;
    Ok(conn)
}

fn apply_pragmas(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA cache_size = -8000;",
    )?;
    Ok(())
}

/// 从 `~/.cogmem` 或环境变量 `COGMEM_HOME` 解析 home 目录。
pub fn resolve_home() -> Result<PathBuf> {
    if let Ok(h) = std::env::var("COGMEM_HOME") {
        if !h.is_empty() {
            return Ok(PathBuf::from(h));
        }
    }
    let home = dirs_home().ok_or_else(|| {
        CogMemError::Invalid("cannot resolve home directory; set COGMEM_HOME".into())
    })?;
    Ok(home.join(".cogmem"))
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_creates_schema_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("cogmem-db-test-{}", ulid::Ulid::new()));
        let engine = Engine::open(&dir).unwrap();
        // 二次打开（模拟重启）必须幂等
        drop(engine);
        let engine2 = Engine::open(&dir).unwrap();
        let conn = engine2.read_conn().unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(n >= 16, "expected >=16 tables, got {n}");
        drop(engine2);
        std::fs::remove_dir_all(&dir).ok();
    }
}