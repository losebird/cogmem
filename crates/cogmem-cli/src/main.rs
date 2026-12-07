//! cogmem CLI 入口（SPEC §1.2）。
//!
//! Phase 1：`start`（拉起守护进程）与 `status`（读 runtime.json + 端口探活）。
//! Phase 2+：search / fs / ontology / redact / rebuild / export 子命令。

use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(name = "cogmem-cli", version, about = "CogMem 命令行工具")]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,

    /// 数据目录（默认 ~/.cogmem）
    #[arg(long, global = true)]
    home: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// 启动 cogmem 守护进程（后台）
    Start {
        /// 前台运行（不后台化）
        #[arg(long)]
        foreground: bool,
    },
    /// 查看守护进程状态（runtime.json + 端口探活）
    Status,
}

fn resolve_home(override_home: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(h) = override_home {
        return Ok(h);
    }
    if let Ok(h) = std::env::var("COGMEM_HOME") {
        if !h.is_empty() {
            return Ok(PathBuf::from(h));
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .context("cannot resolve home directory; set COGMEM_HOME")?;
    Ok(home.join(".cogmem"))
}

fn main() -> Result<()> {
    let args = Args::parse();
    let home = resolve_home(args.home)?;

    match args.cmd {
        Cmd::Start { foreground } => {
            // 同目录下的 cogmem 守护进程二进制
            let exe = std::env::current_exe()?;
            let server = exe
                .parent()
                .map(|p| p.join(if cfg!(windows) { "cogmem.exe" } else { "cogmem" }))
                .context("locate cogmem server binary")?;
            if !server.exists() {
                anyhow::bail!("server binary not found at {}", server.display());
            }
            if foreground {
                let status = std::process::Command::new(&server).status()?;
                std::process::exit(status.code().unwrap_or(1));
            }
            let child = std::process::Command::new(&server)
                .spawn()
                .context("spawn cogmem server")?;
            println!("cogmem started (pid {})", child.id());
            Ok(())
        }
        Cmd::Status => {
            let rt_path = home.join("runtime.json");
            if !rt_path.exists() {
                println!("cogmem 未运行（{} 不存在）", rt_path.display());
                std::process::exit(1);
            }
            let raw = std::fs::read_to_string(&rt_path)?;
            let doc: serde_json::Value = serde_json::from_str(&raw)?;
            let port = doc["port"].as_u64().unwrap_or(0);
            let alive = port > 0
                && TcpStream::connect_timeout(
                    &("127.0.0.1", port as u16)
                        .to_socket_addrs()?
                        .next()
                        .context("resolve loopback")?,
                    Duration::from_millis(500),
                )
                .is_ok();
            let mut out = doc.clone();
            if let Some(obj) = out.as_object_mut() {
                // 不泄露 token
                obj.insert("auth_token".into(), serde_json::Value::String("[redacted]".into()));
                obj.insert("port_alive".into(), serde_json::json!(alive));
            }
            println!("{}", serde_json::to_string_pretty(&out)?);
            if !alive {
                std::process::exit(2);
            }
            Ok(())
        }
    }
}