//! 文档治理 E2E（2026-12-14 用户拍板的软删除口径）：
//! /v1/ingest/documents/units 下钻、/v1/ingest/documents/forget 软删除
//! （units→removed + 登记行 status='forgotten'）、检索排除、档位（admin 写 /
//! read_only 读）、幂等。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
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
    let dir = std::env::temp_dir().join(format!("cogmem-docgov-test-{}", ulid::Ulid::new()));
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

fn seed_context_unit(conn: &rusqlite::Connection, id: &str, ws: &str, gist: &str, file: &str, state: &str, at: &str) {
    conn.execute(
        "INSERT INTO semantic_units
           (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
            lifecycle_state, metadata_json, created_at, updated_at, last_accessed_at)
         VALUES (?1, ?2, 'context', ?3, 'x', 't', ?4, ?5, ?6, ?6, ?6)",
        rusqlite::params![id, ws, gist, state, json!({"filename": file, "document_id": format!("doc_{file}")}).to_string(), at],
    )
    .unwrap();
}

#[tokio::test]
async fn document_drilldown_forget_soft_delete_and_scope() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let ro = env.state.tokens.read_only_token().to_string();
    let app = router(env.state.clone());
    {
        let conn = env.state.engine.read_conn().unwrap();
        conn.execute(
            "INSERT INTO ingested_documents
               (id, workspace_id, filename, status, origin, created_at, updated_at)
             VALUES ('doc_a.md', 'default', 'a.md', 'active', 'local', 't', 't')",
            [],
        )
        .unwrap();
        seed_context_unit(&conn, "u_a1", "default", "DOCGOV-ALPHA chunk one", "a.md", "active", "2026-12-10T09:00:00.000Z");
        seed_context_unit(&conn, "u_a2", "default", "DOCGOV-ALPHA chunk two", "a.md", "active", "2026-12-10T09:01:00.000Z");
        seed_context_unit(&conn, "u_a3", "default", "DOCGOV-ALPHA chunk three", "a.md", "draft", "2026-12-10T09:02:00.000Z");
        // 异文档 context 块：forget 不得波及
        seed_context_unit(&conn, "u_b1", "default", "OTHER-DOC chunk", "b.md", "active", "2026-12-10T09:03:00.000Z");
    }

    // 下钻（read_only 可读）：a.md 三个 context 块
    let v = body_json(
        app.clone()
            .oneshot(req(
                "GET",
                "/v1/ingest/documents/units?workspace_id=default&filename=a.md",
                Some(ro.as_str()),
                None,
            ))
            .await
            .unwrap(),
    )
    .await;
    let units = v["units"].as_array().cloned().unwrap_or_default();
    assert_eq!(units.len(), 3, "drilldown must list the document's context units: {units:?}");
    assert!(units.iter().all(|u| u["unit_type"] == "context"));

    // 档位：read_only 不能 forget（403）；无令牌 401
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/ingest/documents/forget",
            Some(ro.as_str()),
            Some(json!({"workspace_id": "default", "filename": "a.md"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/ingest/documents/forget",
            None,
            Some(json!({"workspace_id": "default", "filename": "a.md"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // admin forget：软删除 3 块
    let v = body_json(
        app.clone()
            .oneshot(req(
                "POST",
                "/v1/ingest/documents/forget",
                Some(admin.as_str()),
                Some(json!({"workspace_id": "default", "filename": "a.md"})),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(v["forgotten"], 3, "forget must soft-delete all context units: {v}");
    assert_eq!(v["filename"], "a.md");

    // 软删除形态：units 下钻仍可见（removed 原样呈现）；异文档不受波及
    let v = body_json(
        app.clone()
            .oneshot(req(
                "GET",
                "/v1/ingest/documents/units?workspace_id=default&filename=a.md",
                Some(ro.as_str()),
                None,
            ))
            .await
            .unwrap(),
    )
    .await;
    let units = v["units"].as_array().cloned().unwrap_or_default();
    assert_eq!(units.len(), 3);
    assert!(units.iter().all(|u| u["lifecycle_state"] == "removed"), "rows kept for audit: {units:?}");
    let vb = body_json(
        app.clone()
            .oneshot(req(
                "GET",
                "/v1/ingest/documents/units?workspace_id=default&filename=b.md",
                Some(ro.as_str()),
                None,
            ))
            .await
            .unwrap(),
    )
    .await;
    let ub = vb["units"].as_array().cloned().unwrap_or_default();
    assert_eq!(ub.len(), 1);
    assert_eq!(ub[0]["lifecycle_state"], "active");

    // 登记行同步 'forgotten'（审计痕迹）
    {
        let conn = env.state.engine.read_conn().unwrap();
        let st: String = conn
            .query_row(
                "SELECT status FROM ingested_documents WHERE workspace_id='default' AND filename='a.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(st, "forgotten");
    }

    // 文档聚合列表：a.md 的 context 块全 removed → 不再成行；b.md 仍在
    let v = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/ingest/documents?workspace_id=default", Some(ro.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    let docs = v["documents"].as_array().cloned().unwrap_or_default();
    let names: Vec<&str> = docs.iter().map(|d| d["filename"].as_str().unwrap()).collect();
    assert!(!names.contains(&"a.md"), "forgotten doc must leave the aggregate list: {docs:?}");
    assert!(names.contains(&"b.md"));

    // 检索排除：removed 块不进检索（与 active/draft 口径一致）
    let v = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/search?workspace_id=default&q=DOCGOV-ALPHA&limit=10", Some(ro.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    let s = v.to_string();
    assert!(!s.contains("DOCGOV-ALPHA chunk"), "removed units must not surface in search: {s}");

    // 幂等：再次 forget → 0（无 removed 之外的块可动），登记行仍 forgotten
    let v = body_json(
        app.oneshot(req(
            "POST",
            "/v1/ingest/documents/forget",
            Some(admin.as_str()),
            Some(json!({"workspace_id": "default", "filename": "a.md"})),
        ))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(v["forgotten"], 0);

    std::fs::remove_dir_all(&env.dir).ok();
}