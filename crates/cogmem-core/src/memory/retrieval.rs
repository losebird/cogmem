//! 检索侧记忆治理（SPEC §5.1 `ContextChips`「不再召回 (/mute)」、§3.3.1
//! 混合检索过滤 `muted=1` 与 `superseded`）。
//!
//! 静音是**可逆**的用户偏好（区别于 redact 级联擦除的不可逆隐私删除）：
//! 只置 `muted=1`，真相保留；检索面立即生效（RYOW：经 Writer Actor
//! 推 `SemanticRemove` 退出 FTS 投影）。company 级红线不走记忆检索
//! （ContextPack 100% 全量注入且锁定），故静音无法屏蔽制度。

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{json, Value};

use crate::error::{CogMemError, Result};
use crate::store::projection::ProjectionEvent;

#[derive(Debug, Clone, Serialize)]
pub struct MuteReport {
    pub memory_id: String,
    pub unit_type: String,
    pub muted: bool,
}

/// 静音一条语义记忆（ContextChips「不再召回」）。
/// 投影清理由调用方（Writer Actor 命令）负责推 Outbox。
pub fn mute_semantic(
    conn: &Connection,
    workspace_id: &str,
    memory_id: &str,
) -> Result<MuteReport> {
    let row: Option<(String,)> = conn
        .query_row(
            "SELECT unit_type FROM semantic_units
             WHERE workspace_id = ?1 AND id = ?2 AND lifecycle_state != 'removed'",
            params![workspace_id, memory_id],
            |r| Ok((r.get(0)?,)),
        )
        .ok();
    let Some((unit_type,)) = row else {
        return Err(CogMemError::NotFound(format!(
            "memory {memory_id} not found in workspace {workspace_id}"
        )));
    };
    let changed = conn.execute(
        "UPDATE semantic_units SET muted = 1, updated_at = ?3 WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, memory_id, crate::store::actor::now_rfc3339()],
    )?;
    Ok(MuteReport {
        memory_id: memory_id.to_string(),
        unit_type,
        muted: changed > 0,
    })
}

/// 取消静音（恢复召回）。
pub fn unmute_semantic(conn: &Connection, workspace_id: &str, memory_id: &str) -> Result<MuteReport> {
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM semantic_units WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, memory_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if exists == 0 {
        return Err(CogMemError::NotFound(format!(
            "memory {memory_id} not found in workspace {workspace_id}"
        )));
    }
    conn.execute(
        "UPDATE semantic_units SET muted = 0, updated_at = ?3 WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, memory_id, crate::store::actor::now_rfc3339()],
    )?;
    Ok(MuteReport {
        memory_id: memory_id.to_string(),
        unit_type: String::new(),
        muted: false,
    })
}

/// 静音状态查询（检索/ContextPack 前的过滤依据；FTS 投影经 Outbox 同步）。
pub fn is_muted(conn: &Connection, workspace_id: &str, memory_id: &str) -> Result<bool> {
    let muted: Option<i64> = conn
        .query_row(
            "SELECT muted FROM semantic_units WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, memory_id],
            |r| r.get(0),
        )
        .ok();
    Ok(muted.unwrap_or(0) != 0)
}

/// 治理级 supersede 报告（旧版退出检索、演化链留痕）。
#[derive(Debug, Clone, Serialize)]
pub struct SupersedeReport {
    pub memory_id: String,
    pub superseded_by: String,
    pub unit_type: String,
    pub superseded: bool,
}

/// 治理级 supersede（active-vs-active：旧记忆被新记忆取代，保留演化链）。
/// 校验——旧必须 active（非 active → Conflict，不存在 → NotFound）、新必须
/// 存在且 active/draft、自取代拒绝。投影清理由 [`evolves::supersede`] 推
/// `SemanticRemove`（RYOW：旧版即刻退出检索），调用方（Writer Actor）负责
/// drain。与 mute（可逆隐藏、无链）互补：本动作是带 superseded_by 指针 +
/// evolves/replaces 边的状态迁移，供去重/规则纠错类治理使用。
pub fn supersede_semantic(
    conn: &Connection,
    workspace_id: &str,
    old_id: &str,
    new_id: &str,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<SupersedeReport> {
    if old_id == new_id {
        return Err(CogMemError::Invalid(
            "memory cannot supersede itself".into(),
        ));
    }
    let old: Option<(String, String)> = conn
        .query_row(
            "SELECT unit_type, lifecycle_state FROM semantic_units
             WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, old_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let Some((old_type, old_state)) = old else {
        return Err(CogMemError::NotFound(format!(
            "memory {old_id} not found in workspace {workspace_id}"
        )));
    };
    if old_state != "active" {
        return Err(CogMemError::Conflict(format!(
            "memory {old_id} is '{old_state}', not 'active'"
        )));
    }
    let new_state: Option<String> = conn
        .query_row(
            "SELECT lifecycle_state FROM semantic_units
             WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, new_id],
            |r| r.get(0),
        )
        .ok();
    match new_state.as_deref() {
        Some("active") | Some("draft") => {}
        Some(s) => {
            return Err(CogMemError::Conflict(format!(
                "superseded_by target {new_id} is '{s}' (need active|draft)"
            )))
        }
        None => {
            return Err(CogMemError::NotFound(format!(
                "superseded_by target {new_id} not found in workspace {workspace_id}"
            )))
        }
    }
    crate::memory::evolves::supersede(
        conn,
        outbox,
        workspace_id,
        old_id,
        new_id,
        &crate::store::actor::now_rfc3339(),
    )?;
    Ok(SupersedeReport {
        memory_id: old_id.to_string(),
        superseded_by: new_id.to_string(),
        unit_type: old_type,
        superseded: true,
    })
}

// ── 认识论归因（L1 结构化去范式化，EPISTEMIC-LAYER-PROPOSAL.md）──────────
//
// 加性 metadata_json.epistemics 扩展，零迁移。值域（curated）：
// - speaker: user（distill 会话蒸馏——队列结构性只蒸 user 消息）| document
//   （文档块）| note（快记捕获）| observed（observe 门控学习）|
//   assistant_echo（L2 附和检测预留，未启用）
// - adoption: human_accepted（分诊 accept/merge）| digest_promoted（批审
//   转正）| gate_learned（门控学习）| proposed（待审）| ingested（文档入档）
// - basis: 溯源指涉（candidate_id/msg_seq/trace_id/document_id，随路径）

/// epistemics 标签标准构造。
pub fn epistemics(speaker: &str, adoption: &str, basis: Value) -> Value {
    json!({ "speaker": speaker, "adoption": adoption, "basis": basis })
}

/// epistemics 并入既有 metadata_json（加性；非法 JSON 按空对象）。
pub fn set_epistemics(metadata_json: &str, ep: &Value) -> String {
    let mut m: Value = serde_json::from_str(metadata_json).unwrap_or_else(|_| json!({}));
    if !m.is_object() {
        m = json!({});
    }
    m["epistemics"] = ep.clone();
    m.to_string()
}

/// 存量 epistemics 回填报告。
#[derive(Debug, Clone, Serialize)]
pub struct EpistemicsBackfillReport {
    pub units_scanned: usize,
    /// 本次新写入（已带标注的跳过——first-write-wins，保护
    /// digest_promoted/human_accepted 等进阶态与人工痕迹）。
    pub units_annotated: usize,
    /// 来源不可判（诚实跳过，不猜）。
    pub skipped_unknown: usize,
}

/// 存量认识论归因回填（确定性、幂等、零 LLM）：按 metadata/origin 反推
/// 归因；已带 epistemics 的单元跳过（first-write-wins）。无投影事件
/// （metadata 不入 FTS 索引），经 write_json 通道即可。
pub fn backfill_epistemics(
    conn: &mut Connection,
    workspace_id: &str,
) -> Result<EpistemicsBackfillReport> {
    let mut stmt = conn.prepare(
        "SELECT id, origin_uri, metadata_json FROM semantic_units
         WHERE workspace_id = ?1 ORDER BY id",
    )?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map(params![workspace_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .filter_map(|r| r.ok())
        .collect();
    drop(stmt); // 释放 conn 不可变借用，事务才能开
    let mut units_annotated = 0usize;
    let mut skipped_unknown = 0usize;
    // 规模化探针复核（2026-12-12）：最初记档的「10k 单元 167s」系误归因——
    // 大头是启动投影守卫（首写吸收）；backfill 本体 10k 单元 ≈ 扫描 13ms +
    // 单事务写 7765 行 ≈ 260ms。写入仍收进单事务：免 7765 次 autocommit，
    // 且全有或全无原子。扫描/推导在事务外（不拉长写锁持有时间）。
    let tx = conn.transaction()?;
    for (id, origin, metadata) in &rows {
        // 已带标注 → 跳过（first-write-wins）
        if serde_json::from_str::<Value>(metadata)
            .map(|v| v.get("epistemics").is_some())
            .unwrap_or(false)
        {
            continue;
        }
        match derive_epistemics(origin, metadata) {
            Some(ep) => {
                let merged = set_epistemics(metadata, &ep);
                tx.execute(
                    "UPDATE semantic_units SET metadata_json = ?3
                      WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id, id, merged],
                )?;
                units_annotated += 1;
            }
            None => skipped_unknown += 1,
        }
    }
    tx.commit()?;
    Ok(EpistemicsBackfillReport {
        units_scanned: rows.len(),
        units_annotated,
        skipped_unknown,
    })
}

/// 归因反推（仅回填用；生产点在创建/转正时直写）：distill metadata >
/// 文档 metadata > gate metadata > note/observe origin；不可判 → None。
fn derive_epistemics(origin: &str, metadata: &str) -> Option<Value> {
    let m: Value = serde_json::from_str(metadata).unwrap_or(json!({}));
    if m.get("distill").is_some() {
        return Some(epistemics(
            "user",
            "human_accepted",
            json!({
                "candidate_id": m["distill"].get("candidate_id").cloned().unwrap_or(Value::Null),
                "msg_seq": m["distill"].get("msg_seq").cloned().unwrap_or(Value::Null),
            }),
        ));
    }
    if let Some(doc) = m.get("document_id") {
        return Some(epistemics(
            "document",
            "ingested",
            json!({ "document_id": doc.clone() }),
        ));
    }
    if m.get("gate").is_some() {
        return Some(epistemics(
            "observed",
            "gate_learned",
            json!({ "trace_id": m.get("trace_id").cloned().unwrap_or(Value::Null) }),
        ));
    }
    if origin.starts_with("note://") {
        return Some(epistemics("note", "proposed", json!({})));
    }
    if origin.starts_with("observe://") {
        return Some(epistemics("observed", "gate_learned", json!({})));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
             VALUES ('su_m1', 'ws', 'learning', '某 客户 偏好', 'x', 'o', 't', 't', 't')",
            [],
        )
        .unwrap();
        c
    }

    #[test]
    fn mute_then_unmute_roundtrip() {
        let mut c = conn();
        let rep = mute_semantic(&mut c, "ws", "su_m1").unwrap();
        assert!(rep.muted);
        assert!(is_muted(&c, "ws", "su_m1").unwrap());

        // FTS 重建口径：muted 单元不再入索引
        let indexed: i64 = {
            let rep = crate::store::backup::rebuild(&c).unwrap();
            rep.semantic_units
        };
        assert_eq!(indexed, 0);

        unmute_semantic(&mut c, "ws", "su_m1").unwrap();
        assert!(!is_muted(&c, "ws", "su_m1").unwrap());
        let rep = crate::store::backup::rebuild(&c).unwrap();
        assert_eq!(rep.semantic_units, 1);
    }

    #[test]
    fn mute_missing_memory_is_404() {
        let mut c = conn();
        let err = mute_semantic(&mut c, "ws", "su_nope").unwrap_err();
        assert!(matches!(err, CogMemError::NotFound(_)));
        // 跨工作区不可静音他人记忆
        let err = mute_semantic(&mut c, "other-ws", "su_m1").unwrap_err();
        assert!(matches!(err, CogMemError::NotFound(_)));
    }

    fn seed_states(c: &Connection) {
        for (id, lc) in [
            ("su_old", "active"),
            ("su_new", "active"),
            ("su_drf", "draft"),
            ("su_sup", "superseded"),
        ] {
            c.execute(
                "INSERT INTO semantic_units
                   (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state,
                    created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'ws', 'fact', ?1, 'x', 'o', ?2, 't', 't', 't')",
                params![id, lc],
            )
            .unwrap();
        }
    }

    /// 治理级 supersede：状态迁移 + superseded_by 指针 + evolves/replaces 边 +
    /// RYOW SemanticRemove；FTS 重建口径 superseded 不入索引。
    #[test]
    fn supersede_semantic_chains_and_removes_from_index() {
        let c = conn();
        seed_states(&c);
        let mut outbox = Vec::new();
        let rep = supersede_semantic(&c, "ws", "su_old", "su_new", &mut outbox).unwrap();
        assert!(rep.superseded);
        assert_eq!(rep.superseded_by, "su_new");
        assert_eq!(rep.unit_type, "fact");
        let (st, by): (String, Option<String>) = c
            .query_row(
                "SELECT lifecycle_state, superseded_by FROM semantic_units WHERE id='su_old'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(st, "superseded");
        assert_eq!(by.as_deref(), Some("su_new"));
        let edges: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges
                  WHERE from_id='su_old' AND to_id='su_new'
                    AND edge_family='evolves' AND edge_kind='replaces'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edges, 1, "演化链边");
        assert!(
            outbox
                .iter()
                .any(|e| matches!(e, ProjectionEvent::SemanticRemove { id, .. } if id == "su_old")),
            "RYOW：旧版必须推 SemanticRemove"
        );
        // FTS 重建口径：su_m1(draft)+su_new(active)+su_drf(draft) 入索引，
        // su_old/su_sup(superseded) 不入
        let indexed = crate::store::backup::rebuild(&c).unwrap().semantic_units;
        assert_eq!(indexed, 3, "superseded 不入索引");
    }

    /// 治理级 supersede 校验：自取代/旧不存在/跨区/旧非 active/新不存在/新非 active。
    #[test]
    fn supersede_semantic_validation() {
        let c = conn();
        seed_states(&c);
        let mut outbox = Vec::new();
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_old", "su_old", &mut outbox),
            Err(CogMemError::Invalid(_))
        ));
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_nope", "su_drf", &mut outbox),
            Err(CogMemError::NotFound(_))
        ));
        // 跨工作区看不到旧记忆
        assert!(matches!(
            supersede_semantic(&c, "other-ws", "su_old", "su_drf", &mut outbox),
            Err(CogMemError::NotFound(_))
        ));
        // 旧非 active → Conflict
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_drf", "su_old", &mut outbox),
            Err(CogMemError::Conflict(_))
        ));
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_sup", "su_old", &mut outbox),
            Err(CogMemError::Conflict(_))
        ));
        // 新不存在 → NotFound；新已 superseded → Conflict
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_old", "su_nope", &mut outbox),
            Err(CogMemError::NotFound(_))
        ));
        assert!(matches!(
            supersede_semantic(&c, "ws", "su_old", "su_sup", &mut outbox),
            Err(CogMemError::Conflict(_))
        ));
        // draft 作新 allowed（draft 检索可见）；成功后旧退出
        let rep = supersede_semantic(&c, "ws", "su_old", "su_drf", &mut outbox).unwrap();
        assert_eq!(rep.superseded_by, "su_drf");
    }

    /// set_epistemics 加性合并：既有键保留；非法 JSON 按空对象。
    #[test]
    fn set_epistemics_merges_additively() {
        let merged = set_epistemics(
            r#"{"distill":{"candidate_id":"dc_1"}}"#,
            &epistemics("user", "human_accepted", json!({"msg_seq": 3})),
        );
        let v: Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(v["distill"]["candidate_id"], "dc_1", "既有键保留");
        assert_eq!(v["epistemics"]["speaker"], "user");
        assert_eq!(v["epistemics"]["adoption"], "human_accepted");
        assert_eq!(v["epistemics"]["basis"]["msg_seq"], 3);
        // 非法 JSON → 空对象底座
        let v2: Value =
            serde_json::from_str(&set_epistemics("not-json", &epistemics("note", "proposed", json!({}))))
                .unwrap();
        assert_eq!(v2["epistemics"]["speaker"], "note");
    }

    /// 回填推导矩阵 + first-write-wins + 幂等。
    #[test]
    fn backfill_epistemics_derives_and_skips() {
        let mut c = conn(); // fixture su_m1：origin 'o' 无 metadata → 不可判
        for (id, origin, meta) in [
            ("su_d1", "thread://t1", r#"{"distill":{"candidate_id":"dc_1","msg_seq":3}}"#),
            ("su_doc", "ingest://a.md#0", r#"{"document_id":"doc_1"}"#),
            ("su_g1", "observe://e1", r#"{"gate":"surprise","trace_id":"tr_1"}"#),
            ("su_n1", "note://desktop", "{}"),
            ("su_x1", "mystery://x", "{}"),
            (
                "su_have",
                "thread://t2",
                r#"{"epistemics":{"speaker":"note","adoption":"digest_promoted","basis":{}}}"#,
            ),
        ] {
            c.execute(
                "INSERT INTO semantic_units
                   (id, workspace_id, unit_type, gist, content_sha256, origin_uri, metadata_json,
                    lifecycle_state, created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'ws', 'learning', ?1, 'x', ?2, ?3, 'active', 't', 't', 't')",
                params![id, origin, meta],
            )
            .unwrap();
        }
        let rep = backfill_epistemics(&mut c, "ws").unwrap();
        assert_eq!(rep.units_annotated, 4, "{rep:?}");
        assert_eq!(rep.skipped_unknown, 2, "{rep:?}（su_m1 与 su_x1 不可判）");

        let get = |id: &str| -> Value {
            let s: String = c
                .query_row(
                    "SELECT metadata_json FROM semantic_units WHERE id=?1",
                    params![id],
                    |r| r.get(0),
                )
                .unwrap();
            serde_json::from_str(&s).unwrap()
        };
        assert_eq!(get("su_d1")["epistemics"]["adoption"], "human_accepted");
        assert_eq!(get("su_d1")["epistemics"]["basis"]["candidate_id"], "dc_1");
        assert_eq!(get("su_doc")["epistemics"]["speaker"], "document");
        assert_eq!(get("su_g1")["epistemics"]["adoption"], "gate_learned");
        assert_eq!(get("su_n1")["epistemics"]["speaker"], "note");
        // first-write-wins：既有进阶态不动
        assert_eq!(get("su_have")["epistemics"]["adoption"], "digest_promoted");
        // 幂等重跑：零写入；不可判的两条仍被诚实重计（不猜，也不抹计数）
        let rep2 = backfill_epistemics(&mut c, "ws").unwrap();
        assert_eq!(rep2.units_annotated, 0);
        assert_eq!(rep2.skipped_unknown, 2, "su_m1/su_x1 仍不可判，重跑如实重计");
    }
}
