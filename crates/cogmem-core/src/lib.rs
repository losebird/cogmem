//! # cogmem-core
//!
//! CogMem 纯核心引擎（无 HTTP/CLI 依赖，可作为库嵌入）。
//! 模块划分遵循 `UNIVERSAL-COGNITIVE-MEMORY-SPEC.md` §1.2 与 §3。

pub mod cognition;
pub mod config;
pub mod embed;
pub mod memory;
pub mod ontology;
pub mod store;