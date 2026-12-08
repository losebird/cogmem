//! FX2 批审增量黄金测试：草稿列表（冲突对）、入档/丢弃/矛盾三选一
//! （RYOW：supersede/discard 后立即退出检索）、幂等重放、状态冲突 409、
//! 能力档位（read_only 可列不可裁）。另覆盖中断全量视图 pending-all。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

struct TestEnv {
    state: AppState,
    dir: std::path::PathBuf,
}

fn test_env() -> TestEnv {
    let dir = std::env::temp_dir().join(format!("cogmem-digest-test-{}", ulid::Ulid::new()));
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
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    b.body(Body::from(
        body.map(|v| v.to_string()).unwrap_or_default(),
    ))
    .unwrap()
}

fn get(uri: &str, token: &str) -> Request<Body> {
    req("GET", uri, Some(token), None)
}

fn post(uri: &str, token: &str, body: Value) -> Request<Body> {
    req("POST", uri, Some(token), Some(body))
}

/// 直接 SQL 播种语义单元（测试夹具；用户路径的 draft 由 propose_memory 产生）。
fn seed_unit(env: &TestEnv, id: &str, gist: &str, state: &str) {
    let mut conn = env.state.engine.read_conn().unwrap();
    conn.execute(
        "INSERT INTO semantic_units
         (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state, created_at, updated_at, last_accessed_at)
         VALUES (?1, 'default', 'learning', ?2, 'x', 'o', ?3, '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
        rusqlite::params![id, gist, state],
    )
    .unwrap();
}

#[tokio::test]
async fn drafts_list_and_adopt_new_is_ryow() {
    let env = test_env();
    let app = router(env.state.clone());
    let token = env.state.tokens.admin_token();

    // 冲突对：旧 active + 新 draft（同主题、不同限额）
    seed_unit(&env, "su_old", "紧急备件采购特批上限 100000 元", "active");
    seed_unit(&env, "su_draft", "紧急备件采购特批上限 150000 元", "draft");
    // 旧版先在检索中可见（投影重建走用户路径不可达，直接用真相源重建等价）
    {
        let conn = env.state.engine.read_conn().unwrap();
        cogmem_core::store::backup::rebuild(&conn).unwrap();
    }
    let r = app
        .clone()
        .oneshot(get("/v1/search?q=%E7%89%B9%E6%89%B9&workspace_id=default", token))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert!(
        v["hits"]
            .as_array()
            .map(|a| a.iter().any(|h| h["ref_id"] == "su_old"))
            .unwrap_or(false),
        "old memory must be searchable before adjudication: {v}"
    );

    // 草稿列表：冲突对在位
    let r = app
        .clone()
        .oneshot(get("/v1/digest/drafts?workspace_id=default", token))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    let items = v["items"].as_array().expect("items");
    let draft = items.iter().find(|i| i["id"] == "su_draft").expect("draft");
    assert_eq!(draft["conflicts_with"][0]["id"], serde_json::json!("su_old"));

    // 矛盾三选一：采用新版（取代旧版）
    let r = app
        .clone()
        .oneshot(post(
            "/v1/digest/drafts/su_draft/decide",
            token,
            serde_json::json!({"decision": "adopt_new", "idempotency_key": "k-adopt"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["decision"], serde_json::json!("adopt_new"));
    assert_eq!(v["superseded"], serde_json::json!(["su_old"]));
    // 重放：同键 → replayed=true
    let r = app
        .clone()
        .oneshot(post(
            "/v1/digest/drafts/su_draft/decide",
            token,
            serde_json::json!({"decision": "adopt_new", "idempotency_key": "k-adopt"}),
        ))
        .await
        .unwrap();
    assert_eq!(body_json(r).await["replayed"], serde_json::json!(true));

    // RYOW：旧版立即退出检索；新版在位
    let r = app
        .clone()
        .oneshot(get("/v1/search?q=%E7%89%B9%E6%89%B9&workspace_id=default", token))
        .await
        .unwrap();
    let v = body_json(r).await;
    let hits = v["hits"].as_array().cloned().unwrap_or_default();
    assert!(
        !hits.iter().any(|h| h["ref_id"] == "su_old"),
        "superseded memory must exit search immediately: {v}"
    );
    assert!(
        hits.iter().any(|h| h["ref_id"] == "su_draft"),
        "promoted draft must be searchable: {v}"
    );

    // 已裁决再裁（异键）→ 409；非法裁决 → 400
    let r = app
        .clone()
        .oneshot(post(
            "/v1/digest/drafts/su_draft/decide",
            token,
            serde_json::json!({"decision": "archive", "idempotency_key": "k-again"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let r = app
        .clone()
        .oneshot(post(
            "/v1/digest/drafts/su_draft/decide",
            token,
            serde_json::json!({"decision": "explode", "idempotency_key": "k-bad"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn archive_and_discard_flows() {
    let env = test_env();
    let app = router(env.state.clone());
    let token = env.state.tokens.admin_token();

    // 用户路径产生 draft（MCP memory_propose 同路径）
    let draft_id = env
        .state
        .engine
        .writer()
        .propose_memory("default", "工单驳回时必须选择退回分类枚举", "test://fx2")
        .unwrap();
    {
        let conn = env.state.engine.read_conn().unwrap();
        cogmem_core::store::backup::rebuild(&conn).unwrap();
    }

    // 点头入档 → active
    let r = app
        .clone()
        .oneshot(post(
            &format!("/v1/digest/drafts/{draft_id}/decide"),
            token,
            serde_json::json!({"decision": "archive", "idempotency_key": "k-arch"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    {
        let conn = env.state.engine.read_conn().unwrap();
        let st: String = conn
            .query_row(
                "SELECT lifecycle_state FROM semantic_units WHERE id = ?1",
                rusqlite::params![draft_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(st, "active");
    }

    // 再提案一条 → 丢弃（RYOW：退出检索）
    let draft2 = env
        .state
        .engine
        .writer()
        .propose_memory("default", "测试临时网关地址 127.0.0.1:9900", "test://fx2b")
        .unwrap();
    {
        let conn = env.state.engine.read_conn().unwrap();
        cogmem_core::store::backup::rebuild(&conn).unwrap();
    }
    let r = app
        .clone()
        .oneshot(post(
            &format!("/v1/digest/drafts/{draft2}/decide"),
            token,
            serde_json::json!({"decision": "discard", "idempotency_key": "k-dis"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(get(
            "/v1/search?q=%E4%B8%B4%E6%97%B6%E7%BD%91%E5%85%B3&workspace_id=default",
            token,
        ))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert!(
        !v["hits"]
            .as_array()
            .map(|a| a.iter().any(|h| h["ref_id"] == draft2))
            .unwrap_or(false),
        "discarded draft must exit search: {v}"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn drafts_scope_enforcement() {
    let env = test_env();
    let app = router(env.state.clone());
    let ro = env.state.tokens.read_only_token();

    // read_only 可列草稿
    let r = app
        .clone()
        .oneshot(get("/v1/digest/drafts", ro))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // 不可裁决 → 403
    let r = app
        .clone()
        .oneshot(post(
            "/v1/digest/drafts/su_x/decide",
            ro,
            serde_json::json!({"decision": "archive", "idempotency_key": "k"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // 无令牌 → 401
    let r = app
        .clone()
        .oneshot(get("/v1/digest/drafts", ""))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn pending_all_shows_origin_and_resolve_works() {
    let env = test_env();
    let app = router(env.state.clone());
    let token = env.state.tokens.admin_token();

    // 预检熔断产生中断（caller=cx / session=sy）：空对象无 grounding → breakdown
    let r = app
        .clone()
        .oneshot(post(
            "/v1/cognition/precheck",
            token,
            serde_json::json!({
                "workspace_id": "default",
                "caller_id": "cx",
                "session_id": "sy",
                "risk_level": "medium",
            }),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["mode"], serde_json::json!("breakdown"));
    let impasse_id = v["impasse_id"].as_str().expect("impasse_id").to_string();

    // 错误 caller 看不到（隔离不变）
    let r = app
        .clone()
        .oneshot(get(
            "/v1/cognition/pending?workspace_id=default&caller_id=other&session_id=sy",
            token,
        ))
        .await
        .unwrap();
    assert_eq!(body_json(r).await["pending"], serde_json::json!([]));

    // 全量视图：带来源标识
    let r = app
        .clone()
        .oneshot(get("/v1/cognition/pending-all?workspace_id=default", token))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    let pending = v["pending"].as_array().expect("pending");
    let item = pending
        .iter()
        .find(|p| p["id"] == impasse_id)
        .expect("impasse in pending-all");
    assert_eq!(item["caller_id"], serde_json::json!("cx"));
    assert_eq!(item["session_id"], serde_json::json!("sy"));

    // 裁决（remember_rule → 规则提案入批审队列）
    let r = app
        .clone()
        .oneshot(post(
            &format!("/v1/cognition/interventions/{impasse_id}/resolve"),
            token,
            serde_json::json!({
                "resolution": {"pick": "confirm_override"},
                "idempotency_key": "k-resolve",
                "remember_rule": true,
            }),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["status"], serde_json::json!("resolved"));
    assert!(v["rule_proposal_id"].is_string());

    // 裁决后不再出现在全量视图
    let r = app
        .clone()
        .oneshot(get("/v1/cognition/pending-all?workspace_id=default", token))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert!(
        !v["pending"]
            .as_array()
            .map(|a| a.iter().any(|p| p["id"] == impasse_id))
            .unwrap_or(false),
        "resolved impasse must leave pending-all: {v}"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}