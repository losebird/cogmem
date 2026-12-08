//! cogmem-server 库接口：供集成测试与（未来）嵌入使用。
//!
//! 二进制入口 `cogmem` 见 `main.rs`。

pub mod auth;
pub mod chat;
pub mod distill;
// ── 追加块（数据质量修复波）：digest 批审「低风险清理」子流 ──
pub mod digest;
pub mod events;
pub mod graph;
pub mod mcp;
pub mod memories;
pub mod redline;
pub mod routes;
pub mod settings;
pub mod skills;
pub mod state;
pub mod stats;
pub mod telemetry;
pub mod threads;
pub mod ui;
pub mod wiki;