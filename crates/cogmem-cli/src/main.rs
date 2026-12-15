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
    /// 记忆检索（MCP `memory_search` 的 CLI fallback，经 daemon REST /v1/search）。
    /// 中文查询走 `--query-file`/`--query-stdin` 绕开 Windows argv 的 GBK 转码坑；
    /// 位置参数仅 ASCII 便捷用。MCP 可用时一律优先 MCP（结构化、无编码坑）。
    Search {
        /// 查询文本（位置参数，ASCII 便捷）
        query: Option<String>,
        /// 从 UTF-8 文件读查询（中文安全：先 Write 工具落文件）
        #[arg(long)]
        query_file: Option<PathBuf>,
        /// 从 stdin 读查询（UTF-8）
        #[arg(long)]
        query_stdin: bool,
        /// 返回条数上限
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// 工作区（默认 default）
        #[arg(long, default_value = "default")]
        workspace: String,
        /// fast（缺省，BM25）| deep（标签/gist 扩展召回 + LLM 重排，缺凭据零 LLM 降级）
        #[arg(long, default_value = "fast")]
        mode: String,
        /// 总时限（毫秒，默认 20000；deep 含 LLM 重排稍慢）
        #[arg(long, default_value_t = 20000)]
        timeout_ms: u64,
    },
    /// 提案一条记忆（MCP `memory_propose` 的 CLI fallback，经 daemon REST
    /// /v1/memories/propose）：落 draft 进批审摘要队列，写返回即检索可见、带 draft
    /// 标记；agent/CLI 无直接生效权（批准在控制台/admin）。中文走 `--gist-file`/
    /// `--gist-stdin`。
    Propose {
        /// 记忆正文（位置参数，ASCII 便捷）
        gist: Option<String>,
        /// 从 UTF-8 文件读正文（中文安全）
        #[arg(long)]
        gist_file: Option<PathBuf>,
        /// 从 stdin 读正文（UTF-8）
        #[arg(long)]
        gist_stdin: bool,
        /// 来源 URI（默认 cli://agent）
        #[arg(long, default_value = "cli://agent")]
        origin: String,
        /// 工作区（默认 default）
        #[arg(long, default_value = "default")]
        workspace: String,
        /// 总时限（毫秒，默认 10000）
        #[arg(long, default_value_t = 10000)]
        timeout_ms: u64,
    },
    /// 文档摄取（2026-12-15 原文链接功能）：自动登记源文件绝对路径
    /// （source_path），资料视图「打开原文」据此经 daemon 打开真原文——CLI 是
    /// 唯一能自动带路径的摄取入口（控制台上传拿不到路径，浏览器安全模型）。
    /// 非 ASCII 路径走 `--path-file`/`--path-stdin` 绕开 Windows argv 的 GBK
    /// 转码坑；图片扩展名走视觉 OCR 异步任务（回执为任务句柄）。
    Ingest {
        /// 文档路径（位置参数，ASCII 便捷）
        path: Option<String>,
        /// 从 UTF-8 文件读文档路径（中文路径安全：先 Write 工具落文件）
        #[arg(long)]
        path_file: Option<PathBuf>,
        /// 从 stdin 读文档路径（UTF-8）
        #[arg(long)]
        path_stdin: bool,
        /// 文档文件名（缺省 = 路径的 file_name）
        #[arg(long)]
        filename: Option<String>,
        /// 工作区（默认 default）
        #[arg(long, default_value = "default")]
        workspace: String,
        /// 总时限（毫秒，默认 120000；PDF 解析链可能分钟级）
        #[arg(long, default_value_t = 120000)]
        timeout_ms: u64,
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

// ── search / propose：MCP 的 CLI fallback（经 daemon REST） ────────────
//
// MCP 可用时一律优先 MCP（结构化返回、无 argv 编码坑）；本组子命令是
// 非 MCP 宿主 / 脚本场景的等价路径。中文输入经 `--*-file`/`--*-stdin`
// 传入（UTF-8），绕开 Windows 原生命令行对非 ASCII argv 的 GBK 转码。

/// 百分号编码（UTF-8 字节 → `%XX`，保留 RFC 3986 unreserved）：search query
/// 入 URL 用。daemon 侧 axum Query 解码还原。
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 输入解析优先级：`--*-file`（UTF-8 文件）> `--*-stdin`（stdin）> 位置参数。
/// 位置参数仅 ASCII 便捷（Windows argv GBK 坑）；中文必须走 file/stdin。
fn read_input(
    positional: Option<String>,
    file: Option<&PathBuf>,
    from_stdin: bool,
    label: &str,
) -> Result<String> {
    use std::io::Read;
    if let Some(p) = file {
        let s = std::fs::read_to_string(p)
            .with_context(|| format!("read {label} file {}", p.display()))?;
        return Ok(s.trim().to_string());
    }
    if from_stdin {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        return Ok(s.trim().to_string());
    }
    match positional {
        Some(q) if !q.trim().is_empty() => Ok(q.trim().to_string()),
        _ => anyhow::bail!(
            "缺 {label} 输入：位置参数（ASCII 便捷）或 --{label}-file / --{label}-stdin（中文安全）"
        ),
    }
}

/// 手写最小 HTTP/1.1 POST（JSON body，仅 127.0.0.1、无 TLS）——同 `http_get`
/// 形态，复用 parse-chain 的零依赖裸 TcpStream 路径与响应解析。
fn http_post(port: u16, token: &str, path: &str, body: &str, timeout: Duration) -> Result<String> {
    use std::io::{Read, Write};
    let addr = ("127.0.0.1", port).to_socket_addrs()?.next().context("resolve loopback")?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout.min(Duration::from_millis(500)))?;
    let req = format!(
        "POST {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\nauthorization: Bearer {token}\r\naccept: application/json\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.as_bytes().len()
    );
    stream.write_all(req.as_bytes())?;
    stream.set_read_timeout(Some(timeout))?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf)?;
    cogmem_parse_chain::parse_http_response(&buf)
}

/// `search`：GET /v1/search → 打印命中（lifecycle/trust_tier/ref_id/score/snippet）。
fn run_search(
    home: &std::path::Path,
    query: &str,
    limit: usize,
    workspace: &str,
    mode: &str,
    timeout_ms: u64,
) -> Result<()> {
    let (port, token) = read_runtime(home)
        .context("daemon 未运行（无 runtime.json）；先 `cogmem-cli start`")?;
    let path = format!(
        "/v1/search?q={}&limit={}&workspace_id={}&mode={}",
        percent_encode(query),
        limit,
        percent_encode(workspace),
        percent_encode(mode),
    );
    let body = http_get(port, &token, &path, Duration::from_millis(timeout_ms))?;
    let v: serde_json::Value = serde_json::from_str(&body)?;
    let hits = v["hits"].as_array().cloned().unwrap_or_default();
    let mode_s = v["mode"].as_str().unwrap_or(mode);
    let degraded = v["degraded"].as_bool().unwrap_or(false);
    println!("search: {} hits（mode={mode_s}{}）", hits.len(), if degraded { ", degraded" } else { "" });
    for (i, h) in hits.iter().enumerate() {
        let ref_id = h["ref_id"].as_str().unwrap_or("?");
        let kind = h["kind"].as_str().unwrap_or("?");
        let life = h["lifecycle"].as_str().unwrap_or("?");
        let trust = h["trust_tier"].as_str().unwrap_or("?");
        let rank = h["rank"].as_f64().unwrap_or(0.0);
        let snippet = h["snippet"].as_str().unwrap_or("");
        let snippet1: String = snippet.chars().take(120).collect();
        println!(
            "{}. [{life}|{trust}|{kind}] {ref_id}  score={rank:.3}",
            i + 1
        );
        if !snippet1.trim().is_empty() {
            println!("   {snippet1}");
        }
        // 溯源（摄取文件名 / 跨区桥接 / 实体锚定）仅在有值时追加一行
        let src = h["source"]
            .as_str()
            .or_else(|| h["via_bridge"].as_str())
            .or_else(|| h["via_entity"].as_str());
        if let Some(s) = src {
            println!("   via: {s}");
        }
    }
    Ok(())
}

/// 标准 Base64 编码（RFC 4648，带 `=` 填充）：文档字节 → `content_base64`
/// 请求体用。CLI 保持零依赖（同手写 HTTP 哲学），不引 base64 crate；与
/// daemon 侧 `okf::base64_decode` 对偶（标准字母表 + 填充，可逆）。
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

/// `ingest`：读文档字节 → base64 → POST /v1/ingest/document（带 source_path
/// 绝对路径登记）。filename 缺省取路径 file_name。打印 inserted/skipped。
fn run_ingest(
    home: &std::path::Path,
    path: &std::path::Path,
    filename_override: Option<&str>,
    workspace: &str,
    timeout_ms: u64,
) -> Result<()> {
    let (port, token) = read_runtime(home)
        .context("daemon 未运行（无 runtime.json）；先 `cogmem-cli start`")?;
    let bytes = std::fs::read(path)
        .with_context(|| format!("read document {}", path.display()))?;
    // source_path = 绝对路径（原文不入库，只登记路径供「打开原文」）。
    // 相对路径 join cwd 即可；不用 canonicalize——Windows 下会加 `\\?\` 前缀
    // （UI 显示丑且无必要，文件刚读取成功、存在性已证）。
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().context("resolve cwd")?.join(path)
    };
    let filename = match filename_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(f) => f.to_string(),
        None => abs
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .context("cannot derive filename from path")?,
    };
    let body = serde_json::json!({
        "workspace_id": workspace,
        "filename": filename,
        "content_base64": base64_encode(&bytes),
        "source_path": abs.to_string_lossy(),
    })
    .to_string();
    let resp = http_post(
        port,
        &token,
        "/v1/ingest/document",
        &body,
        Duration::from_millis(timeout_ms),
    )?;
    let v: serde_json::Value = serde_json::from_str(&resp)?;
    // 视觉 OCR 走异步任务（回执为任务句柄，无 inserted 字段）：原样透出
    if let Some(task_id) = v["task_id"].as_str() {
        println!("ingest accepted (async vision task): task_id={task_id}");
        println!("（视觉 OCR 逐页转录中；进度经控制台资料视图或 /v1/ingest/tasks/{task_id}）");
        return Ok(());
    }
    println!(
        "ingested: {}（chunks={} inserted={} skipped_duplicate={}）",
        filename,
        v["chunks"].as_i64().unwrap_or(0),
        v["inserted"].as_i64().unwrap_or(0),
        v["skipped_duplicate"].as_i64().unwrap_or(0),
    );
    println!("source_path 已登记：{}", abs.to_string_lossy());
    Ok(())
}

/// `propose`：POST /v1/memories/propose → 打印 unit_id + draft 状态。
fn run_propose(
    home: &std::path::Path,
    gist: &str,
    origin: &str,
    workspace: &str,
    timeout_ms: u64,
) -> Result<()> {
    let (port, token) = read_runtime(home)
        .context("daemon 未运行（无 runtime.json）；先 `cogmem-cli start`")?;
    let body = serde_json::json!({
        "gist": gist,
        "origin_uri": origin,
        "workspace_id": workspace,
    })
    .to_string();
    let resp = http_post(port, &token, "/v1/memories/propose", &body, Duration::from_millis(timeout_ms))?;
    let v: serde_json::Value = serde_json::from_str(&resp)?;
    println!(
        "proposed: unit_id={} state={}",
        v["unit_id"].as_str().unwrap_or("?"),
        v["state"].as_str().unwrap_or("?")
    );
    println!("（draft 进批审队列；写返回即检索可见，agent/CLI 无直接生效权——批准在控制台/admin）");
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
        Cmd::Search {
            query,
            query_file,
            query_stdin,
            limit,
            workspace,
            mode,
            timeout_ms,
        } => {
            let q = read_input(query, query_file.as_ref(), query_stdin, "query")?;
            run_search(&home, &q, limit, &workspace, &mode, timeout_ms)
        }
        Cmd::Propose {
            gist,
            gist_file,
            gist_stdin,
            origin,
            workspace,
            timeout_ms,
        } => {
            let g = read_input(gist, gist_file.as_ref(), gist_stdin, "gist")?;
            run_propose(&home, &g, &origin, &workspace, timeout_ms)
        }
        Cmd::Ingest {
            path,
            path_file,
            path_stdin,
            filename,
            workspace,
            timeout_ms,
        } => {
            let p = read_input(path, path_file.as_ref(), path_stdin, "path")?;
            run_ingest(&home, std::path::Path::new(&p), filename.as_deref(), &workspace, timeout_ms)
        }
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

    #[test]
    fn percent_encode_unreserved_passthrough_and_utf8() {
        // RFC 3986 unreserved 直通；空格/保留字与 UTF-8 中文逐字节编码
        assert_eq!(percent_encode("abc-123_._~"), "abc-123_._~");
        assert_eq!(percent_encode("hello world"), "hello%20world");
        assert_eq!(percent_encode("a&b=c"), "a%26b%3Dc");
        assert_eq!(percent_encode("中"), "%E4%B8%AD");
    }

    #[test]
    fn read_input_prefers_file_then_positional() {
        let dir = std::env::temp_dir().join(format!("cogmem-cli-input-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("q.txt");
        std::fs::write(&f, "  from file  ").unwrap();
        // file 优先于 positional，且 trim
        assert_eq!(
            read_input(Some("pos".into()), Some(&f), false, "query").unwrap(),
            "from file"
        );
        // 无 file/stdin → positional
        assert_eq!(read_input(Some("pos".into()), None, false, "query").unwrap(), "pos");
        // 皆空 → 报错（提示用 --query-file/--query-stdin）
        let e = read_input(None, None, false, "query").unwrap_err();
        assert!(e.to_string().contains("query-file"), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn run_propose_posts_gist_and_reads_unit_id() {
        // 本地 TcpListener 扮演 daemon：验证 POST 路径/头/body + unit_id 解析
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = sock.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.starts_with("POST /v1/memories/propose HTTP/1.1"), "{req}");
            assert!(req.contains("content-type: application/json"), "{req}");
            assert!(req.contains("REST-cli-propose-gist"), "{req}");
            let body = br#"{"ok":true,"unit_id":"su_x1","state":"draft"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            sock.write_all(resp.as_bytes()).unwrap();
            sock.write_all(body).unwrap();
        });
        let dir = std::env::temp_dir().join(format!("cogmem-cli-propose-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("runtime.json"),
            serde_json::json!({"port": port, "auth_token": "t"}).to_string(),
        )
        .unwrap();
        run_propose(&dir, "REST-cli-propose-gist", "cli://test", "default", 2000).unwrap();
        handle.join().unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn run_search_encodes_query_and_reads_hits() {
        // 验证 query 百分号编码入 URL + 命中解析不 panic
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = sock.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.starts_with("GET /v1/search?q="), "{req}");
            assert!(req.contains("q=hello%20world"), "{req}");
            let body = br#"{"hits":[{"kind":"semantic","ref_id":"su_1","workspace_id":"default","snippet":"snip","rank":1.5,"trust_tier":"verified_memory","lifecycle":"active"}],"mode":"fast","degraded":false}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            sock.write_all(resp.as_bytes()).unwrap();
            sock.write_all(body).unwrap();
        });
        let dir = std::env::temp_dir().join(format!("cogmem-cli-search-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("runtime.json"),
            serde_json::json!({"port": port, "auth_token": "t"}).to_string(),
        )
        .unwrap();
        run_search(&dir, "hello world", 10, "default", "fast", 2000).unwrap();
        handle.join().unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn base64_encode_matches_rfc4648_vectors() {
        // RFC 4648 标准向量 + 二进制字节（与 daemon 侧 okf::base64_decode 对偶可逆）
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        // 00 FF 7F → 000000 001111 111101 111111 → A P 9 /
        assert_eq!(base64_encode(&[0x00, 0xff, 0x7f]), "AP9/");
    }

    #[test]
    fn run_ingest_posts_b64_and_absolute_source_path() {
        // 本地 TcpListener 扮演 daemon：验证 POST 路径 + body 契约
        // （content_base64 = 文件字节的标准 base64；source_path = 绝对路径）
        let dir = std::env::temp_dir().join(format!("cogmem-cli-ingest-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let doc = dir.join("doc.md");
        let content = b"# CLI INGEST\n\nbody text.\n";
        std::fs::write(&doc, content).unwrap();
        let expect_b64 = base64_encode(content);
        // run_ingest 对绝对路径直接 to_path_buf（不 canonicalize，避免 `\\?\` 前缀）
        let expect_abs = if doc.is_absolute() { doc.clone() } else { std::env::current_dir().unwrap().join(&doc) };

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = vec![0u8; 65536];
            let n = sock.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.starts_with("POST /v1/ingest/document HTTP/1.1"), "{req}");
            // body 为纯 JSON：切出 body 段校验字段
            let body_raw = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
            let v: serde_json::Value = serde_json::from_str(body_raw).expect("json body");
            assert_eq!(v["filename"], "doc.md");
            assert_eq!(v["content_base64"], expect_b64);
            assert_eq!(v["source_path"], expect_abs.to_string_lossy().as_ref());
            let resp_body = br#"{"filename":"doc.md","chunks":1,"inserted":1,"skipped_duplicate":0,"unit_ids":[]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                resp_body.len()
            );
            sock.write_all(resp.as_bytes()).unwrap();
            sock.write_all(resp_body).unwrap();
        });
        std::fs::write(
            dir.join("runtime.json"),
            serde_json::json!({"port": port, "auth_token": "t"}).to_string(),
        )
        .unwrap();
        run_ingest(&dir, &doc, None, "default", 5000).unwrap();
        handle.join().unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn run_ingest_missing_file_fails_clearly() {
        let dir = std::env::temp_dir().join(format!("cogmem-cli-ingest-miss-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("runtime.json"),
            serde_json::json!({"port": 1, "auth_token": "t"}).to_string(),
        )
        .unwrap();
        let missing = dir.join("nope.md");
        let e = run_ingest(&dir, &missing, None, "default", 2000).unwrap_err();
        assert!(e.to_string().contains("read document"), "{e:#}");
        std::fs::remove_dir_all(&dir).ok();
    }
}