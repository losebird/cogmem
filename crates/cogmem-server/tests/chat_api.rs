//! P7 对话助手 REST 黄金测试：能力分级（401/只读档可问）、零 LLM 降级
//! 路径（degraded 标记 + citations + today.md）、ContextPack 注入完整性
//! （制度全量条目计数 + 记忆命中带 ID）。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::ontology::policy_compiler::{PolicyInput, compile_and_store};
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
    let dir = std::env::temp_dir().join(format!("cogmem-chat-test-{}", ulid::Ulid::new()));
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

fn post_json(uri: &str, token: Option<&str>, body: serde_json::Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {}", token.unwrap_or("")))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// 播种：company + personal 两条 active 制度、一条可检索记忆（用户路径 propose）。
fn seed(env: &TestEnv) -> String {
    let mut conn = env.state.engine.read_conn().unwrap();
    for (tier, effect, title) in [
        ("company", "deny", "红线"),
        ("personal", "warn", "个人偏好"),
    ] {
        compile_and_store(
            &mut conn,
            "default",
            &PolicyInput {
                scope_tier: tier.into(),
                effect: effect.into(),
                title: title.into(),
                rule_text: format!("{title}规则正文"),
                rule_expr_json: None,
                target_object_id: None,
                target_action_id: None,
                doc_uri: String::new(),
                effective_from: None,
                effective_to: None,
            },
        )
        .unwrap();
    }
    drop(conn);
    env.state
        .engine
        .writer()
        .propose_memory("default", "P7 种子：发票同步失败需要人工对账", "test://p7")
        .unwrap()
}

#[tokio::test]
async fn chat_scope_enforcement() {
    let env = test_env();
    let app = router(env.state.clone());

    // 无令牌 → 401
    let r = app
        .clone()
        .oneshot(post_json("/v1/chat", None, serde_json::json!({"message": "hi"})))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // read_only 档可问（只读检索聚合，同 context-pack 先例）
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/chat",
            Some(env.state.tokens.read_only_token()),
            serde_json::json!({"message": "hi"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn chat_empty_message_rejected() {
    let env = test_env();
    let app = router(env.state.clone());
    let r = app
        .oneshot(post_json(
            "/v1/chat",
            Some(env.state.tokens.admin_token()),
            serde_json::json!({"message": "   "}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn chat_zero_llm_degraded_with_citations_and_policy_completeness() {
    let env = test_env();
    let memory_id = seed(&env);
    let app = router(env.state.clone());

    let r = app
        .oneshot(post_json(
            "/v1/chat",
            Some(env.state.tokens.admin_token()),
            serde_json::json!({"message": "发票同步"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;

    // 零 LLM 降级：显式标记，无 answer（绝不假装模型回答）
    assert_eq!(v["degraded"], true);
    assert_eq!(v["mode"], "zero_llm");
    assert!(v.get("answer").is_none(), "degraded must not carry an answer");

    // ContextPack 注入完整性：两条 active 制度全量计数
    assert_eq!(v["policies_injected"], 2);

    // 记忆命中带 ID（UI 引用 chip 的数据源）
    let cites = v["citations"].as_array().expect("citations");
    assert!(
        cites.iter().any(|c| c["id"] == memory_id),
        "seeded memory must be cited: {v}"
    );
    assert!(cites[0]["match_reason"].is_string());

    // today.md 摘要在位（无命中时的降级内容）
    assert!(v["today_md"].as_str().unwrap().contains("今日工作记忆"));

    // 空库提问同样 200 + 降级（无命中、有 today.md）
    let env2 = test_env();
    let app2 = router(env2.state.clone());
    let r = app2
        .oneshot(post_json(
            "/v1/chat",
            Some(env2.state.tokens.admin_token()),
            serde_json::json!({"message": "任意问题"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v2 = body_json(r).await;
    assert_eq!(v2["degraded"], true);
    assert_eq!(v2["citations"], serde_json::json!([]));
    std::fs::remove_dir_all(&env.dir).ok();
    std::fs::remove_dir_all(&env2.dir).ok();
}