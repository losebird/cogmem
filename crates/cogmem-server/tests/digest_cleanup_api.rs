//! digest 批审「低风险清理」REST 黄金测试（数据质量修复波）：
//! 能力分级（401/403）、扫描契约（活跃非静音机器形态）、
//! 批量清理（静音/软删 + wiki 退出）、幂等重放、入参校验。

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

fn req(
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    b.body(Body::from(body.map(|v| v.to_string()).unwrap_or_default()))
        .unwrap()
}

/// 直接 SQL 播种 fixture（测试夹具，非用户路径；用户路径由 live 验证证明）。
fn seed(env: &TestEnv) {
    let conn = env.state.engine.read_conn().unwrap();
    let ins = |id: &str, gist: &str, labels: &str, state: &str, muted: i64| {
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, labels_json, content_sha256, origin_uri,
              lifecycle_state, muted, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'default', 'learning', ?2, ?3, 'x', 'o', ?4, ?5,
                     '2026-12-01T00:00:00Z', 't', 't')",
            rusqlite::params![id, gist, labels, state, muted],
        )
        .unwrap();
    };
    // 人话（活跃）
    ins("hu1", "SQLite WAL gives concurrency", "[\"proj\"]", "active", 0);
    // 机器形态（活跃非静音）——清理目标
    ins("jk1", r#"{"stdout": "JUNKGIST1 pid 33292\nhealth 200"}"#, "[\"proj\"]", "active", 0);
    ins("jk2", "构建失败\\nJUNKGIST2 必须检查日志", "[]", "active", 0);
    // 机器形态但非清理面（已静音 / 已归档）
    ins("jk3", r#"{"stdout": "JUNKGIST3"}"#, "[]", "active", 1);
    ins("jk4", r#"{"stdout": "JUNKGIST4"}"#, "[]", "archived", 0);
}

fn wiki_bodies(env: &TestEnv) -> Vec<String> {
    let conn = env.state.engine.read_conn().unwrap();
    let mut stmt = conn
        .prepare("SELECT body_md FROM wiki_topics WHERE workspace_id = 'default'")
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect()
}

#[tokio::test]
async fn digest_cleanup_scope_gates() {
    let env = test_env();
    let app = router(env.state.clone());

    // 无令牌 → 401（两端点）
    for uri in ["/v1/digest/machine-scan", "/v1/digest/cleanup/apply"] {
        let method = if uri.ends_with("apply") { "POST" } else { "GET" };
        let body = if method == "POST" {
            Some(json!({"ids": ["x"], "action": "mute", "idempotency_key": "k"}))
        } else {
            None
        };
        let r = app.clone().oneshot(req(method, uri, None, body)).await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }

    // read_only：扫描可读；清理 403（治理动作）
    let ro = env.state.tokens.read_only_token();
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/digest/machine-scan", Some(ro), None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/digest/cleanup/apply",
            Some(ro),
            Some(json!({"ids": ["x"], "action": "mute", "idempotency_key": "k"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // agent_standard：同样不可清理（外部 MCP 无治理权）
    let ag = env.state.tokens.agent_standard_token();
    let r = app
        .oneshot(req(
            "POST",
            "/v1/digest/cleanup/apply",
            Some(ag),
            Some(json!({"ids": ["x"], "action": "mute", "idempotency_key": "k"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn machine_scan_returns_active_unmuted_machine_shaped_only() {
    let env = test_env();
    seed(&env);
    let app = router(env.state.clone());

    let r = app
        .oneshot(req(
            "GET",
            "/v1/digest/machine-scan",
            Some(env.state.tokens.read_only_token()),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    let items = v["items"].as_array().unwrap();
    let mut ids: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, ["jk1", "jk2"], "人话/已静音/已归档不得入扫描面");
    for it in items {
        assert!(it["gist_preview"].as_str().unwrap().len() <= 161);
        assert_eq!(it["unit_type"], "learning");
        assert!(!it["created_at"].as_str().unwrap().is_empty());
    }
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn cleanup_apply_mutes_and_wiki_drops_junk() {
    let env = test_env();
    seed(&env);
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token();

    // 清理前：wiki 主题页含机器形态来源（围栏块），人话与脏数据同页
    let r = app
        .clone()
        .oneshot(req("POST", "/v1/wiki/generate", Some(admin), Some(json!({}))))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let bodies = wiki_bodies(&env);
    assert!(
        bodies.iter().any(|b| b.contains("JUNKGIST1")),
        "清理前 wiki 应含脏数据（Raw sources 围栏块）"
    );

    // 批量静音（admin）
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/digest/cleanup/apply",
            Some(admin),
            Some(json!({"ids": ["jk1", "jk2"], "action": "mute", "idempotency_key": "clean-1"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["action"], "mute");
    assert_eq!(v["ok"], 2);
    assert_eq!(v["skipped"].as_array().unwrap().len(), 0);
    assert_eq!(v["replayed"], false);

    // 真相源：muted=1；扫描面清空
    let conn = env.state.engine.read_conn().unwrap();
    let muted: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM semantic_units WHERE id IN ('jk1','jk2') AND muted = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(muted, 2);
    let r = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/digest/machine-scan",
            Some(admin),
            None,
        ))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 0);

    // wiki 重生成：脏数据退出正文，人话保留
    let r = app
        .oneshot(req("POST", "/v1/wiki/generate", Some(admin), Some(json!({}))))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let bodies = wiki_bodies(&env);
    assert!(
        !bodies.iter().any(|b| b.contains("JUNKGIST1") || b.contains("JUNKGIST2")),
        "清理后 wiki 不得再含脏数据"
    );
    assert!(
        bodies.iter().any(|b| b.contains("SQLite WAL gives concurrency")),
        "人话记忆不受清理影响"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn cleanup_apply_delete_soft_removes() {
    let env = test_env();
    seed(&env);
    let app = router(env.state.clone());

    let r = app
        .oneshot(req(
            "POST",
            "/v1/digest/cleanup/apply",
            Some(env.state.tokens.admin_token()),
            Some(json!({"ids": ["jk1"], "action": "delete", "idempotency_key": "clean-d"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["ok"], 1);

    let conn = env.state.engine.read_conn().unwrap();
    let state: String = conn
        .query_row("SELECT lifecycle_state FROM semantic_units WHERE id = 'jk1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(state, "removed", "delete 为软删（P2 批量同语义）");
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn cleanup_apply_idempotent_replay_and_convergence() {
    let env = test_env();
    seed(&env);
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token();
    let body = json!({"ids": ["jk1", "jk2"], "action": "mute", "idempotency_key": "clean-i"});

    let r1 = app
        .clone()
        .oneshot(req("POST", "/v1/digest/cleanup/apply", Some(admin), Some(body.clone())))
        .await
        .unwrap();
    let v1 = body_json(r1).await;
    assert_eq!(v1["ok"], 2);
    assert_eq!(v1["replayed"], false);

    // 同 key 重放 → replayed=true，结果一致，不重复落账
    let r2 = app
        .clone()
        .oneshot(req("POST", "/v1/digest/cleanup/apply", Some(admin), Some(body)))
        .await
        .unwrap();
    let v2 = body_json(r2).await;
    assert_eq!(v2["replayed"], true);
    assert_eq!(v2["ok"], 2);
    assert_eq!(v2["ids"], v1["ids"]);

    // 新 key 再跑同一批 → 收敛（skipped=already_muted，ok=0）
    let r3 = app
        .oneshot(req(
            "POST",
            "/v1/digest/cleanup/apply",
            Some(admin),
            Some(json!({"ids": ["jk1", "jk2"], "action": "mute", "idempotency_key": "clean-i2"})),
        ))
        .await
        .unwrap();
    let v3 = body_json(r3).await;
    assert_eq!(v3["ok"], 0);
    assert_eq!(v3["skipped"].as_array().unwrap().len(), 2);
    assert_eq!(v3["skipped"][0]["reason"], "already_muted");
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn cleanup_apply_validates_input() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token();

    // 未知 action → 400
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/digest/cleanup/apply",
            Some(admin),
            Some(json!({"ids": ["x"], "action": "destroy", "idempotency_key": "k"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // 空 ids → 400
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/digest/cleanup/apply",
            Some(admin),
            Some(json!({"ids": [], "action": "mute", "idempotency_key": "k"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // 空幂等键 → 400
    let r = app
        .oneshot(req(
            "POST",
            "/v1/digest/cleanup/apply",
            Some(admin),
            Some(json!({"ids": ["x"], "action": "mute", "idempotency_key": "  "})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    std::fs::remove_dir_all(&env.dir).ok();
}