//! 轻量本体（SPEC §3.2）：schema 同步、关联提案、实例消歧、策略编译与单调合并、可供性。

pub mod affordance;
pub mod entity_resolver;
pub mod hop_planner;
pub mod link_proposer;
pub mod policy_compiler;
pub mod policy_eval;
pub mod sync_schema;