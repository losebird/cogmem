//! A5 文档级生效期/废止替代 API E2E（PRD P0「检索时自动屏蔽过期文件」）
//! + parser-service 配置面（GET/PUT/DELETE，api_key 绝不回显，档位 403）。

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
    let dir = std::env::temp_dir().join(format!("cogmem-docreg-test-{}", ulid::Ulid::new()));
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

fn ingest_req(admin: &str, filename: &str, md: &str, extra: Value) -> Request<Body> {
    let mut body = json!({
        "filename": filename,
        "content_base64": base64_encode(md.as_bytes()),
    });
    if let (Some(obj), Value::Object(map)) = (body.as_object_mut(), extra) {
        for (k, v) in map {
            obj.insert(k, v);
        }
    }
    req("POST", "/v1/ingest/document", Some(admin), Some(body))
}

async fn hit_count(app: &axum::Router, admin: &str, q: &str) -> usize {
    let resp = app
        .clone()
        .oneshot(req("GET", &format!("/v1/search?q={q}"), Some(admin), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    v["hits"].as_array().map(|a| a.len()).unwrap_or(0)
}

#[tokio::test]
async fn supersede_and_effective_window_via_api() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    // a：常规摄取 → 可搜
    app.clone()
        .oneshot(ingest_req(admin, "a.md", "# Alpha\n\nalpha keyword alphakey\n", json!({})))
        .await
        .unwrap();
    assert_eq!(hit_count(&app, admin, "alphakey").await, 1);

    // b 废止替代 a → a 屏蔽、b 可见
    app.clone()
        .oneshot(ingest_req(
            admin,
            "b.md",
            "# Beta\n\nbeta keyword betakey\n",
            json!({"supersedes": "a.md"}),
        ))
        .await
        .unwrap();
    assert_eq!(
        hit_count(&app, admin, "alphakey").await,
        0,
        "superseded document must be blocked"
    );
    assert_eq!(hit_count(&app, admin, "betakey").await, 1);

    // c：已过期（effective_to 过去）→ 屏蔽
    app.clone()
        .oneshot(ingest_req(
            admin,
            "c.md",
            "# Gamma\n\ngamma keyword gammakey\n",
            json!({"effective_from": "2020-01-01T00:00:00Z", "effective_to": "2024-01-01T00:00:00Z"}),
        ))
        .await
        .unwrap();
    assert_eq!(
        hit_count(&app, admin, "gammakey").await,
        0,
        "expired document must be blocked"
    );

    // d：未生效（effective_from 未来）→ 屏蔽
    app.clone()
        .oneshot(ingest_req(
        admin,
        "d.md",
        "# Delta\n\ndelta keyword deltakey\n",
        json!({"effective_from": "2030-01-01T00:00:00Z"}),
    ))
    .await
    .unwrap();
    assert_eq!(
        hit_count(&app, admin, "deltakey").await,
        0,
        "not-yet-effective document must be blocked"
    );

    // 文档列表状态口径
    let resp = app
        .oneshot(req("GET", "/v1/ingest/documents", Some(admin), None))
        .await
        .unwrap();
    let v = body_json(resp).await;
    let docs = v["documents"].as_array().cloned().unwrap_or_default();
    let st = |f: &str| {
        docs.iter()
            .find(|d| d["filename"] == f)
            .map(|d| d["status"].as_str().unwrap_or("?").to_string())
            .unwrap_or_else(|| "?".into())
    };
    assert_eq!(st("a.md"), "superseded");
    assert_eq!(st("b.md"), "active");
    assert_eq!(st("c.md"), "expired");
    assert_eq!(st("d.md"), "pending");
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn parser_service_settings_routes() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let agent = env.state.tokens.agent_standard_token();
    let app = router(env.state.clone());

    // 默认未配置
    let v = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/settings/parser-service", Some(admin), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(v["configured"], false);

    // agent_standard 保存 → 403（治理动作仅 admin）
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            "/v1/settings/parser-service",
            Some(agent),
            Some(json!({"base_url": "http://127.0.0.1:5001"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // admin 保存 → 生效；api_key 绝不回显
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            "/v1/settings/parser-service",
            Some(admin),
            Some(json!({"base_url": "http://127.0.0.1:5001", "api_key": "secret-key"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/settings/parser-service", Some(admin), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(v["configured"], true);
    assert_eq!(v["api_key_set"], true);
    assert!(
        !v.to_string().contains("secret-key"),
        "api_key must never be echoed: {v}"
    );

    // 保存的配置被摄取路径消费（pdf 未达服务 → 如实报错而非静默拒绝）
    let r = app
        .clone()
        .oneshot(ingest_req(admin, "x.pdf", "", json!({})))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let v = body_json(r).await;
    assert!(
        v.to_string().contains("unreachable") || v.to_string().contains("docling"),
        "configured service must be attempted: {v}"
    );

    // DELETE → 回到未配置（pdf 走 core 清晰拒绝）
    let r = app
        .clone()
        .oneshot(req("DELETE", "/v1/settings/parser-service", Some(admin), None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(
        app.oneshot(req("GET", "/v1/settings/parser-service", Some(admin), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(v["configured"], false);
    std::fs::remove_dir_all(&env.dir).ok();
}