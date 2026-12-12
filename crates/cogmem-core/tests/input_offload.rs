//! C7 input 侧 artifact 卸载验证（铁律 1 对称，审计 C7 修复波）。
//!
//! - >8KB input → 全量进 `<home>/artifacts/<sha256>`，`input_artifact_sha256`
//!   回写引用；列内保留截断摘要（检索/展示不断档）；
//! - 截断按 UTF-8 字符边界（字节直切在多字节字符中间会 panic——修复前行为）；
//! - ≤8KB input 不卸载（sha 列空）；
//! - OKF 导出（include_traces）带出 input artifact，导入第二引擎 roundtrip。

use cogmem_core::store::actor::ObserveRequest;
use cogmem_core::store::db::Engine;
use cogmem_core::store::{okf::ExportOptions, redact::load_artifact};
use rusqlite::Connection;
use serde_json::json;

fn observe_req(stream: &str, input: serde_json::Value) -> ObserveRequest {
    ObserveRequest {
        workspace_id: "ws-off".into(),
        stream_id: stream.into(),
        caller_id: String::new(),
        event_type: "turn".into(),
        actor: String::new(),
        input_json: input,
        expected_outcome: String::new(),
        actual_outcome: String::new(),
        origin_uri: "test://offload".into(),
        surprise_score: 0.0,
        novelty_flag: false,
        tool_chain_sig: String::new(),
        causal_parents: Vec::new(),
    }
}

fn row(dir: &std::path::Path, stream: &str) -> (String, String) {
    let conn = Connection::open(dir.join("cogmem.db")).unwrap();
    conn.query_row(
        "SELECT input_json, input_artifact_sha256 FROM event_traces WHERE stream_id = ?1",
        rusqlite::params![stream],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

#[test]
fn large_input_offloads_with_utf8_safe_summary() {
    let dir = std::env::temp_dir().join(format!("cogmem-offload-{}", ulid::Ulid::new()));
    let engine = Engine::open(&dir).unwrap();

    // 构造 >8KB 且截断点落在 CJK 字符中间的载荷（3 字节字符铺满阈值附近）
    let cjk = "认知记忆底座";
    let mut blob = String::new();
    while blob.len() < 8 * 1024 + 40 {
        blob.push_str(cjk);
    }
    let input = json!({"payload": blob});
    let serialized = serde_json::to_string(&input).unwrap();
    assert!(serialized.len() > 8 * 1024);

    let res = engine.writer().observe(observe_req("s-big", input.clone())).unwrap();
    let _ = res;
    let (stored, sha) = row(&dir, "s-big");
    assert!(!sha.is_empty(), "大 input 必须卸载并回写 sha");

    // 全量可回读且与脱敏后载荷逐字一致（本载荷无敏感字符）
    let bytes = load_artifact(&dir.join("artifacts"), &sha).unwrap();
    assert_eq!(String::from_utf8(bytes).unwrap(), serde_json::to_string(&input).unwrap());

    // 列内摘要：截断 + offloaded 标记，且摘要本身是合法 UTF-8 前缀（边界安全）
    assert!(stored.contains("[offloaded:"), "摘要应带卸载标记: {stored}");
    assert!(stored.contains(&sha), "摘要应含 sha 引用");
    assert!(stored.len() < 8 * 1024 + 200, "摘要不应回灌全量");
    let head = &stored[..stored.find("...[offloaded:").unwrap()];
    assert_eq!(head, &serialized[..head.len()], "摘要头应是全量的合法前缀");

    // ≤8KB input：不卸载
    engine
        .writer()
        .observe(observe_req("s-small", json!({"payload": "short"})))
        .unwrap();
    let (_, sha2) = row(&dir, "s-small");
    assert!(sha2.is_empty(), "小 input 不应卸载");

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn okf_export_roundtrip_carries_input_artifact() {
    let dir = std::env::temp_dir().join(format!("cogmem-offload-rt-{}", ulid::Ulid::new()));
    let engine = Engine::open(&dir).unwrap();
    let blob = "x".repeat(8 * 1024 + 100);
    engine
        .writer()
        .observe(observe_req("s-rt", json!({"payload": blob})))
        .unwrap();
    let sha = {
        let conn = Connection::open(dir.join("cogmem.db")).unwrap();
        conn.query_row(
            "SELECT input_artifact_sha256 FROM event_traces WHERE stream_id='s-rt'",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    assert!(!sha.is_empty());

    // 导出（带 traces + artifacts）→ 导入第二引擎 → artifact 与行都在
    let conn = Connection::open(dir.join("cogmem.db")).unwrap();
    let manifest = okf_export(&conn, &dir);
    drop(conn);
    assert!(
        manifest.artifacts_b64.contains_key(&sha),
        "导出清单应含 input artifact: {:?}",
        manifest.artifacts_b64.keys().collect::<Vec<_>>()
    );

    let dir2 = std::env::temp_dir().join(format!("cogmem-offload-rt2-{}", ulid::Ulid::new()));
    let engine2 = Engine::open(&dir2).unwrap();
    let mut conn2 = engine2.read_conn().unwrap();
    let report = cogmem_core::store::okf::import_manifest(&mut conn2, &manifest, &dir2.join("artifacts")).unwrap();
    assert!(report.artifacts_restored >= 1);
    // 逐字回读校验：导入后 artifact 与原载荷一致
    let expect = serde_json::to_string(&json!({"payload": blob})).unwrap();
    let got = String::from_utf8(load_artifact(&dir2.join("artifacts"), &sha).unwrap()).unwrap();
    assert_eq!(got, expect);
    drop(engine2);
    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&dir2).ok();
}

fn okf_export(conn: &Connection, dir: &std::path::Path) -> cogmem_core::store::okf::OkfManifest {
    cogmem_core::store::okf::export_package(
        conn,
        "ws-off",
        &dir.join("artifacts"),
        &ExportOptions { include_traces: true, plain: false },
    )
    .unwrap()
}