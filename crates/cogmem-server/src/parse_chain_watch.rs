//! daemon 侧解析链看门狗：周期探 wrapper 健康，断连时经 cogmem-parse-chain
//! [`ensure_up`](cogmem_parse_chain::ensure_up) 幂等重拉（与 CLI `parse-chain up`
//! 同源，不漂移）。
//!
//! 姿态（铁律 8：如实、不刷日志）：
//! - 门控：parser-service 已配置才动作；未配置空闲（5s 轮询配置）；
//! - 断连后尝试重拉（[`cogmem_parse_chain::ensure_up`] 幂等：健康服务跳过）；
//! - 连续 3 次失败 → 暂停尝试（`last_error` 如实；探测继续；wrapper 经手动
//!   CLI up 恢复后自动恢复尝试）；
//! - 状态（enabled/attempts/last_ok/last_error/fail_streak）经
//!   GET /v1/settings/parser-service/health 的 watchdog 块暴露。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;

use crate::state::AppState;

/// 看门狗状态（AppState 共享；health 端点读）。
#[derive(Debug, Clone, Default, Serialize)]
pub struct WatchState {
    /// 已配置（看门狗在动作）；未配置 = false
    pub enabled: bool,
    pub interval_secs: u64,
    pub attempts: u64,
    pub last_attempt_at: Option<String>,
    pub last_ok: Option<bool>,
    pub last_error: Option<String>,
    /// 连续重拉失败计数（≥3 暂停尝试；恢复/成功清零）
    pub fail_streak: u32,
}

pub fn lock(state: &AppState) -> std::sync::MutexGuard<'_, WatchState> {
    // 中毒恢复：看门狗态非真相源（真相 = 服务实际健康），毒锁不应瘫痪探测
    state.parse_chain_watch.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_watch(state: &AppState, f: impl FnOnce(&mut WatchState)) {
    f(&mut lock(state));
}

/// 看门狗任务（daemon 启动时 spawn；MCP stdio 模式同样受益——视觉摄取经 MCP
/// 工具也走解析链）。周期/门控/放弃姿态见模块文档。
pub fn spawn_watchdog(state: AppState) {
    tokio::spawn(async move {
        loop {
            let interval_secs: u64 = std::env::var("COGMEM_PARSE_CHAIN_WATCH_INTERVAL_SECS")
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .filter(|s| *s > 0)
                .unwrap_or(30);
            let Some(cfg) = crate::parser_service::ParserServiceConfig::load(state.engine.home())
            else {
                set_watch(&state, |s| s.enabled = false);
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let port = cogmem_parse_chain::base_url_port(&cfg.base_url)
                .unwrap_or_else(cogmem_parse_chain::filter_port);
            let (wup, _dup) = tokio::task::spawn_blocking(move || {
                cogmem_parse_chain::wrapper_health(port)
            })
            .await
            .unwrap_or((false, false));
            set_watch(&state, |s| {
                s.enabled = true;
                s.interval_secs = interval_secs;
            });
            if wup {
                set_watch(&state, |s| {
                    s.fail_streak = 0;
                    s.last_error = None;
                });
                tokio::time::sleep(Duration::from_secs(interval_secs)).await;
                continue;
            }
            // 断连：连续 3 次失败 → 暂停尝试（保留探测，手动恢复后自动续）
            if lock(&state).fail_streak >= 3 {
                set_watch(&state, |s| {
                    s.last_error = Some(
                        "连续重拉失败，暂停尝试（手动恢复或修复前置后自动恢复）".into(),
                    );
                });
                tracing::warn!("parse-chain watchdog: 连续失败 ≥3，暂停重拉尝试");
                tokio::time::sleep(Duration::from_secs(60)).await;
                continue;
            }
            set_watch(&state, |s| {
                s.attempts += 1;
                s.last_attempt_at = Some(cogmem_core::store::actor::now_rfc3339());
            });
            let home = state.engine.home().to_path_buf();
            let rep = tokio::task::spawn_blocking(move || {
                cogmem_parse_chain::ensure_up(&home, None, None, |msg| {
                    tracing::debug!(target: "parse_chain_watch", "{msg}");
                })
            })
            .await;
            let outcome: Result<cogmem_parse_chain::UpReport, String> = match rep {
                Ok(inner) => inner.map_err(|e| e.to_string()),
                Err(e) => Err(format!("task join failed: {e}")),
            };
            match outcome {
                Ok(r) if r.wrapper_up => {
                    tracing::info!("parse-chain watchdog: wrapper 已自愈");
                    set_watch(&state, |s| {
                        s.last_ok = Some(true);
                        s.last_error = None;
                        s.fail_streak = 0;
                    });
                }
                Ok(_) => {
                    tracing::warn!("parse-chain watchdog: 重拉完成但 wrapper 未健康");
                    set_watch(&state, |s| {
                        s.last_ok = Some(false);
                        s.last_error = Some("重拉完成但 wrapper 未健康".into());
                        s.fail_streak += 1;
                    });
                }
                Err(e) => {
                    tracing::warn!(error = %e, "parse-chain watchdog: 重拉失败");
                    set_watch(&state, |s| {
                        s.last_ok = Some(false);
                        s.last_error = Some(e);
                        s.fail_streak += 1;
                    });
                }
            }
            tokio::time::sleep(Duration::from_secs(interval_secs)).await;
        }
    });
}