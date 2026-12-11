//! 同文档链式边端到端：多节 Markdown 经标准摄取管道（写者 Actor 钩子）
//! 落档后，各节成为语义单位并按 chunk 顺序建链边（reason=同文档链式关联，
//! 方向=前块→后块）。修复「导入资料在图谱中是孤立点、无边连接」。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_core::store::okf::base64_encode;
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct TestEnv {
    state: AppState,
    dir: std::path::PathBuf,
}

fn test_env() -> TestEnv {
    let dir = std::env::temp_dir().join(format!("cogmem-chain-test-{}", ulid::Ulid::new()));
    let engine = Engine::open(&dir).expect("engine");
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    TestEnv {
        state: AppState::new(engine, tokens),
        dir,
    }
}

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

fn req(method: &str, uri: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b = b.header("content-type", "application/json");
    b.body(Body::from(
        body.map(|v| v.to_string()).unwrap_or_default(),
    ))
    .unwrap()
}

/// 多节 Markdown 摄取 → 自动建同文档链式边（n 块 → n-1 条），方向与原因正确。
#[tokio::test]
async fn multi_section_markdown_ingest_creates_chain_edges() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    // 4 个非空节（H1 引言 + 三个 ## 节）→ 多块落档，各块 origin = ingest://guide.md#i
    let md = "# 测试指南\n\n\
              ## 第一节采购\n采购红线内容甲。\n\n\
              ## 第二节物流\n物流跟踪内容乙。\n\n\
              ## 第三节发票\n发票税率内容丙。\n";
    let resp = app
        .oneshot(req(
            "POST",
            "/v1/ingest/document",
            Some(admin),
            Some(json!({
                "filename": "guide.md",
                "content_base64": base64_encode(md.as_bytes()),
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    let inserted = v["inserted"].as_u64().unwrap();
    assert!(inserted >= 2, "多节文档应落多块: {v}");

    let conn = env.state.engine.read_conn().unwrap();
    let ws = env.state.default_workspace();

    // 链式边数 = 落档块数 - 1（同文档单文件，全部成链）
    let chain_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges
              WHERE workspace_id = ?1 AND edge_family = 'associate'
                AND reason = '同文档链式关联'",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        chain_count,
        inserted as i64 - 1,
        "n 块应链成 n-1 条边（实得 {chain_count}，落档 {inserted}）"
    );

    // 方向 = 前块(#0) → 后块(#1)；置信度 0.8
    let unit_id = |origin: &str| -> String {
        conn.query_row(
            "SELECT id FROM semantic_units WHERE workspace_id = ?1 AND origin_uri = ?2",
            rusqlite::params![ws, origin],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| panic!("unit for {origin} must exist"))
    };
    let id0 = unit_id("ingest://guide.md#0");
    let id1 = unit_id("ingest://guide.md#1");
    let (dir, conf): (i64, f64) = conn
        .query_row(
            "SELECT COUNT(*), MAX(confidence) FROM cognitive_edges
              WHERE workspace_id = ?1 AND from_id = ?2 AND to_id = ?3
                AND reason = '同文档链式关联'",
            rusqlite::params![ws, id0, id1],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(dir, 1, "方向 = 前块(#0) → 后块(#1)");
    assert!((conf - 0.8).abs() < 1e-9, "confidence = {conf}");

    // 反向不建边（#1 → #0）
    let rev: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges
              WHERE workspace_id = ?1 AND from_id = ?2 AND to_id = ?3",
            rusqlite::params![ws, id1, id0],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rev, 0, "链式边单向（前块→后块），反向不重复建");

    std::fs::remove_dir_all(&env.dir).ok();
}

/// 幂等：同一文档重复摄取（内容全重 → 全部去重跳过）不产生重复链边。
#[tokio::test]
async fn reingest_same_document_does_not_duplicate_chain_edges() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());
    let md = "# 指南\n\n## 第一节\n内容甲。\n\n## 第二节\n内容乙。\n";
    let body = json!({
        "filename": "dup.md",
        "content_base64": base64_encode(md.as_bytes()),
    });

    let chain_count = |env: &TestEnv| -> i64 {
        let conn = env.state.engine.read_conn().unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM cognitive_edges
              WHERE workspace_id = ?1 AND reason = '同文档链式关联'",
            rusqlite::params![env.state.default_workspace()],
            |r| r.get(0),
        )
        .unwrap()
    };

    let r1 = app
        .clone()
        .oneshot(req("POST", "/v1/ingest/document", Some(admin), Some(body.clone())))
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let c1 = chain_count(&env);
    assert!(c1 >= 1, "首摄取应建链边: {c1}");

    // 二次摄取：内容 sha 全重 → inserted=0，链边不增（幂等）
    let r2 = app
        .oneshot(req("POST", "/v1/ingest/document", Some(admin), Some(body)))
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let v2 = body_json(r2).await;
    assert_eq!(v2["inserted"].as_u64().unwrap(), 0, "重复摄取应全去重: {v2}");
    assert_eq!(chain_count(&env), c1, "重复摄取不得产生重复链边");

    std::fs::remove_dir_all(&env.dir).ok();
}