//! P6 Wiki REST 黄金测试：能力分级（401/403）、生成触发器（admin）、
//! 列表/详情/导出读取、知识树分组与成员、空工作区如实降级。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

struct TestEnv {
    state: AppState,
}

fn test_env() -> TestEnv {
    let dir = std::env::temp_dir().join(format!("cogmem-wiki-test-{}", ulid::Ulid::new()));
    let engine = Engine::open(&dir).expect("engine");
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    TestEnv {
        state: AppState::new(engine, tokens),
    }
}

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

fn req(method: &str, uri: &str, token: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::from("")).unwrap()
}

fn post_json(uri: &str, token: Option<&str>) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {}", token.unwrap_or("")))
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap()
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8_lossy(&bytes).to_string()
}

/// 直接 SQL 播种 fixture（测试夹具，非用户路径；用户路径由 live 验证证明）。
fn seed(env: &TestEnv) {
    let conn = env.state.engine.read_conn().unwrap();
    conn.execute(
        "INSERT INTO semantic_units
         (id, workspace_id, unit_type, gist, labels_json, content_sha256, origin_uri,
          lifecycle_state, created_at, updated_at, last_accessed_at)
         VALUES ('m1', 'default', 'fact', 'CogMem uses SQLite as truth', '[\"proj\"]', 'x', 't',
                 'active', '2026-12-01T00:00:00Z', 't', 't')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO semantic_units
         (id, workspace_id, unit_type, gist, labels_json, content_sha256, origin_uri,
          lifecycle_state, created_at, updated_at, last_accessed_at)
         VALUES ('m2', 'default', 'learning', 'SQLite WAL gives concurrency', '[\"proj\"]', 'x', 't',
                 'active', '2026-12-02T00:00:00Z', 't', 't')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO semantic_units
         (id, workspace_id, unit_type, gist, labels_json, content_sha256, origin_uri,
          lifecycle_state, created_at, updated_at, last_accessed_at)
         VALUES ('c1', 'default', 'crystal', 'SQLite is the single truth source', '[]', 'x', 't',
                 'active', '2026-12-03T00:00:00Z', 't', 't')",
        [],
    )
    .unwrap();
    for (i, (f, t)) in [("m1", "c1"), ("m2", "c1")].iter().enumerate() {
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES (?1, 'default', ?2, ?3, 'crystal', 'crystallized_from', 't')",
            rusqlite::params![format!("ce_w{i}"), f, t],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO graph_node_stats (workspace_id, node_id, community_id, degree, importance, updated_at)
         VALUES ('default', 'm1', 0, 1, 1.0, 't'), ('default', 'm2', 0, 1, 0.5, 't')",
        [],
    )
    .unwrap();
}

#[tokio::test]
async fn wiki_scope_enforcement() {
    let env = test_env();
    let app = router(env.state.clone());

    // 无令牌 → 401
    let r = app.clone().oneshot(req("GET", "/v1/wiki/topics", None)).await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // read_only：可读列表/树/导出，不可生成
    let ro = env.state.tokens.read_only_token();
    let r = app.clone().oneshot(req("GET", "/v1/wiki/topics", Some(ro))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app.clone().oneshot(req("GET", "/v1/wiki/tree", Some(ro))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app.clone().oneshot(post_json("/v1/wiki/generate", Some(ro))).await.unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // agent_standard：同样不可生成
    let ag = env.state.tokens.agent_standard_token();
    let r = app.clone().oneshot(post_json("/v1/wiki/generate", Some(ag))).await.unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // admin：可生成
    let admin = env.state.tokens.admin_token().to_string();
    let r = app.clone().oneshot(post_json("/v1/wiki/generate", Some(&admin))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}

#[tokio::test]
async fn wiki_generate_list_detail_export_tree() {
    let env = test_env();
    seed(&env);
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();

    // 生成 → 报告主题数（1 标签 + 1 结晶 + 1 社区）
    let v = body_json(app.clone().oneshot(post_json("/v1/wiki/generate", Some(&admin))).await.unwrap()).await;
    assert_eq!(v["topics"], json!(3), "generate report: {v}");

    // 列表：三个主题按 kind 排序（community < crystal < label）
    let v = body_json(app.clone().oneshot(req("GET", "/v1/wiki/topics", Some(&admin))).await.unwrap()).await;
    let topics = v["topics"].as_array().unwrap();
    assert_eq!(topics.len(), 3);
    let kinds: Vec<&str> = topics.iter().map(|t| t["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["community", "crystal", "label"]);
    let slug = topics.iter().find(|t| t["kind"] == "label").unwrap()["slug"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(slug, "label:proj");

    // 详情：body 含两条记忆与结晶贡献
    let v = body_json(
        app.clone()
            .oneshot(req("GET", &format!("/v1/wiki/topic/{slug}"), Some(&admin)))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(v["kind"], json!("label"));
    let body = v["body_md"].as_str().unwrap();
    assert!(body.contains("CogMem uses SQLite as truth"));
    assert!(body.contains("SQLite WAL gives concurrency"));
    assert!(body.contains("SQLite is the single truth source"));

    // 不存在的 slug → 400（Invalid）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/wiki/topic/nope", Some(&admin)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // 导出：markdown 附件，含标题与无主题提示的反面（有主题）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/wiki/export", Some(&admin)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(r
        .headers()
        .get("content-disposition")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("cogmem-default-wiki.md"));
    let md = body_text(r).await;
    assert!(md.contains("# CogMem Wiki"));
    assert!(md.contains("# proj"));
    assert!(md.contains("# Community 0"));
    assert!(!md.contains("no topics yet"));

    // 知识树：分组计数 + 成员
    let v = body_json(app.clone().oneshot(req("GET", "/v1/wiki/tree", Some(&admin))).await.unwrap()).await;
    assert_eq!(v["total"], json!(3), "tree total counts active non-muted memories (incl. crystal)");
    assert_eq!(v["by_type"].as_array().unwrap().len(), 3); // fact + learning + crystal
    let tag_proj = v["by_tag"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["key"] == "proj")
        .unwrap();
    assert_eq!(tag_proj["count"], json!(2));

    let v = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/wiki/tree?group=tag:proj", Some(&admin)))
            .await
            .unwrap(),
    )
    .await;
    let members = v["members"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    assert_eq!(members[0]["id"], json!("m2"), "members ordered newest first");
}

#[tokio::test]
async fn wiki_empty_workspace_honest() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();

    let v = body_json(app.clone().oneshot(post_json("/v1/wiki/generate", Some(&admin))).await.unwrap()).await;
    assert_eq!(v["topics"], json!(0));

    let v = body_json(app.clone().oneshot(req("GET", "/v1/wiki/topics", Some(&admin))).await.unwrap()).await;
    assert_eq!(v["topics"].as_array().unwrap().len(), 0);

    let r = app
        .clone()
        .oneshot(req("GET", "/v1/wiki/export", Some(&admin)))
        .await
        .unwrap();
    let md = body_text(r).await;
    assert!(md.contains("no topics yet"));

    let v = body_json(app.clone().oneshot(req("GET", "/v1/wiki/tree", Some(&admin))).await.unwrap()).await;
    assert_eq!(v["total"], json!(0));
}