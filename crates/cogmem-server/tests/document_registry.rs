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

async fn hit_count_deep(app: &axum::Router, admin: &str, q: &str) -> usize {
    let resp = app
        .clone()
        .oneshot(req("GET", &format!("/v1/search?q={q}&mode=deep"), Some(admin), None))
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

/// deep 补召回与 backup::search 同口径屏蔽：被废止文档的块不得从
/// LIKE 补召回路径绕过屏蔽（二轮复审·接口 N1）。
#[tokio::test]
async fn deep_recall_blocks_superseded_document() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    app.clone()
        .oneshot(ingest_req(
            admin,
            "alpha-deep.md",
            "# Alpha Deep\n\nalpha deep content\n",
            json!({}),
        ))
        .await
        .unwrap();
    assert_eq!(
        hit_count_deep(&app, admin, "alpha-deep").await,
        1,
        "sanity: visible before supersede"
    );

    app.clone()
        .oneshot(ingest_req(
            admin,
            "beta-deep.md",
            "# Beta Deep\n\nbeta deep content\n",
            json!({"supersedes": "alpha-deep.md"}),
        ))
        .await
        .unwrap();
    assert_eq!(
        hit_count_deep(&app, admin, "alpha-deep").await,
        0,
        "deep LIKE supplementary recall must honor document blocking"
    );
    assert_eq!(hit_count_deep(&app, admin, "beta-deep").await, 1);
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 生效期日期边界归一（二轮复审·接口 N2/铁律 N3）：RFC3339 偏移 →
/// UTC 毫秒 Z（屏蔽是字典序比较，混偏移会破坏序）；纯日期（UI 日期控件
/// 产出）→ 当日 00:00Z；不可解析 → 400 拒收。
#[tokio::test]
async fn effective_date_normalization_via_api() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    // 偏移时区 → 归一 UTC：2030-06-01T07:00+08:00 = 2030-05-31T23:00Z（未来 → 屏蔽）
    let r = app
        .clone()
        .oneshot(ingest_req(
            admin,
            "tz.md",
            "# Tz\n\ntz keyword tzkey\n",
            json!({"effective_from": "2030-06-01T07:00:00+08:00"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(hit_count(&app, admin, "tzkey").await, 0);

    // 纯日期（过去）→ 当日 00:00Z → 过期屏蔽
    let r = app
        .clone()
        .oneshot(ingest_req(
            admin,
            "dateonly.md",
            "# Do\n\ndo keyword dokey\n",
            json!({"effective_to": "2024-06-01"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(hit_count(&app, admin, "dokey").await, 0);

    // 不可解析 → 400（拒收而非存下失真值）
    let r = app
        .clone()
        .oneshot(ingest_req(
            admin,
            "bad.md",
            "# Bad\n\nbad keyword badkey\n",
            json!({"effective_from": "not-a-date"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // 归一值回显核对
    let v = body_json(
        app.oneshot(req("GET", "/v1/ingest/documents", Some(admin), None))
            .await
            .unwrap(),
    )
    .await;
    let docs = v["documents"].as_array().cloned().unwrap_or_default();
    let field = |f: &str, k: &str| {
        docs.iter()
            .find(|d| d["filename"] == f)
            .map(|d| d[k].as_str().unwrap_or("?").to_string())
            .unwrap_or_else(|| "?".into())
    };
    assert_eq!(field("tz.md", "effective_from"), "2030-05-31T23:00:00.000Z");
    assert_eq!(field("dateonly.md", "effective_to"), "2024-06-01T00:00:00.000Z");
    std::fs::remove_dir_all(&env.dir).ok();
}

/// parser-service PUT 边界校验（二轮复审·接口 N3）：provider 白名单拒绝、
/// timeout 钳制——否则消费侧 load 的 provider=="docling" 判定会静默禁用，
/// UI「已保存」与实际行为背离。
#[tokio::test]
async fn parser_service_put_validation() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    // provider 非 docling → 400
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            "/v1/settings/parser-service",
            Some(admin),
            Some(json!({"provider": "mineru", "base_url": "http://127.0.0.1:5001"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let v = body_json(r).await;
    assert!(
        v.to_string().contains("unsupported parser provider"),
        "{v}"
    );

    // timeout 超界 → 钳制上界
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            "/v1/settings/parser-service",
            Some(admin),
            Some(json!({"base_url": "http://127.0.0.1:5001", "timeout_secs": 999999})),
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
    assert_eq!(v["timeout_secs"], 3600);

    // timeout 0 → 钳制下界
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            "/v1/settings/parser-service",
            Some(admin),
            Some(json!({"base_url": "http://127.0.0.1:5001", "timeout_secs": 0})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(
        app.oneshot(req("GET", "/v1/settings/parser-service", Some(admin), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(v["timeout_secs"], 1);
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 资料视图与清理一致（2026-12-11 水印发文清理配套）：软删后
/// list_documents 不得再计数已removed块——否则知识库清掉了、资料
/// 视图仍显示被清理文档的块数。
#[tokio::test]
async fn purged_document_drops_from_list() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let app = router(env.state.clone());
    let md = "# 制度\n\n## 总则\n\n甲规则关键词甲。\n\n## 报销\n\n报销单须附发票影像。\n";
    let r = app
        .clone()
        .oneshot(ingest_req(&admin, "purge-me.md", md, json!({})))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // purge 前：资料视图在位（防末断言真空通过）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/ingest/documents", Some(admin.as_str()), None))
        .await
        .unwrap();
    let v = body_json(r).await;
    let docs = v["documents"].as_array().cloned().unwrap_or_default();
    assert_eq!(docs.len(), 1, "{docs:?}");
    assert_eq!(docs[0]["chunks"], 2, "{docs:?}");

    // 取块 id → 软删
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/memories?limit=50", Some(admin.as_str()), None))
        .await
        .unwrap();
    let v = body_json(r).await;
    let ids: Vec<String> = v["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|m| m["id"].as_str().map(String::from))
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/digest/cleanup/apply",
            Some(admin.as_str()),
            Some(json!({"ids": ids, "action": "delete", "idempotency_key": "t-purge-list"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // 资料视图：整篇退出（group-by 无存活块）
    let r = app
        .oneshot(req("GET", "/v1/ingest/documents", Some(admin.as_str()), None))
        .await
        .unwrap();
    let v = body_json(r).await;
    let docs = v["documents"].as_array().cloned().unwrap_or_default();
    assert!(
        docs.is_empty(),
        "purged doc must drop from materials list: {docs:?}"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}