//! 摄取任务注册表（视觉 OCR 异步任务模型，2026-12-11）。
//!
//! 位姿：视觉 OCR 的逐页 VLM 转录是分钟级后台工作；`POST /v1/ingest/document`
//! 对薄文本层 PDF 立即返回任务回执（202 + task_id），客户端轮询
//! `GET /v1/ingest/tasks/{id}` 取进度/结果。本注册表只承载**内存态**任务
//! （进度 + 最终结果）；最终落库仍经写者 Actor（铁律不变）。
//!
//! 持久化（断点续跑，2026-12-11 v2）：任务行 + 逐页转录文本 + 源文档 base64
//! 经写者 Actor 落 `vision_tasks`/`vision_pages`（迁移 011）。daemon 重启后
//! 轮询 miss 时**懒续跑**：读持久行（transcribing 且无活 runner → 重渲染页图
//! → 已有转录文本的页跳过 VLM → 续跑剩余页）；终态行（done/failed）重启后
//! 轮询仍可读（result/error 存活）。终态时清 source_b64/vision_pages（续跑
//! 窗口结束）。内存注册表仍是活 runner 态真相源；TTL 驱逐照旧（只驱逐内存）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

/// 任务状态机：transcribing → done | failed（终态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// 后台逐页 VLM 转录进行中
    Transcribing,
    /// 摄取完成，result 携带摄取报告（含 parsed_by）
    Done,
    /// 失败，error 携带原因（如实报错，铁律 8）
    Failed,
}

/// 单个摄取任务的可轮询状态。
#[derive(Debug, Clone, Serialize)]
pub struct IngestTask {
    #[serde(rename = "task_id")]
    pub id: String,
    pub workspace_id: String,
    pub filename: String,
    pub status: TaskStatus,
    pub pages_total: u32,
    pub pages_done: u32,
    /// 终态 done 时的摄取报告；进行中/失败为 null
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// 终态 failed 时的原因；其余为 null
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 进入终态的时刻（TTL 驱逐依据）；不进 JSON 面
    #[serde(skip)]
    terminal_at: Option<Instant>,
}

impl IngestTask {
    /// 轮询 JSON 面（task_id / status / pages_done·total / result / error）。
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| serde_json::json!({}))
    }
}

/// 内存任务注册表（AppState 共享；Clone 廉价——内部 Arc<Mutex>）。
/// 短临界区：锁只在读写字段时持有，绝不跨 await。
#[derive(Clone, Default)]
pub struct TaskRegistry {
    inner: Arc<Mutex<HashMap<String, IngestTask>>>,
    ttl: Duration,
}

impl TaskRegistry {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            ttl: Duration::from_secs(1800),
        }
    }

    /// 建任务（status=transcribing）并顺带驱逐过期终态任务；返回 task_id。
    pub fn create(&self, workspace_id: &str, filename: &str, pages_total: u32) -> String {
        let id = ulid::Ulid::new().to_string();
        let mut map = self.lock();
        let now = Instant::now();
        map.retain(|_, t| match t.terminal_at {
            Some(ts) => now.duration_since(ts) < self.ttl,
            None => true, // 非终态恒留
        });
        map.insert(
            id.clone(),
            IngestTask {
                id: id.clone(),
                workspace_id: workspace_id.to_string(),
                filename: filename.to_string(),
                status: TaskStatus::Transcribing,
                pages_total,
                pages_done: 0,
                result: None,
                error: None,
                terminal_at: None,
            },
        );
        id
    }

    /// 推进已完成页数（逐页转录成功一页后调用）。
    pub fn update_progress(&self, id: &str, pages_done: u32) {
        if let Some(t) = self.lock().get_mut(id) {
            t.pages_done = pages_done;
        }
    }

    /// 标记完成（携带摄取报告）。
    pub fn succeed(&self, id: &str, result: Value) {
        if let Some(t) = self.lock().get_mut(id) {
            t.status = TaskStatus::Done;
            t.result = Some(result);
            t.terminal_at = Some(Instant::now());
        }
    }

    /// 标记失败（如实携带原因）。
    pub fn fail(&self, id: &str, error: String) {
        if let Some(t) = self.lock().get_mut(id) {
            t.status = TaskStatus::Failed;
            t.error = Some(error);
            t.terminal_at = Some(Instant::now());
        }
    }

    /// 轮询读取（克隆出，避免持锁外泄）。
    pub fn get(&self, id: &str) -> Option<IngestTask> {
        self.lock().get(id).cloned()
    }

    /// 续跑挂载：持久行 transcribing 且无活 runner 时插入内存条目（返回 true
    /// = 本进程接手续跑）；已存在（活 runner 在跑/并发轮询已挂载）→ false。
    pub fn attach_resume(&self, id: &str, ws: &str, filename: &str, pages_total: u32, pages_done: u32) -> bool {
        let mut map = self.lock();
        if map.contains_key(id) {
            return false;
        }
        map.insert(
            id.to_string(),
            IngestTask {
                id: id.to_string(),
                workspace_id: ws.to_string(),
                filename: filename.to_string(),
                status: TaskStatus::Transcribing,
                pages_total,
                pages_done,
                result: None,
                error: None,
                terminal_at: None,
            },
        );
        true
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, IngestTask>> {
        // 中毒恢复：任务态非真相源（落库经写者 Actor），毒锁不应令轮询/摄取瘫痪
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// ── 持久化面（vision_tasks / vision_pages，迁移 011；经写者 Actor 调用） ────

/// 轮询读取的任务行（含源文档与 DocMeta 快照——续跑重渲染用）。
#[derive(Debug, Clone)]
pub struct DbTask {
    pub id: String,
    pub workspace_id: String,
    pub filename: String,
    pub status: TaskStatus,
    pub pages_total: u32,
    pub pages_done: u32,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub meta_json: Option<String>,
    pub source_b64: Option<String>,
}

fn status_str(s: TaskStatus) -> &'static str {
    match s {
        TaskStatus::Transcribing => "transcribing",
        TaskStatus::Done => "done",
        TaskStatus::Failed => "failed",
    }
}

fn status_parse(s: &str) -> cogmem_core::error::Result<TaskStatus> {
    Ok(match s {
        "transcribing" => TaskStatus::Transcribing,
        "done" => TaskStatus::Done,
        "failed" => TaskStatus::Failed,
        other => {
            return Err(cogmem_core::error::CogMemError::Invalid(format!(
                "unknown vision task status: {other}"
            )))
        }
    })
}

/// 建任务行（status=transcribing；源文档 base64 + DocMeta 快照入行）。
pub fn db_create(
    conn: &rusqlite::Connection,
    id: &str,
    ws: &str,
    filename: &str,
    pages_total: i64,
    meta_json: &str,
    source_b64: &str,
    now: &str,
) -> cogmem_core::error::Result<()> {
    conn.execute(
        "INSERT INTO vision_tasks
         (id, workspace_id, filename, status, pages_total, pages_done, meta_json, source_b64, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'transcribing', ?4, 0, ?5, ?6, ?7, ?7)",
        rusqlite::params![id, ws, filename, pages_total, meta_json, source_b64, now],
    )?;
    Ok(())
}

/// 一页转录完成：写文本 + 推进进度（同一写面，续跑跳过依据）。
pub fn db_page(
    conn: &rusqlite::Connection,
    task_id: &str,
    page_index: i64,
    text: &str,
    now: &str,
) -> cogmem_core::error::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO vision_pages (task_id, page_index, text) VALUES (?1, ?2, ?3)",
        rusqlite::params![task_id, page_index, text],
    )?;
    conn.execute(
        "UPDATE vision_tasks SET pages_done = ?2, updated_at = ?3 WHERE id = ?1",
        rusqlite::params![task_id, page_index + 1, now],
    )?;
    Ok(())
}

/// 终态：写状态/结果/原因，清 source_b64 与逐页文本（续跑窗口结束）；
/// 任务行保留供轮询历史（重启后终态仍可读）。
pub fn db_finish(
    conn: &rusqlite::Connection,
    task_id: &str,
    status: TaskStatus,
    result: Option<&Value>,
    error: Option<&str>,
    now: &str,
) -> cogmem_core::error::Result<()> {
    let result_json = result.map(serde_json::to_string).transpose()?;
    conn.execute(
        "UPDATE vision_tasks
         SET status = ?2, result_json = ?3, error = ?4, source_b64 = NULL, updated_at = ?5
         WHERE id = ?1",
        rusqlite::params![task_id, status_str(status), result_json, error, now],
    )?;
    conn.execute(
        "DELETE FROM vision_pages WHERE task_id = ?1",
        rusqlite::params![task_id],
    )?;
    Ok(())
}

/// 读任务行（不存在 → None）。
pub fn db_load(conn: &rusqlite::Connection, task_id: &str) -> cogmem_core::error::Result<Option<DbTask>> {
    let sql = "SELECT id, workspace_id, filename, status, pages_total, pages_done,
                      result_json, error, meta_json, source_b64
               FROM vision_tasks WHERE id = ?1";
    let row = match conn.query_row(sql, rusqlite::params![task_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, Option<String>>(8)?,
            r.get::<_, Option<String>>(9)?,
        ))
    }) {
        Ok(t) => t,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let (id, ws, filename, s, pt, pd, result_json, error, meta_json, source_b64) = row;
    let result = match result_json {
        Some(rj) => serde_json::from_str::<Value>(&rj).ok(),
        None => None,
    };
    Ok(Some(DbTask {
        id,
        workspace_id: ws,
        filename,
        status: status_parse(&s)?,
        pages_total: pt as u32,
        pages_done: pd as u32,
        result,
        error,
        meta_json,
        source_b64,
    }))
}

/// 已持久化的逐页转录（page_index 升序）——续跑跳过 VLM 的依据。
pub fn db_done_pages(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> cogmem_core::error::Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT page_index, text FROM vision_pages WHERE task_id = ?1 ORDER BY page_index",
    )?;
    let mut out = Vec::new();
    for row in stmt.query_map(rusqlite::params![task_id], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })? {
        out.push(row?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_and_progress() {
        let r = TaskRegistry::new();
        let id = r.create("ws", "a.pdf", 3);
        let t = r.get(&id).unwrap();
        assert_eq!(t.status, TaskStatus::Transcribing);
        assert_eq!((t.pages_done, t.pages_total), (0, 3));

        r.update_progress(&id, 2);
        assert_eq!(r.get(&id).unwrap().pages_done, 2);

        r.succeed(&id, serde_json::json!({"inserted": 3, "parsed_by": "vision-ocr"}));
        let t = r.get(&id).unwrap();
        assert_eq!(t.status, TaskStatus::Done);
        assert_eq!(t.result.as_ref().unwrap()["parsed_by"], "vision-ocr");
    }

    #[test]
    fn fail_carries_error() {
        let r = TaskRegistry::new();
        let id = r.create("ws", "a.pdf", 1);
        r.fail(&id, "boom".into());
        let t = r.get(&id).unwrap();
        assert_eq!(t.status, TaskStatus::Failed);
        assert_eq!(t.error.as_deref(), Some("boom"));
    }

    #[test]
    fn unknown_id_is_none() {
        let r = TaskRegistry::new();
        assert!(r.get("nope").is_none());
    }

    fn vconn() -> rusqlite::Connection {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(cogmem_core::store::db::MIGRATIONS).unwrap();
        c.execute_batch(cogmem_core::store::db::MIGRATIONS_VISION).unwrap();
        c
    }

    #[test]
    fn db_task_lifecycle_and_purge() {
        let c = vconn();
        db_create(&c, "t1", "ws", "a.pdf", 2, "{\"origin\":null}", "src", "t").unwrap();
        let row = db_load(&c, "t1").unwrap().unwrap();
        assert_eq!(row.status, TaskStatus::Transcribing);
        assert_eq!(row.pages_total, 2);
        assert_eq!(row.source_b64.as_deref(), Some("src"));

        db_page(&c, "t1", 0, "PAGE1", "t").unwrap();
        assert_eq!(db_done_pages(&c, "t1").unwrap(), vec![(0, "PAGE1".to_string())]);
        assert_eq!(db_load(&c, "t1").unwrap().unwrap().pages_done, 1);

        db_finish(
            &c,
            "t1",
            TaskStatus::Done,
            Some(&serde_json::json!({"parsed_by": "vision-ocr"})),
            None,
            "t",
        )
        .unwrap();
        let row = db_load(&c, "t1").unwrap().unwrap();
        assert_eq!(row.status, TaskStatus::Done);
        assert_eq!(row.result.as_ref().unwrap()["parsed_by"], "vision-ocr");
        assert!(row.source_b64.is_none(), "终态清源文档");
        assert!(db_done_pages(&c, "t1").unwrap().is_empty(), "终态清逐页文本");
        assert!(db_load(&c, "nope").unwrap().is_none());
    }

    #[test]
    fn attach_resume_single_runner() {
        let r = TaskRegistry::new();
        assert!(r.attach_resume("t1", "ws", "a.pdf", 2, 1));
        assert!(!r.attach_resume("t1", "ws", "a.pdf", 2, 1), "并发轮询不重复挂载");
        let t = r.get("t1").unwrap();
        assert_eq!((t.status, t.pages_done), (TaskStatus::Transcribing, 1));
    }

    #[test]
    fn json_face_shape() {
        let r = TaskRegistry::new();
        let id = r.create("ws", "a.pdf", 2);
        let v = r.get(&id).unwrap().to_json();
        assert_eq!(v["task_id"], id);
        assert_eq!(v["status"], "transcribing");
        assert_eq!(v["pages_total"], 2);
        assert_eq!(v["pages_done"], 0);
        assert!(v.get("result").is_none()); // skip_serializing_if None
    }
}