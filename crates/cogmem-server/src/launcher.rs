//! 系统默认应用打开文件（2026-12-15 原文链接功能，用户拍板 C「一键打开」）。
//!
//! daemon 跑在用户机器上 → 由 daemon 侧 ShellExecute 打开原文，浏览器控制台
//! 与桌面壳（WebView2 远程 URL，IPC 安全面大）两面通用、零新依赖——同桌面壳
//! MessageBoxW 的裸 FFI 哲学。
//!
//! 信任面（如实记录）：端点仅 admin 档；打开的路径来自注册表（摄取时登记 /
//! 用户手动补录），handler 先校验路径存在再调用本模块。持有 admin token 的
//! 调用方即信任本机器操作——与既有的摄取/忘记同信任级。

/// 用系统默认应用打开路径。Err = 清晰失败原因（不抛 panic）。
pub fn open_path(path: &str) -> Result<(), String> {
    let p = path.trim();
    if p.is_empty() {
        return Err("empty path".into());
    }
    #[cfg(windows)]
    return open_windows(p);
    #[cfg(not(windows))]
    return open_unix(p);
}

/// Windows：ShellExecuteW（verb="open"，SW_SHOWNORMAL）。返回值 >32 为成功；
/// ≤32 为 SE_ERR_* 错误码，常见者映射为人话。
#[cfg(windows)]
fn open_windows(path: &str) -> Result<(), String> {
    use std::ffi::c_void;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            verb: *const u16,
            file: *const u16,
            params: *const u16,
            directory: *const u16,
            show: i32,
        ) -> i32;
    }
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let (verb, file) = (wide("open"), wide(path));
    // SAFETY: 宽字符串以 NUL 结尾、生命周期覆盖调用；无重入（单写者进程内
    // spawn_blocking 串行调用 ShellExecute 属常规用法）。
    let ret = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
    if ret > 32 {
        return Ok(());
    }
    Err(match ret {
        2 => format!("file not found: {path}"),
        3 => format!("path not found: {path}"),
        5 => "access denied".into(),
        8 => "no application associated with this file type".into(),
        26..=27 => "sharing violation (file locked by another application)".into(),
        31 => "no application associated with this document (SE_ERR_NOASSOC)".into(),
        32 => "requires elevation".into(),
        n => format!("ShellExecute failed with code {n}"),
    }
    .into())
}

/// 非 Windows 兜底：xdg-open（Linux 桌面标准）→ open（macOS）。
#[cfg(not(windows))]
fn open_unix(path: &str) -> Result<(), String> {
    for (bin, args) in [("xdg-open", vec![path]), ("open", vec![path])] {
        match std::process::Command::new(bin).args(&args).spawn() {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{bin}: {e}")),
        }
    }
    Err("no opener found (tried xdg-open, open)".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_path_is_rejected_without_launching() {
        assert!(open_path("").is_err());
        assert!(open_path("   ").is_err());
    }

    /// 负向安全网：不存在的路径必须失败且不弹出任何东西。
    /// （正向「真打开」会在测试机弹应用窗口，不做单测——活体隔离实例验证。）
    #[test]
    fn nonexistent_path_fails_cleanly() {
        let missing = std::env::temp_dir().join(format!("cogmem-launcher-missing-{}.txt", ulid::Ulid::new()));
        assert!(missing.exists() == false);
        let r = open_path(missing.to_str().unwrap());
        assert!(r.is_err(), "must not report success for a missing path");
    }
}