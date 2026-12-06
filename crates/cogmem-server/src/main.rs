//! cogmem 守护进程入口（SPEC §1.3、§4）。
//!
//! TODO（Phase 1）：
//! - 写入 `~/.cogmem/daemon.pid` 与 0600 `runtime.json`（port/pid/auth_token/version）
//! - axum 仅绑 127.0.0.1，Bearer Token + Origin 白名单中间件
//! - rmcp MCP Server（stdio + Streamable HTTP `/mcp`）
//! - rust-embed 挂载 `/ui`
//! - SIGINT/SIGTERM 优雅退出

fn main() {
    println!("cogmem server skeleton — see UNIVERSAL-COGNITIVE-MEMORY-SPEC.md");
}