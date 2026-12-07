//! cogmem 守护进程入口（SPEC §1.3.2、§4.1）。
//!
//! - 仅绑 `127.0.0.1`，动态端口写入 `~/.cogmem/runtime.json`（含 admin auth_token）；
//! - `daemon.pid` 供宿主发现与清理；
//! - ctrl-C / SIGTERM（Windows 经 ctrl-C 事件）触发优雅退出：停接新请求 →
//!   通知写者 Actor 中止 → checkpoint WAL → 删除 pid 文件。

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result as AnResult};
use clap::Parser;
use cogmem_core::store::db::{Engine, resolve_home};
use cogmem_server::routes;
use cogmem_server::state::{AppState, TokenSet};

#[derive(Parser, Debug)]
#[command(name = "cogmem", version, about = "CogMem 认知记忆底座守护进程")]
struct Args {
    /// 数据目录（默认 ~/.cogmem，可用 COGMEM_HOME 覆盖）
    #[arg(long)]
    home: Option<PathBuf>,

    /// 监听端口（默认 0 = 动态分配，写回 runtime.json）
    #[arg(long, default_value_t = 0)]
    port: u16,
}

#[tokio::main]
async fn main() -> AnResult<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,cogmem=debug".into()),
        )
        .init();

    let args = Args::parse();
    let home = match args.home {
        Some(h) => h,
        None => resolve_home().context("resolve cogmem home")?,
    };
    std::fs::create_dir_all(&home).context("create cogmem home")?;

    let engine = Engine::open(&home).context("open cogmem engine")?;
    let tokens = TokenSet::load_or_create(&home).context("load tokens")?;
    let state = Arc::new(AppState::new(engine, tokens));

    let app = routes::router((*state).clone());

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port))
        .await
        .context("bind 127.0.0.1")?;
    let addr = listener.local_addr()?;

    write_runtime_json(&home, addr.port(), state.tokens.admin_token())?;
    write_pid(&home)?;
    tracing::info!(%addr, "cogmem listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutdown signal received");
        })
        .await
        .context("server error")?;

    // 优雅退出：停写者 Actor（checkpoint WAL 在 actor_loop 内）
    state.engine.writer().shutdown();
    remove_pid(&home);
    tracing::info!("cogmem stopped");
    Ok(())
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