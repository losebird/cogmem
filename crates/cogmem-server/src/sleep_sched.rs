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
            // E5（2026-12-14 用户拍板）：LLM 综合后 pass——配了 LLM 时把录像
            // 摘要成带意图的真步骤覆写技能正文；未配置/调用失败保留确定性
            // markdown 兜底（fail-soft）。候选先收集再逐个 await，读连接不
            // 跨 await 点。
            if let Some(router) = state.llm.clone() {
                let cands: Vec<(String, String)> = reports
                    .iter()
                    .flat_map(|r| {
                        r.synth_candidates
                            .iter()
                            .map(|s| (r.workspace_id.clone(), s.clone()))
                            .collect::<Vec<_>>()
                    })
                    .collect();
                for (ws, skill_id) in cands {
                    let fetched: Option<(String, String)> = {
                        let conn = match state.engine.read_conn() {
                            Ok(c) => c,
                            Err(_) => continue,
                        };
                        conn.query_row(
                            "SELECT tool_chain_sig, substr(steps_json, 1, 4000)
                               FROM procedural_skills
                              WHERE id = ?1 AND workspace_id = ?2",
                            rusqlite::params![skill_id, ws],
                            |r| {
                                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                            },
                        )
                        .ok()
                    };
                    let Some((sig, steps)) = fetched else { continue };
                    match cogmem_core::cognition::llm::synth_skill(&router, &sig, &steps).await {
                        Ok(synth) => {
                            let md = format!(
                                "# 工具链 {}\n\n{}\n\n---\n\n确定性口径：dry-run 结构校验；逐步录像见 steps_json。\n",
                                sig, synth
                            );
                            let engine = state.engine.clone();
                            let sid = skill_id.clone();
                            let ws2 = ws.clone();
                            let _ = engine.writer().write_json(move |conn| {
                                cogmem_core::store::skills::apply_synthesis(
                                    conn, &ws2, &sid, &md,
                                )?;
                                Ok(serde_json::json!({ "skill_id": sid }))
                            });
                            tracing::info!(skill = %skill_id, "skill markdown synthesized");
                        }
                        Err(e) => {
                            tracing::debug!(error = %e, "skill synthesis skipped (fail-soft)")
                        }
                    }
                }
            }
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