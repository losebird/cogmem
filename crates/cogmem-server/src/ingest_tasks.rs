//! 摄取任务注册表（视觉 OCR 异步任务模型，2026-12-11）。
//!
//! 位姿：视觉 OCR 的逐页 VLM 转录是分钟级后台工作；`POST /v1/ingest/document`
//! 对薄文本层 PDF 立即返回任务回执（202 + task_id），客户端轮询
//! `GET /v1/ingest/tasks/{id}` 取进度/结果。本注册表只承载**内存态**任务
//! （进度 + 最终结果）；最终落库仍经写者 Actor（铁律不变）。
//!
//! v1 边界（如实记录）：内存态，daemon 重启即丢——在途任务不可恢复、需用户
//! 重导；断点续跑 / 持久任务表 / 重启存活延到 v2。终态任务按 TTL 驱逐，
//! 防注册表无界增长（驱逐只在 create 时发生，轮询热路径不加锁清理）。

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

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, IngestTask>> {
        // 中毒恢复：任务态非真相源（落库经写者 Actor），毒锁不应令轮询/摄取瘫痪
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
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