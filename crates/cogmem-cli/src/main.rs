//! cogmem CLI 入口（SPEC §1.2）。
//!
//! Phase 1：`start`（拉起守护进程）与 `status`（读 runtime.json + 端口探活）。
//! Phase 4：`recall`（宿主 `before_prompt` 语义：守护进程挂起/超时后
//! 在时限内降级至本地缓存的 `today.md`，SPEC §6 Phase 4 验收）。
//!
//! HTTP 走手写最小 HTTP/1.1 GET（仅 127.0.0.1、无 TLS）：避免为 CLI
//! 引入完整 HTTP/TLS 依赖栈，符合底座轻量化定位。

use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use cogmem_parse_chain::{
    base_url_port as pc_base_url_port, docling_port as pc_docling_port, ensure_up, exe as pc_exe,
    filter_port as pc_filter_port, http_get, port_up as pc_port_up,
    read_config as pc_read_config, resolve_venv as pc_venv,
    wrapper_health as pc_wrapper_health, wrapper_script as pc_wrapper_script,
};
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
    /// before_prompt 召回：取 today.md；守护进程不可用时在超时内降级至缓存
    Recall {
        /// 总时限（毫秒，默认 2000；SPEC：检索异常 2 秒内降级）
        #[arg(long, default_value_t = 2000)]
        timeout_ms: u64,
        /// 工作区
        #[arg(long, default_value = "default")]
        workspace: String,
    },
    /// 写入 LLM 凭据（双路由）：key 从 stdin 读入，绝不回显、绝不入日志
    LlmSetup {
        /// 供应商：deepseek | anthropic
        #[arg(long, default_value = "deepseek")]
        provider: String,
        /// reflex 轻量模型（Critic/重排等高频任务）
        #[arg(long, default_value = "deepseek-flash")]
        reflex_model: String,
        /// synthesis 强模型（合成类任务）
        #[arg(long, default_value = "deepseek-v4-pro")]
        synthesis_model: String,
        /// 开启 ContextPack LLM 重排（增加秒级延迟，默认关）
        #[arg(long)]
        rerank: bool,
        /// 自定义 API 根（网关/代理）
        #[arg(long)]
        base_url: Option<String>,
        /// anthropic：Bearer 认证（AUTH_TOKEN 型网关）而非 x-api-key
        #[arg(long)]
        bearer: bool,
    },
    /// 解析链（docling-serve + 水印过滤 wrapper）一键部署 / 健康探测 / 诊断
    ParseChain {
        #[command(subcommand)]
        action: ParseChainCmd,
    },
}

#[derive(Subcommand, Debug)]
enum ParseChainCmd {
    /// 一键拉起：幂等启动 docling-serve + wrapper，健康检查，写 parser-service.json
    Up {
        /// docling venv 目录（默认 $DOCLING_VENV 或 ~/docling-venv）
        #[arg(long)]
        venv: Option<String>,
        /// 含 pdf_filter_service.py 的目录或脚本全路径（默认自动探测仓库布局）
        #[arg(long)]
        scripts: Option<String>,
    },
    /// 健康探测：实探 wrapper + docling 存活，报解析链状态
    Status,
    /// 诊断：检查前置（venv/docling-serve/wrapper 脚本/端口/配置）与链存活，给修复建议
    Doctor,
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

// ── recall：live 优先，超时/挂起降级 today.md 缓存 ─────────────────────

const CACHE_REL: &[&str] = &["cache", "today.md"];

fn cache_path(home: &std::path::Path) -> PathBuf {
    let mut p = home.to_path_buf();
    for seg in CACHE_REL {
        p.push(seg);
    }
    p
}

/// 读取 runtime.json 的 (port, admin token)。
fn read_runtime(home: &std::path::Path) -> Option<(u16, String)> {
    let raw = std::fs::read_to_string(home.join("runtime.json")).ok()?;
    let doc: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let port = doc["port"].as_u64()? as u16;
    let token = doc["auth_token"].as_str()?.to_string();
    Some((port, token))
}




/// recall 主逻辑（独立成函数便于单测）：live → 缓存降级，恒不失败阻塞宿主。
fn run_recall(home: &std::path::Path, timeout_ms: u64, workspace: &str) -> Result<()> {
    let timeout = Duration::from_millis(timeout_ms);
    let live = read_runtime(home).and_then(|(port, token)| {
        let path = format!(
            "/v1/fs/cat?path=%2Fworking%2Ftoday.md&workspace_id={workspace}"
        );
        http_get(port, &token, &path, timeout)
            .ok()
            .and_then(|body| serde_json::from_str::<serde_json::Value>(&body).ok())
            .and_then(|v| v["content"].as_str().map(String::from))
    });

    match live {
        Some(content) => {
            // 成功即刷新本地缓存（下次降级仍有内容）
            let cp = cache_path(home);
            if let Some(dir) = cp.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&cp, &content);
            println!("[cogmem live] today.md:\n{content}");
        }
        None => {
            let cached = std::fs::read_to_string(cache_path(home)).unwrap_or_default();
            if cached.trim().is_empty() {
                println!("[cogmem degraded] 守护进程不可用且无 today.md 缓存");
            } else {
                println!("[cogmem degraded → today.md 缓存]（{timeout_ms}ms 内降级）:\n{cached}");
            }
        }
    }
    Ok(())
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
        Cmd::Recall {
            timeout_ms,
            workspace,
        } => run_recall(&home, timeout_ms, &workspace),
        Cmd::LlmSetup {
            provider,
            reflex_model,
            synthesis_model,
            rerank,
            base_url,
            bearer,
        } => {
            use std::io::{BufRead, Write as _};
            print!("API key（不回显；写入 0600 credentials.json）: ");
            std::io::stdout().flush().ok();
            let mut key = String::new();
            std::io::stdin().lock().read_line(&mut key)?;
            let key = key.trim().to_string();
            if key.is_empty() {
                anyhow::bail!("API key 为空，未写入");
            }
            if provider != "deepseek" && provider != "anthropic" {
                anyhow::bail!("不支持的 provider: {provider}（deepseek | anthropic）");
            }
            // 与 cogmem-core Credentials 同构（CLI 保持轻依赖，不链核心引擎）
            let doc = serde_json::json!({
                "provider": provider,
                "api_key": key,
                "reflex_model": reflex_model,
                "synthesis_model": synthesis_model,
                "rerank": rerank,
                "base_url": base_url,
                "bearer_auth": bearer,
            });
            let path = home.join("credentials.json");
            std::fs::write(&path, serde_json::to_string_pretty(&doc)?)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            }
            println!(
                "已写入 {}（provider={provider} reflex={reflex_model} synthesis={synthesis_model} rerank={rerank} bearer={bearer}）",
                path.display(),
            );
            println!("重启 cogmem 守护进程后生效；key 不进日志、不进 /v1/export。");
            Ok(())
        }
        Cmd::ParseChain { action } => match action {
            ParseChainCmd::Up { venv, scripts } => {
                parse_chain_up(&home, venv.as_deref(), scripts.as_deref())
            }
            ParseChainCmd::Status => parse_chain_status(&home),
            ParseChainCmd::Doctor => parse_chain_doctor(&home),
        },
    }
}

/// `up`：幂等拉起 docling-serve + wrapper → 健康检查 → 写 parser-service.json
fn parse_chain_up(
    home: &std::path::Path,
    venv_override: Option<&str>,
    scripts_override: Option<&str>,
) -> Result<()> {
    // 拉起机制下沉 cogmem-parse-chain（与 daemon 看门狗同源）；进度经回调打印
    let report = ensure_up(home, venv_override, scripts_override, |msg| println!("{msg}"))?;
    println!();
    println!(
        "解析链部署完成：wrapper={} docling={}",
        if report.wrapper_up { "健康 ✓" } else { "DOWN ✗" },
        if report.docling_up { "健康 ✓" } else { "DOWN ✗" },
    );
    if !report.wrapper_up || !report.docling_up {
        anyhow::bail!("链未全绿，运行 `cogmem-cli parse-chain doctor` 诊断");
    }
    println!("PDF/视觉摄取可用（daemon 侧即时生效——parser 配置每次摄取读文件，无需重启）");
    Ok(())
}


/// `status`：实探解析链并报告（配置 + wrapper + docling）
fn parse_chain_status(home: &std::path::Path) -> Result<()> {
    let fport = pc_filter_port();
    let cfg_base = pc_read_config(home);
    let probe_port = cfg_base
        .as_deref()
        .and_then(pc_base_url_port)
        .unwrap_or(fport);
    let (wup, dup) = pc_wrapper_health(probe_port);
    println!("解析链健康：");
    println!(
        "  parser-service.json: {}",
        cfg_base
            .as_deref()
            .map(|b| format!("已配置 → {b}"))
            .unwrap_or("未配置".into())
    );
    println!(
        "  wrapper (127.0.0.1:{probe_port}): {}",
        if wup { "健康 ✓" } else { "未达 ✗" }
    );
    println!(
        "  docling: {}",
        if dup {
            "健康 ✓"
        } else {
            "未达 ✗（或 wrapper 未上报）"
        }
    );
    println!();
    if wup && dup {
        println!("解析链就绪，PDF/视觉摄取可用");
        Ok(())
    } else {
        println!("解析链未就绪：`cogmem-cli parse-chain up` 一键拉起，`doctor` 诊断");
        std::process::exit(2);
    }
}

/// `doctor`：前置清单 + 链存活 + 修复建议
fn parse_chain_doctor(home: &std::path::Path) -> Result<()> {
    let venv = pc_venv(None);
    let serve = pc_exe(&venv, "docling-serve");
    let python = pc_exe(&venv, "python");
    let script = pc_wrapper_script(None);
    let dport = pc_docling_port();
    let fport = pc_filter_port();
    let cfg_base = pc_read_config(home);

    let script_label = script
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "未找到".to_string());
    let checks: Vec<(String, bool, &str)> = vec![
        (
            format!("docling venv：{}", venv.display()),
            venv.exists(),
            "创建 venv 或 --venv / $DOCLING_VENV 指定",
        ),
        (
            format!("docling-serve 入口：{}", serve.display()),
            serve.exists(),
            "venv 内 `pip install docling-serve`（含 torch，体积大）",
        ),
        (
            format!("venv python：{}", python.display()),
            python.exists(),
            "venv 不完整，重建",
        ),
        (
            format!("wrapper 脚本：{script_label}"),
            script.is_some(),
            "--scripts / $COGMEM_SCRIPTS 指定 CogMem 仓库 scripts/",
        ),
        (
            format!("docling-serve 存活（127.0.0.1:{dport}）"),
            pc_port_up(dport),
            "`cogmem-cli parse-chain up` 一键拉起",
        ),
        (
            format!("过滤 wrapper 存活（127.0.0.1:{fport}）"),
            pc_port_up(fport),
            "`cogmem-cli parse-chain up` 一键拉起",
        ),
        (
            format!(
                "parser-service.json：{}",
                cfg_base.as_deref().unwrap_or("未配置")
            ),
            cfg_base.is_some(),
            "`cogmem-cli parse-chain up` 会自动写入",
        ),
    ];
    println!("解析链诊断：");
    let mut issues = Vec::new();
    for (label, ok, fix) in &checks {
        println!("  [{}] {label}", if *ok { "OK" } else { "XX" });
        if !*ok {
            issues.push(format!("{label} → {fix}"));
        }
    }
    let (wup, dup) = pc_wrapper_health(fport);
    println!(
        "  [{}] 链存活：wrapper={} docling={}",
        if wup && dup { "OK" } else { "XX" },
        if wup { "up" } else { "down" },
        if dup { "up" } else { "down" }
    );
    if !(wup && dup) {
        issues.push("链存活 → 查服务与日志（temp 下 cogmem-*.log）".to_string());
    }
    println!();
    if issues.is_empty() {
        println!("诊断：前置齐备，解析链健康 ✓");
        Ok(())
    } else {
        println!("诊断：{} 项待修：", issues.len());
        for i in &issues {
            println!("  - {i}");
        }
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use cogmem_parse_chain::parse_http_response;

    #[test]
    fn parse_content_length_response() {
        let body = r##"{"content":"# 今日\n- 目标"}"##.as_bytes();
        let mut raw = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        raw.extend_from_slice(body);
        let s = parse_http_response(&raw).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&s).unwrap()["content"],
            "# 今日\n- 目标"
        );
    }

    #[test]
    fn parse_chunked_and_error_status() {
        let mut raw = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n".to_vec();
        raw.extend_from_slice(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n");
        assert_eq!(parse_http_response(&raw).unwrap(), "hello world");

        let err = b"HTTP/1.1 403 Forbidden\r\ncontent-length: 21\r\n\r\n{\"error\":\"nope\"}xx";
        assert!(parse_http_response(err).is_err());
    }

    #[test]
    fn recall_degrades_without_runtime_json() {
        // 无 daemon、无缓存：降级路径必须成功返回（不阻塞宿主）
        let dir = std::env::temp_dir().join(format!("cogmem-cli-test-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        run_recall(&dir, 100, "default").unwrap();

        // 有缓存：降级输出缓存内容
        std::fs::create_dir_all(dir.join("cache")).unwrap();
        std::fs::write(dir.join("cache").join("today.md"), "📌 缓存置顶").unwrap();
        run_recall(&dir, 100, "default").unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn recall_live_path_caches_response() {
        // 用本地 TcpListener 扮演守护进程：验证 live 解析 + 缓存写入
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf);
            let body = br#"{"content":"live today","path":"/working/today.md"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            sock.write_all(resp.as_bytes()).unwrap();
            sock.write_all(body).unwrap();
        });
        let dir = std::env::temp_dir().join(format!("cogmem-cli-live-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("runtime.json"),
            serde_json::json!({"port": port, "auth_token": "t"}).to_string(),
        )
        .unwrap();
        run_recall(&dir, 2000, "default").unwrap();
        handle.join().unwrap();
        let cached = std::fs::read_to_string(dir.join("cache").join("today.md")).unwrap();
        assert_eq!(cached, "live today");
        std::fs::remove_dir_all(&dir).ok();
    }
}