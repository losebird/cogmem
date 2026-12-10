//! P9 黄金测试：labs 隔离（实验特性不触及默认面）、服务商设置（绝不出 key）、
//! 红线干跑（零 LLM）、制度文档替代链、onboarding 首启、存储诊断。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::ontology::policy_compiler::{PolicyInput, compile_and_store};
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
    let dir = std::env::temp_dir().join(format!("cogmem-p9-test-{}", ulid::Ulid::new()));
    let engine = cogmem_core::store::db::Engine::open(&dir).expect("engine");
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

fn post_json(uri: &str, token: Option<&str>, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {}", token.unwrap_or("")))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn put_json(uri: &str, token: Option<&str>, body: Value) -> Request<Body> {
    Request::builder()
        .method("PUT")
        .uri(uri)
        .header("authorization", format!("Bearer {}", token.unwrap_or("")))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn p9_scope_enforcement() {
    let env = test_env();
    let app = router(env.state.clone());
    let ro = env.state.tokens.read_only_token().to_string();

    // 无令牌 → 401
    for uri in [
        "/v1/labs",
        "/v1/diagnostics",
        "/v1/home-extras",
        "/v1/policies/docs",
        "/v1/onboarding/status",
        "/v1/settings/llm",
    ] {
        let r = app.clone().oneshot(req("GET", uri, None)).await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
    let r = app
        .clone()
        .oneshot(post_json("/v1/redline/dryrun", None, json!({})))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // read_only：读 200；写治理 403；红线干跑（只读语义）放行
    let r = app.clone().oneshot(req("GET", "/v1/labs", Some(&ro))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(put_json("/v1/labs", Some(&ro), json!({"flags": {"home_feed": true}})))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = app
        .clone()
        .oneshot(post_json("/v1/settings/llm", Some(&ro), json!({"provider": "deepseek", "api_key": "sk-x"})))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = app
        .clone()
        .oneshot(post_json("/v1/redline/dryrun", Some(&ro), json!({"params": {}})))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn labs_isolation_home_extras() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();

    // 播种一条记忆与工作记忆晨报
    {
        let conn = env.state.engine.read_conn().unwrap();
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES ('su_p9', 'default', 'fact', 'P9 隔离测试记忆', 'x', 't',
                     'active', 't', 't', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO working_memory
             (workspace_id, space_id, human_pinned_md, ai_brief_md, revision, updated_at)
             VALUES ('default', 'default', '', 'AI 晨报 P9', 1, 't')",
            [],
        )
        .unwrap();
    }

    // 开关全关：默认面不受触及（feed/briefing 均 null）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/home-extras", Some(admin.as_str())))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert!(v["feed"].is_null(), "feed must stay null while lab off");
    assert!(
        v["briefing"].is_null(),
        "briefing must stay null while lab off"
    );

    // 开 home_feed：feed 出现、briefing 仍隔离
    let r = app
        .clone()
        .oneshot(put_json(
            "/v1/labs",
            Some(admin.as_str()),
            json!({"flags": {"home_feed": true}}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/home-extras", Some(admin.as_str())))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert!(v["feed"].is_array(), "feed appears when lab on");
    assert!(!v["feed"].as_array().unwrap().is_empty());
    assert!(v["briefing"].is_null(), "briefing still isolated");

    // 开 home_briefing：晨报出现
    let r = app
        .clone()
        .oneshot(put_json(
            "/v1/labs",
            Some(admin.as_str()),
            json!({"flags": {"home_briefing": true}}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/home-extras", Some(admin.as_str())))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["briefing"].as_str().unwrap().contains("AI 晨报 P9"), true);

    // 未登记开关拒绝
    let r = app
        .clone()
        .oneshot(put_json(
            "/v1/labs",
            Some(admin.as_str()),
            json!({"flags": {"nope": true}}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    std::fs::remove_dir_all(&env.dir).ok();
}

fn seed_policy(conn: &mut rusqlite::Connection, doc: &str, effect: &str) -> String {
    let stored = compile_and_store(
        conn,
        "default",
        &PolicyInput {
            scope_tier: "company".into(),
            effect: effect.into(),
            title: format!("P9 {effect} 红线"),
            rule_text: "金额超过 5 万禁止过审".into(),
            rule_expr_json: Some(json!({">": [{"var": "amount"}, 50000]})),
            target_object_id: Some("obj_order".into()),
            target_action_id: Some("act_approve".into()),
            doc_uri: doc.into(),
            effective_from: None,
            effective_to: None,
        },
    )
    .unwrap();
    stored.id
}

#[tokio::test]
async fn redline_dryrun_and_doc_chain() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();

    // 经写者 Actor 落两条同文档规则（单写者铁律），再标 superseded 链
    let engine = env.state.engine.clone();
    let v = tokio::task::spawn_blocking(move || {
        engine
            .writer()
            .write_json(move |conn| {
                let a = seed_policy(conn, "doc://制度P9", "deny");
                let b = seed_policy(conn, "doc://制度P9", "deny");
                Ok::<_, cogmem_core::error::CogMemError>(json!({ "a": a, "b": b }))
            })
            .unwrap()
    })
    .await
    .unwrap();
    let _ = v;
    let conn = env.state.engine.read_conn().unwrap();
    let ids: Vec<(String, String)> = conn
        .prepare("SELECT id, COALESCE(supersedes_id, '') FROM world_policies WHERE doc_uri = 'doc://制度P9' ORDER BY policy_version, id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();
    assert_eq!(ids.len(), 2);
    // v1 标 superseded，v2 指向 v1（替代链）
    conn.execute(
        "UPDATE world_policies SET lifecycle_state = 'superseded' WHERE id = ?1",
        [&ids[0].0],
    )
    .unwrap();
    conn.execute(
        "UPDATE world_policies SET supersedes_id = ?1 WHERE id = ?2",
        rusqlite::params![ids[0].0, ids[1].0],
    )
    .unwrap();
    drop(conn);

    // 干跑：命中 deny 红线
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/redline/dryrun",
            Some(admin.as_str()),
            json!({"object_id": "obj_order", "action_id": "act_approve",
                   "params": {"amount": 80000}}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["decision"].as_str().unwrap(), "deny");
    assert!(v["rules"].as_array().unwrap().iter().any(|r| r["hit"] == true && r["effect"] == "deny"));

    // 干跑：未命中 → allow，但规则可见（hit=false）
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/redline/dryrun",
            Some(admin.as_str()),
            json!({"object_id": "obj_order", "action_id": "act_approve",
                   "params": {"amount": 100}}),
        ))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["decision"].as_str().unwrap(), "allow");
    assert!(v["rules"].as_array().unwrap().iter().all(|r| r["hit"] == false));

    // 制度文档替代链：active=1 superseded=1 红线=1（active deny）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/policies/docs", Some(admin.as_str())))
        .await
        .unwrap();
    let v = body_json(r).await;
    let docs = v["docs"].as_array().unwrap();
    let doc = docs.iter().find(|d| d["doc_uri"] == "doc://制度P9").unwrap();
    assert_eq!(doc["active"].as_i64().unwrap(), 1);
    assert_eq!(doc["superseded"].as_i64().unwrap(), 1);
    assert_eq!(doc["redlines"].as_i64().unwrap(), 1);
    let chain = doc["policies"].as_array().unwrap();
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[1]["supersedes_id"].as_str().unwrap(), chain[0]["id"].as_str().unwrap());
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn settings_llm_never_leaks_key() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();

    let r = app
        .clone()
        .oneshot(req("GET", "/v1/settings/llm", Some(admin.as_str())))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["configured"].as_bool().unwrap(), false);

    // 不支持的 provider → 400
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/settings/llm",
            Some(admin.as_str()),
            json!({"provider": "openai", "api_key": "sk-x"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // 保存 deepseek 凭据
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/settings/llm",
            Some(admin.as_str()),
            json!({"provider": "deepseek", "api_key": "sk-p9-secret"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let r = app
        .clone()
        .oneshot(req("GET", "/v1/settings/llm", Some(admin.as_str())))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["configured"].as_bool().unwrap(), true);
    assert_eq!(v["provider"].as_str().unwrap(), "deepseek");

    // 验证：base_url 指向拒端 → ok:false 快速失败；响应绝不含 key
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/settings/llm/validate",
            Some(admin.as_str()),
            json!({"provider": "deepseek", "api_key": "sk-p9-secret",
                   "base_url": "http://127.0.0.1:9"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["ok"].as_bool().unwrap(), false);
    assert!(!v.to_string().contains("sk-p9-secret"), "key must never leak");
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn settings_custom_provider_save_and_guards() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();

    // custom 缺 base_url → 400（OpenAI 兼容方言无默认根地址可回落）
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/settings/llm",
            Some(admin.as_str()),
            json!({"provider": "custom", "api_key": "sk-x"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // 保存 custom（OpenAI 兼容）凭据：label 仅展示，模型名透传
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/settings/llm",
            Some(admin.as_str()),
            json!({"provider": "custom", "api_key": "sk-custom-secret",
                   "base_url": "https://gw.example.com/v1", "label": "内部网关",
                   "reflex_model": "light-m", "synthesis_model": "strong-m"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let r = app
        .clone()
        .oneshot(req("GET", "/v1/settings/llm", Some(admin.as_str())))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["configured"].as_bool().unwrap(), true);
    assert_eq!(v["provider"].as_str().unwrap(), "custom");
    assert_eq!(v["label"].as_str().unwrap(), "内部网关");
    assert_eq!(v["base_url_set"].as_bool().unwrap(), true);
    assert!(!v.to_string().contains("sk-custom-secret"), "key must never leak");

    // validate 指向拒端口 → ok:false 快速失败；响应绝不含 key
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/settings/llm/validate",
            Some(admin.as_str()),
            json!({"provider": "custom", "api_key": "sk-custom-secret",
                   "base_url": "http://127.0.0.1:9/v1"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["ok"].as_bool().unwrap(), false);
    assert!(!v.to_string().contains("sk-custom-secret"), "key must never leak");

    // models 指向拒端口 → 400 错误信息（UI 回落手输模型名）
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/settings/llm/models",
            Some(admin.as_str()),
            json!({"provider": "custom", "api_key": "sk-custom-secret",
                   "base_url": "http://127.0.0.1:9/v1"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn onboarding_and_diagnostics() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();

    let r = app
        .clone()
        .oneshot(req("GET", "/v1/onboarding/status", Some(admin.as_str())))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["fresh"].as_bool().unwrap(), true);
    assert_eq!(v["completed"].as_bool().unwrap(), false);

    let r = app
        .clone()
        .oneshot(req("POST", "/v1/onboarding/complete", Some(admin.as_str())))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/onboarding/status", Some(admin.as_str())))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["completed"].as_bool().unwrap(), true);

    // 诊断：空库下 FTS 投影一致（0 == 0），计数齐备
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/diagnostics", Some(admin.as_str())))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["search_index"]["consistent"].as_bool().unwrap(), true);
    assert!(v["counts"]["semantic_units"].is_number());
    assert!(v["counts"]["policies_active"].is_number());
    assert_eq!(v["credentials_configured"].as_bool().unwrap(), false);
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 选项 B（2026-12-10）：embedding_base_url 透传落盘 + GET 只回显在位与否
/// （与 base_url_set 同口径，不回显 URL 值）。
#[tokio::test]
async fn settings_llm_embedding_base_url_roundtrip() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();

    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/settings/llm",
            Some(admin.as_str()),
            json!({"provider": "anthropic", "api_key": "sk-x",
                   "embedding_model": "embed-m",
                   "embedding_base_url": "http://127.0.0.1:11434/v1"}),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(env.dir.join("credentials.json")).unwrap())
            .unwrap();
    assert_eq!(
        file["embedding_base_url"].as_str().unwrap(),
        "http://127.0.0.1:11434/v1"
    );

    let r = app
        .oneshot(req("GET", "/v1/settings/llm", Some(admin.as_str())))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["embedding_base_url_set"].as_bool().unwrap(), true);
    assert!(
        !v.to_string().contains("11434"),
        "URL 值不回显（与 base_url_set 同口径）: {v}"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}