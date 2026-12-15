//! cogmem-server 库接口：供集成测试与（未来）嵌入使用。
//!
//! 二进制入口 `cogmem` 见 `main.rs`。

pub mod auth;
pub mod chat;
// FX2 四视图重做追加块（并发合并：新模块只加在本块内）
pub mod digest;
pub mod distill;
pub mod embed_api;
pub mod events;
pub mod graph;
pub mod ingest_tasks;
pub mod launcher;
pub mod mcp;
pub mod memories;
pub mod parse_chain_watch;
pub mod parser_service;
pub mod redline;
pub mod routes;
pub mod settings;
pub mod skills;
pub mod sleep_sched;
pub mod state;
pub mod stats;
pub mod telemetry;
pub mod threads;
pub mod ui;
pub mod wiki;