//! P5 知识图谱 REST 黄金测试：能力分级（401/403）、重算触发器、
//! 总览/社区/节点详情读取、词表与消歧子 tab 数据源。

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
    dir: std::path::PathBuf,
}

fn test_env() -> TestEnv {
    let dir = std::env::temp_dir().join(format!("cogmem-graph-test-{}", ulid::Ulid::new()));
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

fn req(method: &str, uri: &str, token: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::from("")).unwrap()
}

/// POST 一律带 JSON 空体（`Json<Option<..>>` 不接受空 body）。
fn post_json(uri: &str, token: Option<&str>) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {}", token.unwrap_or("")))
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap()
}

/// 直接 SQL 播种 fixture（测试夹具，非用户路径；用户路径由 recompute 触发器证明）。
fn seed(env: &TestEnv) {
    let conn = env.state.engine.read_conn().unwrap();
    for id in ["n0", "n1", "n2", "n3", "n4", "n5", "n9"] {
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'default', 'fact', ?1, 'x', 't', 'active', 't', 't', 't')",
            rusqlite::params![id],
        )
        .unwrap();
    }
    let edges = [
        ("n0", "n1"), ("n1", "n2"), ("n0", "n2"),
        ("n3", "n4"), ("n4", "n5"), ("n3", "n5"),
    ];
    for (i, (f, t)) in edges.iter().enumerate() {
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES (?1, 'default', ?2, ?3, 'lineage', 'confirms', 't')",
            rusqlite::params![format!("ce_g{i}"), f, t],
        )
        .unwrap();
    }
}

#[tokio::test]
async fn graph_scope_enforcement() {
    let env = test_env();
    let app = router(env.state.clone());

    // 无令牌 → 401
    let r = app.clone().oneshot(req("GET", "/v1/graph/overview", None)).await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // read_only：可读总览，不可重算
    let ro = env.state.tokens.read_only_token();
    let r = app.clone().oneshot(req("GET", "/v1/graph/overview", Some(ro))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(req("POST", "/v1/graph/communities/recompute", Some(ro)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // agent_standard 同样不可重算
    let ag = env.state.tokens.agent_standard_token();
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/communities/recompute", Some(ag)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn graph_recompute_overview_and_detail() {
    let env = test_env();
    seed(&env);
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token();

    // 重算触发器（admin）
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/communities/recompute", Some(admin)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["nodes"], 7);
    assert_eq!(v["edges"], 6);
    assert_eq!(v["communities"], 2);

    // 总览：社区已分配、孤立节点 -1
    let r = app.clone().oneshot(req("GET", "/v1/graph/overview", Some(admin))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    let nodes = v["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 7);
    let community_of = |id: &str| -> i64 {
        nodes
            .iter()
            .find(|n| n["id"] == id)
            .unwrap()["community"]
            .as_i64()
            .unwrap()
    };
    assert_eq!(community_of("n0"), community_of("n1"));
    assert_eq!(community_of("n0"), community_of("n2"));
    assert_ne!(community_of("n0"), community_of("n3"));
    assert_eq!(community_of("n9"), -1);
    assert_eq!(v["edges"].as_array().unwrap().len(), 6);

    // 社区列表
    let r = app.clone().oneshot(req("GET", "/v1/graph/communities", Some(admin))).await.unwrap();
    let v = body_json(r).await;
    let cs = v["communities"].as_array().unwrap();
    assert_eq!(cs.len(), 2);
    assert_eq!(cs[0]["size"], 3);

    // 节点详情：出边 2、入边 0
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/node/n0", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["node"]["id"], "n0");
    assert_eq!(v["outgoing"].as_array().unwrap().len(), 2);
    assert_eq!(v["incoming"].as_array().unwrap().len(), 0);

    // 未知节点 → 4xx
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/node/nope", Some(admin)))
        .await
        .unwrap();
    assert!(r.status().is_client_error());

    // 子 tab 数据源（空库也须 200）
    let r = app.clone().oneshot(req("GET", "/v1/graph/objects", Some(admin))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(body_json(r).await["objects"], json!([]));
    let r = app.clone().oneshot(req("GET", "/v1/graph/entities", Some(admin))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["entities"], json!([]));
    assert_eq!(v["xrefs"], json!([]));

    // 同步连接器结构触发器（read_only 即可）
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/sync-connectors", Some(env.state.tokens.read_only_token())))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert!(v.get("systems").is_some());
    assert_eq!(v["links"], 0);
    std::fs::remove_dir_all(&env.dir).ok();
}