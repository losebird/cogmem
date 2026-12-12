//! `Surprise + Novelty` 双门控记忆编码（SPEC §0.2 理念 3、§3.4、PRD「智能记忆过滤」）。
//!
//! 决策语义（在 Writer Actor 事务内执行，与 trace 落库同提交 → RYOW 即刻可检索）：
//! - **skip_known**：低 Surprise 的已知常规重复 → 零新增记忆（只递增工具链计数）；
//! - **learn_semantic**：高 Surprise（客观报错 / 人类纠偏 / 宿主标注）→ 写
//!   `semantic_units(learning)` + `lineage` 血缘边（级联擦除依赖它）；
//!   同主题旧记忆经 [`evolves`] supersede（新旧不打架）；
//! - **duplicate_count**：内容完全重复 → 不新增，只递增 `access_count`；
//! - **novelty_trace**：首次跑通的新工具链 → 保留轨迹，工具链计数 +1，
//!   供夜间 sleep_worker 固化 Skill（3 次成功 + Dry-run 回放晋升 verified）。
//!
//! Zero-LLM：全部信号为确定性启发式（错误标记词 / 事件类型 / 数值微调骨架），
//! 无模型依赖；LLM Critic 蒸馏属后续增强，不阻塞门控。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;
use crate::store::projection::ProjectionEvent;
use crate::store::redact::sha256_hex;
use crate::textshape::is_machine_shaped;

use super::evolves;

/// Surprise 学习阈值：达到即写语义记忆。
pub const SURPRISE_LEARN_THRESHOLD: f64 = 0.6;
/// 工具链晋升门槛：3 次成功（SPEC §6 Phase 3 验收）。
pub const TOOLCHAIN_PROMOTION_SUCCESSES: i64 = 3;
/// gist 摘要长度上限。
const GIST_MAX_CHARS: usize = 160;

/// 客观故障标记词（大小写不敏感子串）。
const ERROR_MARKERS: &[&str] = &[
    "error", "exception", "failed", "failure", "timeout", "rejected", "错误", "失败", "报错", "超时", "拒绝", "异常",
];

/// 门控输入（handle_observe 事务内已脱敏/卸载后的存储态文本）。
pub struct GateInput<'a> {
    pub workspace_id: &'a str,
    pub trace_id: &'a str,
    pub event_type: &'a str,
    pub tool_chain_sig: &'a str,
    /// 已脱敏 input_json 字符串
    pub input_stored: &'a str,
    pub expected_stored: &'a str,
    /// 已脱敏 actual_outcome（>8KB 卸载后为空串）
    pub actual_stored: &'a str,
    pub artifact_offloaded: bool,
    /// 宿主上报的 surprise（0..1），与本地信号取 max
    pub caller_surprise: f64,
    pub novelty_flag: bool,
    pub origin_uri: &'a str,
    pub now: &'a str,
}

/// 门控决策视图（随 observe 响应返回，可观测性）。
#[derive(Debug, Clone, Serialize)]
pub struct GateOutcome {
    /// skip_known | learn_semantic | duplicate_count | novelty_trace
    pub decision: &'static str,
    pub reason: String,
    pub surprise: f64,
    pub semantic_unit_id: Option<String>,
    /// 本次被 supersede 的旧记忆（EVOLVES）
    pub superseded_ids: Vec<String>,
    /// 工具链累计成功次数（tool_chain_sig 为空时恒 0）
    pub chain_success_count: i64,
}

/// 本地 Surprise 信号评分（确定性，Zero-LLM）。
pub fn local_surprise(event_type: &str, texts: &[&str]) -> (f64, bool) {
    let joined = texts.join("\n").to_lowercase();
    let has_error = has_error_marker(&joined);
    let is_correction = matches!(event_type, "human_edit" | "breakdown" | "impasse");
    let score = if is_correction {
        0.9
    } else if has_error {
        0.7
    } else {
        0.0
    };
    (score, has_error)
}

/// 文本（须已小写）是否含客观故障标记词（P4 蒸馏队列复用同一口径）。
pub fn has_error_marker(text_lower: &str) -> bool {
    ERROR_MARKERS.iter().any(|m| text_lower.contains(m))
}

/// 门控主逻辑：在 observe 写事务内调用（与 trace 同提交）。
/// 产生的投影事件推入 `outbox`，由 Actor 在 commit 后同步 drain（RYOW）。
/// 单写者铁律由 Writer Actor 保证，此处仅需共享连接（execute 不需 mut）。
pub fn apply_gate(
    conn: &Connection,
    input: &GateInput,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<GateOutcome> {
    let texts = [input.actual_stored, input.expected_stored, input.input_stored];
    let (local, has_error) = local_surprise(input.event_type, &texts);
    let surprise = local.max(input.caller_surprise.clamp(0.0, 1.0));

    // ── 工具链台账（成功 = 有 sig 且无错误标记；novelty 只标记首见） ──
    let chain_success_count = if input.tool_chain_sig.is_empty() || has_error {
        0
    } else {
        bump_tool_chain(conn, input)?
    };

    // ── 低 Surprise：常规重复零新增；首次新工具链保留轨迹 ──
    if surprise < SURPRISE_LEARN_THRESHOLD {
        let (decision, reason) = if input.novelty_flag && chain_success_count <= 1 {
            (
                "novelty_trace",
                "首次跑通的新工具链：保留轨迹供夜间 Skill 固化".to_string(),
            )
        } else {
            (
                "skip_known",
                if input.tool_chain_sig.is_empty() {
                    "低 Surprise 常规事件：零新增记忆".into()
                } else {
                    format!("已知常规重复（链路第 {chain_success_count} 次成功）：只计数不记忆")
                },
            )
        };
        return Ok(GateOutcome {
            decision,
            reason,
            surprise,
            semantic_unit_id: None,
            superseded_ids: vec![],
            chain_success_count,
        });
    }

    // ── 高 Surprise：蒸馏语义记忆 ──
    let gist = derive_gist(input);
    // 机器形态事件内容（工具 stdout / JSON 转储 / 会话标记）不是记忆素材：
    // 报错门常被人话里不存在的词误触（如测试输出里的 "0 failed"），与蒸馏闸门、
    // wiki 净化同口径（textshape 单一真相）拦截，零新增。
    if is_machine_shaped(&gist) {
        return Ok(GateOutcome {
            decision: "skip_known",
            reason: "机器形态事件内容（工具 stdout / JSON 转储）：不构成记忆素材，零新增".to_string(),
            surprise,
            semantic_unit_id: None,
            superseded_ids: vec![],
            chain_success_count,
        });
    }
    let sha = sha256_hex(gist.as_bytes());
    let labels = serde_json::json!(["auto:learn", input.event_type]).to_string();

    // 内容完全重复 → 只递增计数（重复已知操作零新增记忆）
    if let Some(dup_id) = conn
        .query_row(
            "SELECT id FROM semantic_units
             WHERE workspace_id = ?1 AND content_sha256 = ?2
               AND lifecycle_state IN ('active','draft') AND muted = 0",
            params![input.workspace_id, sha],
            |r| r.get::<_, String>(0),
        )
        .ok()
    {
        conn.execute(
            "UPDATE semantic_units SET access_count = access_count + 1, last_accessed_at = ?3, updated_at = ?3
             WHERE id = ?1 AND workspace_id = ?2",
            params![dup_id, input.workspace_id, input.now],
        )?;
        return Ok(GateOutcome {
            decision: "duplicate_count",
            reason: "内容重复：递增既有记忆 access_count，零新增".into(),
            surprise,
            semantic_unit_id: Some(dup_id),
            superseded_ids: vec![],
            chain_success_count,
        });
    }

    // 同主题旧记忆：仅数值微调 → 默认不学成规则；实质变化 → supersede（EVOLVES）
    let similar = evolves::find_similar(conn, input.workspace_id, &gist, None)?;
    if let Some((old_id, old_gist)) = similar.first() {
        if evolves::is_numeric_micro_adjustment(&old_gist, &gist) {
            return Ok(GateOutcome {
                decision: "skip_known",
                reason: "一次性数量/金额微调（≤10%）：默认不学成规则".into(),
                surprise,
                semantic_unit_id: None,
                superseded_ids: vec![],
                chain_success_count,
            });
        }
    }

    // 落档新语义记忆
    let unit_id = format!("su_{}", ulid::Ulid::new());
    conn.execute(
        "INSERT INTO semantic_units
         (id, workspace_id, unit_type, gist, delta, labels_json, metadata_json,
          importance, confidence, lifecycle_state, trust_tier, origin_uri, content_sha256,
          created_at, updated_at, last_accessed_at)
         VALUES (?1, ?2, 'learning', ?3, ?4, ?5, ?6, ?7, 0.9, 'active', 'verified_memory',
                 ?8, ?9, ?10, ?10, ?10)",
        params![
            unit_id,
            input.workspace_id,
            gist,
            format!("来源事件 {}（{}）", input.trace_id, input.event_type),
            labels,
            serde_json::json!({
                "gate": "surprise", "surprise": surprise, "trace_id": input.trace_id,
                // L1 认识论归因：observe 门控学习
                "epistemics": { "speaker": "observed", "adoption": "gate_learned",
                                 "basis": { "trace_id": input.trace_id, "event_type": input.event_type } },
            }).to_string(),
            (0.5 + 0.5 * surprise).min(1.0),
            input.origin_uri,
            sha,
            input.now,
        ],
    )?;
    // 血缘边：trace → unit（级联擦除与 causal_trace 依赖）
    conn.execute(
        "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, reason, created_at)
         VALUES (?5, ?1, ?2, ?3, 'lineage', 'confirms', ?4, '双门控蒸馏自事件轨迹', ?6)",
        params![
            input.workspace_id,
            input.trace_id,
            unit_id,
            surprise,
            format!("ce_{}", ulid::Ulid::new()),
            input.now,
        ],
    )?;
    outbox.push(ProjectionEvent::SemanticUpsert {
        workspace_id: input.workspace_id.to_string(),
        id: unit_id.clone(),
        gist: gist.clone(),
        delta: String::new(),
        labels_json: labels.clone(),
    });

    // EVOLVES：同主题其余旧记忆全部 supersede（新旧条款不打架）
    let mut superseded_ids = Vec::new();
    for (old_id, _) in similar.iter() {
        evolves::supersede(conn, outbox, input.workspace_id, old_id, &unit_id, input.now)?;
        superseded_ids.push(old_id.clone());
    }

    // 关联边：与存活的相关记忆（同会话 / gist 相似）建 unit↔unit 联结，
    // 点亮图视图（在 supersede 之后：被取代单位已退出存活集，不会留悬边）
    crate::store::graph::link_unit(conn, input.workspace_id, &unit_id, input.now)?;

    // 记忆↔文档实体桥接：确定性名匹配锚定（零 LLM，与回填端点同实现；
    // fail-soft——锚定失败不影响记忆落档，anchor-memories 回填可补）
    if let Err(e) = crate::ontology::entity_extract::anchor_memory_entities(
        conn,
        &input.workspace_id,
        &unit_id,
        &gist,
        &input.now,
    ) {
        tracing::warn!("memory entity anchoring failed (fail-soft): {e}");
    }

    Ok(GateOutcome {
        decision: "learn_semantic",
        reason: format!("Surprise {surprise:.2} ≥ {SURPRISE_LEARN_THRESHOLD}：蒸馏为语义记忆"),
        surprise,
        semantic_unit_id: Some(unit_id),
        superseded_ids,
        chain_success_count,
    })
}

/// 确定性 gist 蒸馏（Zero-LLM）：纠偏/报错优先取 actual，其次 input。
fn derive_gist(input: &GateInput) -> String {
    let source = if !input.actual_stored.is_empty() {
        input.actual_stored
    } else if !input.expected_stored.is_empty() {
        input.expected_stored
    } else {
        input.input_stored
    };
    let prefix = match input.event_type {
        "human_edit" => "纠偏",
        "breakdown" | "impasse" => "中断",
        _ if local_surprise(input.event_type, &[source]).1 => "报错",
        _ => "学习",
    };
    let body: String = source
        .chars()
        .filter(|c| !c.is_control())
        .take(GIST_MAX_CHARS)
        .collect();
    // input_json 形态去壳（{"q":"..."} → q 值优先）
    let body = if let Ok(v) = serde_json::from_str::<serde_json::Value>(source) {
        pick_text_field(&v).unwrap_or(body)
    } else {
        body
    };
    format!("{prefix}: {}", body.trim())
}

fn pick_text_field(v: &serde_json::Value) -> Option<String> {
    for key in ["query", "q", "task", "message", "text", "summary", "content"] {
        if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
            if !s.trim().is_empty() {
                return Some(s.chars().take(GIST_MAX_CHARS).collect());
            }
        }
    }
    None
}

/// 工具链成功台账 upsert，返回累计成功次数。
fn bump_tool_chain(conn: &Connection, input: &GateInput) -> Result<i64> {
    let existing: Option<(String, i64)> = conn
        .query_row(
            "SELECT id, success_count FROM tool_chain_runs
             WHERE workspace_id = ?1 AND tool_chain_sig = ?2",
            params![input.workspace_id, input.tool_chain_sig],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    match existing {
        Some((id, count)) => {
            let count = count + 1;
            conn.execute(
                "UPDATE tool_chain_runs SET success_count = ?3, last_seen_at = ?4 WHERE id = ?1 AND workspace_id = ?2",
                params![id, input.workspace_id, count, input.now],
            )?;
            Ok(count)
        }
        None => {
            let id = format!("tcr_{}", ulid::Ulid::new());
            conn.execute(
                "INSERT INTO tool_chain_runs
                 (id, workspace_id, tool_chain_sig, success_count, first_trace_id, first_seen_at, last_seen_at)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?5)",
                params![id, input.workspace_id, input.tool_chain_sig, input.trace_id, input.now],
            )?;
            Ok(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    fn gate_input(c: &GateInputFields) -> GateInput<'_> {
        GateInput {
            workspace_id: &c.workspace_id,
            trace_id: &c.trace_id,
            event_type: &c.event_type,
            tool_chain_sig: &c.tool_chain_sig,
            input_stored: &c.input_stored,
            expected_stored: &c.expected_stored,
            actual_stored: &c.actual_stored,
            artifact_offloaded: false,
            caller_surprise: c.caller_surprise,
            novelty_flag: c.novelty_flag,
            origin_uri: "eval://test",
            now: "2026-12-07T00:00:00Z",
        }
    }

    struct GateInputFields {
        workspace_id: String,
        trace_id: String,
        event_type: String,
        tool_chain_sig: String,
        input_stored: String,
        expected_stored: String,
        actual_stored: String,
        caller_surprise: f64,
        novelty_flag: bool,
    }

    impl GateInputFields {
        fn new(trace_id: &str) -> Self {
            Self {
                workspace_id: "ws".into(),
                trace_id: trace_id.into(),
                event_type: "tool_result".into(),
                tool_chain_sig: String::new(),
                input_stored: "{}".into(),
                expected_stored: String::new(),
                actual_stored: String::new(),
                caller_surprise: 0.0,
                novelty_flag: false,
            }
        }
    }

    fn semantic_count(c: &Connection) -> i64 {
        c.query_row(
            "SELECT COUNT(*) FROM semantic_units WHERE lifecycle_state = 'active'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn routine_repeat_is_zero_new_memory() {
        let c = conn();
        let mut outbox = Vec::new();
        let f = GateInputFields::new("evt_1");
        let out = apply_gate(&c, &gate_input(&f), &mut outbox).unwrap();
        assert_eq!(out.decision, "skip_known");
        assert_eq!(semantic_count(&c), 0);
    }

    #[test]
    fn error_event_learn_semantic_with_lineage_and_ryow() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let mut f = GateInputFields::new("evt_2");
        f.actual_stored = "创建单据失败：库存不足 error".into();
        let out = apply_gate(&c, &gate_input(&f), &mut outbox).unwrap();
        assert_eq!(out.decision, "learn_semantic");
        assert_eq!(semantic_count(&c), 1);
        // 血缘边存在（级联擦除依赖）
        let edges: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges WHERE edge_family = 'lineage' AND from_id = 'evt_2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edges, 1);
        // RYOW：Outbox 有 SemanticUpsert
        assert!(matches!(outbox.as_slice(), [ProjectionEvent::SemanticUpsert { .. }]));
    }

    #[test]
    fn duplicate_content_only_increments_access_count() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let mut f = GateInputFields::new("evt_3");
        f.caller_surprise = 0.9; // 宿主标注的高价值偏好
        f.actual_stored = "客户偏好：报表一律 PDF 格式".into();
        let first = apply_gate(&c, &gate_input(&f), &mut outbox).unwrap();
        assert_eq!(first.decision, "learn_semantic");

        let mut f2 = GateInputFields::new("evt_4");
        f2.caller_surprise = 0.9;
        f2.actual_stored = "客户偏好：报表一律 PDF 格式".into();
        let dup = apply_gate(&c, &gate_input(&f2), &mut outbox).unwrap();
        assert_eq!(dup.decision, "duplicate_count");
        assert_eq!(semantic_count(&c), 1, "重复内容零新增");
        let ac: i64 = c
            .query_row("SELECT access_count FROM semantic_units", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ac, 1);
    }

    #[test]
    fn numeric_micro_adjustment_not_learned() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let mut f = GateInputFields::new("evt_5");
        f.event_type = "human_edit".into();
        f.actual_stored = "特批金额上限 1000 元".into();
        let first = apply_gate(&c, &gate_input(&f), &mut outbox).unwrap();
        assert_eq!(first.decision, "learn_semantic");

        let mut f2 = GateInputFields::new("evt_6");
        f2.event_type = "human_edit".into();
        f2.actual_stored = "特批金额上限 1050 元".into(); // +5% ≤ 10%
        let micro = apply_gate(&c, &gate_input(&f2), &mut outbox).unwrap();
        assert_eq!(micro.decision, "skip_known");
        assert_eq!(semantic_count(&c), 1);

        // 实质变化（+400%）→ 新记忆 + supersede 旧记忆
        let mut f3 = GateInputFields::new("evt_7");
        f3.event_type = "human_edit".into();
        f3.actual_stored = "特批金额上限 5000 元".into();
        let big = apply_gate(&c, &gate_input(&f3), &mut outbox).unwrap();
        assert_eq!(big.decision, "learn_semantic");
        assert_eq!(big.superseded_ids.len(), 1, "EVOLVES 取代旧规");
        let state: String = c
            .query_row(
                "SELECT lifecycle_state FROM semantic_units WHERE id = ?1",
                [&big.superseded_ids[0]],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state, "superseded");
    }

    #[test]
    fn novelty_chain_counts_toward_promotion() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let mut counts = vec![];
        for i in 0..3 {
            let mut f = GateInputFields::new(&format!("evt_n{i}"));
            f.tool_chain_sig = "sig-4step".into();
            f.novelty_flag = i == 0;
            f.actual_stored = format!("step ok {i}");
            let out = apply_gate(&c, &gate_input(&f), &mut outbox).unwrap();
            counts.push(out.chain_success_count);
        }
        assert_eq!(counts, vec![1, 2, 3]);
        let runs: i64 = c
            .query_row(
                "SELECT success_count FROM tool_chain_runs WHERE tool_chain_sig = 'sig-4step'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(runs, 3, "3 次成功达到晋升门槛");
    }

    #[test]
    fn machine_shaped_stdout_with_error_words_not_learned() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let mut f = GateInputFields::new("evt_m1");
        // 机器形态 stdout 含报错词（测试输出里的 "0 failed" 会误触报错门）：
        // 不得入库（二轮真机测试：auto:learn 路径曾把工具转储学成记忆）
        f.actual_stored =
            r#"{"stdout": "test result: ok. 1 passed; 0 failed; 0 ignored", "stderr": ""}"#
                .into();
        let out = apply_gate(&c, &gate_input(&f), &mut outbox).unwrap();
        assert_eq!(out.decision, "skip_known");
        assert_eq!(semantic_count(&c), 0, "机器形态内容零新增");
        assert!(outbox.is_empty(), "零新增则无投影事件");
    }

    /// 新记忆落档即与相关旧记忆建 associate 边（图视图 unit↔unit 口径）。
    #[test]
    fn learn_semantic_links_associate_edge_to_similar_unit() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let mut f = GateInputFields::new("evt_as1");
        f.caller_surprise = 0.9;
        f.actual_stored = "采购付款红线：金额超5万必须特批".into();
        let first = apply_gate(&c, &gate_input(&f), &mut outbox).unwrap();
        assert_eq!(first.decision, "learn_semantic");

        let mut f2 = GateInputFields::new("evt_as2");
        f2.caller_surprise = 0.9;
        f2.actual_stored = "采购付款红线补充：特批单号缺失时禁止过审".into();
        let second = apply_gate(&c, &gate_input(&f2), &mut outbox).unwrap();
        assert_eq!(second.decision, "learn_semantic");
        assert!(second.superseded_ids.is_empty(), "相似度未达取代线，不 supersede");

        let edges: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges WHERE edge_family = 'associate'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edges, 1, "相似 gist 应链接一条 associate 边");
    }

    #[test]
    fn failed_chain_does_not_count_success() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let mut f = GateInputFields::new("evt_e1");
        f.tool_chain_sig = "sig-x".into();
        f.actual_stored = "execution failed: timeout".into();
        let out = apply_gate(&c, &gate_input(&f), &mut outbox).unwrap();
        assert_eq!(out.chain_success_count, 0);
        assert_eq!(out.decision, "learn_semantic"); // 报错本身值得学
    }

    /// 记忆↔文档实体桥接：learn_semantic 落档时确定性名匹配锚定
    /// （零 LLM；gist 命中既有实体 → mentions 边）。
    #[test]
    fn learn_semantic_anchors_entities_by_name() {
        let mut c = conn();
        let mut outbox = Vec::new();
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_juanwu', 'ws', '组织', '卷屋科技', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        let mut f = GateInputFields::new("evt_anchor");
        f.actual_stored = "卷屋科技 报表创建失败：权限不足 error".into();
        let out = apply_gate(&c, &gate_input(&f), &mut outbox).unwrap();
        assert_eq!(out.decision, "learn_semantic");
        let unit_id = out.semantic_unit_id.expect("应学成语义记忆");
        let n: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges
                 WHERE edge_family = 'ontology_anchor' AND edge_kind = 'mentions'
                   AND from_id = ?1 AND to_id = 'ent_juanwu'",
                params![unit_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "gist 名命中 → mentions 桥接边");
    }
}