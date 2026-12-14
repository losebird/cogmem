//! 自动化认知与安全黄金评测集（SPEC §6 Phase 1 验收门禁）。
//!
//! 覆盖：并发 observe 原子 seq、>8KB 卸载、写前脱敏、today.md 分节防互冲、
//! 级联 Tombstone 擦除、索引删除后 rebuild 100% 恢复。

use std::path::PathBuf;

use cogmem_core::error::CogMemError;
use cogmem_core::store::actor::ObserveRequest;
use cogmem_core::store::db::Engine;
use cogmem_core::store::{vfs, working_memory};

fn temp_engine(tag: &str) -> (Engine, PathBuf) {
    let dir = std::env::temp_dir().join(format!("cogmem-golden-{tag}-{}", ulid::Ulid::new()));
    let engine = Engine::open(&dir).expect("engine open");
    (engine, dir)
}

fn observe_req(stream: &str, event_type: &str, input: serde_json::Value) -> ObserveRequest {
    ObserveRequest {
        workspace_id: "ws-golden".into(),
        stream_id: stream.into(),
        caller_id: "golden-eval".into(),
        event_type: event_type.into(),
        actor: "evaluator".into(),
        input_json: input,
        expected_outcome: String::new(),
        actual_outcome: String::new(),
        origin_uri: "eval://golden".into(),
        surprise_score: 0.0,
        novelty_flag: false,
        tool_chain_sig: String::new(),
        causal_parents: vec![],
    }
}

/// 门禁：多并发 observe 原子 seq 零冲突（SPEC §6 Phase 1）。
#[test]
fn golden_concurrent_observe_atomic_seq() {
    let (engine, dir) = temp_engine("seq");
    let handle = engine.writer().clone();

    let mut joins = Vec::new();
    for i in 0..32 {
        let h = handle.clone();
        joins.push(std::thread::spawn(move || {
            let mut req = observe_req("stream-hot", "turn", serde_json::json!({"i": i}));
            req.actual_outcome = format!("outcome-{i}");
            h.observe(req).expect("observe ok")
        }));
    }
    let mut seqs: Vec<i64> = joins.into_iter().map(|j| j.join().unwrap().seq).collect();
    seqs.sort_unstable();
    let expected: Vec<i64> = (1..=32).collect();
    assert_eq!(seqs, expected, "seq must be atomic, monotonic, zero-conflict");

    // 多流互不干扰：另一条流也从 1 开始
    let r = handle.observe(observe_req("stream-b", "turn", serde_json::json!({}))).unwrap();
    assert_eq!(r.seq, 1);

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁：>8KB 载荷卸载 + 写前脱敏（SPEC §0.2 铁律 1）。
#[test]
fn golden_offload_and_redaction() {
    let (engine, dir) = temp_engine("offload");
    let big = "数".repeat(4000); // >8KB UTF-8
    let mut req = observe_req("stream-off", "tool_result", serde_json::json!({
        "card": "6222 0202 0000 1234 567",
        "api_key": "sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789",
    }));
    req.actual_outcome = big;

    let result = engine.writer().observe(req).unwrap();
    assert!(result.offloaded, "actual_outcome >8KB must be offloaded");
    assert!(result.artifact_sha256.is_some());
    assert!(result.redacted, "PII must be redacted before write");
    assert!(result.redaction_hits.contains(&"card".to_string()));
    assert!(result.redaction_hits.contains(&"secret_kv".to_string()));

    // artifact 文件真实存在且内容完整
    let sha = result.artifact_sha256.clone().unwrap();
    let art_path = dir.join("artifacts").join(&sha);
    assert!(art_path.exists(), "artifact file must exist");
    let art = std::fs::read(&art_path).unwrap();
    assert!(art.len() > 8 * 1024);

    // DB 行：actual_outcome 已清空、脱敏标记落库、原文银行卡号不存在
    let conn = engine.read_conn().unwrap();
    let row: (String, String, i64) = conn
        .query_row(
            "SELECT actual_outcome, input_json, redacted FROM event_traces WHERE id = ?1",
            [&result.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert!(row.0.is_empty());
    assert_eq!(row.2, 1);
    assert!(!row.1.contains("6222"), "raw card number must not be stored");
    assert!(!row.1.contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"));

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁：today.md 分节不互冲（revision 乐观锁 + 置顶区 800 字上限）。
#[test]
fn golden_working_memory_no_clobber() {
    let (engine, dir) = temp_engine("wm");
    let writer = engine.writer().clone();

    // 人工置顶（admin 路径）
    let wm = writer
        .working_memory_put(
            "ws-golden",
            working_memory::WorkingMemoryPutReq {
                space_id: None,
                human_pinned_md: Some("📌 本周目标：完成 M1 底座".into()),
                ai_brief_md: None,
                expected_revision: 1,
            },
        )
        .unwrap();
    assert_eq!(wm.revision, 2);

    // AI 晨报只写 ai_brief，置顶区必须原样保留
    let wm2 = writer
        .working_memory_put(
            "ws-golden",
            working_memory::WorkingMemoryPutReq {
                space_id: None,
                human_pinned_md: None,
                ai_brief_md: Some("昨日进展：…".into()),
                expected_revision: 2,
            },
        )
        .unwrap();
    assert_eq!(wm2.human_pinned_md, "📌 本周目标：完成 M1 底座");
    assert_eq!(wm2.ai_brief_md, "昨日进展：…");
    assert_eq!(wm2.revision, 3);

    // 过期 revision → Conflict（防互相覆盖）
    let stale = writer.working_memory_put(
        "ws-golden",
        working_memory::WorkingMemoryPutReq {
            space_id: None,
            human_pinned_md: Some("冲突写入".into()),
            ai_brief_md: None,
            expected_revision: 2,
        },
    );
    assert!(matches!(stale, Err(CogMemError::Conflict(_))));

    // VFS 投影 /working/today.md 同时含两节
    let conn = engine.read_conn().unwrap();
    let today = vfs::render_today(&conn, "ws-golden", "default").unwrap();
    assert!(today.contains("📌 本周目标"));
    assert!(today.contains("昨日进展"));

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁：级联 redact 清理衍生记忆且事件打 Tombstone（SPEC §0.2 铁律 1）。
#[test]
fn golden_cascade_tombstone_redact() {
    let (engine, dir) = temp_engine("redact");
    let writer = engine.writer().clone();

    let obs = writer
        .observe(observe_req("stream-secret", "turn", serde_json::json!({"q": "客户手机号"})))
        .unwrap();

    // 种子：一条衍生 semantic_unit + lineage 边（模拟蒸馏产物）
    {
        let conn = engine.read_conn().unwrap();
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
             VALUES ('su-derived', 'ws-golden', 'learning', '从 stream-secret 蒸馏的学习', 'x', 'eval://golden', 't', 't', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES ('ce_1', 'ws-golden', ?1, 'su-derived', 'lineage', 'crystallized_from', 't')",
            [&obs.id],
        )
        .unwrap();
        // 存活 peer 记忆 + 指向衍生单位的 associate 边（隐私优先：须级联移除）
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
             VALUES ('su-peer', 'ws-golden', 'learning', '与衍生单位相关的对侧记忆', 'x', 'eval://golden', 't', 't', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES ('ce_2', 'ws-golden', 'su-peer', 'su-derived', 'associate', 'related', 't')",
            [],
        )
        .unwrap();
    }

    // 预览：应报告 1 事件 + 1 衍生记忆
    let conn = engine.read_conn().unwrap();
    let preview = cogmem_core::store::actor::redact_preview(&conn, "ws-golden", "stream-secret").unwrap();
    assert_eq!(preview.events, 1);
    assert_eq!(preview.derived_semantic_units, 1);
    drop(conn);

    // 提交擦除
    let report = writer.redact_commit("ws-golden", "stream-secret").unwrap();
    assert_eq!(report.events_tombstoned, 1);
    assert_eq!(report.semantic_removed, 1);

    // 真相源验证：事件成 tombstone 且内容清空；衍生记忆被删；血缘边被清
    let conn = engine.read_conn().unwrap();
    let (etype, input, actual): (String, String, String) = conn
        .query_row(
            "SELECT event_type, input_json, actual_outcome FROM event_traces WHERE id = ?1",
            [&obs.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(etype, "tombstone");
    assert_eq!(input, "{}");
    assert!(actual.is_empty());

    let su_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM semantic_units WHERE id = 'su-derived'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(su_count, 0);

    let edge_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges WHERE id = 'ce_1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(edge_count, 0);

    // associate 边级联：指向被擦除衍生单位的关联边一并移除（不留悬边），
    // 存活 peer 记忆本身不受影响
    let assoc_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges WHERE id = 'ce_2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(assoc_count, 0);
    let peer_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM semantic_units WHERE id = 'su-peer'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(peer_count, 1);

    // 擦除后重建索引不崩溃且计数一致
    let rep = writer.rebuild().unwrap();
    assert_eq!(rep.traces_indexed, 0, "tombstoned traces must not be indexed");

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁：删除索引后 rebuild 100% 恢复（SPEC §7 KPI）。
#[test]
fn golden_rebuild_recovers_index() {
    let (engine, dir) = temp_engine("rebuild");
    let writer = engine.writer().clone();

    writer
        .observe(observe_req("stream-rb", "turn", serde_json::json!({"t": "采购制度 红线"})))
        .unwrap();
    {
        let conn = engine.read_conn().unwrap();
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
             VALUES ('su-rb', 'ws-golden', 'fact', '采购制度 红线 全量 命中', 'x', 'eval://golden', 't', 't', 't')",
            [],
        )
        .unwrap();
    }
    writer.rebuild().unwrap();

    // 模拟索引库损坏：直接删掉 FTS 投影表
    {
        let conn = engine.read_conn().unwrap();
        conn.execute_batch("DROP TABLE search_fts;").unwrap();
    }
    let hits_before = cogmem_core::store::backup::search(
        &engine.read_conn().unwrap(),
        "ws-golden",
        "采购制度",
        None,
    )
    .unwrap_err();
    assert!(matches!(hits_before, CogMemError::Db(_)));

    // 一键重建
    let rep = writer.rebuild().unwrap();
    assert!(rep.semantic_indexed >= 1);
    assert!(rep.traces_indexed >= 1);

    // 恢复率 100%：检索重新可用且命中真相源数据
    let hits = cogmem_core::store::backup::search(
        &engine.read_conn().unwrap(),
        "ws-golden",
        "采购制度",
        None,
    )
    .unwrap();
    assert!(!hits.is_empty(), "index must be fully recoverable from truth source");
    assert!(hits.iter().any(|h| h.ref_id == "su-rb"));

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁：RYOW（铁律 6）——observe 提交后无需任何 rebuild，检索立即可见
/// （Projection Outbox 同步 drain）。
#[test]
fn golden_ryow_observe_searchable_immediately() {
    let (engine, dir) = temp_engine("ryow");
    let writer = engine.writer().clone();

    let obs = writer
        .observe(observe_req("stream-ryow", "turn", serde_json::json!({"t": "即时检索 验证"})))
        .unwrap();

    let hits = cogmem_core::store::backup::search(
        &engine.read_conn().unwrap(),
        "ws-golden",
        "即时检索",
        None,
    )
    .unwrap();
    assert!(
        hits.iter().any(|h| h.ref_id == obs.id),
        "RYOW violated: written trace not immediately searchable"
    );

    // 擦除后同样立即可见（Outbox TraceRemove）
    writer.redact_commit("ws-golden", "stream-ryow").unwrap();
    let hits2 = cogmem_core::store::backup::search(
        &engine.read_conn().unwrap(),
        "ws-golden",
        "即时检索",
        None,
    )
    .unwrap();
    assert!(
        !hits2.iter().any(|h| h.ref_id == obs.id),
        "tombstoned trace must vanish from index immediately"
    );

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁：投影状态 —— fts5 + hawdb 双投影均挂载且版本最新（版本守卫）。
#[test]
fn golden_projection_status_dual_engine() {
    let (engine, dir) = temp_engine("proj");
    let status = engine.projection_status().unwrap();
    assert_eq!(status.schema_version, cogmem_core::store::projection::PROJECTION_SCHEMA_VERSION);

    let fts = status.projections.iter().find(|p| p.name == "fts5").expect("fts5 projection");
    assert!(fts.up_to_date, "fts5 must be at schema version");

    let hawdb = status
        .projections
        .iter()
        .find(|p| p.name == "hawdb")
        .expect("hawdb projection must mount on this machine");
    assert!(hawdb.up_to_date, "hawdb must be at schema version");

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁：OKF 加密灾备包往返 —— 导出 → 新引擎恢复 → 数据一致；错误口令拒绝。
#[test]
fn golden_okf_encrypted_roundtrip() {
    use cogmem_core::store::okf::{ExportOptions, decrypt_package, encrypt_package};

    let (engine_a, dir_a) = temp_engine("okf-a");
    let writer_a = engine_a.writer().clone();

    // 种子：trace + semantic unit + working memory
    let obs = writer_a
        .observe(observe_req("stream-okf", "turn", serde_json::json!({"q": "灾备 验证"})))
        .unwrap();
    {
        let conn = engine_a.read_conn().unwrap();
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
             VALUES ('su-okf', 'ws-golden', 'fact', '灾备 恢复 验证', 'x', 'eval://golden', 't', 't', 't')",
            [],
        )
        .unwrap();
    }
    writer_a
        .working_memory_put(
            "ws-golden",
            working_memory::WorkingMemoryPutReq {
                space_id: None,
                human_pinned_md: Some("📌 灾备置顶".into()),
                ai_brief_md: Some("晨报".into()),
                expected_revision: 1,
            },
        )
        .unwrap();

    // 导出（加密，含 traces）
    let manifest = engine_a
        .export_package(
            "ws-golden",
            &ExportOptions {
                include_traces: true,
                plain: false,
            },
        )
        .unwrap();
    let su_table = manifest.tables.iter().find(|t| t.table == "semantic_units").unwrap();
    assert_eq!(su_table.rows.len(), 1);
    // 导出保真：文本列必须是 JSON 字符串（rusqlite ValueRef::Text 是 &[u8] 的回归防线）
    assert_eq!(su_table.rows[0][0], Some(serde_json::json!("su-okf")));
    let pkg = encrypt_package(&manifest, "灾备口令-test").unwrap();

    // 恢复到全新引擎
    let (engine_b, dir_b) = temp_engine("okf-b");
    let report = engine_b.restore(&pkg, "灾备口令-test").unwrap();
    assert!(report.rows_inserted.get("semantic_units") == Some(&1));
    assert!(report.rows_inserted.get("event_traces") == Some(&1));

    // 数据一致性：semantic unit / working memory / trace 全部到位
    let conn_b = engine_b.read_conn().unwrap();
    let gist: String = conn_b
        .query_row(
            "SELECT gist FROM semantic_units WHERE id = 'su-okf'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(gist, "灾备 恢复 验证");
    let pinned: String = conn_b
        .query_row(
            "SELECT human_pinned_md FROM working_memory WHERE workspace_id = 'ws-golden'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pinned, "📌 灾备置顶");
    let trace_seq: i64 = conn_b
        .query_row(
            "SELECT seq FROM event_traces WHERE id = ?1",
            [&obs.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(trace_seq, 1);

    // 恢复后 RYOW：投影已重建，检索立即可用
    let hits = cogmem_core::store::backup::search(&conn_b, "ws-golden", "灾备", None).unwrap();
    assert!(!hits.is_empty(), "restored data must be immediately searchable");

    // 错误口令 → 拒绝（GCM 认证失败）
    let bad = engine_b.restore(&pkg, "错误口令");
    assert!(matches!(bad, Err(CogMemError::Invalid(_))));

    // 明文导出变体可被直接解析（开放可读格式）
    let plain_manifest = engine_a
        .export_package(
            "ws-golden",
            &ExportOptions {
                include_traces: false,
                plain: true,
            },
        )
        .unwrap();
    assert_eq!(plain_manifest.format, "cogmem-okf");
    let _ = decrypt_package; // 加密路径已在上方覆盖

    drop(engine_a);
    drop(engine_b);
    std::fs::remove_dir_all(&dir_a).ok();
    std::fs::remove_dir_all(&dir_b).ok();
}

/// Zero-LLM 模式：未配置任何模型 Key，observe/检索/VFS/today.md 全链路可用
/// （本测试即在无 Key 环境运行，天然覆盖铁律 8）。
#[test]
fn golden_zero_llm_mode_full_path() {
    let (engine, dir) = temp_engine("zero-llm");
    let writer = engine.writer().clone();

    // observe → 检索 → VFS → working memory，全程无 LLM 依赖
    let obs = writer
        .observe(observe_req("stream-z", "turn", serde_json::json!({"hello": "世界"})))
        .unwrap();
    assert!(obs.seq >= 1);

    writer.rebuild().unwrap();
    let hits = cogmem_core::store::backup::search(
        &engine.read_conn().unwrap(),
        "ws-golden",
        "hello",
        None,
    )
    .unwrap();
    assert!(!hits.is_empty());

    let conn = engine.read_conn().unwrap();
    let entries = vfs::ls(&conn, "ws-golden", "/").unwrap();
    assert!(entries.iter().any(|e| e.name == "working"));
    let today = vfs::cat(&conn, "ws-golden", "/working/today.md", None, &engine.artifacts_dir().to_path_buf()).unwrap();
    assert!(today.contains("今日工作记忆"));
    let trace = vfs::cat(&conn, "ws-golden", &format!("/traces/stream-z/{:06}.txt", obs.seq), None, &engine.artifacts_dir().to_path_buf()).unwrap();
    assert!(trace.contains("hello"));

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}// ════════════════════════════════════════════════════════════════════
// Phase 2 验收门禁（SPEC §6）：本体消歧 / 单调规则 / 恶意表达式 / 僵局隔离
// ════════════════════════════════════════════════════════════════════

use cogmem_core::cognition::arbiter::{
    MAX_PROBE_HOPS, PrecheckRequest, ResolveRequest, SkillMatchRequest, list_pending, precheck,
    resolve_intervention, skill_match,
};
use cogmem_core::cognition::context_assembler::{Intent, assemble};
use cogmem_core::ontology::entity_resolver::{InstanceRegistration, register_instance};
use cogmem_core::ontology::hop_planner::plan_multi_hop;
use cogmem_core::ontology::policy_compiler::{PolicyInput, compile_and_store, propose_policy};
use cogmem_core::ontology::policy_eval::{Decision, PolicyFacts, evaluate};
use cogmem_core::ontology::sync_schema::{
    ActionSchema, FieldSchema, ObjectSchema, SchemaSyncInput, sync_schema,
};
use std::collections::BTreeMap;

fn obj_id(conn: &rusqlite::Connection, system: &str, name: &str) -> String {
    conn.query_row(
        "SELECT id FROM world_objects WHERE workspace_id='ws-golden' AND system_id=?1 AND name=?2",
        rusqlite::params![system, name],
        |r| r.get(0),
    )
    .unwrap()
}

fn customer_sync(system: &str) -> SchemaSyncInput {
    SchemaSyncInput {
        system_id: system.into(),
        account_fingerprint: String::new(),
        objects: vec![ObjectSchema {
            name: "customer".into(),
            display_name: "客户".into(),
            primary_key: "id".into(),
            aliases: vec![],
            fields: vec![
                FieldSchema { name: "id".into(), field_type: "string".into(), enum_values: vec![] },
                FieldSchema { name: "tax_id".into(), field_type: "string".into(), enum_values: vec![] },
            ],
        }],
        links: vec![],
        actions: vec![],
    }
}

fn tax_keys(tax: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    m.insert("tax_id".to_string(), tax.to_string());
    m
}

/// 门禁 1：CRM crm_881 与 ERP erp_204 经 entity_xref 消歧后多跳查询 100% 连通。
#[test]
fn golden_entity_xref_multihop_connectivity() {
    let (engine, dir) = temp_engine("xref");
    {
        let mut conn = engine.read_conn().unwrap();
        sync_schema(&mut conn, "ws-golden", &customer_sync("crm")).unwrap();
        sync_schema(&mut conn, "ws-golden", &customer_sync("erp")).unwrap();
    }
    let (crm_obj, erp_obj) = {
        let conn = engine.read_conn().unwrap();
        (obj_id(&conn, "crm", "customer"), obj_id(&conn, "erp", "customer"))
    };

    // 同一税号注册到两个系统
    let r1 = {
        let mut conn = engine.read_conn().unwrap();
        register_instance(
            &mut conn,
            "ws-golden",
            &InstanceRegistration {
                system_id: "crm".into(),
                object_id: crm_obj.clone(),
                object_type: "customer".into(),
                canonical_name: "深圳市鹅厂科技有限公司".into(),
                external_pk: "crm_881".into(),
                aliases: vec!["鹅厂".into()],
                match_keys: tax_keys("91440300TXY"),
            },
        )
        .unwrap()
    };
    let r2 = {
        let mut conn = engine.read_conn().unwrap();
        register_instance(
            &mut conn,
            "ws-golden",
            &InstanceRegistration {
                system_id: "erp".into(),
                object_id: erp_obj.clone(),
                object_type: "customer".into(),
                canonical_name: "鹅厂科技".into(),
                external_pk: "erp_204".into(),
                aliases: vec![],
                match_keys: tax_keys("91440300TXY"),
            },
        )
        .unwrap()
    };
    assert_eq!(
        r1.canonical_entity_id, r2.canonical_entity_id,
        "same tax_id must resolve to one entity"
    );
    assert!(r1.created_entity && !r2.created_entity);
    assert!(r2.matched_keys.contains(&"tax_id".to_string()));

    // 多跳连通：从 CRM 客户出发可达 ERP 客户
    let conn = engine.read_conn().unwrap();
    let plan = plan_multi_hop(&conn, "ws-golden", "crm", "crm_881", "customer")
        .unwrap()
        .expect("multi-hop plan must connect");
    let systems: Vec<&str> = plan.iter().map(|l| l.system_id.as_str()).collect();
    assert!(systems.contains(&"crm") && systems.contains(&"erp"), "plan={systems:?}");
    assert!(plan.iter().all(|l| l.verified), "all legs must be verified");

    // 仅名称相似（无确定性键命中）→ 只产生待审提案，不自动合并
    let r3 = {
        let mut conn = engine.read_conn().unwrap();
        register_instance(
            &mut conn,
            "ws-golden",
            &InstanceRegistration {
                system_id: "oa".into(),
                object_id: crm_obj.clone(),
                object_type: "customer".into(),
                canonical_name: "深圳市鹅厂科技有限公司".into(),
                external_pk: "oa_9".into(),
                aliases: vec![],
                match_keys: BTreeMap::new(),
            },
        )
        .unwrap()
    };
    assert!(r3.created_entity, "name-only match must NOT auto-merge");
    let pid = r3
        .merge_proposal_id
        .expect("name-similarity must raise a merge proposal");
    let (kind, status): (String, String) = conn
        .query_row(
            "SELECT proposal_kind, status FROM world_proposals WHERE id=?1",
            [&pid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(kind, "entity_merge");
    assert_eq!(status, "pending");

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁 2：下级放宽 Company 红线被拦截；裁决 deny > require。
#[test]
fn golden_policy_monotonic_and_deny_beats_require() {
    let (engine, dir) = temp_engine("policy");

    // Company 红线：金额>5万 且 缺特批单号 → deny
    let red_line = PolicyInput {
        scope_tier: "company".into(),
        effect: "deny".into(),
        title: "禁止跳过特批过审".into(),
        rule_text: "《2026采购制度》第12条".into(),
        rule_expr_json: Some(serde_json::json!({"and": [
            {">": [{"var": "amount"}, 50000]},
            {"==": [{"var": "special_approval_no"}, null]}
        ]})),
        target_object_id: Some("obj_order".into()),
        target_action_id: Some("act_approve".into()),
        doc_uri: "doc://采购制度#12".into(),
        effective_from: None,
        effective_to: None,
    };
    let stored = {
        let mut conn = engine.read_conn().unwrap();
        compile_and_store(&mut conn, "ws-golden", &red_line).unwrap()
    };
    assert_eq!(stored.lifecycle_state, "active");

    // 下级 Workspace 试图把红线放宽成 require → 必须被拦截
    let mut relax = red_line.clone();
    relax.scope_tier = "workspace".into();
    relax.effect = "require".into();
    relax.title = "本工作区过审只需确认".into();
    let mut conn = engine.read_conn().unwrap();
    let err = compile_and_store(&mut conn, "ws-golden", &relax).unwrap_err();
    assert!(
        matches!(err, CogMemError::Forbidden(_)),
        "relaxation must be blocked: {err:?}"
    );

    // 下级追加更严的 deny → 放行
    let mut tighten = red_line.clone();
    tighten.scope_tier = "workspace".into();
    tighten.effect = "deny".into();
    tighten.title = "本工作区同样禁止".into();
    assert!(compile_and_store(&mut conn, "ws-golden", &tighten).is_ok());

    // 求值裁决：红线命中 + require 同时命中 → Deny 压过 RequireConfirm
    let require_p = PolicyInput {
        scope_tier: "company".into(),
        effect: "require".into(),
        title: "大额需确认".into(),
        rule_text: "金额>1万需人工确认".into(),
        rule_expr_json: Some(serde_json::json!({">": [{"var": "amount"}, 10000]})),
        target_object_id: Some("obj_order".into()),
        target_action_id: Some("act_approve".into()),
        doc_uri: "doc://报销手册#3".into(),
        effective_from: None,
        effective_to: None,
    };
    {
        let mut c = engine.read_conn().unwrap();
        compile_and_store(&mut c, "ws-golden", &require_p).unwrap();
    }
    let conn = engine.read_conn().unwrap();
    let v = evaluate(
        &conn,
        "ws-golden",
        &PolicyFacts {
            object_id: Some("obj_order".into()),
            action_id: Some("act_approve".into()),
            params: serde_json::json!({"amount": 80000}),
        },
    )
    .unwrap();
    assert_eq!(v.decision, Decision::Deny, "deny must outweigh require");
    assert_eq!(v.matched[0].effect, "deny");
    assert!(
        v.matched.iter().any(|c| c.doc_uri == "doc://采购制度#12"),
        "citation must carry 制度原文锚点"
    );

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁 3：恶意 rule_expr 被 compileChecked 拒绝（提案与直存双通道）。
#[test]
fn golden_malicious_rule_rejected_everywhere() {
    let (engine, dir) = temp_engine("malicious");
    let base = || PolicyInput {
        scope_tier: "workspace".into(),
        effect: "warn".into(),
        title: "恶意".into(),
        rule_text: "恶意".into(),
        rule_expr_json: None,
        target_object_id: None,
        target_action_id: None,
        doc_uri: String::new(),
        effective_from: None,
        effective_to: None,
    };

    // 未知操作符
    let mut p = base();
    p.rule_expr_json = Some(serde_json::json!({"rm_rf_eval": [{"var": "x"}]}));
    // 参数类型错误
    let mut p2 = base();
    p2.rule_expr_json = Some(serde_json::json!({"==": 42}));
    // 深度炸弹（> MAX_COMPILE_DEPTH=256）
    let mut deep = serde_json::json!({"var": "x"});
    for _ in 0..300 {
        deep = serde_json::json!({"and": [deep, true]});
    }
    let mut p3 = base();
    p3.rule_expr_json = Some(deep);

    let mut conn = engine.read_conn().unwrap();
    for (i, bad) in [&p, &p2, &p3].into_iter().enumerate() {
        assert!(
            compile_and_store(&mut conn, "ws-golden", bad).is_err(),
            "case {i} must be rejected"
        );
        assert!(
            propose_policy(&mut conn, "ws-golden", bad, "恶意提案").is_err(),
            "proposal case {i} must be rejected too"
        );
    }
    // 拒绝后库里没有脏数据
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM world_policies WHERE workspace_id='ws-golden'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0);
    let np: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM world_proposals WHERE workspace_id='ws-golden'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(np, 0);

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁 4：probe_hops≤2 熔断进 Impasse，按 caller_id 隔离不串台；resolve 幂等 + 409。
#[test]
fn golden_impasse_probe_hops_and_caller_isolation() {
    let (engine, dir) = temp_engine("impasse");
    {
        let mut conn = engine.read_conn().unwrap();
        // 动作带必填参数（测试故意缺失 → det<1 → 置信度不足）
        sync_schema(
            &mut conn,
            "ws-golden",
            &SchemaSyncInput {
                system_id: "oa".into(),
                account_fingerprint: String::new(),
                objects: vec![ObjectSchema {
                    name: "order".into(),
                    display_name: "订单".into(),
                    primary_key: "id".into(),
                    aliases: vec![],
                    fields: vec![FieldSchema {
                        name: "id".into(),
                        field_type: "string".into(),
                        enum_values: vec![],
                    }],
                }],
                links: vec![],
                actions: vec![ActionSchema {
                    object: "order".into(),
                    name: "approve".into(),
                    risk_level: "high".into(),
                    requires_confirmation: true,
                    input_schema: serde_json::json!({"required": ["special_approval_no"]}),
                    rule_fields: vec![],
                    preconditions: vec![],
                    hateoas_hint: String::new(),
                }],
            },
        )
        .unwrap();
    }
    let action_id: String = {
        let conn = engine.read_conn().unwrap();
        conn.query_row(
            "SELECT id FROM world_actions WHERE workspace_id='ws-golden' AND action_name='approve'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };

    let req = || PrecheckRequest {
        workspace_id: "ws-golden".into(),
        caller_id: "caller-a".into(),
        session_id: "sess-1".into(),
        object_id: Some("obj_order_x".into()),
        action_id: Some(action_id.clone()),
        params: serde_json::json!({"amount": 80000}), // 缺 special_approval_no
        risk_level: "high".into(),
        probe_system: None,
        probe_pk: None,
    };

    let resp = {
        let mut conn = engine.read_conn().unwrap();
        precheck(&mut conn, &req()).unwrap()
    };
    assert_eq!(resp.mode, "breakdown");
    assert!(resp.confidence < 0.85);
    assert!(
        resp.probe_hops_used <= MAX_PROBE_HOPS,
        "probe hops must cap at {MAX_PROBE_HOPS}"
    );
    let impasse_id = resp.impasse_id.expect("impasse must persist");

    // 幂等：同请求重复 precheck 复用同一张卡
    let resp2 = {
        let mut conn = engine.read_conn().unwrap();
        precheck(&mut conn, &req()).unwrap()
    };
    assert_eq!(resp2.impasse_id.as_deref(), Some(impasse_id.as_str()));

    // caller 隔离：A 的卡 B 看不到
    let conn = engine.read_conn().unwrap();
    assert_eq!(
        list_pending(&conn, "ws-golden", "caller-a", "sess-1").unwrap().len(),
        1
    );
    assert!(list_pending(&conn, "ws-golden", "caller-b", "sess-1").unwrap().is_empty());
    assert!(list_pending(&conn, "ws-golden", "caller-a", "sess-2").unwrap().is_empty());

    // resolve：同键幂等重放；异键 409
    let resolve_req = |key: &str| ResolveRequest {
        resolution: serde_json::json!({"pick": "confirm_override"}),
        idempotency_key: key.into(),
        resolved_by: "employee".into(),
        remember_rule: false,
    };
    let mut conn = engine.read_conn().unwrap();
    let report =
        resolve_intervention(&mut conn, "ws-golden", &impasse_id, &resolve_req("key-1")).unwrap();
    assert!(!report.replayed);
    let replay =
        resolve_intervention(&mut conn, "ws-golden", &impasse_id, &resolve_req("key-1")).unwrap();
    assert!(replay.replayed, "same key must replay");
    let err =
        resolve_intervention(&mut conn, "ws-golden", &impasse_id, &resolve_req("key-2")).unwrap_err();
    assert!(matches!(err, CogMemError::Conflict(_)), "different key must 409");

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁 4b：实体探针跳数封顶 2。
#[test]
fn golden_probe_hops_capped_at_two() {
    let (engine, dir) = temp_engine("hops");
    {
        let mut conn = engine.read_conn().unwrap();
        sync_schema(&mut conn, "ws-golden", &customer_sync("crm")).unwrap();
        let oid = obj_id(&conn, "crm", "customer");
        register_instance(
            &mut conn,
            "ws-golden",
            &InstanceRegistration {
                system_id: "crm".into(),
                object_id: oid,
                object_type: "customer".into(),
                canonical_name: "鹅厂".into(),
                external_pk: "crm_1".into(),
                aliases: vec![],
                match_keys: tax_keys("9111"),
            },
        )
        .unwrap();
    }
    let resp = {
        let mut conn = engine.read_conn().unwrap();
        precheck(
            &mut conn,
            &PrecheckRequest {
                workspace_id: "ws-golden".into(),
                caller_id: "c".into(),
                session_id: "s".into(),
                object_id: None,
                action_id: None,
                params: serde_json::json!({}),
                risk_level: "critical".into(),
                probe_system: Some("crm".into()),
                probe_pk: Some("crm_1".into()),
            },
        )
        .unwrap()
    };
    assert!(resp.probe_hops_used <= MAX_PROBE_HOPS);
    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// skill_match 严门槛：四门槛全过才 ready_to_hand；任一缺失即 breakdown。
#[test]
fn golden_skill_match_strict_gates() {
    let (engine, dir) = temp_engine("skill");
    let (action_id, object_id) = {
        let mut conn = engine.read_conn().unwrap();
        sync_schema(
            &mut conn,
            "ws-golden",
            &SchemaSyncInput {
                system_id: "oa".into(),
                account_fingerprint: String::new(),
                objects: vec![ObjectSchema {
                    name: "report".into(),
                    display_name: "日报".into(),
                    primary_key: "id".into(),
                    aliases: vec![],
                    fields: vec![],
                }],
                links: vec![],
                actions: vec![ActionSchema {
                    object: "report".into(),
                    name: "send".into(),
                    risk_level: "low".into(),
                    requires_confirmation: false,
                    input_schema: serde_json::json!({"required": ["date"]}),
                    rule_fields: vec![],
                    preconditions: vec![],
                    hateoas_hint: String::new(),
                }],
            },
        )
        .unwrap();
        let conn = engine.read_conn().unwrap();
        let action_id: String = conn
            .query_row(
                "SELECT id FROM world_actions WHERE workspace_id='ws-golden' AND action_name='send'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let object_id: String = conn
            .query_row(
                "SELECT id FROM world_objects WHERE workspace_id='ws-golden' AND name='report'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (action_id, object_id)
    };
    {
        let mut conn = engine.read_conn().unwrap();
        conn.execute(
            "INSERT INTO procedural_skills
             (id, workspace_id, name, trigger_description, target_object_id, target_action_id,
              tool_chain_sig, skill_markdown, recipe_kind, steps_json, bound_deps_json,
              source_trace_ids_json, state, success_count, failure_count, version, updated_at)
             VALUES ('skill_send', 'ws-golden', '发送日报', '发送日报给主管', ?1, ?2, '', '# 发送日报', 'deterministic_steps', '[]', '[]', '[]', 'verified', 3, 0, 1, 't')",
            rusqlite::params![object_id, action_id],
        )
        .unwrap();
    }

    let conn = engine.read_conn().unwrap();
    // 全门槛通过
    let ok = skill_match(
        &conn,
        &SkillMatchRequest {
            workspace_id: "ws-golden".into(),
            query: "发送日报给主管".into(),
            object_id: Some(object_id.clone()),
            action_id: Some(action_id.clone()),
            params: serde_json::json!({"date": "2026-12-07"}),
        },
    )
    .unwrap();
    assert_eq!(ok.mode, "ready_to_hand", "gates: {:?}", ok.gates);
    assert!(ok.semantic_score >= 0.88);

    // 缺必填参数 → params 门槛失败
    let missing = skill_match(
        &conn,
        &SkillMatchRequest {
            workspace_id: "ws-golden".into(),
            query: "发送日报给主管".into(),
            object_id: Some(object_id.clone()),
            action_id: Some(action_id.clone()),
            params: serde_json::json!({}),
        },
    )
    .unwrap();
    assert_eq!(missing.mode, "breakdown");
    assert!(!missing.gates.params);

    // 语义不匹配 → semantic 门槛失败
    let far = skill_match(
        &conn,
        &SkillMatchRequest {
            workspace_id: "ws-golden".into(),
            query: "把采购单走特批过审".into(),
            object_id: Some(object_id.clone()),
            action_id: Some(action_id.clone()),
            params: serde_json::json!({"date": "2026-12-07"}),
        },
    )
    .unwrap();
    assert_eq!(far.mode, "breakdown");
    assert!(!far.gates.semantic);

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// ContextPack 2.0：制度 100% 全量注入 + BM25 记忆归因 + 实体锚点。
#[test]
fn golden_context_pack_injection_and_attribution() {
    let (engine, dir) = temp_engine("ctxpack");
    {
        let mut conn = engine.read_conn().unwrap();
        sync_schema(&mut conn, "ws-golden", &customer_sync("crm")).unwrap();
        let oid = obj_id(&conn, "crm", "customer");
        register_instance(
            &mut conn,
            "ws-golden",
            &InstanceRegistration {
                system_id: "crm".into(),
                object_id: oid,
                object_type: "customer".into(),
                canonical_name: "鹅厂".into(),
                external_pk: "crm_881".into(),
                aliases: vec![],
                match_keys: tax_keys("91440300TXY"),
            },
        )
        .unwrap();
        compile_and_store(
            &mut conn,
            "ws-golden",
            &PolicyInput {
                scope_tier: "company".into(),
                effect: "deny".into(),
                title: "红线".into(),
                rule_text: "禁止跳过特批".into(),
                rule_expr_json: None,
                target_object_id: None,
                target_action_id: None,
                doc_uri: "doc://采购制度#12".into(),
                effective_from: None,
                effective_to: None,
            },
        )
        .unwrap();
    }
    // 写入一条可检索记忆（RYOW：observe 后立即可搜）
    let obs = engine
        .writer()
        .clone()
        .observe(observe_req(
            "stream-ctx",
            "turn",
            serde_json::json!({"t": "鹅厂 备件单 特批"}),
        ))
        .unwrap();

    let conn = engine.read_conn().unwrap();
    let pack = assemble(
        &conn,
        &Intent {
            workspace_id: "ws-golden".into(),
            query: Some("鹅厂 特批".into()),
            match_keys: tax_keys("91440300TXY"),
            ..Default::default()
        },
    )
    .unwrap();

    // 制度 100% 注入且 company 锁定
    assert_eq!(pack.policies.len(), 1);
    assert!(pack.policies[0].locked && pack.policies[0].trust_tier == "trusted_policy");
    assert!(pack.fence.trusted_policy_locked);
    // 记忆带归因标签
    assert!(!pack.memories.is_empty());
    assert!(pack.memories.iter().any(|m| m.match_reason.starts_with("bm25:")));
    // 实体锚点
    assert_eq!(pack.entities.len(), 1);
    assert_eq!(pack.entities[0].canonical_name, "鹅厂");

    let _ = obs;
    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}// ════════════════════════════════════════════════════════════════════
// Phase 3 验收门禁（SPEC §6）：双门控 / RYOW 批准即生效 / Dry-run 晋升 /
// 零新增重复记忆 / 静音 / 90 天召回 / 知识结晶与级联擦除
// ════════════════════════════════════════════════════════════════════

use cogmem_core::ontology::proposal::approve_proposal;
use cogmem_core::store::actor::redact_preview;
use cogmem_core::store::backup::search;

/// 门禁 1：批准一条 Policy 后 50ms 内检索立刻生效（RYOW）。
#[test]
fn golden_policy_approval_ryow_within_50ms() {
    let (engine, dir) = temp_engine("ryow-policy");
    let ws = "ws-golden";

    // agent 通道提案（compile_checked 已在提案阶段校验）
    let proposal_id: String = engine
        .writer()
        .write_json(move |conn| {
            let input = PolicyInput {
                scope_tier: "company".into(),
                effect: "deny".into(),
                title: "紧急备件特批红线".into(),
                rule_text: "缺特批单号禁止过审".into(),
                rule_expr_json: None,
                target_object_id: None,
                target_action_id: None,
                doc_uri: "doc://采购制度#12".into(),
                effective_from: None,
                effective_to: None,
            };
            let id = propose_policy(conn, ws, &input, "夜间蒸馏提案")?;
            Ok(serde_json::json!({ "id": id }))
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 批准（admin 通道）→ 返回即检索生效
    let t0 = std::time::Instant::now();
    let report = engine
        .writer()
        .write_json(move |conn| {
            let rep = approve_proposal(conn, ws, &proposal_id)?;
            serde_json::to_value(rep).map_err(Into::into)
        })
        .unwrap();
    assert_eq!(report["applied"], serde_json::json!(true));

    let conn = engine.read_conn().unwrap();
    let pack = assemble(
        &conn,
        &Intent {
            workspace_id: ws.into(),
            query: Some("特批".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let elapsed = t0.elapsed();
    assert!(
        pack.policies
            .iter()
            .any(|p| p.title == "紧急备件特批红线" && p.locked),
        "approved policy must be injected immediately"
    );
    assert!(
        elapsed.as_millis() < 50,
        "RYOW gate: policy searchable within 50ms after approval, took {}ms",
        elapsed.as_millis()
    );

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁 2：新 4 步工具链 3 次成功 → 夜间录像 Dry-run 回放晋升 verified；
/// 缺省参数请求被 skill_match 拒绝（SPEC §6 Phase 3）。
#[test]
fn golden_toolchain_three_successes_dryrun_promotion() {
    let (engine, dir) = temp_engine("toolchain");
    let ws = "ws-golden";

    // 本体种子：order 对象 + submit 动作（必填 amount）
    let (object_id, action_id) = {
        let mut conn = engine.read_conn().unwrap();
        sync_schema(
            &mut conn,
            ws,
            &SchemaSyncInput {
                system_id: "erp".into(),
                account_fingerprint: String::new(),
                objects: vec![ObjectSchema {
                    name: "order".into(),
                    display_name: "单据".into(),
                    primary_key: "id".into(),
                    aliases: vec![],
                    fields: vec![],
                }],
                links: vec![],
                actions: vec![ActionSchema {
                    object: "order".into(),
                    name: "submit".into(),
                    risk_level: "low".into(),
                    requires_confirmation: false,
                    input_schema: serde_json::json!({"required": ["amount"]}),
                    rule_fields: vec![],
                    preconditions: vec![],
                    hateoas_hint: String::new(),
                }],
            },
        )
        .unwrap();
        let conn = engine.read_conn().unwrap();
        (
            obj_id(&conn, "erp", "order"),
            conn.query_row(
                "SELECT id FROM world_actions WHERE workspace_id=?1 AND action_name='submit'",
                [ws],
                |r| r.get::<_, String>(0),
            )
            .unwrap(),
        )
    };

    // 3 次成功执行（首次 novelty）
    for i in 0..3 {
        let mut req = observe_req("stream-chain", "tool_result", serde_json::json!({
            "query": "提交紧急备件单",
            "object_id": object_id,
            "action_id": action_id,
            "amount": 1200
        }));
        req.novelty_flag = i == 0;
        req.tool_chain_sig = "Bash>Submit>Order".into(); // E3 质量门要求 distinct 工具 ≥2（单工具 sig 不再晋升）
        req.actual_outcome = "单据创建成功".into();
        let r = engine.writer().observe(req).unwrap();
        if i == 0 {
            assert_eq!(r.gate.decision, "novelty_trace", "首次新链路保留轨迹");
        } else {
            assert_eq!(r.gate.decision, "skip_known");
        }
        assert_eq!(r.gate.chain_success_count, i + 1);
    }

    // 夜间巩固：Dry-run 沙箱回放 → 晋升 verified + eval_runs 证据
    let reports = engine.writer().consolidate(Some(ws)).unwrap();
    assert_eq!(reports[0].skills_promoted.len(), 1, "reports: {reports:?}");
    assert!(reports[0].skills_failed_dry_run.is_empty());
    assert_eq!(reports[0].eval_runs_written, 1);
    {
        let conn = engine.read_conn().unwrap();
        let (state, passed): (String, i64) = conn
            .query_row(
                "SELECT s.state, e.passed FROM procedural_skills s JOIN eval_runs e ON e.target_id = s.id",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "verified");
        assert_eq!(passed, 1);
    }

    // skill_match：参数齐备 → ready_to_hand（Ready-to-hand 上手态）
    let conn = engine.read_conn().unwrap();
    let ok = skill_match(
        &conn,
        &SkillMatchRequest {
            workspace_id: ws.into(),
            query: "提交紧急备件单".into(),
            object_id: Some(object_id.clone()),
            action_id: Some(action_id.clone()),
            params: serde_json::json!({"amount": 1200}),
        },
    )
    .unwrap();
    assert_eq!(ok.mode, "ready_to_hand", "gates: {:?}", ok.gates);

    // 缺省参数请求被拒绝（不得裸放行）
    let missing = skill_match(
        &conn,
        &SkillMatchRequest {
            workspace_id: ws.into(),
            query: "提交紧急备件单".into(),
            object_id: Some(object_id),
            action_id: Some(action_id),
            params: serde_json::json!({}),
        },
    )
    .unwrap();
    assert_eq!(missing.mode, "breakdown");
    assert!(!missing.gates.params);

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁 3：重复已知操作零新增记忆；重复内容只递增计数。
/// 循环 50 次 = PRD §7 KPI「已知熟练操作连续 50 次不产生冗余记忆卡」口径。
#[test]
fn golden_repeated_known_ops_zero_new_memory() {
    let (engine, dir) = temp_engine("repeat");
    let ws = "ws-golden";

    for i in 0..50 {
        let mut req = observe_req("stream-routine", "tool_result", serde_json::json!({"i": i}));
        req.tool_chain_sig = "sig-routine".into();
        req.actual_outcome = "导出成功".into();
        let r = engine.writer().observe(req).unwrap();
        assert_eq!(r.gate.decision, "skip_known", "常规重复第 {i} 次");
    }
    {
        let conn = engine.read_conn().unwrap();
        let units: i64 = conn
            .query_row("SELECT COUNT(*) FROM semantic_units", [], |r| r.get(0))
            .unwrap();
        assert_eq!(units, 0, "重复已知操作必须零新增记忆");
        let sc: i64 = conn
            .query_row(
                "SELECT success_count FROM tool_chain_runs WHERE tool_chain_sig='sig-routine'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sc, 50, "只递增计数");
    }

    // 高价值纠偏学一次；同内容重复 → duplicate_count 只递增 access_count
    let mut f1 = observe_req("stream-pref", "human_edit", serde_json::json!({"note": "报表格式"}));
    f1.actual_outcome = "客户偏好：报表一律 PDF 格式".into();
    f1.surprise_score = 0.9;
    let r1 = engine.writer().observe(f1).unwrap();
    assert_eq!(r1.gate.decision, "learn_semantic");

    let mut f2 = observe_req("stream-pref", "human_edit", serde_json::json!({"note": "报表格式"}));
    f2.actual_outcome = "客户偏好：报表一律 PDF 格式".into();
    f2.surprise_score = 0.9;
    let r2 = engine.writer().observe(f2).unwrap();
    assert_eq!(r2.gate.decision, "duplicate_count");
    {
        let conn = engine.read_conn().unwrap();
        let (units, ac): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), MAX(access_count) FROM semantic_units",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(units, 1);
        assert_eq!(ac, 1);
    }

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁 4：纠偏蒸馏 RYOW 可检索；实质变化 EVOLVES 取代旧规（新旧不打架）；
/// 数值微调默认不学；ContextChips 静音即刻退出/恢复召回；级联擦除覆盖衍生记忆。
#[test]
fn golden_surprise_evolves_mute_and_cascade() {
    let (engine, dir) = temp_engine("evolve");
    let ws = "ws-golden";

    // 纠偏 1 → 学习并可检索（RYOW）
    let mut c1 = observe_req("st-evolve", "human_edit", serde_json::json!({"field": "amount_cap"}));
    c1.actual_outcome = "特批金额上限 1000 元".into();
    let r1 = engine.writer().observe(c1).unwrap();
    assert_eq!(r1.gate.decision, "learn_semantic");
    let unit1 = r1.gate.semantic_unit_id.clone().unwrap();
    {
        let conn = engine.read_conn().unwrap();
        let hits = search(&conn, ws, "特批金额上限", None).unwrap();
        assert!(hits.iter().any(|h| h.ref_id == unit1), "RYOW: 纠偏落档即刻可检索");
    }

    // 纠偏 2（实质变化 +400%）→ 新记忆 supersede 旧规，FTS 只剩新版
    let mut c2 = observe_req("st-evolve", "human_edit", serde_json::json!({"field": "amount_cap"}));
    c2.actual_outcome = "特批金额上限 5000 元".into();
    let r2 = engine.writer().observe(c2).unwrap();
    assert_eq!(r2.gate.decision, "learn_semantic");
    assert_eq!(r2.gate.superseded_ids, vec![unit1.clone()], "EVOLVES 取代旧规");
    {
        let conn = engine.read_conn().unwrap();
        let hits = search(&conn, ws, "特批金额上限", None).unwrap();
        assert!(
            !hits.iter().any(|h| h.ref_id == unit1),
            "旧规必须立即退出检索（新旧不打架）"
        );
        let state: String = conn
            .query_row(
                "SELECT lifecycle_state FROM semantic_units WHERE id = ?1",
                [&unit1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state, "superseded");
    }

    // 数值微调（+4% ≤10%）默认不学成规则
    let mut c3 = observe_req("st-evolve", "human_edit", serde_json::json!({"field": "amount_cap"}));
    c3.actual_outcome = "特批金额上限 5200 元".into();
    let r3 = engine.writer().observe(c3).unwrap();
    assert_eq!(r3.gate.decision, "skip_known");

    // 静音 → 即刻退出检索；取消静音 → 恢复（可逆治理）
    let unit2 = r2.gate.semantic_unit_id.clone().unwrap();
    engine.writer().mute_memory(ws, &unit2, true).unwrap();
    {
        let conn = engine.read_conn().unwrap();
        let hits = search(&conn, ws, "特批金额上限", None).unwrap();
        assert!(!hits.iter().any(|h| h.ref_id == unit2), "静音后不得再召回");
    }
    engine.writer().mute_memory(ws, &unit2, false).unwrap();
    {
        let conn = engine.read_conn().unwrap();
        let hits = search(&conn, ws, "特批金额上限", None).unwrap();
        assert!(hits.iter().any(|h| h.ref_id == unit2), "取消静音恢复召回");
    }

    // 级联擦除：st-evolve 流 3 条轨迹（含微调那条）全部 Tombstone，
    // 两条衍生记忆清除
    {
        let conn = engine.read_conn().unwrap();
        let preview = redact_preview(&conn, ws, "st-evolve").unwrap();
        assert_eq!(preview.events, 3);
        assert_eq!(preview.derived_semantic_units, 2);
    }
    let rep = engine.writer().redact_commit(ws, "st-evolve").unwrap();
    assert_eq!(rep.events_tombstoned, 3);
    assert_eq!(rep.semantic_removed, 2);

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁 5：3+ 独立来源同主题 → 知识结晶（幂等），且被级联擦除覆盖。
#[test]
fn golden_crystallization_and_redact_cascade() {
    let (engine, dir) = temp_engine("crystal");
    let ws = "ws-golden";

    // 来源 1：observe 纠偏（origin=eval://golden）
    let mut c1 = observe_req("st-cry", "human_edit", serde_json::json!({"topic": "报销"}));
    c1.actual_outcome = "报销单必须附发票影像".into();
    let r1 = engine.writer().observe(c1).unwrap();
    assert_eq!(r1.gate.decision, "learn_semantic");

    // 来源 2/3：不同 origin 的同主题记忆（模拟多源反复印证）
    engine
        .writer()
        .write_json(move |conn| {
            for (id, gist, origin) in [
                ("su_src_b", "报销单必须附发票影像材料", "doc://手册B#7"),
                ("su_src_c", "报销单须附发票影像方可提交", "doc://手册C#2"),
            ] {
                conn.execute(
                    "INSERT INTO semantic_units
                     (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state,
                      created_at, updated_at, last_accessed_at)
                     VALUES (?1, ?2, 'learning', ?3, 'x', ?4, 'active', 't', 't', 't')",
                    rusqlite::params![id, ws, gist, origin],
                )?;
            }
            Ok(serde_json::json!({"seeded": 2}))
        })
        .unwrap();

    // 夜间巩固 → 结晶 1 篇，RYOW 可检索；再扫幂等
    let reports = engine.writer().consolidate(Some(ws)).unwrap();
    assert_eq!(reports[0].crystals_created, 1, "reports: {reports:?}");
    {
        let conn = engine.read_conn().unwrap();
        let hits = search(&conn, ws, "知识结晶", None).unwrap();
        assert!(!hits.is_empty(), "结晶即刻可检索");
    }
    let reports2 = engine.writer().consolidate(Some(ws)).unwrap();
    assert_eq!(reports2[0].crystals_created, 0, "结晶幂等");

    // 级联擦除：来源 1 被擦 → 结晶随之清除（隐私优先）
    {
        let conn = engine.read_conn().unwrap();
        let preview = redact_preview(&conn, ws, "st-cry").unwrap();
        assert_eq!(preview.derived_semantic_units, 1);
        assert_eq!(preview.derived_crystals, 1);
    }
    let rep = engine.writer().redact_commit(ws, "st-cry").unwrap();
    assert_eq!(rep.semantic_removed, 1);
    assert_eq!(rep.crystals_removed, 1);
    {
        let conn = engine.read_conn().unwrap();
        let crystals: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM semantic_units WHERE unit_type='crystal'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(crystals, 0);
    }

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 门禁 6：90 天后 Company 红线与 verified Skill 100% 召回；
/// 语义记忆不随时间遗忘。
#[test]
fn golden_ninety_day_company_redline_and_skill_recall() {
    let (engine, dir) = temp_engine("recall90");
    let ws = "ws-golden";
    let old_ts = (chrono::Utc::now() - chrono::Duration::days(91))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    engine
        .writer()
        .write_json(move |conn| {
            conn.execute(
                "INSERT INTO world_policies
                 (id, workspace_id, scope_tier, effect, title, rule_text, doc_uri, lifecycle_state, updated_at)
                 VALUES ('pol_old90', ?1, 'company', 'deny', '90天前红线', '禁止跳过特批', 'doc://制度#1', 'active', ?2)",
                rusqlite::params![ws, old_ts],
            )?;
            conn.execute(
                "INSERT INTO procedural_skills
                 (id, workspace_id, name, trigger_description, skill_markdown, recipe_kind,
                  bound_deps_json, state, success_count, version, updated_at)
                 VALUES ('sk_old90', ?1, '发送日报', '发送日报给主管', '# 发送日报', 'deterministic_steps',
                         '[]', 'verified', 5, 1, ?2)",
                rusqlite::params![ws, old_ts],
            )?;
            conn.execute(
                "INSERT INTO semantic_units
                 (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state,
                  created_at, updated_at, last_accessed_at)
                 VALUES ('su_old90', ?1, 'fact', '旧记忆不随时间遗忘', 'x', 'o://90', 'active', ?2, ?2, ?2)",
                rusqlite::params![ws, old_ts],
            )?;
            Ok(serde_json::json!({"seeded": 3}))
        })
        .unwrap();
    engine.writer().rebuild().unwrap();

    // Company 红线 100% 注入且锁定
    let conn = engine.read_conn().unwrap();
    let pack = assemble(
        &conn,
        &Intent {
            workspace_id: ws.into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        pack.policies
            .iter()
            .any(|p| p.policy_id == "pol_old90" && p.locked && p.scope_tier == "company"),
        "90 天后 Company 红线必须仍 100% 召回"
    );
    assert!(pack.fence.trusted_policy_locked);

    // verified Skill 100% 召回（无时间衰减）
    let ok = skill_match(
        &conn,
        &SkillMatchRequest {
            workspace_id: ws.into(),
            query: "发送日报给主管".into(),
            object_id: None,
            action_id: None,
            params: serde_json::json!({}),
        },
    )
    .unwrap();
    assert_eq!(ok.mode, "ready_to_hand", "gates: {:?}", ok.gates);

    // 语义层不随时间遗忘（FTS5 unicode61 不做 CJK 分词 → 用完整词元查询）
    let hits = search(&conn, ws, "旧记忆不随时间遗忘", None).unwrap();
    assert!(hits.iter().any(|h| h.ref_id == "su_old90"));

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}/// 门禁：多步污点注入轨迹被 causal_trace 精确定位（SPEC §6 Phase 4）。
#[test]
fn golden_causal_trace_taint_injection_localization() {
    let (engine, dir) = temp_engine("causal");
    let ws = "ws-golden";

    // 三步污点注入链：turn → tool_call → tool_result（报错触发学习）
    let r1 = engine
        .writer()
        .observe(observe_req("st-taint", "turn", serde_json::json!({"step": 1})))
        .unwrap();
    let mut req2 = observe_req("st-taint", "tool_call", serde_json::json!({"step": 2}));
    req2.causal_parents = vec![r1.id.clone()];
    let r2 = engine.writer().observe(req2).unwrap();
    let mut req3 = observe_req("st-taint", "tool_result", serde_json::json!({"step": 3}));
    req3.causal_parents = vec![r2.id.clone()];
    req3.actual_outcome = "injection detected: taint propagation error".into();
    let r3 = engine.writer().observe(req3).unwrap();
    assert_eq!(r3.gate.decision, "learn_semantic");
    let unit = r3.gate.semantic_unit_id.clone().unwrap();

    let conn = engine.read_conn().unwrap();
    // 从污染终点回溯：完整三步链精确定位 + 派生记忆在切片内
    let slice = cogmem_core::cognition::causal_trace::slice(&conn, ws, &r3.id).unwrap();
    assert_eq!(slice.events.len(), 3, "多步污点注入轨迹必须完整回溯");
    assert_eq!(slice.events[0].id, r1.id);
    assert_eq!(slice.events[2].id, r3.id);
    assert!(
        slice.derived.iter().any(|d| d.id == unit),
        "派生记忆必须在下游切片内: {:?}",
        slice.derived
    );

    // 精确性：从中间事件切片不含下游 e3
    let s2 = cogmem_core::cognition::causal_trace::slice(&conn, ws, &r2.id).unwrap();
    assert_eq!(s2.events.len(), 2);
    assert!(!s2.events.iter().any(|e| e.id == r3.id));

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}/// 门禁：显式跨区桥接 — A 区只读看到 B 区信念（带 via_bridge 归因），
/// 情景流水账不出区；拆桥即不可见（SPEC §4.2 /v1/bridges、issue #7）。
#[test]
fn golden_memory_bridge_cross_workspace() {
    let (engine, dir) = temp_engine("bridge");
    let (ws_a, ws_b) = ("ws-bridge-a", "ws-bridge-b");

    // B 区种子：一条语义信念 + 一条情景流水账
    engine
        .writer()
        .write_json(move |conn| {
            conn.execute(
                "INSERT INTO semantic_units
                 (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state,
                  created_at, updated_at, last_accessed_at)
                 VALUES ('su_bridge_b', ?1, 'learning', '跨区 桥接 知识', 'x', 'o://b', 'active', 't', 't', 't')",
                [ws_b],
            )?;
            conn.execute(
                "INSERT INTO event_traces
                 (id, stream_id, seq, workspace_id, event_type, actor, input_json, origin_uri, created_at)
                 VALUES ('evt_bridge_b', 'sb', 1, ?1, 'turn', 'b', '{\"q\":\"跨区 桥接 流水账\"}', 'o://b', 't')",
                [ws_b],
            )?;
            Ok(serde_json::json!({"seeded": 2}))
        })
        .unwrap();
    engine.writer().rebuild().unwrap(); // 全量重建 FTS（含 B 区）

    // 无桥：A 区检索不到 B 区内容
    let pack = {
        let conn = engine.read_conn().unwrap();
        assemble(
            &conn,
            &Intent { workspace_id: ws_a.into(), query: Some("跨区".into()), ..Default::default() },
        )
        .unwrap()
    };
    assert!(pack.memories.is_empty(), "no bridge → no cross-zone hits");

    // 建桥（beliefs_only）→ 语义过桥带归因，trace 不出区
    engine
        .writer()
        .write_json(move |conn| {
            cogmem_core::store::bridges::create(conn, ws_a, ws_b, Some("beliefs_only"))?;
            Ok(serde_json::json!({"ok": true}))
        })
        .unwrap();
    let pack = {
        let conn = engine.read_conn().unwrap();
        assemble(
            &conn,
            &Intent { workspace_id: ws_a.into(), query: Some("跨区".into()), ..Default::default() },
        )
        .unwrap()
    };
    assert_eq!(pack.memories.len(), 1, "beliefs_only 只带语义: {:?}", pack.memories);
    assert_eq!(pack.memories[0].id, "su_bridge_b");
    assert_eq!(pack.memories[0].via_bridge.as_deref(), Some(ws_b));

    // 拆桥 → 不可见
    engine
        .writer()
        .write_json(move |conn| {
            cogmem_core::store::bridges::delete(conn, ws_a, ws_b)?;
            Ok(serde_json::json!({"ok": true}))
        })
        .unwrap();
    let conn = engine.read_conn().unwrap();
    let pack = assemble(
        &conn,
        &Intent { workspace_id: ws_a.into(), query: Some("跨区".into()), ..Default::default() },
    )
    .unwrap();
    assert!(pack.memories.is_empty(), "bridge removed → hits gone");

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}