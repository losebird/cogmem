//! 记忆生命周期（SPEC §3.4）：双门控编码、蒸馏、EVOLVES 演化、检索与睡眠巩固。

pub mod evolves;
pub mod retrieval;
pub mod sleep_worker;
pub mod surprise_gate;
pub mod triage_distill;