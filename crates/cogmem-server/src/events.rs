//! 进程内事件总线（SPEC §4.2 SSE：`cognition.mode`、`cognition.intervention`、
//! `cognition.digest_ready`、`skill.invalidated`、`projection.rebuild_progress`）。
//!
//! - 环形缓冲（默认 1024 条）支持 `since` 游标回放（宿主断线重连）；
//! - `tokio::sync::broadcast` 扇出实时订阅；
//! - 事件按 `(workspace_id, caller_id)` 过滤在订阅端做（总线只存不筛）。
//!
//! 发布点在路由结果处（precheck/resolve/rebuild/consolidate 完成后），
//! 事件反映**已发生的裁决结果**；总线故障绝不影响主链路（publish 尽力而为）。

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use tokio::sync::broadcast;

/// 事件负载（JSON 序列化后进 SSE `data:` 帧）。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum CogEvent {
    /// precheck 裁决模式变化（advisory | blocked | breakdown）
    CognitionMode {
        workspace_id: String,
        caller_id: String,
        session_id: String,
        mode: String,
        confidence: f64,
    },
    /// Impasse 创建/解决
    Intervention {
        workspace_id: String,
        caller_id: String,
        session_id: String,
        intervention_id: String,
        action: String, // "created" | "resolved"
    },
    /// 睡眠巩固完成（批审/晨报就绪）
    DigestReady {
        workspace_id: String,
        crystals_created: usize,
        skills_promoted: usize,
    },
    /// 本体同步导致技能依赖可能失效（由 sync 结果驱动）
    SkillInvalidated {
        workspace_id: String,
        system_id: String,
    },
    /// 投影重建完成
    RebuildProgress {
        workspace_id: String,
        semantic_indexed: i64,
        traces_indexed: i64,
        done: bool,
    },
}

impl CogEvent {
    /// 过滤键：workspace 恒有；caller 仅认知类事件有（全局事件放行）。
    pub fn filter_keys(&self) -> (&str, Option<&str>) {
        match self {
            CogEvent::CognitionMode { workspace_id, caller_id, .. } => (workspace_id, Some(caller_id.as_str())),
            CogEvent::Intervention { workspace_id, caller_id, .. } => (workspace_id, Some(caller_id.as_str())),
            CogEvent::DigestReady { workspace_id, .. } => (workspace_id, None),
            CogEvent::SkillInvalidated { workspace_id, .. } => (workspace_id, None),
            CogEvent::RebuildProgress { workspace_id, .. } => (workspace_id, None),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SeededEvent {
    pub cursor: u64,
    /// 展平：JSON 面为 {cursor, event, ...负载}（event 为内部标签）
    #[serde(flatten)]
    pub event: CogEvent,
}

/// 事件总线句柄（AppState 共享；Clone 廉价——内部 Arc）。
#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<SeededEvent>,
    inner: std::sync::Arc<Inner>,
}

struct Inner {
    log: Mutex<VecDeque<SeededEvent>>,
    seq: AtomicU64,
    cap: usize,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl EventBus {
    pub fn new(cap: usize) -> Self {
        let (tx, _) = broadcast::channel(cap.max(64));
        Self {
            tx,
            inner: std::sync::Arc::new(Inner {
                log: Mutex::new(VecDeque::new()),
                seq: AtomicU64::new(0),
                cap,
            }),
        }
    }

    /// 发布事件（尽力而为：无订阅者/缓冲满都不报错）。
    pub fn publish(&self, event: CogEvent) -> u64 {
        let cursor = self.inner.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let seeded = SeededEvent { cursor, event };
        {
            let mut log = self.inner.log.lock().unwrap_or_else(|e| e.into_inner());
            log.push_back(seeded.clone());
            while log.len() > self.inner.cap {
                log.pop_front();
            }
        }
        let _ = self.tx.send(seeded); // 无订阅者 → RecvError，忽略
        cursor
    }

    /// `since`（不含）之后的回放；cursor 越过缓冲头部时返回全量可用。
    pub fn buffer_since(&self, since: u64) -> Vec<SeededEvent> {
        let log = self.inner.log.lock().unwrap_or_else(|e| e.into_inner());
        log.iter().filter(|e| e.cursor > since).cloned().collect()
    }

    /// 最新游标（轮询端点用）。
    pub fn latest_cursor(&self) -> u64 {
        self.inner.seq.load(Ordering::Relaxed)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SeededEvent> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_and_fanout() {
        let bus = EventBus::new(4);
        let mut rx = bus.subscribe();
        let c1 = bus.publish(CogEvent::CognitionMode {
            workspace_id: "ws".into(),
            caller_id: "c".into(),
            session_id: "s".into(),
            mode: "breakdown".into(),
            confidence: 0.4,
        });
        let c2 = bus.publish(CogEvent::DigestReady {
            workspace_id: "ws".into(),
            crystals_created: 1,
            skills_promoted: 0,
        });
        assert_eq!((c1, c2), (1, 2));

        // since 回放
        let all = bus.buffer_since(0);
        assert_eq!(all.len(), 2);
        let after1 = bus.buffer_since(1);
        assert_eq!(after1.len(), 1);
        assert_eq!(after1[0].cursor, 2);

        // 实时扇出
        let got = rx.try_recv().unwrap();
        assert_eq!(got.cursor, 1);

        // 环形上限：cap=4，再发 4 条 → 缓冲只留最新 4 条
        for _ in 0..4 {
            bus.publish(CogEvent::DigestReady {
                workspace_id: "ws".into(),
                crystals_created: 0,
                skills_promoted: 0,
            });
        }
        let tail = bus.buffer_since(0);
        assert_eq!(tail.len(), 4);
        assert_eq!(tail[0].cursor, bus.latest_cursor() - 3);
    }
}