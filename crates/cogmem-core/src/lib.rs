//! # cogmem-core
//!
//! CogMem 纯核心引擎（无 HTTP/CLI 依赖，可作为库嵌入）。
//! 模块划分遵循 `UNIVERSAL-COGNITIVE-MEMORY-SPEC.md` §1.2 与 §3。

pub mod error;
pub mod store;

// ── 追加块（数据质量修复波）：共享文本形态判定（wiki 净化 / 蒸馏闸门 / digest 清理共用） ──
pub mod textshape;

// Phase 2+ 模块（当前为桩，随路线图逐步实现）：
pub mod cognition;
pub mod config;
pub mod embed;
pub mod memory;
pub mod ontology;