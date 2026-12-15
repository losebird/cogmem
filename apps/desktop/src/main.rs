//! CogMem 桌面壳（PARITY-PLAN P0）：Tauri v2 侧车托管 cogmem 守护进程。
//!
//! 启动：经 `~/.cogmem/runtime.json` 发现守护进程（pid 存活且 `/v1/health` 应答）；
//! 缺失或陈旧（pid 已死或端口不应答）则 spawn cogmem 二进制
//! （解析顺序：`COGMEM_BIN` > 本 exe 同目录（安装包随附侧车）> 相对 exe 的
//! `../target/release/cogmem` > PATH；Windows 无窗口启动，stdout/stderr
//! 重定向 `<home>/daemon.log`，不继承/新建任何控制台），
//! 等待新 runtime.json 与健康检查就绪；webview 加载 `http://127.0.0.1:<port>/ui`，
//! 初始化脚本在页面脚本前把 admin token 写入 localStorage（`cogmem.token`，
//! 即 `packages/ui-kit/src/api.ts` 的唯一取 token 途径）。
//! 退出：级联停止本壳 spawn 的侧车；attach 来的既有守护进程绝不动它。
//! 退场：watcher 周期读 runtime.json——spawn 模式下活体所有者易主（如换装
//! 窗口新 daemon 接管）即退场本壳侧车，杜绝共库野进程（野旧 daemon 事故
//! 根因修，2026-12-14）；所有者陈旧/死亡时不退场（侧车可能是唯一活服务）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::sync::{Arc, Mutex};

/// Windows `CREATE_NO_WINDOW`：控制台子进程不新分配控制台窗口
/// （GUI 子系统壳无控制台继承，否则 Windows 为侧车新建窗口显示守护进程日志）。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// `daemon.log` 体积上限：超过即截断重写（append-rotate 的最小形态）。
const DAEMON_LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;

// G6③ 启动失败的用户态错误框：daemon 起不来时 main 在 exit(1) 前弹原生模态框。
// Windows GUI 子系统（windows_subsystem="windows"）启动时 stderr 不可见，仅
// eprintln 用户无感（窗口未建即退出）。裸 FFI 链 user32，零新依赖（同本壳
// health_ok/pid_alive 的零依赖哲学）。
#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(
        hWnd: *mut std::ffi::c_void,
        lpText: *const u16,
        lpCaption: *const u16,
        uType: u32,
    ) -> i32;
}

#[cfg(windows)]
fn show_startup_error(detail: &str) {
    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;
    let caption: Vec<u16> = "CogMem".encode_utf16().chain(std::iter::once(0)).collect();
    let body = format!("守护进程启动失败，CogMem 无法运行。\n\n{detail}");
    let text: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// 非 Windows 无原生模态框基础设施，落回调用处 eprintln（行为同前）。
#[cfg(not(windows))]
fn show_startup_error(_detail: &str) {}

/// SPEC §1.3.2 runtime.json 的本壳关心字段子集（多余字段忽略）。
#[derive(Debug, Deserialize, PartialEq, Eq)]
struct RuntimeInfo {
    port: u16,
    pid: u32,
    auth_token: String,
}

fn main() {
    let t0 = Instant::now();
    let home = match cogmem_home() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[cogmem-desktop] 解析数据目录失败: {e}");
            show_startup_error(&format!("{e:#}"));
            std::process::exit(1);
        }
    };
    let (daemon, sidecar) = match discover_or_spawn() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[cogmem-desktop] 守护进程不可用: {e:#}");
            show_startup_error(&format!("{e:#}"));
            std::process::exit(1);
        }
    };
    eprintln!(
        "[cogmem-desktop] daemon ready in {} ms (pid={}, port={}, {})",
        t0.elapsed().as_millis(),
        daemon.pid,
        daemon.port,
        if sidecar.is_some() {
            "spawned"
        } else {
            "attached"
        }
    );

    let port = daemon.port;
    let token = daemon.auth_token;
    // 优雅停机请求需独立一份令牌给 run 闭包（setup 的 move 闭包已拿走 token）
    let shutdown_token = token.clone();

    // 侧车句柄共享槽：watcher 线程（退场判定）与退出级联共用一个所有权点；
    // setup/run 两个 move 闭包各持一份克隆
    let child_pid = sidecar.as_ref().map(|c| c.id());
    let setup_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(sidecar));
    let exit_slot = setup_slot.clone();
    tauri::Builder::default()
        .setup(move |app| {
            let url = url::Url::parse(&format!("http://127.0.0.1:{port}/ui"))
                .context("构造控制台 URL")?;
            // token 交接：控制台 api.ts 从 localStorage 读 `cogmem.token`；
            // 初始化脚本先于页面脚本执行，把 runtime.json 的 admin token 种进去。
            let script = reseed_script(&token);
            let win = tauri::webview::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::External(url),
            )
            .title("CogMem")
            .inner_size(1200.0, 800.0)
            .initialization_script(script)
            .build()
            .context("创建主窗口")?;
            // 重启透明：watcher 线程跟随 daemon 重启（端口变化/短暂断连自动重连）；
            // 兼做侧车退场判定与 token 重种（见 spawn_watcher）
            spawn_watcher(
                home.clone(),
                port,
                win.clone(),
                setup_slot,
                child_pid,
                token.clone(),
            );
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("tauri build 失败")
        .run(move |_app, event| {
            // 级联停止：只处理本壳 spawn 的侧车（槽为 None 即 attach 模式或已退场，
            // 绝不动既有守护进程）。优雅停优先（G6④），硬 kill 兜底。
            if let tauri::RunEvent::Exit = event {
                graceful_stop_sidecar(&exit_slot, port, &shutdown_token);
            }
        });
}

/// 退场/级联杀侧车（共享槽 take 一次）：`reason` 仅入日志区分场景。
fn kill_sidecar(slot: &Mutex<Option<Child>>, reason: &str) {
    if let Ok(mut guard) = slot.lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("[cogmem-desktop] 侧车{reason}");
        }
    }
}

/// 优雅停侧车（G6④）：仅 spawn 模式（槽内有子进程）先请求 daemon 走优雅关机
/// （`POST /v1/admin/shutdown`，与 ctrl_c 同一路径：停 worker → checkpoint WAL →
/// 删 pid），等待至多 3s 进程退出；超时或 attach 模式（槽 None）落回硬 kill。
/// 硬 kill 兜底保证「退不干净也不泄漏进程」；对已优雅退出的子进程 kill+wait 为
/// 幂等 reap，无害。attach 模式绝不触碰既有守护进程。
fn graceful_stop_sidecar(slot: &Mutex<Option<Child>>, port: u16, token: &str) {
    let child_pid = slot.lock().ok().and_then(|g| g.as_ref().map(|c| c.id()));
    if let Some(pid) = child_pid {
        request_daemon_shutdown(port, token);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && pid_alive(pid) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    kill_sidecar(slot, "已停止");
}

/// 零依赖最小 HTTP POST（同 `health_ok` 形态）：请求 daemon 优雅停机。best-effort
/// ——连接/写失败即放弃，由调用方硬 kill 兜底。令牌走 Authorization 头（回环明文，
/// 同 webview 取数路径）；绝不写日志。
fn request_daemon_shutdown(port: u16, token: &str) {
    let Ok(addr) = format!("127.0.0.1:{port}").parse::<SocketAddr>() else {
        return;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let req = format!(
        "POST /v1/admin/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.write_all(req.as_bytes());
    let _ = stream.flush();
}

/// 侧车退场判定（纯函数，单测覆盖）：spawn 模式下本轮 runtime.json 的
/// **活体**所有者不是本壳侧车 → 侧车已成共库野进程，立即退场（webview 由
/// 既有 Navigate 逻辑跟新所有者）。attach 模式（child_pid=None）绝不动；
/// 所有者陈旧/死亡（up=false）时本壳侧车可能是唯一活服务，**不退场**。
/// （野旧 daemon 事故根因：换装窗口新 daemon 接管后侧车无人退场。）
pub fn should_retire_sidecar(up: bool, child_pid: Option<u32>, rt_pid: Option<u32>) -> bool {
    up
        && child_pid.is_some()
        && rt_pid.is_some()
        && rt_pid != child_pid
}

/// watcher 决策（纯函数，单测覆盖）：给定当前端口/上轮存活态/状态页态/本轮
/// 探测，返回应执行的动作。断连去抖在循环侧（连续 2 次失败才 ShowStatus）。
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum WatchAction {
    None,
    /// 连续断连去抖通过 → 导航到本地状态页（如实「守护进程断开」，非死页）
    ShowStatus,
    /// 导航到控制台 URL（端口变化、或 down→up 转换重载）
    Navigate(u16),
}

pub fn watch_action(
    current_port: u16,
    prev_up: bool,
    showing_status: bool,
    up: bool,
    rt_port: Option<u16>,
) -> WatchAction {
    if !up {
        return if showing_status {
            WatchAction::None
        } else {
            WatchAction::ShowStatus
        };
    }
    match rt_port {
        Some(p) if p != current_port => WatchAction::Navigate(p),
        _ if showing_status || !prev_up => WatchAction::Navigate(current_port),
        _ => WatchAction::None,
    }
}

/// watcher 线程（进程生命周期）：周期读 runtime.json + 探活；按 [`watch_action`]
/// 导航 webview（端口变化跟新端口；down→up 重载；连续断连上状态页）。
/// token 不重种：初始化脚本随每个新文档重跑（携带启动 token；tokens.json
/// 跨重启稳定——token 再生不跟随，边界见审计报告）。
/// token 重种判定（纯函数，单测覆盖）：runtime.json 的 auth_token 与 webview
/// 已种的不一致 → 重种（tokens.json 丢失再生场景：daemon 重启换 token，
/// 长驻文档的 localStorage 旧 token 会 401 到死；v2 token 再生跟随收口）。
pub fn token_reseed_needed(seeded: &str, current: &str) -> bool {
    seeded != current
}

/// 重种脚本：token 经 JSON 序列化再入 JS 字符串字面量，防引号/反斜杠/换行
///  breakout（单测覆盖转义正确性）。初始化脚本与 watcher 重种共用同一函数。
pub fn reseed_script(token: &str) -> String {
    let t = serde_json::to_string(token).expect("token 序列化为 JSON 字符串");
    format!("try{{localStorage.setItem('cogmem.token',{t});}}catch(_){{}}")
}

fn spawn_watcher(
    home: PathBuf,
    initial_port: u16,
    win: tauri::WebviewWindow,
    sidecar_slot: Arc<Mutex<Option<Child>>>,
    child_pid: Option<u32>,
    seeded_token: String,
) {
    std::thread::spawn(move || {
        let mut current_port = initial_port;
        let mut prev_up = true;
        let mut showing_status = false;
        let mut down_streak = 0u32;
        let mut seeded_token = seeded_token;
        loop {
            std::thread::sleep(Duration::from_millis(1500));
            let rt = read_runtime(&home);
            let up = rt
                .as_ref()
                .map(|rt| pid_alive(rt.pid) && health_ok(rt.port))
                .unwrap_or(false);
            // token 再生跟随：auth_token 变化即重种 webview localStorage
            if let Some(rt) = rt.as_ref() {
                if token_reseed_needed(&seeded_token, &rt.auth_token) {
                    let _ = win.eval(&reseed_script(&rt.auth_token));
                    seeded_token = rt.auth_token.clone();
                    eprintln!("[cogmem-desktop] token 已重种：runtime.json auth_token 变化");
                }
            }
            // 侧车退场（野旧 daemon 事故根因）：活体所有者易主后本壳侧车即共库
            // 野进程——退场；webview 由下方 Navigate 逻辑跟新所有者
            if should_retire_sidecar(up, child_pid, rt.as_ref().map(|rt| rt.pid)) {
                kill_sidecar(&sidecar_slot, "已退场：所有权移至其他活体进程");
            }
            let action = watch_action(
                current_port,
                prev_up,
                showing_status,
                up,
                rt.as_ref().map(|rt| rt.port),
            );
            match action {
                WatchAction::ShowStatus => {
                    down_streak += 1;
                    if down_streak >= 2 {
                        show_status_page(&win);
                        showing_status = true;
                        down_streak = 0;
                    }
                }
                WatchAction::Navigate(p) => {
                    navigate_console(&win, p);
                    current_port = p;
                    showing_status = false;
                    down_streak = 0;
                }
                WatchAction::None => {
                    if up {
                        down_streak = 0;
                    }
                }
            }
            prev_up = up;
        }
    });
}

/// 导航 webview 到控制台 URL（新端口或同端口重载）。
fn navigate_console(win: &tauri::WebviewWindow, port: u16) {
    let _ = win.eval(&format!("window.location.href='http://127.0.0.1:{port}/ui';"));
}

/// 导航到本地状态页：守护进程断开期间如实显示「断开，自动重连」，而非死页。
fn show_status_page(win: &tauri::WebviewWindow) {
    const HTML: &str = "<html><body style=\"font-family:sans-serif;display:flex;align-items:center;justify-content:center;height:100vh;margin:0;color:#8a8f98;background:#161c24\"><div>守护进程断开，恢复后将自动重连…</div></body></html>";
    let _ = win.eval(&format!(
        "window.location.href='data:text/html;charset=utf-8,'+encodeURIComponent('{HTML}');"
    ));
}

/// 数据目录：镜像 cogmem-core `resolve_home`（COGMEM_HOME 覆盖，否则 ~\.cogmem）。
fn cogmem_home() -> Result<PathBuf> {
    if let Ok(h) = std::env::var("COGMEM_HOME") {
        if !h.is_empty() {
            return Ok(PathBuf::from(h));
        }
    }
    let base = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .context("无法解析用户主目录；请设置 COGMEM_HOME")?;
    Ok(Path::new(&base).join(".cogmem"))
}

/// 发现可用守护进程；缺失/陈旧则 spawn 侧车并等待就绪。
/// 返回 (runtime 信息, 本壳 spawn 的子进程；attach 模式为 None)。
fn discover_or_spawn() -> Result<(RuntimeInfo, Option<Child>)> {
    let home = cogmem_home()?;
    if let Some(rt) = read_runtime(&home) {
        if pid_alive(rt.pid) && health_ok(rt.port) {
            return Ok((rt, None));
        }
    }

    let bin = resolve_cogmem_bin().context("未找到 cogmem 二进制（可设 COGMEM_BIN）")?;
    let mut child = sidecar_command(&bin, &home)
        .spawn()
        .with_context(|| format!("spawn 侧车 {}", bin.display()))?;
    let child_pid = child.id();

    // 等待新 runtime.json（pid 等于子进程）且 /v1/health 应答；陈旧文件会被新进程覆写
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(rt) = read_runtime(&home) {
            if rt.pid == child_pid && health_ok(rt.port) {
                return Ok((rt, Some(child)));
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => bail!("侧车提前退出: {status}"),
            Ok(None) => {}
            Err(e) => bail!("等待侧车失败: {e}"),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            bail!("侧车 30s 内未就绪");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 侧车启动配置（issue：启动弹出控制台窗口显示守护进程日志）。
/// Windows 加 `CREATE_NO_WINDOW`，守护进程 stdout/stderr 重定向
/// `<home>/daemon.log`（超 `DAEMON_LOG_MAX_BYTES` 截断重写，否则追加）；
/// 日志文件打不开则退 null stdio——日志丢失好过阻塞启动。
fn sidecar_command(bin: &Path, home: &Path) -> Command {
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let log_path = home.join("daemon.log");
    if let Ok(meta) = std::fs::metadata(&log_path) {
        if meta.len() > DAEMON_LOG_MAX_BYTES {
            let _ = std::fs::write(&log_path, []);
        }
    }
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        // 守护进程日志恒写 stderr（cogmem main.rs）；两路各持独立句柄追加同一文件
        Ok(f) => match f.try_clone() {
            Ok(err) => {
                cmd.stdout(Stdio::from(f)).stderr(Stdio::from(err));
            }
            Err(_) => {
                cmd.stdout(Stdio::null()).stderr(Stdio::null());
            }
        },
        Err(_) => {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    cmd
}

fn read_runtime(home: &Path) -> Option<RuntimeInfo> {
    let raw = std::fs::read_to_string(home.join("runtime.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

/// 手写最小 HTTP 探测（零依赖）：/v1/health 是唯一公开端点，200 即存活。
fn health_ok(port: u16) -> bool {
    let Ok(addr) = format!("127.0.0.1:{port}").parse::<SocketAddr>() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    let req = format!("GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 32];
    matches!(
        stream.read(&mut buf),
        Ok(n) if String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200")
    )
}

/// 进程存活判定：Windows 用 tasklist 过滤（零依赖），Unix 用 `kill -0`。
fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CSV 行形如 "cogmem.exe","2440",...；不存在时输出 "INFO: 没有运行的任务..."
        // 同侧车：CREATE_NO_WINDOW，探测也不闪出控制台窗口
        let mut cmd = Command::new("tasklist");
        cmd.creation_flags(CREATE_NO_WINDOW);
        let Ok(out) = cmd
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
        else {
            return false;
        };
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    }
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// 侧车二进制解析（PARITY-PLAN P0/P10）：COGMEM_BIN > 本 exe 同目录（安装包随附侧车）
/// > 相对 exe 的 ../target/release/cogmem > PATH。
fn resolve_cogmem_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("COGMEM_BIN") {
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // P10（全平台打包）：bundler 把 externalBin 复制到主程序同目录
            // （NSIS 装入 $INSTDIR；deb/AppImage 与主程序同目录；macOS .app/Contents/MacOS）。
            // 开发树里本目录只有 cogmem-desktop，不会误命中。
            for name in ["cogmem", "cogmem.exe"] {
                let cand = dir.join(name);
                // 跳过 0 字节占位侧车（build.rs 在干净 checkout 生成，见其注释）
                if cand.is_file() && cand.metadata().map(|m| m.len() > 0).unwrap_or(false) {
                    return Some(cand);
                }
            }
            // Windows 实际产物是 cogmem.exe，两名都探
            for name in ["../target/release/cogmem", "../target/release/cogmem.exe"] {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    let names: &[&str] = if cfg!(windows) {
        &["cogmem.exe", "cogmem"]
    } else {
        &["cogmem"]
    };
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        for name in names {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn runtime_json_parses_contract_subset() {
        // SPEC §1.3.2 契约：port/pid/auth_token 必有，version/started_at 忽略
        let raw = r#"{
            "auth_token": "cgm_abc123",
            "pid": 2440,
            "port": 8787,
            "started_at": "2026-12-07T14:14:45.951Z",
            "version": "0.1.0"
        }"#;
        let rt: RuntimeInfo = serde_json::from_str(raw).unwrap();
        assert_eq!(
            rt,
            RuntimeInfo {
                port: 8787,
                pid: 2440,
                auth_token: "cgm_abc123".into()
            }
        );
    }

    /// G6④ desktop 侧：优雅停机请求的报文形态（零依赖裸 TCP POST，同 health_ok）。
    #[test]
    fn request_daemon_shutdown_sends_admin_post() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let mut stream = listener.incoming().next().unwrap().unwrap();
            let mut buf = [0u8; 512];
            let n = stream.read(&mut buf).unwrap_or(0);
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        request_daemon_shutdown(port, "TESTTOKEN");
        let req = handle.join().unwrap();
        assert!(req.starts_with("POST /v1/admin/shutdown HTTP/1.1"), "{req}");
        assert!(req.contains("Authorization: Bearer TESTTOKEN"), "{req}");
        assert!(req.contains("Content-Length: 0"), "{req}");
        assert!(req.contains("\r\n\r\n"), "{req}");
    }

    #[cfg(windows)]
    #[test]
    fn sidecar_child_output_lands_in_daemon_log() {
        // 真实行为：经 sidecar_command 启动控制台子进程（cmd.exe），
        // 输出落 <home>/daemon.log 而非继承控制台；超限文件被截断重写。
        let dir = std::env::temp_dir().join(format!(
            "cogmem-sidecar-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let mut cmd = sidecar_command(Path::new("cmd.exe"), &dir);
        cmd.args(["/C", "echo sidecar-log-probe"]);
        let status = cmd.spawn().expect("spawn").wait().expect("wait");
        assert!(status.success());
        let log = std::fs::read_to_string(dir.join("daemon.log")).unwrap();
        assert!(log.contains("sidecar-log-probe"), "log: {log}");

        // 体积门禁：伪造超限文件 → 下次启动截断，新输出从头写
        std::fs::write(dir.join("daemon.log"), vec![b'x'; DAEMON_LOG_MAX_BYTES as usize + 1])
            .unwrap();
        let mut cmd2 = sidecar_command(Path::new("cmd.exe"), &dir);
        cmd2.args(["/C", "echo second-launch"]);
        cmd2.spawn().expect("spawn 2").wait().expect("wait 2");
        let log2 = std::fs::read_to_string(dir.join("daemon.log")).unwrap();
        assert!(log2.starts_with("second-launch"), "log2 head: {}", &log2[..20.min(log2.len())]);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn watch_action_follows_port_changes_and_reconnects() {
        // 端口变化 → 导航新端口
        assert_eq!(
            watch_action(57302, true, false, true, Some(62985)),
            WatchAction::Navigate(62985)
        );
        // 存活且同端口 → 不动
        assert_eq!(
            watch_action(57302, true, false, true, Some(57302)),
            WatchAction::None
        );
        // down→up 同端口（未上状态页）→ 重载导航
        assert_eq!(
            watch_action(57302, false, false, true, Some(57302)),
            WatchAction::Navigate(57302)
        );
        // 状态页期间 → down→up 导航回控制台
        assert_eq!(
            watch_action(57302, false, true, true, Some(57302)),
            WatchAction::Navigate(57302)
        );
        // 断连 → 上状态页（去抖在循环侧）
        assert_eq!(watch_action(57302, true, false, false, None), WatchAction::ShowStatus);
        // 状态页已显示且仍断连 → 不重复导航
        assert_eq!(
            watch_action(57302, false, true, false, None),
            WatchAction::None
        );
        // 断连且端口变化 → 仍断连态（导航留给恢复时）
        assert_eq!(
            watch_action(57302, true, false, false, Some(62985)),
            WatchAction::ShowStatus
        );
    }

    #[test]
    fn retire_sidecar_decision_guard() {
        // attach 模式：绝不动
        assert!(!should_retire_sidecar(true, None, Some(18140)));
        // 所有者即本壳侧车：正常态，不退场
        assert!(!should_retire_sidecar(true, Some(48452), Some(48452)));
        // 活体所有者易主（换装窗口新 daemon 接管）：退场
        assert!(should_retire_sidecar(true, Some(48452), Some(18140)));
        // 所有者陈旧/死亡（up=false）：本壳侧车可能是唯一活服务，不退场
        assert!(!should_retire_sidecar(false, Some(48452), Some(49404)));
        // 无 runtime.json 记录：不退场
        assert!(!should_retire_sidecar(true, Some(48452), None));
    }

    #[test]
    fn token_reseed_decision_and_script_escaping() {
        // 判定：不一致重种、一致不动
        assert!(token_reseed_needed("cgm_old", "cgm_new"));
        assert!(!token_reseed_needed("cgm_same", "cgm_same"));
        // 转义：引号/反斜杠/换行不得 breakout JS 字符串字面量
        let evil = "a\"b\\c\nd";
        let s = reseed_script(evil);
        assert!(s.contains(r#"\"b"#), "quote must be escaped: {s}");
        assert!(s.contains(r"\\c"), "backslash must be escaped: {s}");
        assert!(!s.contains('\n'), "raw newline must not reach script: {s}");
        // 脚本形态与初始化脚本契约一致（localStorage 键名）
        assert!(s.contains("localStorage.setItem('cogmem.token'"));
    }

    #[test]
    fn health_probe_accepts_200_and_rejects_dead_port() {
        // 正向：mock 应答 200
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}");
            }
        });
        assert!(health_ok(port));

        // 负向：另一个刚释放的端口，无人应答
        let dead = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_port = dead.local_addr().unwrap().port();
        drop(dead);
        assert!(!health_ok(dead_port));
    }
}