//! 行为性可检索性验证（回归防线）。
//!
//! 为什么需要这一层：结构性符合检查（"X 功能的代码在不在"）抓不到
//! "功能已实现但用起来是坏的"这一类缺陷。2026-12-13 一天内找到的七个
//! bug 全属此类，且均未被既有的符合性审计发现：
//!
//!   - 溯源存了三处、暴露零处（SearchHit 无 source 字段）
//!   - trace 投影用 coalesce 只取一个字段，97% 的 input_json 不可检索
//!   - 脱敏正则跑在序列化字符串上，被 JSON 二次转义绕过
//!   - 索引内容不还原转义，`\n` 后的词元粘成 `nXXX` 不可检索
//!
//! 三者共享同一模式：**数据写进去了，但消费端读不出来**。单测用构造数据
//! 恰好绕过了真实形态，所以这里刻意用生产库里实际观察到的形状。
//!
//! 本文件断言的是**不变量**，不是单个 bug 的回归：
//!   1. 每个非空内容列都必须可检索（不是一列遮住其余列）
//!   2. 每类命中都必须能说出出处
//!   3. 生产库观察到的转义形态必须原样走完写入→检索往返
//!   4. 元数据词元不得抬高正文相关性

use std::path::PathBuf;

use cogmem_core::store::actor::ObserveRequest;
use cogmem_core::store::backup;
use cogmem_core::store::db::Engine;

fn temp_engine(tag: &str) -> (Engine, PathBuf) {
    let dir = std::env::temp_dir().join(format!("cogmem-behavior-{tag}-{}", ulid::Ulid::new()));
    let engine = Engine::open(&dir).expect("engine open");
    (engine, dir)
}

fn req(stream: &str, event_type: &str, input: serde_json::Value) -> ObserveRequest {
    ObserveRequest {
        workspace_id: "ws-behavior".into(),
        stream_id: stream.into(),
        caller_id: "behavior-eval".into(),
        event_type: event_type.into(),
        actor: "evaluator".into(),
        input_json: input,
        expected_outcome: String::new(),
        actual_outcome: String::new(),
        origin_uri: "behavior://eval".into(),
        surprise_score: 0.0,
        novelty_flag: false,
        tool_chain_sig: String::new(),
        causal_parents: vec![],
    }
}

/// 不变量 1：trace 的**每一个**非空内容列都必须可检索。
///
/// 直接攻击 coalesce 式遮蔽：给三个内容列各放一个互不相同的词元，
/// 任一列被其余列挤掉都会在此暴露。旧投影下 IN_TOKEN 与 EXP_TOKEN
/// 都检索不到（actual_outcome 非空即遮蔽）。
#[test]
fn every_nonempty_content_column_is_retrievable() {
    let (engine, dir) = temp_engine("columns");
    let mut r = req(
        "stream-columns",
        "tool_result",
        serde_json::json!({"command": "run IN_TOKEN --flag"}),
    );
    r.expected_outcome = "expected EXP_TOKEN here".into();
    r.actual_outcome = "produced ACT_TOKEN output".into();
    engine.writer().observe(r).expect("observe");

    let conn = engine.read_conn().expect("read conn");
    for token in ["IN_TOKEN", "EXP_TOKEN", "ACT_TOKEN"] {
        let hits = backup::search(&conn, "ws-behavior", token, None).expect("search");
        assert!(
            hits.iter().any(|h| h.kind == "trace"),
            "token {token} must retrieve its trace; a content column is being masked"
        );
    }
    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 不变量 2：每类命中都要能说出出处。
///
/// 检索到的记忆若答不上"从哪来"，调用方只能猜——这正是最初误判
/// "库里没有某公司内容"的根因。
#[test]
fn every_hit_kind_reports_its_provenance() {
    let (engine, dir) = temp_engine("provenance");

    let mut r = req("stream-prov", "tool_result", serde_json::json!({"q": "PROVTOKEN"}));
    r.actual_outcome = "done PROVTOKEN".into();
    engine.writer().observe(r).expect("observe trace");

    let conn = engine.read_conn().expect("read conn");
    let hits = backup::search(&conn, "ws-behavior", "PROVTOKEN", None).expect("search");
    let traces: Vec<_> = hits.iter().filter(|h| h.kind == "trace").collect();
    assert!(!traces.is_empty(), "expected a trace hit");
    for h in &traces {
        let src = h.source.as_deref().unwrap_or("");
        assert!(
            src.contains("behavior-eval"),
            "trace hit must name its caller; got {src:?}"
        );
        assert!(
            src.contains("stream-prov"),
            "trace hit must name its stream; got {src:?}"
        );
    }
    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 不变量 3：生产库观察到的真实形态必须原样走完写入→检索往返。
///
/// 用 2026-12-13 在生产库 event_traces 里实际看到的形状：tool 输出是
/// **二次转义的 JSON 字符串**且含凭据字段。构造数据测不出这一类——
/// 转义反斜杠会破坏面向明文设计的模式匹配。
#[test]
fn escaped_json_tool_output_survives_the_round_trip() {
    let (engine, dir) = temp_engine("escaped");

    let escaped = r#"{"stdout": "--- runtime.json ---\n{\n  \"auth_token\": \"cgm_testshape0000000000000000000000000000000000000\",\n  \"pid\": 28184\n}\nPORT=55985\nZEBRASHAPE survived"}"#;
    let mut r = req(
        "stream-escaped",
        "tool_result",
        serde_json::json!({"command": "cat runtime.json"}),
    );
    r.actual_outcome = escaped.into();
    let result = engine.writer().observe(r).expect("observe");

    assert!(result.redacted, "the escaped credential must be redacted");

    let conn = engine.read_conn().expect("read conn");
    let hits = backup::search(&conn, "ws-behavior", "ZEBRASHAPE", None).expect("search");
    assert!(
        hits.iter().any(|h| h.kind == "trace"),
        "body token must survive an escaped-JSON payload"
    );
    // 负向：转义反斜杠曾是词元粘连源（`\nZEBRASHAPE` -> token `nZEBRASHAPE`）。
    // 还原转义后，粘连形态必须检索不到，否则还原没生效。
    let glued = backup::search(&conn, "ws-behavior", "nZEBRASHAPE", None).expect("search");
    assert!(
        !glued.iter().any(|h| h.kind == "trace"),
        "glued escape token nZEBRASHAPE must not match; unescape_for_index is not applied"
    );

    let raw: String = conn
        .query_row(
            "SELECT raw FROM search_fts WHERE kind='trace' LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .expect("fts row");
    assert!(
        !raw.contains("cgm_testshape"),
        "escaped credential reached the index: {raw}"
    );
    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

/// 不变量 4：检索面的内容不得被元数据抬高相关性。
///
/// 文档块的溯源标签曾混进 FTS 正文，使"搜文件名"命中并抬高 BM25 分。
/// 这里断言：只出现在元数据里的词元不得被检索到。
#[test]
fn metadata_only_tokens_are_not_searchable() {
    let (engine, dir) = temp_engine("metadata");

    let md = "# 报销要求\n\n报销单必须附发票影像。\n";
    let mut outbox = Vec::new();
    {
        let mut conn = engine.read_conn().expect("read conn");
        let rep = cogmem_core::embed::doc_ingest::ingest_document(
            &mut conn,
            "ws-behavior",
            "METADATALABELONLY.md",
            md.as_bytes(),
            "behavior://meta",
            &mut outbox,
        )
        .expect("ingest");
        assert!(rep.inserted >= 1);
    }

    {
        use cogmem_core::store::projection::ProjectionEngine as _;
        let conn = engine.read_conn().expect("read conn");
        backup::ensure_search_table(&conn).expect("fts table");
        for ev in &outbox {
            cogmem_core::store::projection::FtsProjection::new()
                .apply(&conn, ev)
                .expect("apply");
        }
    }

    let conn = engine.read_conn().expect("read conn");
    let hits = backup::search(&conn, "ws-behavior", "METADATALABELONLY", None).expect("search");
    assert!(
        hits.is_empty(),
        "a filename token absent from the body must not match; got {} hits",
        hits.len()
    );
    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}