//! 记忆生命周期（SPEC §3.4）：双门控编码、蒸馏、EVOLVES 演化、检索与睡眠巩固。
//!
//! - [`surprise_gate`]：`Surprise + Novelty` 双门控（observe 事务内评估，
//!   常规重复零新增记忆）；
//! - [`evolves`]：同主题新旧记忆 `EVOLVES` 演化（supersede + RYOW 退出检索）；
//! - [`triage_distill`]：多源规律知识结晶（≥3 独立来源）；
//! - [`distill_queue`]：会话蒸馏队列与分诊（P4：queued→done/failed 状态机、
//!   三选一裁决、origin_uri='thread://<id>' 入库约定）；
//! - [`digest_review`]：批审增量（FX2）：草稿入档与矛盾三选一（RYOW Outbox）；
//! - [`retrieval`]：`ContextChips` 静音治理（可逆，区别于级联擦除）；
//! - [`sleep_worker`]：夜间巩固（结晶 + Skill Dry-run 晋升 + AI 晨报），
//!   前台让路与日预算熔断。
//!
//! ── 追加块（数据质量修复波） ──
//! - [`cleanup`]：digest 批审「低风险清理」后端（机器形态扫描 + 批量静音/软删）。

pub mod cleanup;
pub mod digest_review;
pub mod distill_queue;
pub mod evolves;
pub mod retrieval;
pub mod sleep_worker;
pub mod surprise_gate;
pub mod triage_distill;