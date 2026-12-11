//! cogmem 守护进程入口（SPEC §1.3.2、§4.1）。
//!
//! - 仅绑 `127.0.0.1`，动态端口写入 `~/.cogmem/runtime.json`（含 admin auth_token）；
//! - `daemon.pid` 供宿主发现与清理；
//! - ctrl-C / SIGTERM（Windows 经 ctrl-C 事件）触发优雅退出：停接新请求 →
//!   通知写者 Actor 中止 → checkpoint WAL → 删除 pid 文件。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result as AnResult};
use clap::Parser;
use cogmem_core::memory::sleep_worker::GateCheck;
use cogmem_core::store::db::{Engine, resolve_home};
use cogmem_server::routes;
use cogmem_server::state::{AppState, TokenSet};
use tokio_util::sync::CancellationToken;

#[derive(Parser, Debug)]
#[command(name = "cogmem", version, about = "CogMem 认知记忆底座守护进程")]
struct Args {
    /// 数据目录（默认 ~/.cogmem，可用 COGMEM_HOME 覆盖）
    #[arg(long)]
    home: Option<PathBuf>,

    /// 监听端口（默认 0 = 动态分配，写回 runtime.json）
    #[arg(long, default_value_t = 0)]
    port: u16,

    /// stdio MCP Server 模式（agent_standard 能力面；宿主桥接挂载，SPEC §4.2/§5.2）
    #[arg(long)]
    mcp: bool,
}

#[tokio::main]
async fn main() -> AnResult<()> {
    // 日志恒写 stderr：stdio MCP 模式下 stdout 是 JSON-RPC 协议通道，
    // 任何 stdout 日志都会污染帧流（守护进程模式由宿主重定向收集）。
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,cogmem=debug".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    // OTel 追踪导出（issue #9）：feature `otlp` + COGMEM_OTLP_ENDPOINT 双开关，
    // 未启用时为零成本 no-op
    let telemetry = cogmem_server::telemetry::init();

    let args = Args::parse();
    let home = match args.home {
        Some(h) => h,
        None => resolve_home().context("resolve cogmem home")?,
    };
    std::fs::create_dir_all(&home).context("create cogmem home")?;

    let engine = Engine::open(&home).context("open cogmem engine")?;
    let tokens = TokenSet::load_or_create(&home).context("load tokens")?;
    let state = Arc::new(AppState::new(engine, tokens));
    // 解析链看门狗（断连自愈；门控/放弃姿态见 parse_chain_watch 模块文档）
    cogmem_server::parse_chain_watch::spawn_watchdog((*state).clone());

    // MCP stdio 模式：不监听端口、不写 runtime.json，进程生命周期 = MCP 会话
    if args.mcp {
        cogmem_server::mcp::CogmemMcp::serve_stdio((*state).clone())
            .await
            .context("mcp stdio server")?;
        state.engine.writer().shutdown();
        if let Some(t) = telemetry {
            t.shutdown();
        }
        tracing::info!("cogmem mcp stopped");
        return Ok(());
    }

    let app = routes::router((*state).clone());

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port))
        .await
        .context("bind 127.0.0.1")?;
    let addr = listener.local_addr()?;

    write_runtime_json(&home, addr.port(), state.tokens.admin_token())?;
    write_pid(&home)?;
    tracing::info!(%addr, "cogmem listening");

    // 睡眠巩固 worker（SPEC §3.4）：CancellationToken 优雅退出；
    // 前台会话活跃（observe 心跳）或日预算耗尽时让路/熔断。
    let cancel = CancellationToken::new();
    spawn_sleep_worker(state.clone(), cancel.clone());
    // 蒸馏队列 worker（P4）：后台消费入队项；与睡眠 worker 同一让路门
    // （前台活跃保持排队，面板如实呈现，不与前台争写者）。
    spawn_distill_worker(state.clone(), cancel.clone());

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutdown signal received");
        })
        .await
        .context("server error")?;

    // 优雅退出：停巩固 worker → 停写者 Actor（checkpoint WAL 在 actor_loop 内）
    cancel.cancel();
    state.engine.writer().shutdown();
    remove_pid(&home);
    if let Some(t) = telemetry {
        t.shutdown(); // flush OTLP 批量队列
    }
    tracing::info!("cogmem stopped");
    Ok(())
}

/// 夜间巩固任务循环：每 60s 检查一次让路/预算门，允许时经写者 Actor
/// 执行一个巩固周期（结晶 + Skill Dry-run 晋升 + AI 晨报）。
fn spawn_sleep_worker(state: Arc<AppState>, cancel: CancellationToken) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await; // 消费 interval 的首个立即 tick：巩固不是启动任务
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    tracing::debug!("sleep worker cancelled");
                    break;
                }
                _ = ticker.tick() => {
                    match state.sleep_gate.check() {
                        GateCheck::Allowed => {}
                        GateCheck::ForegroundActive => {
                            tracing::debug!("sleep yield: foreground session active");
                            continue;
                        }
                        GateCheck::TooRecentActivity => {
                            tracing::debug!("sleep yield: recent foreground activity");
                            continue;
                        }
                        GateCheck::DailyBudgetExhausted => {
                            tracing::debug!("sleep yield: daily budget exhausted");
                            continue;
                        }
                    }
                    let engine = state.engine.clone();
                    let gate = state.sleep_gate.clone();
                    let res = tokio::task::spawn_blocking(move || {
                        let reports = engine.writer().consolidate(None)?;
                        gate.record_cycle();
                        Ok::<_, cogmem_core::error::CogMemError>(reports)
                    })
                    .await;
                    match res {
                        Ok(Ok(reports)) => {
                            let crystals: usize = reports.iter().map(|r| r.crystals_created).sum();
                            let promoted: usize = reports.iter().map(|r| r.skills_promoted.len()).sum();
                            tracing::info!(crystals, promoted, "sleep consolidation cycle done");
                        }
                        Ok(Err(e)) => tracing::warn!(error = %e, "sleep consolidation failed"),
                        Err(join) => tracing::warn!(error = %join, "sleep worker task join failed"),
                    }
                }
            }
        }
    });
}

/// 蒸馏队列 worker（P4）：每 3s 消费入队项（经写者 Actor 串行）。
/// 判定层双通道（issue #4 LLM Critic 蒸馏）：reflex 已配置 → 每项语义
/// 判定（高置信自动入库、低置信进裁决），显式单条/判定不可用 → 词表
/// 启发式回落（fail-soft，铁律 8）。让路语义与睡眠 worker 一致：前台
/// 会话活跃/静默期不足时队列保持 queued；日预算只约束睡眠巩固，不约束
/// 用户触发的蒸馏（核心函数内判定）。
fn spawn_distill_worker(state: Arc<AppState>, cancel: CancellationToken) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(3));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    tracing::debug!("distill worker cancelled");
                    break;
                }
                _ = ticker.tick() => {
                    // LLM 判定路径：每 tick 一项；让路口径与 process_queued 一致
                    if state.llm.is_some()
                        && !matches!(
                            state.sleep_gate.check(),
                            GateCheck::ForegroundActive | GateCheck::TooRecentActivity
                        )
                    {
                        let ws = state.default_workspace();
                        match cogmem_server::distill::llm_process_next(&state, &ws).await {
                            Ok(Some(v)) => {
                                tracing::info!(
                                    state = v["state"].as_str().unwrap_or("?"),
                                    created = v["created"].as_u64().unwrap_or(0),
                                    auto_accepted = v["auto_accepted"].as_u64().unwrap_or(0),
                                    skipped = v["skipped"].as_u64().unwrap_or(0),
                                    "distill llm item consumed",
                                );
                                continue;
                            }
                            Ok(None) => continue, // 队列空
                            Err(e) => {
                                tracing::warn!(error = %e, "llm distill unavailable; marker fallback this tick");
                            }
                        }
                    }
                    let engine = state.engine.clone();
                    let gate = state.sleep_gate.clone();
                    let ws = state.default_workspace();
                    let res = tokio::task::spawn_blocking(move || {
                        engine.writer().write_json(move |conn| {
                            let summary = cogmem_core::memory::distill_queue::process_queued(
                                conn,
                                &ws,
                                &gate,
                                cogmem_server::distill::PROCESS_BATCH,
                            )?;
                            serde_json::to_value(summary).map_err(Into::into)
                        })
                    })
                    .await;
                    match res {
                        Ok(Ok(v)) => {
                            let processed = v["processed"].as_u64().unwrap_or(0);
                            if processed > 0 {
                                tracing::info!(processed, "distill queue consumed");
                            }
                        }
                        Ok(Err(e)) => tracing::warn!(error = %e, "distill queue processing failed"),
                        Err(join) => tracing::warn!(error = %join, "distill worker task join failed"),
                    }
                }
            }
        }
    });
}

/// SPEC §1.3.2：`{ port, pid, auth_token, version, started_at }`。
fn write_runtime_json(home: &std::path::Path, port: u16, admin_token: &str) -> AnResult<()> {
    let doc = serde_json::json!({
        "port": port,
        "pid": std::process::id(),
        "auth_token": admin_token,
        "version": env!("CARGO_PKG_VERSION"),
        "started_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    });
    let path = home.join("runtime.json");
    std::fs::write(&path, serde_json::to_string_pretty(&doc)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn write_pid(home: &std::path::Path) -> AnResult<()> {
    std::fs::write(home.join("daemon.pid"), std::process::id().to_string())?;
    Ok(())
}

fn remove_pid(home: &std::path::Path) {
    let _ = std::fs::remove_file(home.join("daemon.pid"));
}