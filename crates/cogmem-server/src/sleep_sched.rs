//! 睡眠巩固自主周期入口（tick 循环与集成测试共用同一真相路径）。
//!
//! 门决策（SleepGate：前台让路/静默期/日预算）→ 写者 Actor consolidate →
//! 预算记账 → SSE `cognition.digest_ready`（每工作区一帧）。
//! C10 清零记档：此前自主周期完成只写 tracing，SSE 订阅者静默
//! （手动 `/v1/sleep/run` 才有帧）；自主与手动自此同口径发帧。

use std::sync::Arc;

use cogmem_core::memory::sleep_worker::{CycleReport, GateCheck};

use crate::events::CogEvent;
use crate::state::AppState;

/// 执行一次门允许的检查巩固周期；返回工作区报告集
/// （空集 = 门让路或执行失败）。每份报告发一帧 DigestReady。
pub async fn run_sleep_cycle(state: &Arc<AppState>) -> Vec<CycleReport> {
    match state.sleep_gate.check() {
        GateCheck::Allowed => {}
        other => {
            tracing::debug!(gate = ?other, "sleep yield: cycle skipped");
            return Vec::new();
        }
    }
    let engine = state.engine.clone();
    let gate = state.sleep_gate.clone();
    let reports = tokio::task::spawn_blocking(move || {
        let reports = engine.writer().consolidate(None)?;
        gate.record_cycle();
        Ok::<_, cogmem_core::error::CogMemError>(reports)
    })
    .await;
    match reports {
        Ok(Ok(reports)) => {
            for r in &reports {
                state.events.publish(CogEvent::DigestReady {
                    workspace_id: r.workspace_id.clone(),
                    crystals_created: r.crystals_created,
                    skills_promoted: r.skills_promoted.len(),
                });
            }
            let crystals: usize = reports.iter().map(|r| r.crystals_created).sum();
            let promoted: usize = reports.iter().map(|r| r.skills_promoted.len()).sum();
            tracing::info!(crystals, promoted, "sleep consolidation cycle done");
            reports
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "sleep consolidation failed");
            Vec::new()
        }
        Err(join) => {
            tracing::warn!(error = %join, "sleep worker task join failed");
            Vec::new()
        }
    }
}