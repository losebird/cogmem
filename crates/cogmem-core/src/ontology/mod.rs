//! 轻量本体（SPEC §3.2）：L1 schema 同步、跨系统关联提案、实例级实体消歧、
//! 多跳查询规划、单调严格规则合并与求值、HATEOAS 可供性。

pub mod affordance;
pub mod entity_extract;
pub mod entity_resolver;
pub mod hop_planner;
pub mod inspect;
pub mod link_proposer;
pub mod policy_compiler;
pub mod policy_eval;
pub mod proposal;
pub mod sync_schema;