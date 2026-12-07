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
    let today = vfs::cat(&conn, "ws-golden", "/working/today.md", None).unwrap();
    assert!(today.contains("今日工作记忆"));
    let trace = vfs::cat(&conn, "ws-golden", &format!("/traces/stream-z/{:06}.txt", obs.seq), None).unwrap();
    assert!(trace.contains("hello"));

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}