//! CogMem 解析链共享机制（docling-serve + 水印过滤 wrapper）。
//!
//! 解析链是可选外部服务（不随主二进制打包，铁律 8：不跑 = PDF 摄取清晰失败）。
//! 本 crate 承载**拉起 + 探活 + 配置**的同源实现：`cogmem-cli parse-chain up`
//! 与 daemon 侧看门狗（parse_chain_watch）共用 [`ensure_up`] / [`wrapper_health`]，
//! 防止两处漂移。轻依赖教条保持：仅 anyhow + serde_json，HTTP 探活为手写最小
//! GET（不引 reqwest）。
//!
//! 进程监管姿态：服务 stdout/stderr 重定向 temp 日志（`cogmem-{name}.log`），
//! 存活于调用者之外；幂等 = 端口在听且 /health 通则跳过拉起。

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

// ── 手写最小 HTTP 探测（零依赖教条） ────────────────────────────────────

/// 最小 HTTP GET（loopback；connection: close 读到 EOF 即完整响应）。
pub fn http_get(port: u16, token: &str, path: &str, timeout: Duration) -> Result<String> {
    let deadline = Instant::now() + timeout;
    let addr = ("127.0.0.1", port)
        .to_socket_addrs()?
        .next()
        .context("resolve loopback")?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout.min(Duration::from_millis(500)))?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\nauthorization: Bearer {token}\r\naccept: application/json\r\nconnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes())?;
    // 总时限约束读取：挂起的守护进程必须在 timeout 内让降级路径接管
    let remaining = deadline.saturating_duration_since(Instant::now());
    stream.set_read_timeout(Some(remaining))?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf)?; // connection: close → 读到 EOF 即完整响应
    parse_http_response(&buf)
}

/// 解析 HTTP/1.1 响应 → body（支持 content-length 与 chunked）。
pub fn parse_http_response(raw: &[u8]) -> Result<String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("malformed HTTP response: no header terminator")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.lines();
    let status_line = lines.next().context("empty status line")?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .context("malformed status line")?;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for l in lines {
        let (k, v) = l.split_once(':').context("malformed header")?;
        if k.eq_ignore_ascii_case("content-length") {
            content_length = v.trim().parse().ok();
        } else if k.eq_ignore_ascii_case("transfer-encoding")
            && v.to_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    let body_bytes = &raw[split + 4..];
    let body = if chunked {
        dechunk(body_bytes)?
    } else if let Some(n) = content_length {
        body_bytes[..n.min(body_bytes.len())].to_vec()
    } else {
        body_bytes.to_vec()
    };
    if !(200..300).contains(&status) {
        anyhow::bail!("HTTP {status}");
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// 解码 chunked transfer-encoding 主体。
fn dechunk(mut body: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = body
            .windows(2)
            .position(|w| w == b"\r\n")
            .context("malformed chunk header")?;
        let size = usize::from_str_radix(
            std::str::from_utf8(&body[..line_end]).unwrap_or("").trim(),
            16,
        )
        .context("malformed chunk size")?;
        body = &body[line_end + 2..];
        if size == 0 {
            break;
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size..];
        // 跳过数据块尾部的 CRLF
        if body.starts_with(b"\r\n") {
            body = &body[2..];
        }
    }
    Ok(out)
}

/// 端口是否在监听（短超时探活）
pub fn port_up(port: u16) -> bool {
    ("127.0.0.1", port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .is_some_and(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok())
}

/// 实探 wrapper /health → (wrapper 可达, docling 可达)；任何失败 = (false, false)
pub fn wrapper_health(port: u16) -> (bool, bool) {
    match http_get(port, "", "/health", Duration::from_secs(6)) {
        Ok(body) => {
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            (true, v.get("docling_up").and_then(|b| b.as_bool()).unwrap_or(false))
        }
        Err(_) => (false, false),
    }
}

/// 等服务 /health 通（轮询；docling 首次模型预下载可达数分钟）
pub fn wait_health(port: u16, name: &str, timeout_secs: u64) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if port_up(port) && http_get(port, "", "/health", Duration::from_secs(2)).is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "{name} 在 {timeout_secs}s 内未健康（127.0.0.1:{port}）；查 temp 下 cogmem-*.log"
            );
        }
        std::thread::sleep(Duration::from_millis(1500));
    }
}

// ── 路径/端口解析（CLI 与看门狗同源） ──────────────────────────────────

/// 解析 docling venv：override > $DOCLING_VENV > ~/docling-venv
pub fn resolve_venv(override_: Option<&str>) -> PathBuf {
    if let Some(v) = override_.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(v);
    }
    if let Ok(v) = std::env::var("DOCLING_VENV") {
        if !v.trim().is_empty() {
            return PathBuf::from(v.trim());
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join("docling-venv")
}

/// venv 可执行文件路径（Windows: Scripts/x.exe；unix: bin/x）
pub fn exe(venv: &Path, name: &str) -> PathBuf {
    if cfg!(windows) {
        venv.join("Scripts").join(format!("{name}.exe"))
    } else {
        venv.join("bin").join(name)
    }
}

/// 定位 pdf_filter_service.py：override（目录或脚本全路径）> $COGMEM_SCRIPTS > exe 相对仓库布局
pub fn wrapper_script(override_: Option<&str>) -> Option<PathBuf> {
    const NAME: &str = "pdf_filter_service.py";
    let from_dir = |dir: &Path| -> Option<PathBuf> {
        let p = dir.join(NAME);
        p.exists().then_some(p)
    };
    if let Some(s) = override_.map(str::trim).filter(|s| !s.is_empty()) {
        let p = Path::new(s);
        if p.is_file() && p.file_name().and_then(|f| f.to_str()) == Some(NAME) {
            return Some(p.to_path_buf());
        }
        return from_dir(p);
    }
    if let Ok(s) = std::env::var("COGMEM_SCRIPTS") {
        if let Some(p) = from_dir(Path::new(s.trim())) {
            return Some(p);
        }
    }
    // exe 相对：target/{debug,release} 的仓库布局 → ../../scripts
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in [dir.join("../../scripts"), dir.join("../scripts"), dir.join("scripts")] {
                if let Some(p) = from_dir(&cand) {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn env_port(key: &str, default: u16) -> u16 {
    std::env::var(key)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(default)
}
pub fn docling_port() -> u16 {
    env_port("DOCLING_PORT", 5001)
}
pub fn filter_port() -> u16 {
    env_port("FILTER_PORT", 18600)
}

/// 从 base_url（http://host:port）提取端口；无端口/非数字 → None
pub fn base_url_port(base: &str) -> Option<u16> {
    let (_, rest) = base.rsplit_once(':')?;
    rest.trim_end_matches('/').trim().parse().ok()
}

// ── parser-service.json ────────────────────────────────────────────────

/// 读 parser-service.json → base_url（缺失/损坏 → None）
pub fn read_config(home: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(home.join("parser-service.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.get("base_url")
        .and_then(|b| b.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
}

/// 写 parser-service.json（base_url 指向本地 wrapper）；unix 0600（与 credentials 同待遇）
pub fn write_config(home: &Path, filter_port: u16) -> Result<()> {
    let doc = serde_json::json!({
        "provider": "docling",
        "base_url": format!("http://127.0.0.1:{filter_port}"),
        "timeout_secs": 600,
        "extensions": ["pdf"],
    });
    let path = home.join("parser-service.json");
    std::fs::write(&path, serde_json::to_string_pretty(&doc)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn log_file(name: &str) -> Option<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::temp_dir().join(format!("cogmem-{name}.log")))
        .ok()
}

/// 拉起后台服务：stdout/stderr 重定向到 temp 日志（服务存活于调用者之外）
fn spawn(mut cmd: Command, name: &str) -> Result<u32> {
    let out = log_file(name).context("无法打开服务日志文件")?;
    let err = log_file(name).context("无法打开服务日志文件")?;
    let child = cmd
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .with_context(|| format!("启动 {name} 失败"))?;
    Ok(child.id())
}

// ── 幂等拉起（CLI up / daemon 看门狗同源） ─────────────────────────────

/// [`ensure_up`] 报告：各服务跳过/拉起动作 + 终态健康 + 配置写入。
#[derive(Debug, Clone)]
pub struct UpReport {
    pub docling_skipped: bool,
    pub wrapper_skipped: bool,
    pub docling_up: bool,
    pub wrapper_up: bool,
    pub config_written: bool,
}

/// 幂等拉起 docling-serve + wrapper → 健康检查 → 写 parser-service.json。
/// 端口在听且 /health 通则跳过该服务；进度经 `on_progress` 回调（CLI println /
/// 看门狗 tracing），本 crate 不直接打印。前置缺失（venv 无 serve / 无 wrapper
/// 脚本）清晰报错（铁律 8）；终态非全绿由调用方判定（报告如实携带）。
pub fn ensure_up<F: FnMut(&str)>(
    home: &Path,
    venv_override: Option<&str>,
    scripts_override: Option<&str>,
    mut on_progress: F,
) -> Result<UpReport> {
    let venv = resolve_venv(venv_override);
    let serve = exe(&venv, "docling-serve");
    let python = exe(&venv, "python");
    let script = wrapper_script(scripts_override);
    let dport = docling_port();
    let fport = filter_port();

    if !serve.exists() {
        bail!(
            "未找到 docling-serve：{}——先在该 venv 安装（pip install docling-serve），或 --venv / $DOCLING_VENV 指定",
            serve.display()
        );
    }
    let Some(script) = script else {
        bail!(
            "未找到 pdf_filter_service.py——用 --scripts 或 $COGMEM_SCRIPTS 指定 CogMem 仓库 scripts/ 目录"
        );
    };

    // docling-serve：在跑则跳过，否则拉起 + 等健康（首次模型预下载 ~3-4 分钟）
    let mut docling_skipped = false;
    if port_up(dport) {
        on_progress(&format!(
            "· docling-serve 已在运行（127.0.0.1:{dport}），跳过拉起"
        ));
        docling_skipped = true;
    } else {
        on_progress(&format!(
            "· 拉起 docling-serve（127.0.0.1:{dport}）…首次启动预下载版面/表格模型（~3-4 分钟），请稍候"
        ));
        let mut cmd = Command::new(&serve);
        cmd.args(["run", "--host", "127.0.0.1", "--port", &dport.to_string()])
            .env(
                "HF_ENDPOINT",
                std::env::var("HF_ENDPOINT")
                    .unwrap_or_else(|_| "https://hf-mirror.com".to_string()),
            )
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8");
        let pid = spawn(cmd, "docling-serve")?;
        on_progress(&format!("  已启动（pid {pid}），轮询健康…"));
        wait_health(dport, "docling-serve", 360)?;
        on_progress("  docling-serve 健康 ✓");
    }

    // wrapper：在跑则跳过，否则拉起 + 等健康
    let mut wrapper_skipped = false;
    if port_up(fport) {
        on_progress(&format!(
            "· 过滤 wrapper 已在运行（127.0.0.1:{fport}），跳过拉起"
        ));
        wrapper_skipped = true;
    } else {
        if !python.exists() {
            bail!("venv 内未找到 python：{}", python.display());
        }
        on_progress(&format!("· 拉起过滤 wrapper（127.0.0.1:{fport}）…"));
        let mut cmd = Command::new(&python);
        cmd.arg(&script)
            .env("FILTER_HOST", "127.0.0.1")
            .env("FILTER_PORT", fport.to_string())
            .env("DOCLING_URL", format!("http://127.0.0.1:{dport}"))
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8");
        let pid = spawn(cmd, "pdf-filter")?;
        on_progress(&format!("  已启动（pid {pid}），轮询健康…"));
        wait_health(fport, "filter wrapper", 30)?;
        on_progress("  filter wrapper 健康 ✓");
    }

    write_config(home, fport)?;
    on_progress(&format!(
        "· parser-service.json 已写入：base_url → http://127.0.0.1:{fport}"
    ));

    let (wup, dup) = wrapper_health(fport);
    Ok(UpReport {
        docling_skipped,
        wrapper_skipped,
        docling_up: dup,
        wrapper_up: wup,
        config_written: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn wrapper_health_reads_docling_up_flag() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let body = br#"{"ok":true,"docling_up":true}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
                let _ = stream.flush();
            }
        });
        let (w, d) = wrapper_health(port);
        assert!(w && d);
    }

    #[test]
    fn wrapper_health_dead_port_is_false_pair() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        assert_eq!(wrapper_health(port), (false, false));
    }

    #[test]
    fn base_url_port_extracts_port() {
        assert_eq!(base_url_port("http://127.0.0.1:18600"), Some(18600));
        assert_eq!(base_url_port("http://127.0.0.1:18600/"), Some(18600));
        assert_eq!(base_url_port("nonsense"), None);
    }

    #[test]
    fn write_config_roundtrip() {
        let dir = std::env::temp_dir().join(format!("cogmem-pc-cfg-{}", ulid_like()));
        std::fs::create_dir_all(&dir).unwrap();
        write_config(&dir, 18600).unwrap();
        assert_eq!(
            read_config(&dir).as_deref(),
            Some("http://127.0.0.1:18600")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ensure_up_missing_venv_is_clear_error() {
        let dir = std::env::temp_dir();
        let e = ensure_up(&dir, Some("/nonexistent-venv-xyz"), None, |_| {}).unwrap_err();
        assert!(e.to_string().contains("docling-serve"), "{e}");
    }

    fn ulid_like() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            .to_string()
    }

    #[test]
    fn parse_http_response_chunked_and_content_length() {
        let cl = b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello";
        assert_eq!(parse_http_response(cl).unwrap(), "hello");
        let chunked = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        assert_eq!(parse_http_response(chunked).unwrap(), "hello");
        let err = b"HTTP/1.1 500 Oops\r\ncontent-length: 0\r\n\r\n";
        assert!(parse_http_response(err).is_err());
    }
}