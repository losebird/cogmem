//! Server API 黄金测试（SPEC §4.1 鉴权、§6 Phase 1 验收门禁）：
//! 401/403 能力分级、Origin 白名单、observe 全链路、working-memory 409。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use cogmem_core::store::db::Engine;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

struct TestEnv {
    state: AppState,
    dir: std::path::PathBuf,
}

fn test_env() -> TestEnv {
    let dir = std::env::temp_dir().join(format!("cogmem-api-test-{}", ulid::Ulid::new()));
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

fn req(method: &str, uri: &str, token: Option<&str>, origin: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    if let Some(o) = origin {
        b = b.header("origin", o);
    }
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    b.body(Body::from(body.map(|v| v.to_string()).unwrap_or_default()))
        .unwrap()
}

#[tokio::test]
async fn health_is_public() {
    let env = test_env();
    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/health", None, None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["status"], "ok");
    // 无凭据环境：zero_llm 与 llm.configured 同口径（铁律 8 降级态如实暴露）
    assert_eq!(v["zero_llm"], json!(true), "{v}");
    assert_eq!(v["llm"]["configured"], json!(false), "{v}");
    // C19：无凭据 → embedding 档如实 off
    assert_eq!(v["embedding"]["configured"], json!(false), "{v}");
    std::fs::remove_dir_all(&env.dir).ok();
}

/// zero_llm 反映真实状态：凭据在位 → 路由器构造成功 → false
/// （修复前为硬编码 true，UI SkillWorldPanel 会恒显 Zero-LLM: true）。
#[tokio::test]
async fn health_zero_llm_reflects_credentials() {
    let dir = std::env::temp_dir().join(format!("cogmem-api-test-{}", ulid::Ulid::new()));
    let engine = Engine::open(&dir).expect("engine");
    std::fs::write(
        dir.join("credentials.json"),
        json!({
            "provider": "deepseek",
            "api_key": "sk-health-test",
            "reflex_model": "m-reflex",
            "synthesis_model": "m-synthesis",
            "embedding_model": "emb-1"
        })
        .to_string(),
    )
    .unwrap();
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    let state = AppState::new(engine, tokens);
    let resp = router(state.clone())
        .oneshot(req("GET", "/v1/health", None, None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["zero_llm"], json!(false), "{v}");
    assert_eq!(v["llm"]["configured"], json!(true), "{v}");
    // C19：embedding 档在位如实暴露模型名
    assert_eq!(v["embedding"]["configured"], json!(true), "{v}");
    assert_eq!(v["embedding"]["model"], json!("emb-1"), "{v}");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn missing_token_is_401() {
    let env = test_env();
    let resp = router(env.state.clone())
        .oneshot(req("POST", "/v1/observe", None, None, Some(json!({}))))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    std::fs::remove_dir_all(&env.dir).ok();
}

/// G6④ 优雅停机端点鉴权门禁：admin 202 / read_only 403 / 无令牌 401。
/// handler 只 notify 全局触发器（oneshot 测试无 graceful_shutdown future 在等，
/// permit 无人消费、无害），不断言进程真退出——退出行为由活体核对。
#[tokio::test]
async fn admin_shutdown_endpoint_scope_gating() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let ro = env.state.tokens.read_only_token().to_string();

    let resp = router(env.state.clone())
        .oneshot(req("POST", "/v1/admin/shutdown", Some(&admin), None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::ACCEPTED);

    let resp = router(env.state.clone())
        .oneshot(req("POST", "/v1/admin/shutdown", Some(&ro), None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let resp = router(env.state.clone())
        .oneshot(req("POST", "/v1/admin/shutdown", None, None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn read_only_token_cannot_observe() {
    let env = test_env();
    let ro = env.state.tokens.scope_for(env.state.tokens.read_only_token()).unwrap();
    assert!(matches!(ro, cogmem_server::state::Scope::ReadOnly));
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/observe",
            Some(env.state.tokens.read_only_token()),
            None,
            Some(json!({
                "workspace_id": "ws", "stream_id": "s1", "event_type": "turn"
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn agent_token_observe_works_and_seq_increments() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let app = router(env.state.clone());
    let body = json!({
        "workspace_id": "ws-api", "stream_id": "s1", "caller_id": "test",
        "event_type": "turn", "input_json": {"q": "你好"}
    });
    let r1 = app.clone().oneshot(req("POST", "/v1/observe", Some(agent), None, Some(body.clone()))).await.unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let v1 = body_json(r1).await;
    assert_eq!(v1["seq"], 1);

    let r2 = app.oneshot(req("POST", "/v1/observe", Some(agent), None, Some(body))).await.unwrap();
    let v2 = body_json(r2).await;
    assert_eq!(v2["seq"], 2);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn agent_token_cannot_redact_or_put_working_memory() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let app = router(env.state.clone());

    let r1 = app.clone().oneshot(req(
        "POST", "/v1/redact/commit", Some(agent), None,
        Some(json!({"stream_id": "s1"})),
    )).await.unwrap();
    assert_eq!(r1.status(), StatusCode::FORBIDDEN);

    let r2 = app.oneshot(req(
        "PUT", "/v1/working-memory", Some(agent), None,
        Some(json!({"expected_revision": 1, "ai_brief_md": "x"})),
    )).await.unwrap();
    assert_eq!(r2.status(), StatusCode::FORBIDDEN);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn admin_put_working_memory_and_409_on_stale_revision() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    let r1 = app.clone().oneshot(req(
        "PUT", "/v1/working-memory", Some(admin), None,
        Some(json!({"human_pinned_md": "📌 置顶", "expected_revision": 1})),
    )).await.unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let v1 = body_json(r1).await;
    assert_eq!(v1["revision"], 2);

    // 过期 revision → 409
    let r2 = app.oneshot(req(
        "PUT", "/v1/working-memory", Some(admin), None,
        Some(json!({"human_pinned_md": "冲突", "expected_revision": 1})),
    )).await.unwrap();
    assert_eq!(r2.status(), StatusCode::CONFLICT);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn evil_origin_is_403_even_with_valid_token() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/observe",
            Some(agent),
            Some("http://evil.example.com"),
            Some(json!({"workspace_id": "ws", "stream_id": "s", "event_type": "turn"})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn localhost_origin_is_allowed() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/observe",
            Some(agent),
            Some("http://localhost:5173"),
            Some(json!({"workspace_id": "ws", "stream_id": "s", "event_type": "turn"})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn export_requires_admin_and_passphrase() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    // agent token → 403
    let r1 = app.clone().oneshot(req("GET", "/v1/export", Some(agent), None, None)).await.unwrap();
    assert_eq!(r1.status(), StatusCode::FORBIDDEN);

    // admin 无口令 → 400
    let r2 = app.clone().oneshot(req("GET", "/v1/export", Some(admin), None, None)).await.unwrap();
    assert_eq!(r2.status(), StatusCode::BAD_REQUEST);

    // admin + 口令 → 200 octet-stream，魔数正确
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/export?traces=1")
                .header("authorization", format!("Bearer {admin}"))
                .header("x-cogmem-passphrase", "smoke-pass")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    assert!(bytes.starts_with(b"COKF1\n"), "encrypted package magic");
    std::fs::remove_dir_all(&env.dir).ok();
}

/// Markdown 开放可读导出（PRD P0「JSON/Markdown」；admin 档，无需口令）。
#[tokio::test]
async fn export_markdown_via_api() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    // 种子：置顶区内容应原样出现在 markdown 分节里
    app.clone().oneshot(req(
        "PUT", "/v1/working-memory", Some(admin), None,
        Some(json!({"human_pinned_md": "markdown 导出冒烟", "expected_revision": 1})),
    )).await.unwrap();

    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/export?format=markdown")
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).to_string();
    assert!(text.contains("# CogMem 记忆导出"));
    assert!(text.contains("markdown 导出冒烟"));
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn restore_roundtrip_via_api() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    // 种子数据
    app.clone().oneshot(req(
        "PUT", "/v1/working-memory", Some(admin), None,
        Some(json!({"human_pinned_md": "灾备置顶", "expected_revision": 1})),
    )).await.unwrap();

    // 明文导出（开放可读）→ 取 manifest
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/export?plain=1")
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    // 注：app 在此仍可用（上方为 clone）
    assert_eq!(resp.status(), StatusCode::OK);
    let manifest: Value = body_json(resp).await;
    assert_eq!(manifest["format"], "cogmem-okf");

    // 重新加密后走 restore API（模拟换机恢复）
    let pkg = cogmem_core::store::okf::encrypt_package(
        &serde_json::from_value::<cogmem_core::store::okf::OkfManifest>(manifest.clone()).unwrap(),
        "api-pass",
    )
    .unwrap();

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/restore")
                .header("authorization", format!("Bearer {admin}"))
                .header("x-cogmem-passphrase", "api-pass")
                .header("content-type", "application/octet-stream")
                .body(Body::from(pkg))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let report = body_json(resp).await;
    assert!(report["artifacts_restored"].is_number());

    // 恢复后数据仍在（working memory 置顶区）
    let resp = app.oneshot(req(
        "GET", "/v1/working-memory", Some(admin), None, None,
    )).await.unwrap();
    let wm = body_json(resp).await;
    assert_eq!(wm["human_pinned_md"], "灾备置顶");
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn projection_status_reports_dual_engines() {
    let env = test_env();
    let ro = env.state.tokens.read_only_token();
    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/projection/status", Some(ro), None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    let names: Vec<String> = v["projections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"fts5".to_string()));
    assert!(names.contains(&"hawdb".to_string()), "hawdb must mount: {names:?}");
    assert!(v["projections"].as_array().unwrap().iter().all(|p| p["up_to_date"] == true));
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn fs_cat_escapes_html_and_clamps_lines() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());
    // 写入含 <script> 的置顶区
    app.clone().oneshot(req(
        "PUT", "/v1/working-memory", Some(admin), None,
        Some(json!({"human_pinned_md": "<script>alert(1)</script>", "expected_revision": 1})),
    )).await.unwrap();

    let resp = app.oneshot(req(
        "GET", "/v1/fs/cat?path=/working/today.md&lines=5", Some(admin), None, None,
    )).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    let content = v["content"].as_str().unwrap();
    assert!(!content.contains("<script>"));
    assert!(content.contains("&lt;script&gt;"));
    std::fs::remove_dir_all(&env.dir).ok();
}
#[tokio::test]
async fn ontology_sync_scope_and_flow() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    let body = json!({
        "workspace_id": "ws-api",
        "system_id": "crm",
        "objects": [{"name": "customer", "primary_key": "id",
                     "fields": [{"name": "tax_id", "type": "string"}]}],
        "links": [],
        "actions": [{"object": "customer", "name": "merge", "risk_level": "high",
                     "input_schema": {"required": ["tax_id"]}}]
    });

    // agent token → 403（sync 是 admin 档）
    let r1 = app.clone().oneshot(req("POST", "/v1/ontology/sync", Some(agent), None, Some(body.clone()))).await.unwrap();
    assert_eq!(r1.status(), StatusCode::FORBIDDEN);

    // admin → 200，对象与动作落库
    let r2 = app.clone().oneshot(req("POST", "/v1/ontology/sync", Some(admin), None, Some(body))).await.unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let v = body_json(r2).await;
    assert_eq!(v["objects_created"], 1);
    assert_eq!(v["actions_upserted"], 1);

    // inspect（read_only 档）能看到对象
    let r3 = app.oneshot(req("GET", "/v1/ontology/inspect?workspace_id=ws-api&system_id=crm", Some(env.state.tokens.read_only_token()), None, None)).await.unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    let v3 = body_json(r3).await;
    assert_eq!(v3["objects"].as_array().unwrap().len(), 1);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn cognition_endpoints_scopes() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let ro = env.state.tokens.read_only_token();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    // precheck：agent 档可用
    let precheck_body = json!({
        "workspace_id": "ws-api", "caller_id": "c1", "session_id": "s1",
        "object_id": "obj_x", "action_id": null, "params": {}, "risk_level": "high"
    });
    let r1 = app.clone().oneshot(req("POST", "/v1/cognition/precheck", Some(agent), None, Some(precheck_body.clone()))).await.unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let v1 = body_json(r1).await;
    assert!(v1["mode"].is_string());
    assert!(v1["confidence"].is_number());

    // precheck：read_only → 403
    let r2 = app.clone().oneshot(req("POST", "/v1/cognition/precheck", Some(ro), None, Some(precheck_body))).await.unwrap();
    assert_eq!(r2.status(), StatusCode::FORBIDDEN);

    // pending：agent 档，caller 隔离
    let r3 = app.clone().oneshot(req("GET", "/v1/cognition/pending?workspace_id=ws-api&caller_id=c1&session_id=s1", Some(agent), None, None)).await.unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    assert!(body_json(r3).await["pending"].as_array().unwrap().is_empty());

    // resolve：agent → 403（admin 档）；不存在的 id → 404
    let r4 = app.clone().oneshot(req(
        "POST", "/v1/cognition/interventions/imp_nope/resolve", Some(agent), None,
        Some(json!({"resolution": {"pick": "abort"}, "idempotency_key": "k1"})),
    )).await.unwrap();
    assert_eq!(r4.status(), StatusCode::FORBIDDEN);

    let r5 = app.oneshot(req(
        "POST", "/v1/cognition/interventions/imp_nope/resolve", Some(admin), None,
        Some(json!({"resolution": {"pick": "abort"}, "idempotency_key": "k1"})),
    )).await.unwrap();
    assert_eq!(r5.status(), StatusCode::NOT_FOUND);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn context_pack_and_skill_match_scopes() {
    let env = test_env();
    let ro = env.state.tokens.read_only_token();
    let agent = env.state.tokens.agent_standard_token();
    let app = router(env.state.clone());

    // context-pack：read_only 档
    let r1 = app.clone().oneshot(req(
        "POST", "/v1/cognition/context-pack", Some(ro), None,
        Some(json!({"workspace_id": "ws-api", "query": "红线"})),
    )).await.unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let v1 = body_json(r1).await;
    assert_eq!(v1["mode"], "ready");
    assert!(v1["fence"]["read_budget_bytes"] == 24576);

    // skill-match：agent 档；空库 → breakdown（无候选）
    let r2 = app.oneshot(req(
        "POST", "/v1/cognition/skill-match", Some(agent), None,
        Some(json!({"workspace_id": "ws-api", "query": "发送日报"})),
    )).await.unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    assert_eq!(body_json(r2).await["mode"], "breakdown");
    std::fs::remove_dir_all(&env.dir).ok();
}
// ── Phase 3：双门控 / 静音 / 提案批准 / 睡眠巩固 ─────────────────────

#[tokio::test]
async fn phase3_observe_returns_gate_decision() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let app = router(env.state.clone());

    // 常规重复 → skip_known 零新增
    let r1 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/observe",
            Some(agent),
            None,
            Some(json!({
                "workspace_id": "ws-gate", "stream_id": "s1", "caller_id": "t",
                "event_type": "tool_result", "actual_outcome": "导出成功",
                "tool_chain_sig": "sig-api"
            })),
        ))
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let v1 = body_json(r1).await;
    assert_eq!(v1["gate"]["decision"], "skip_known");

    // 报错事件 → learn_semantic + 语义单元 id
    let r2 = app
        .oneshot(req(
            "POST",
            "/v1/observe",
            Some(agent),
            None,
            Some(json!({
                "workspace_id": "ws-gate", "stream_id": "s1", "caller_id": "t",
                "event_type": "tool_result", "actual_outcome": "同步失败：接口超时"
            })),
        ))
        .await
        .unwrap();
    let v2 = body_json(r2).await;
    assert_eq!(v2["gate"]["decision"], "learn_semantic");
    assert!(v2["gate"]["semantic_unit_id"].is_string());
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn phase3_mute_scope_and_ryow_flow() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();
    let ro = env.state.tokens.read_only_token();
    let app = router(env.state.clone());

    // agent → 403（治理动作仅 admin）
    let r1 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/su_x/mute",
            Some(agent),
            None,
            Some(json!({"workspace_id": "ws-mute"})),
        ))
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::FORBIDDEN);

    // admin + 不存在 → 404
    let r2 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/su_nope/mute",
            Some(admin),
            None,
            Some(json!({"workspace_id": "ws-mute"})),
        ))
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::NOT_FOUND);

    // 纠偏学习一条记忆 → 可检索 → 静音后不可检索 → 取消静音恢复
    let r3 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/observe",
            Some(admin),
            None,
            Some(json!({
                "workspace_id": "ws-mute", "stream_id": "s1", "caller_id": "t",
                "event_type": "human_edit", "actual_outcome": "客户偏好 PDF 报表",
                "surprise_score": 0.9
            })),
        ))
        .await
        .unwrap();
    let unit = body_json(r3).await;
    let unit_id = unit["gate"]["semantic_unit_id"].as_str().unwrap().to_string();

    let r4 = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/search?q=PDF&workspace_id=ws-mute",
            Some(ro),
            None,
            None,
        ))
        .await
        .unwrap();
    let hits_before = body_json(r4).await;
    assert!(
        hits_before.to_string().contains(&unit_id),
        "静音前应可检索: {hits_before}"
    );

    let r5 = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/memories/{unit_id}/mute"),
            Some(admin),
            None,
            Some(json!({"workspace_id": "ws-mute", "mute": true})),
        ))
        .await
        .unwrap();
    assert_eq!(r5.status(), StatusCode::OK);
    assert_eq!(body_json(r5).await["muted"], true);

    let r6 = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/search?q=PDF&workspace_id=ws-mute",
            Some(ro),
            None,
            None,
        ))
        .await
        .unwrap();
    let hits_after = body_json(r6).await;
    assert!(
        !hits_after.to_string().contains(&unit_id),
        "静音后 RYOW 即刻退出检索: {hits_after}"
    );

    let r7 = app
        .oneshot(req(
            "POST",
            &format!("/v1/memories/{unit_id}/mute"),
            Some(admin),
            None,
            Some(json!({"workspace_id": "ws-mute", "mute": false})),
        ))
        .await
        .unwrap();
    assert_eq!(r7.status(), StatusCode::OK);
    assert_eq!(body_json(r7).await["muted"], false);
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 治理级 supersede：非 admin 403；缺 superseded_by 400；状态迁移 + 链报告；
/// RYOW 旧版退出检索、幸存者仍可检索；已 superseded 再取代 409。
#[tokio::test]
async fn phase3_supersede_scope_and_chain_flow() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    // agent → 403（治理动作仅 admin）
    let r1 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/su_x/supersede",
            Some(agent),
            None,
            Some(json!({"workspace_id": "ws-sup", "superseded_by": "su_y"})),
        ))
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::FORBIDDEN);

    // 两条主题完全不同的记忆（learn_semantic 会同主题自动 supersede，
    // 夹具必须词面远离，避免相互取代）
    let r_old = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/observe",
            Some(admin),
            None,
            Some(json!({
                "workspace_id": "ws-sup", "stream_id": "s1", "caller_id": "t",
                "event_type": "human_edit", "actual_outcome": "客户偏好 PDF 报表格式",
                "surprise_score": 0.9
            })),
        ))
        .await
        .unwrap();
    let old_id = body_json(r_old).await["gate"]["semantic_unit_id"]
        .as_str()
        .unwrap()
        .to_string();
    let r_new = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/observe",
            Some(admin),
            None,
            Some(json!({
                "workspace_id": "ws-sup", "stream_id": "s1", "caller_id": "t",
                "event_type": "human_edit", "actual_outcome": "仓库温湿度每日记录两次",
                "surprise_score": 0.9
            })),
        ))
        .await
        .unwrap();
    let new_id = body_json(r_new).await["gate"]["semantic_unit_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(old_id, new_id);

    // 缺 superseded_by → 400
    let r0 = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/memories/{old_id}/supersede"),
            Some(admin),
            None,
            Some(json!({"workspace_id": "ws-sup"})),
        ))
        .await
        .unwrap();
    assert_eq!(r0.status(), StatusCode::BAD_REQUEST);

    // 治理级取代 → 200 报告（留链）
    let r2 = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/memories/{old_id}/supersede"),
            Some(admin),
            None,
            Some(json!({"workspace_id": "ws-sup", "superseded_by": new_id})),
        ))
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let v = body_json(r2).await;
    assert_eq!(v["memory_id"], old_id);
    assert_eq!(v["superseded_by"], new_id);
    assert_eq!(v["superseded"], true);

    // RYOW：旧版即刻退出检索（q=PDF 不再命中 old_id）
    let r3 = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/search?q=PDF&workspace_id=ws-sup",
            Some(admin),
            None,
            None,
        ))
        .await
        .unwrap();
    let hits = body_json(r3).await;
    assert!(
        !hits.to_string().contains(&old_id),
        "superseded 旧版应即刻退出检索: {hits}"
    );
    // 幸存者仍可检索（q=温湿度 命中 new_id）
    let r4 = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/search?q=温湿度&workspace_id=ws-sup",
            Some(admin),
            None,
            None,
        ))
        .await
        .unwrap();
    assert!(
        body_json(r4).await.to_string().contains(&new_id),
        "幸存者应可检索"
    );

    // 已 superseded 的旧版再取代 → 409
    let r5 = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/memories/{old_id}/supersede"),
            Some(admin),
            None,
            Some(json!({"workspace_id": "ws-sup", "superseded_by": new_id})),
        ))
        .await
        .unwrap();
    assert_eq!(r5.status(), StatusCode::CONFLICT);

    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn phase3_proposal_approve_and_sleep_run_scopes() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();
    let ro = env.state.tokens.read_only_token();
    let app = router(env.state.clone());

    // 提案队列只读可见
    let r1 = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/proposals?workspace_id=ws-prop",
            Some(ro),
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    assert!(body_json(r1).await.as_array().unwrap().is_empty());

    // agent 提案 policy → 入队
    let r2 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/ontology/propose",
            Some(agent),
            None,
            Some(json!({
                "workspace_id": "ws-prop", "kind": "policy",
                "payload": {
                    "scope_tier": "workspace", "effect": "warn",
                    "title": "备件单提醒", "rule_text": "提交前核对库存",
                    "doc_uri": "doc://ops#1"
                },
                "reason": "夜间蒸馏"
            })),
        ))
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let proposal_id = body_json(r2).await["proposal_id"]
        .as_str()
        .unwrap()
        .to_string();

    // agent 批准 → 403；admin 批准不存在 → 404
    let r3 = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/proposals/{proposal_id}/approve"),
            Some(agent),
            None,
            Some(json!({"workspace_id": "ws-prop"})),
        ))
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::FORBIDDEN);

    let r4 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/proposals/prop_nope/approve",
            Some(admin),
            None,
            Some(json!({"workspace_id": "ws-prop"})),
        ))
        .await
        .unwrap();
    assert_eq!(r4.status(), StatusCode::NOT_FOUND);

    // admin 批准 → 200 applied；context-pack 立即可见（RYOW）
    let r5 = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/proposals/{proposal_id}/approve"),
            Some(admin),
            None,
            Some(json!({"workspace_id": "ws-prop"})),
        ))
        .await
        .unwrap();
    assert_eq!(r5.status(), StatusCode::OK);
    let approve = body_json(r5).await;
    assert_eq!(approve["applied"], true);
    assert!(approve["result"]["policy_id"].is_string());

    let r6 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/cognition/context-pack",
            Some(ro),
            None,
            Some(json!({"workspace_id": "ws-prop", "query": "库存"})),
        ))
        .await
        .unwrap();
    let pack = body_json(r6).await;
    assert!(
        pack["policies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["title"] == "备件单提醒"),
        "批准即生效: {pack}"
    );

    // 重复批准 → 409
    let r7 = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/proposals/{proposal_id}/approve"),
            Some(admin),
            None,
            Some(json!({"workspace_id": "ws-prop"})),
        ))
        .await
        .unwrap();
    assert_eq!(r7.status(), StatusCode::CONFLICT);

    // sleep/run：agent 403；admin 200（巩固报告数组）
    let r8 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/sleep/run",
            Some(agent),
            None,
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(r8.status(), StatusCode::FORBIDDEN);

    let r9 = app
        .oneshot(req(
            "POST",
            "/v1/sleep/run",
            Some(admin),
            None,
            Some(json!({"workspace_id": "ws-prop"})),
        ))
        .await
        .unwrap();
    assert_eq!(r9.status(), StatusCode::OK);
    let reports = body_json(r9).await;
    assert!(reports.is_array());
    assert_eq!(reports[0]["workspace_id"], "ws-prop");
    std::fs::remove_dir_all(&env.dir).ok();
}// ── Phase 4：causal-trace 端点 / metrics 准确性 / /ui 控制台 ──────────

#[tokio::test]
async fn phase4_causal_trace_endpoint_and_scope() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let ro = env.state.tokens.read_only_token();
    let app = router(env.state.clone());

    // 三步链（agent 档 observe）
    let r1 = app.clone().oneshot(req(
        "POST", "/v1/observe", Some(agent), None,
        Some(json!({"workspace_id": "ws-tr", "stream_id": "s1", "caller_id": "t",
                    "event_type": "turn", "input_json": {"step": 1}})),
    )).await.unwrap();
    let id1 = body_json(r1).await["id"].as_str().unwrap().to_string();
    let r2 = app.clone().oneshot(req(
        "POST", "/v1/observe", Some(agent), None,
        Some(json!({"workspace_id": "ws-tr", "stream_id": "s1", "caller_id": "t",
                    "event_type": "tool_call", "input_json": {"step": 2},
                    "causal_parents": [id1]})),
    )).await.unwrap();
    let id2 = body_json(r2).await["id"].as_str().unwrap().to_string();
    let r3 = app.clone().oneshot(req(
        "POST", "/v1/observe", Some(agent), None,
        Some(json!({"workspace_id": "ws-tr", "stream_id": "s1", "caller_id": "t",
                    "event_type": "tool_result", "input_json": {"step": 3},
                    "causal_parents": [id2], "actual_outcome": "failed: taint error"})),
    )).await.unwrap();
    let id3 = body_json(r3).await["id"].as_str().unwrap().to_string();

    // read_only 档可切片：三步链 + 派生记忆
    let resp = app.clone().oneshot(req(
        "GET",
        &format!("/v1/cognition/causal-trace?workspace_id=ws-tr&event_id={id3}"),
        Some(ro), None, None,
    )).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["events"].as_array().unwrap().len(), 3);
    assert!(!v["derived"].as_array().unwrap().is_empty());

    // 不存在的事件 → 404
    let resp = app.oneshot(req(
        "GET",
        "/v1/cognition/causal-trace?workspace_id=ws-tr&event_id=evt_nope",
        Some(ro), None, None,
    )).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn phase4_metrics_are_accurate() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();
    let ro = env.state.tokens.read_only_token();
    let app = router(env.state.clone());

    // 已知操作序列：2 次 observe（1 skip + 1 learn）、1 次必 breakdown 的 precheck、1 次 search
    let skip = app.clone().oneshot(req(
        "POST", "/v1/observe", Some(agent), None,
        Some(json!({"workspace_id": "ws-m", "stream_id": "s1", "caller_id": "t",
                    "event_type": "tool_result", "actual_outcome": "导出成功"})),
    )).await.unwrap();
    assert_eq!(body_json(skip).await["gate"]["decision"], "skip_known");

    let learn = app.clone().oneshot(req(
        "POST", "/v1/observe", Some(agent), None,
        Some(json!({"workspace_id": "ws-m", "stream_id": "s1", "caller_id": "t",
                    "event_type": "tool_result", "actual_outcome": "同步失败：超时"})),
    )).await.unwrap();
    assert_eq!(body_json(learn).await["gate"]["decision"], "learn_semantic");

    // 种子动作（必填 special_approval_no）→ 空参 precheck 必 breakdown（Impasse）
    let sync = app.clone().oneshot(req(
        "POST", "/v1/ontology/sync", Some(admin), None,
        Some(json!({
            "workspace_id": "ws-m", "system_id": "oa",
            "objects": [{"name": "order", "primary_key": "id", "fields": []}],
            "links": [],
            "actions": [{"object": "order", "name": "approve", "risk_level": "high",
                         "input_schema": {"required": ["special_approval_no"]}}]
        })),
    )).await.unwrap();
    assert_eq!(sync.status(), StatusCode::OK);
    let action_id: String = {
        let conn = env.state.engine.read_conn().unwrap();
        conn.query_row(
            "SELECT id FROM world_actions WHERE workspace_id='ws-m' AND action_name='approve'",
            [], |r| r.get::<_, String>(0)).unwrap()
    };

    let pre = app.clone().oneshot(req(
        "POST", "/v1/cognition/precheck", Some(agent), None,
        Some(json!({"workspace_id": "ws-m", "caller_id": "t", "session_id": "s1",
                    "object_id": "obj_x", "action_id": action_id, "params": {},
                    "risk_level": "high"})),
    )).await.unwrap();
    let pre_v = body_json(pre).await;
    assert_eq!(pre_v["mode"], "breakdown");

    let srch = app.clone().oneshot(req(
        "GET", "/v1/search?q=PDF&workspace_id=ws-m", Some(ro), None, None,
    )).await.unwrap();
    assert_eq!(srch.status(), StatusCode::OK);

    // 指标准确性：计数与比率必须与已知操作序列精确一致
    let mresp = app.oneshot(req("GET", "/v1/metrics", Some(ro), None, None)).await.unwrap();
    let m = body_json(mresp).await;
    assert_eq!(m["observe_total"], 2);
    assert_eq!(m["gate_decisions"]["skip_known"], 1);
    assert_eq!(m["gate_decisions"]["learn_semantic"], 1);
    assert_eq!(m["surprise_pass_rate"], 0.5); // 1/2 精确
    assert_eq!(m["precheck_total"], 1);
    assert_eq!(m["impasse_rate"], 1.0); // 唯一一次 precheck 进了 Impasse
    assert!(m["precheck_p95_ms"].is_number());
    assert!(m["search_fast_p95_ms"].is_number());
    assert_eq!(m["searches"], 1);
    assert_eq!(m["daily_token_spent"], 0); // Zero-LLM 恒 0
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn phase4_ui_is_served_from_binary() {
    let env = test_env();
    let app = router(env.state.clone());

    // /ui 无需 token（仅静态资产），返回焊入的控制台页面
    let resp = app.clone().oneshot(req("GET", "/ui", None, None, None)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8_lossy(&bytes);
    assert!(html.contains("CogMem 控制台"));

    // 未知资产 → 404；/ui 不泄露数据（无 API 字段）
    let resp = app.oneshot(req("GET", "/ui/nope.js", None, None, None)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    std::fs::remove_dir_all(&env.dir).ok();
}// ── 批审中心后端（issue #6）：digest / batch 幂等 ─────────────────────

#[tokio::test]
async fn digest_and_batch_scopes_and_idempotency() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();
    let ro = env.state.tokens.read_only_token();
    let app = router(env.state.clone());

    // 种子对象（admin 同步）
    let sync = app.clone().oneshot(req(
        "POST", "/v1/ontology/sync", Some(admin), None,
        Some(json!({"workspace_id": "ws-b", "system_id": "crm",
                    "objects": [{"name": "customer", "primary_key": "id", "fields": []}],
                    "links": [], "actions": []})),
    )).await.unwrap();
    assert_eq!(sync.status(), StatusCode::OK);
    let object_id: String = {
        let conn = env.state.engine.read_conn().unwrap();
        conn.query_row(
            "SELECT id FROM world_objects WHERE workspace_id='ws-b' AND name='customer'",
            [], |r| r.get::<_, String>(0)).unwrap()
    };

    // agent 提案两条 alias
    let mut ids = Vec::new();
    for alias in ["鹅厂", "腾讯"] {
        let r = app.clone().oneshot(req(
            "POST", "/v1/ontology/propose", Some(agent), None,
            Some(json!({"workspace_id": "ws-b", "kind": "alias",
                        "payload": {"object_id": object_id, "alias": alias},
                        "reason": "宿主纠偏"})),
        )).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        ids.push(body_json(r).await["proposal_id"].as_str().unwrap().to_string());
    }

    // digest：read_only 可见待审队列
    let d = app.clone().oneshot(req(
        "GET", "/v1/digest?workspace_id=ws-b", Some(ro), None, None,
    )).await.unwrap();
    assert_eq!(d.status(), StatusCode::OK);
    let dv = body_json(d).await;
    assert_eq!(dv["pending_proposals"].as_array().unwrap().len(), 2);

    // batch：agent → 403
    let batch_body = json!({
        "workspace_id": "ws-b", "idempotency_key": "k-1",
        "decisions": [
            {"proposal_id": ids[0], "action": "approve"},
            {"proposal_id": ids[1], "action": "reject"}
        ]
    });
    let r403 = app.clone().oneshot(req(
        "POST", "/v1/digest/batch", Some(agent), None, Some(batch_body.clone()),
    )).await.unwrap();
    assert_eq!(r403.status(), StatusCode::FORBIDDEN);

    // admin 批量裁决 → ok=2
    let ok = app.clone().oneshot(req(
        "POST", "/v1/digest/batch", Some(admin), None, Some(batch_body.clone()),
    )).await.unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let ov = body_json(ok).await;
    assert_eq!(ov["replayed"], false);
    assert_eq!(ov["ok"], 2);
    assert_eq!(ov["failed"], 0);

    // 同 key 重放 → replayed=true 且结果一致（幂等）
    let replay = app.clone().oneshot(req(
        "POST", "/v1/digest/batch", Some(admin), None, Some(batch_body),
    )).await.unwrap();
    let rv = body_json(replay).await;
    assert_eq!(rv["replayed"], true);
    assert_eq!(rv["ok"], 2);

    // 批准生效验证：alias 已落档、被驳回的不落档
    let aliases: String = {
        let conn = env.state.engine.read_conn().unwrap();
        conn.query_row(
            "SELECT aliases_json FROM world_objects WHERE workspace_id='ws-b' AND name='customer'",
            [], |r| r.get::<_, String>(0))
            .unwrap()
    };
    assert!(aliases.contains("鹅厂"), "approved alias must land: {aliases}");
    assert!(!aliases.contains("腾讯"), "rejected alias must not land");
    std::fs::remove_dir_all(&env.dir).ok();
}// ── 文档摄取（issue #5）：admin 档 + untrusted_corpus 透出 + 幂等 ─────

#[tokio::test]
async fn ingest_document_scope_untrusted_tier_and_idempotency() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();
    let ro = env.state.tokens.read_only_token();
    let app = router(env.state.clone());

    // agent → 403（语料注入受控）
    let r403 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/ingest/document",
            Some(agent),
            None,
            Some(json!({"workspace_id": "ws-ing", "filename": "a.md", "content_base64": ""})),
        ))
        .await
        .unwrap();
    assert_eq!(r403.status(), StatusCode::FORBIDDEN);

    // admin 摄取 md → 落档
    let md_b64 = "IyDmiqXplIDliLbluqYKCiMjIOWPkeelqOimgeaxggoK5oql6ZSA5Y2V5b+F6aG76ZmE5Y+R56Wo5b2x5YOP77yM6YeR6aKd6LaF6L+H5LiA5LiH5YWD6ZyA6YOo6Zeo5oC755uR562+5om544CCCg==";
    let body = json!({
        "workspace_id": "ws-ing", "filename": "报销制度.md", "content_base64": md_b64
    });
    let ok = app.clone().oneshot(req(
        "POST", "/v1/ingest/document", Some(admin), None, Some(body.clone()),
    )).await.unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let v = body_json(ok).await;
    assert!(v["inserted"].as_u64().unwrap() >= 1, "report: {v}");

    // context-pack：命中记忆必须透出 untrusted_corpus（防指令注入）
    let pack = app.clone().oneshot(req(
        "POST", "/v1/cognition/context-pack", Some(ro), None,
        Some(json!({"workspace_id": "ws-ing", "query": "发票要求"})),
    )).await.unwrap();
    let pv = body_json(pack).await;
    let mems = pv["memories"].as_array().unwrap();
    assert!(!mems.is_empty(), "ingested corpus must be searchable: {pv}");
    assert!(
        mems.iter().all(|m| m["trust_tier"] == "untrusted_corpus"),
        "ingested memories must carry untrusted tier: {mems:?}"
    );

    // 幂等：重复摄取零新增
    let again = app.oneshot(req(
        "POST", "/v1/ingest/document", Some(admin), None, Some(body),
    )).await.unwrap();
    let av = body_json(again).await;
    assert_eq!(av["inserted"], 0);
    assert!(av["skipped_duplicate"].as_u64().unwrap() >= 1);
    std::fs::remove_dir_all(&env.dir).ok();
}// ── SSE 事件流（issue #2）：poll 回放 / 过滤 / SSE 首帧 ────────────────

#[tokio::test]
async fn phase5_events_poll_and_sse_stream() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();
    let ro = env.state.tokens.read_only_token();
    let app = router(env.state.clone());

    // 种子：带必填参数的动作 → 空参 precheck 必 breakdown（产生事件）
    let sync = app.clone().oneshot(req(
        "POST", "/v1/ontology/sync", Some(admin), None,
        Some(json!({"workspace_id": "ws-e", "system_id": "oa",
                    "objects": [{"name": "order", "primary_key": "id", "fields": []}],
                    "links": [],
                    "actions": [{"object": "order", "name": "approve", "risk_level": "high",
                                 "input_schema": {"required": ["special_approval_no"]}}]})),
    )).await.unwrap();
    assert_eq!(sync.status(), StatusCode::OK);
    let action_id: String = {
        let conn = env.state.engine.read_conn().unwrap();
        conn.query_row(
            "SELECT id FROM world_actions WHERE workspace_id='ws-e' AND action_name='approve'",
            [], |r| r.get::<_, String>(0)).unwrap()
    };
    let pre = app.clone().oneshot(req(
        "POST", "/v1/cognition/precheck", Some(agent), None,
        Some(json!({"workspace_id": "ws-e", "caller_id": "c1", "session_id": "s1",
                    "object_id": "obj_x", "action_id": action_id, "params": {},
                    "risk_level": "high"})),
    )).await.unwrap();
    assert_eq!(body_json(pre).await["mode"], "breakdown");

    // read_only → 403（事件面与 pending 同档）
    let r403 = app.clone().oneshot(req(
        "GET", "/v1/events/poll?workspace_id=ws-e", Some(ro), None, None,
    )).await.unwrap();
    assert_eq!(r403.status(), StatusCode::FORBIDDEN);

    // poll：cognition_mode(breakdown) + intervention(created) 都在缓冲
    let p = app.clone().oneshot(req(
        "GET", "/v1/events/poll?workspace_id=ws-e&since=0", Some(agent), None, None,
    )).await.unwrap();
    let v = body_json(p).await;
    let events = v["events"].as_array().unwrap();
    let kinds: Vec<&str> = events.iter().filter_map(|e| e["event"].as_str()).collect();
    assert!(kinds.contains(&"cognition_mode"), "kinds: {kinds:?}");
    assert!(kinds.contains(&"intervention"), "kinds: {kinds:?}");
    let mode_ev = events.iter().find(|e| e["event"] == "cognition_mode").unwrap();
    assert_eq!(mode_ev["mode"], "breakdown");
    assert_eq!(mode_ev["caller_id"], "c1");
    let int_ev = events.iter().find(|e| e["event"] == "intervention").unwrap();
    assert_eq!(int_ev["action"], "created");
    assert!(int_ev["intervention_id"].as_str().unwrap().starts_with("imp_"));

    // caller 过滤：别人的 caller 看不到带 caller 的认知事件（全局事件如
    // skill_invalidated 无 caller 维度，按设计对所有订阅者放行）
    let p2 = app.clone().oneshot(req(
        "GET", "/v1/events/poll?workspace_id=ws-e&caller_id=other&since=0", Some(agent), None, None,
    )).await.unwrap();
    let p2_events = body_json(p2).await["events"].as_array().unwrap().clone();
    assert!(
        p2_events
            .iter()
            .all(|e| e["caller_id"].as_str() != Some("c1")),
        "caller-scoped events must not leak: {p2_events:?}"
    );

    // since 游标：从最新之后不再回放
    let cursor = v["cursor"].as_u64().unwrap();
    let p3 = app.clone().oneshot(req(
        "GET", &format!("/v1/events/poll?workspace_id=ws-e&since={cursor}"), Some(agent), None, None,
    )).await.unwrap();
    assert!(body_json(p3).await["events"].as_array().unwrap().is_empty());

    // SSE：200 text/event-stream，首帧为回放事件（id/data 格式）
    let sse = app.clone().oneshot(req(
        "GET", "/v1/events?workspace_id=ws-e", Some(agent), None, None,
    )).await.unwrap();
    assert_eq!(sse.status(), StatusCode::OK);
    assert_eq!(
        sse.headers()["content-type"].to_str().unwrap(),
        "text/event-stream"
    );
    use tokio_stream::StreamExt as _;
    let mut stream = sse.into_body().into_data_stream();
    // 回放帧序：skill_invalidated(sync) → cognition_mode → intervention
    let mut saw_mode = false;
    for _ in 0..5 {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(3), stream.next())
            .await
            .expect("SSE frame within 3s")
            .expect("stream alive")
            .expect("bytes");
        let text = String::from_utf8_lossy(&frame).into_owned();
        assert!(text.starts_with("id: "), "SSE frame: {text}");
        assert!(text.ends_with("\n\n"), "SSE frame: {text}");
        if text.contains("cognition_mode") {
            saw_mode = true;
            break;
        }
    }
    assert!(saw_mode, "cognition_mode frame must replay");

    // 直播：发布 digest_ready（sleep/run）→ 流上收到新帧。
    // 注：回放积压（intervention 帧）可能先于直播帧排空，循环读到 digest_ready 为止。
    let run = app.clone().oneshot(req(
        "POST", "/v1/sleep/run", Some(admin), None,
        Some(json!({"workspace_id": "ws-e"})),
    )).await.unwrap();
    assert_eq!(run.status(), StatusCode::OK);
    let mut saw_digest = false;
    for _ in 0..6 {
        let next = tokio::time::timeout(std::time::Duration::from_secs(3), stream.next())
            .await
            .expect("live frame within 3s")
            .expect("stream alive");
        let next_bytes = next.expect("bytes");
        let text2 = String::from_utf8_lossy(&next_bytes);
        if text2.contains("digest_ready") {
            saw_digest = true;
            break;
        }
    }
    assert!(saw_digest, "digest_ready must arrive on live stream");

    std::fs::remove_dir_all(&env.dir).ok();
}// ── 跨区桥接（issue #7）：CRUD 能力档 + 检索集成 ───────────────────────

#[tokio::test]
async fn phase6_bridge_crud_scopes_and_search_integration() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();
    let ro = env.state.tokens.read_only_token();
    let app = router(env.state.clone());

    // B 区落一条可检索记忆（报错事件 → 双门控学习）
    let obs = app.clone().oneshot(req(
        "POST", "/v1/observe", Some(agent), None,
        Some(json!({"workspace_id": "wsB", "stream_id": "s1", "caller_id": "t",
                    "event_type": "tool_result",
                    "actual_outcome": "sync failed: bridge alpha knowledge"})),
    )).await.unwrap();
    assert_eq!(body_json(obs).await["gate"]["decision"], "learn_semantic");

    // agent 建桥 → 403；admin → 200（幂等）
    let body = json!({"workspace_id": "wsA", "target_workspace_id": "wsB"});
    let r403 = app.clone().oneshot(req(
        "POST", "/v1/bridges", Some(agent), None, Some(body.clone()),
    )).await.unwrap();
    assert_eq!(r403.status(), StatusCode::FORBIDDEN);
    let ok = app.clone().oneshot(req(
        "POST", "/v1/bridges", Some(admin), None, Some(body.clone()),
    )).await.unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let ok2 = app.clone().oneshot(req(
        "POST", "/v1/bridges", Some(admin), None, Some(body.clone()),
    )).await.unwrap();
    assert_eq!(body_json(ok2).await["id"], body_json(ok).await["id"], "create must be idempotent");

    // read_only 可列桥接
    let list = app.clone().oneshot(req(
        "GET", "/v1/bridges?workspace_id=wsA", Some(ro), None, None,
    )).await.unwrap();
    let lv = body_json(list).await;
    assert_eq!(lv.as_array().unwrap().len(), 1);
    assert_eq!(lv[0]["target_workspace_id"], "wsB");

    // A 区检索命中 B 区记忆且带 via_bridge 归因
    let srch = app.clone().oneshot(req(
        "GET", "/v1/search?q=alpha&workspace_id=wsA", Some(ro), None, None,
    )).await.unwrap();
    let sv = body_json(srch).await;
    let hits = sv["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "bridged hit expected: {sv}");
    assert_eq!(hits[0]["via_bridge"], "wsB");
    assert_eq!(hits[0]["workspace_id"], "wsB");

    // agent 拆桥 → 403；admin → removed
    let del403 = app.clone().oneshot(req(
        "DELETE", "/v1/bridges?workspace_id=wsA&target_workspace_id=wsB", Some(agent), None, None,
    )).await.unwrap();
    assert_eq!(del403.status(), StatusCode::FORBIDDEN);
    let del = app.clone().oneshot(req(
        "DELETE", "/v1/bridges?workspace_id=wsA&target_workspace_id=wsB", Some(admin), None, None,
    )).await.unwrap();
    assert_eq!(body_json(del).await["removed"], true);

    // 拆桥后 A 区检索不到
    let srch2 = app.oneshot(req(
        "GET", "/v1/search?q=alpha&workspace_id=wsA", Some(ro), None, None,
    )).await.unwrap();
    assert!(body_json(srch2).await["hits"].as_array().unwrap().is_empty());
    std::fs::remove_dir_all(&env.dir).ok();
}
// ── issue #8：Streamable HTTP /mcp 能力档位门 ─────────────────────────

#[tokio::test]
async fn mcp_http_scope_gate() {
    let env = test_env();
    let app = router(env.state.clone());

    // 无 token → 401（/mcp 最低 agent_standard）
    let resp = app
        .clone()
        .oneshot(req("POST", "/mcp", None, None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // read_only → 403（外部 MCP 面恒为 agent_standard，SPEC §4.1）
    let ro = env.state.tokens.read_only_token();
    let resp = app
        .clone()
        .oneshot(req("POST", "/mcp", Some(&ro), None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // agent_standard → 通过档位门（完整握手一致性由 adapters/selftest_mcp.py 实机覆盖；
    // oneshot 无 Host 头，服务层协议校验结果不作断言）
    let as_ = env.state.tokens.agent_standard_token();
    let resp = app
        .oneshot(req("POST", "/mcp", Some(&as_), None, None))
        .await
        .unwrap();
    let code = resp.status().as_u16();
    assert!(
        code != 401 && code != 403,
        "agent_standard must pass the scope gate, got {code}"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}

// ── issue #4 后续修复：memory_propose 走 Actor outbox（RYOW 铁律 6） ────

#[tokio::test]
async fn propose_memory_is_searchable_as_draft_ryow() {
    let env = test_env();
    let id = env
        .state
        .engine
        .writer()
        .propose_memory(
            "ws-ryow",
            "invoice approval requires director sign-off above 5000",
            "mcp://test",
        )
        .expect("propose");
    assert!(id.starts_with("su_"));
    // 写返回即检索可见（无需 rebuild/等待），且带 draft 标记
    let hits = {
        let conn = env.state.engine.read_conn().unwrap();
        cogmem_core::store::backup::search(&conn, "ws-ryow", "invoice", None).unwrap()
    };
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].lifecycle, "draft");
    std::fs::remove_dir_all(&env.dir).ok();
}

/// `POST /v1/memories/propose`（桌面「记一笔」快记捕获，同为 MCP
/// `memory_propose` / `cogmem-cli propose` 的 REST parity 入口）：门禁
/// admin 200 / read_only 403 / 无令牌 401；admin 提案落 draft 且 RYOW 即可检索；
/// `origin_uri` 透传持久化（CLI 来源 `cli://test`）且桌面缺省仍为 `note://desktop`。
/// 核心写路径已由 `propose_memory_is_searchable_as_draft_ryow` 证明，此测专抓
/// **路由接线**：门禁、响应形状、workspace/origin 透传（DB 读回断言）。
#[tokio::test]
async fn memories_propose_route_gating_and_ryow() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();
    let ro = env.state.tokens.read_only_token().to_string();

    // read_only → 403（/v1/memories/* 需 admin）
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/propose",
            Some(&ro),
            None,
            Some(json!({"gist": "x", "workspace_id": "ws-rp"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // 无令牌 → 401
    let r = app
        .clone()
        .oneshot(req("POST", "/v1/memories/propose", None, None, Some(json!({"gist": "x"}))))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // admin + origin_uri → 200 + unit_id/state=draft
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/propose",
            Some(&admin),
            None,
            Some(json!({
                "gist": "REST propose lands draft for cli fallback",
                "workspace_id": "ws-rp",
                "origin_uri": "cli://test"
            })),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["state"], json!("draft"), "{v}");
    let unit_id = v["unit_id"].as_str().expect("unit_id").to_string();
    assert!(unit_id.starts_with("su_"), "{unit_id}");

    // RYOW：写返回即可检索、带 draft 标记（证明路由把 workspace 透传给了写者）
    let hits = {
        let conn = env.state.engine.read_conn().unwrap();
        cogmem_core::store::backup::search(&conn, "ws-rp", "REST", None).unwrap()
    };
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].lifecycle, "draft");

    // origin_uri 透传：CLI 来源被持久化（非 note://desktop）
    let origin_stored: String = {
        let conn = env.state.engine.read_conn().unwrap();
        conn.query_row(
            "SELECT origin_uri FROM semantic_units WHERE id = ?1",
            rusqlite::params![unit_id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(origin_stored, "cli://test");

    // 桌面后向兼容：不带 origin_uri → 缺省 note://desktop
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/propose",
            Some(&admin),
            None,
            Some(json!({"gist": "desktop note default origin", "workspace_id": "ws-rp-def"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v2 = body_json(r).await;
    let unit_id2 = v2["unit_id"].as_str().expect("unit_id2").to_string();
    let origin2: String = {
        let conn = env.state.engine.read_conn().unwrap();
        conn.query_row(
            "SELECT origin_uri FROM semantic_units WHERE id = ?1",
            rusqlite::params![unit_id2],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(origin2, "note://desktop");

    std::fs::remove_dir_all(&env.dir).ok();
}

/// 消费召回 instrumentation：检索命中 semantic 单元即 bump last_accessed_at
/// （效用报告「真被召回」可测；此前该列仅 INSERT 赋值）。同步 bump → 响应返回时已生效。
#[tokio::test]
async fn search_bumps_last_accessed_for_consumption_metric() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let p = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/memories/propose",
            Some(&admin),
            None,
            Some(json!({"gist": "ACCESS-BUMP probe", "workspace_id": "ws-ab", "origin_uri": "test://ab"})),
        ))
        .await
        .unwrap();
    assert_eq!(p.status(), StatusCode::OK);
    let id = body_json(p).await["unit_id"].as_str().unwrap().to_string();
    let la = |env: &TestEnv| -> (String, String) {
        let conn = env.state.engine.read_conn().unwrap();
        conn.query_row(
            "SELECT created_at, last_accessed_at FROM semantic_units WHERE id=?1",
            rusqlite::params![id],
            |r| -> rusqlite::Result<(String, String)> { Ok((r.get(0)?, r.get(1)?)) },
        )
        .unwrap()
    };
    let (c0, la0) = la(&env);
    let s = router(env.state.clone())
        .oneshot(req("GET", "/v1/search?q=ACCESS-BUMP&workspace_id=ws-ab", Some(&admin), None, None))
        .await
        .unwrap();
    assert_eq!(s.status(), StatusCode::OK);
    let (c1, la1) = la(&env);
    assert_eq!(c0, c1, "created_at 不应被 bump 改动");
    assert_ne!(la0, la1, "last_accessed_at 应被检索 bump");
    assert!(la1 > la0 && la1 > c1, "bump 后 last_accessed 晚于 created: {} vs {}", la1, c1);
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 查看原文：/v1/ingest/documents/raw 由记忆块还原（delta + chunk_title 按
/// chunk_index 序拼接）；read_only 档可读（GET raw = ReadOnly）。
#[tokio::test]
async fn documents_raw_reconstructs_from_chunks() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let ro = env.state.tokens.read_only_token().to_string();
    let md_b64 = "IyBSQVdET0MtVElUTEUKClJBV0RPQy1TRUNUSU9OLU9ORSBib2R5IHRleHQuCgojIyBTdWIKClJBV0RPQy1TRUNUSU9OLVRXTyBib2R5Lgo=";
    let p = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/ingest/document",
            Some(&admin),
            None,
            Some(json!({"workspace_id": "ws-raw", "filename": "rawdoc.md", "content_base64": md_b64})),
        ))
        .await
        .unwrap();
    assert_eq!(p.status(), StatusCode::OK);
    let r = router(env.state.clone())
        .oneshot(req(
            "GET",
            "/v1/ingest/documents/raw?workspace_id=ws-raw&filename=rawdoc.md",
            Some(&ro),
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["approximate"], json!(true), "{v}");
    let content = v["content"].as_str().unwrap().to_string();
    let i1 = content.find("RAWDOC-SECTION-ONE").expect("one in content");
    let i2 = content.find("RAWDOC-SECTION-TWO").expect("two in content");
    assert!(i1 < i2, "chunk order preserved: {content}");
    assert!(content.contains("RAWDOC-TITLE"), "{content}");
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 源路径功能（2026-12-15 原文链接 A+B1+C）：摄取携带 source_path → 列表
/// 透出；set-path 补录（read_only 403 门控）；open 只服务已登记且存在的路径
/// ——不存在路径 400 清晰拒绝、不弹应用（真「打开」的正向在隔离活体实例验证，
/// 单测不做会弹用户桌面窗口的动作）。
#[tokio::test]
async fn documents_source_path_setpath_and_open_gating() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let ro = env.state.tokens.read_only_token().to_string();
    let md_b64 = "IyBSQVdET0MtVElUTEUKClJBV0RPQy1TRUNUSU9OLU9ORSBib2R5IHRleHQuCgojIyBTdWIKClJBV0RPQy1TRUNUSU9OLVRXTyBib2R5Lgo=";
    // 摄取携带 source_path（CLI ingest 的形态）
    let p = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/ingest/document",
            Some(&admin),
            None,
            Some(json!({"workspace_id": "ws-sp", "filename": "srcdoc.md", "content_base64": md_b64,
                        "source_path": "Z:\\nowhere\\srcdoc-original.md"})),
        ))
        .await
        .unwrap();
    assert_eq!(p.status(), StatusCode::OK);

    let list_sp = |st: AppState, tok: String| {
        router(st).oneshot(req(
            "GET",
            "/v1/ingest/documents?workspace_id=ws-sp",
            Some(&tok),
            None,
            None,
        ))
    };
    // 列表透出 source_path（read_only 可读）
    let l = list_sp(env.state.clone(), ro.clone()).await.unwrap();
    assert_eq!(l.status(), StatusCode::OK);
    let v = body_json(l).await;
    let docs = v["documents"].as_array().unwrap().clone();
    let row = docs.iter().find(|d| d["filename"] == "srcdoc.md").expect("row");
    assert_eq!(
        row["source_path"],
        json!("Z:\\nowhere\\srcdoc-original.md"),
        "{row}"
    );

    // set-path：read_only 403 门控；admin 补录成功且列表跟随
    let g = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/ingest/documents/set-path",
            Some(&ro),
            None,
            Some(json!({"workspace_id": "ws-sp", "filename": "srcdoc.md", "source_path": "E:\\x.md"})),
        ))
        .await
        .unwrap();
    assert_eq!(g.status(), StatusCode::FORBIDDEN);
    let s = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/ingest/documents/set-path",
            Some(&admin),
            None,
            Some(json!({"workspace_id": "ws-sp", "filename": "srcdoc.md", "source_path": "E:\\y\\srcdoc.md"})),
        ))
        .await
        .unwrap();
    assert_eq!(s.status(), StatusCode::OK);
    let l2 = list_sp(env.state.clone(), ro.clone()).await.unwrap();
    let v2 = body_json(l2).await;
    let row2 = v2["documents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["filename"] == "srcdoc.md")
        .expect("row");
    assert_eq!(row2["source_path"], json!("E:\\y\\srcdoc.md"), "{row2}");

    // open：read_only 403 门控
    let g2 = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/ingest/documents/open",
            Some(&ro),
            None,
            Some(json!({"workspace_id": "ws-sp", "filename": "srcdoc.md"})),
        ))
        .await
        .unwrap();
    assert_eq!(g2.status(), StatusCode::FORBIDDEN);
    // open 未登记文档 → 400 清晰错误
    let o1 = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/ingest/documents/open",
            Some(&admin),
            None,
            Some(json!({"workspace_id": "ws-sp", "filename": "nosuch.md"})),
        ))
        .await
        .unwrap();
    assert_eq!(o1.status(), StatusCode::BAD_REQUEST);
    let e1 = body_json(o1).await;
    assert!(
        e1["error"].as_str().unwrap().contains("no source path"),
        "{e1}"
    );
    // open 已登记但路径不存在 → 400（不弹应用）
    let o2 = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/ingest/documents/open",
            Some(&admin),
            None,
            Some(json!({"workspace_id": "ws-sp", "filename": "srcdoc.md"})),
        ))
        .await
        .unwrap();
    assert_eq!(o2.status(), StatusCode::BAD_REQUEST);
    let e2 = body_json(o2).await;
    assert!(
        e2["error"].as_str().unwrap().contains("no longer exists"),
        "{e2}"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}

// ── P2 记忆视图（列表 / 批量 preview+commit / 409 / 幂等 / 10k p95） ────

/// 直插语义单元（测试种子；列齐 NOT NULL 无默认者）。
fn seed_memory(
    conn: &mut rusqlite::Connection,
    ws: &str,
    id: &str,
    unit_type: &str,
    scope: &str,
    state: &str,
    gist: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO semantic_units (id, workspace_id, space_id, scope_tier, unit_type, gist,
            lifecycle_state, created_at, updated_at, last_accessed_at, origin_uri, content_sha256)
         VALUES (?1, ?2, 'default', ?3, ?4, ?5, ?6,
                 '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z',
                 '2026-12-01T00:00:00.000Z', 'seed://p2', 'sha')",
        rusqlite::params![id, ws, scope, unit_type, gist, state],
    )?;
    Ok(())
}

#[tokio::test]
async fn memories_list_bulk_flow_and_conflict() {
    let env = test_env();
    let app = router(env.state.clone());
    let ro = env.state.tokens.read_only_token();
    let as_ = env.state.tokens.agent_standard_token();
    let admin = env.state.tokens.admin_token();

    // 无 token → 401
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/memories", None, None, None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 种子：3 active + 1 archived
    env.state
        .engine
        .writer()
        .write_json(|conn| {
            seed_memory(conn, "ws-p2", "su_1", "fact", "company", "active", "红线：禁止裸金属操作")?;
            seed_memory(conn, "ws-p2", "su_2", "preference", "personal", "active", "客户偏好 PDF 报表")?;
            seed_memory(conn, "ws-p2", "su_3", "decision", "workspace", "active", "发版窗口定在周五")?;
            seed_memory(conn, "ws-p2", "su_4", "learning", "personal", "archived", "旧教训归档")?;
            Ok(json!({}))
        })
        .unwrap();

    // read_only 可列表；counts 与筛选
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/memories?workspace_id=ws-p2", Some(&ro), None, None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["total"], 4);
    assert_eq!(v["counts"]["all"], 4);
    assert_eq!(v["counts"]["active"], 3);
    assert_eq!(v["counts"]["archived"], 1);

    // q 子串 + scope 筛选
    let r = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/memories?workspace_id=ws-p2&q=红线&scope=company",
            Some(&ro),
            None,
            None,
        ))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["id"], "su_1");

    // archived tab
    let r = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/memories?workspace_id=ws-p2&state=archived",
            Some(&ro),
            None,
            None,
        ))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["lifecycle_state"], "archived");

    // 批量写路径仅 admin：agent → 403
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/preview",
            Some(&as_),
            None,
            Some(json!({"workspace_id": "ws-p2", "op": "delete", "ids": ["su_2"]})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // preview：缺失 id 标记 missing，不计入 count
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/preview",
            Some(&admin),
            None,
            Some(json!({
                "workspace_id": "ws-p2", "op": "move", "target_state": "archived",
                "ids": ["su_2", "su_3", "su_nope"]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let pv = body_json(r).await;
    assert_eq!(pv["count"], 2);
    assert!(
        pv["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == "su_nope" && i["reason"] == "missing"),
        "preview: {pv}"
    );

    // commit：move → archived
    let expected: Vec<Value> = pv["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["eligible"] == true)
        .map(|i| json!({"id": i["id"], "revision": i["revision"]}))
        .collect();
    let body = json!({
        "workspace_id": "ws-p2", "op": "move", "target_state": "archived",
        "idempotency_key": "k-bulk-1", "expected": expected,
    });
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/commit",
            Some(&admin),
            None,
            Some(body.clone()),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let cv = body_json(r).await;
    assert_eq!(cv["ok"], 2);
    assert_eq!(cv["replayed"], false);

    // 提交生效：archived 3 条
    let r = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/memories?workspace_id=ws-p2&state=archived",
            Some(&ro),
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(body_json(r).await["total"], 3);

    // 同键重放 → replayed=true 且不重复执行
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/commit",
            Some(&admin),
            None,
            Some(body),
        ))
        .await
        .unwrap();
    let cv = body_json(r).await;
    assert_eq!(cv["replayed"], true);
    assert_eq!(cv["ok"], 2);

    // 409：preview 后外部改动 updated_at → commit 冲突
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/preview",
            Some(&admin),
            None,
            Some(json!({"workspace_id": "ws-p2", "op": "delete", "ids": ["su_4"]})),
        ))
        .await
        .unwrap();
    let pv = body_json(r).await;
    let rev = pv["items"][0]["revision"].as_str().unwrap().to_string();
    env.state
        .engine
        .writer()
        .write_json(|conn| {
            conn.execute(
                "UPDATE semantic_units SET updated_at = '2027-01-01T00:00:00.000Z' WHERE id = 'su_4'",
                [],
            )?;
            Ok(json!({}))
        })
        .unwrap();
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/commit",
            Some(&admin),
            None,
            Some(json!({
                "workspace_id": "ws-p2", "op": "delete", "idempotency_key": "k-bulk-2",
                "expected": [{"id": "su_4", "revision": rev}]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);

    // 删除 happy path：重新 preview 取新 revision → commit → removed 退出全 tab
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/preview",
            Some(&admin),
            None,
            Some(json!({"workspace_id": "ws-p2", "op": "delete", "ids": ["su_4"]})),
        ))
        .await
        .unwrap();
    let pv = body_json(r).await;
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/commit",
            Some(&admin),
            None,
            Some(json!({
                "workspace_id": "ws-p2", "op": "delete", "idempotency_key": "k-bulk-3",
                "expected": [{"id": "su_4", "revision": pv["items"][0]["revision"]}]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(body_json(r).await["ok"], 1);
    let r = app
        .oneshot(req("GET", "/v1/memories?workspace_id=ws-p2", Some(&ro), None, None))
        .await
        .unwrap();
    assert_eq!(body_json(r).await["total"], 3);
    std::fs::remove_dir_all(&env.dir).ok();
}

/// bulk 生命周期 RYOW：delete/archive 即刻退出检索、move→active 复活即刻恢复
/// （bulk commit 经 ClosureWithEvents 推投影事件同命令 drain——泄漏修复：
/// 此前 Closure 推不了事件，批删后 FTS 行残留，被删记忆仍可被 BM25 检索）。
#[tokio::test]
async fn memories_bulk_commit_ryow_projection() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let ro = env.state.tokens.read_only_token();
    let app = router(env.state.clone());

    // 种子：两条带 FTS 行的 active 记忆（observe 确定性门控；主题远离）
    let r1 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/observe",
            Some(&admin),
            None,
            Some(json!({
                "workspace_id": "ws-bulkry", "stream_id": "s1", "caller_id": "t",
                "event_type": "human_edit", "actual_outcome": "客户偏好 PDF 报表格式",
                "surprise_score": 0.9
            })),
        ))
        .await
        .unwrap();
    let id_a = body_json(r1).await["gate"]["semantic_unit_id"]
        .as_str()
        .unwrap()
        .to_string();
    let r2 = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/observe",
            Some(&admin),
            None,
            Some(json!({
                "workspace_id": "ws-bulkry", "stream_id": "s1", "caller_id": "t",
                "event_type": "human_edit", "actual_outcome": "仓库温湿度每日记录两次",
                "surprise_score": 0.9
            })),
        ))
        .await
        .unwrap();
    let id_b = body_json(r2).await["gate"]["semantic_unit_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(id_a, id_b);

    // 检索基线：双在册
    let hits = |q: String| {
        let app = app.clone();
        async move {
            let r = app
                .oneshot(req("GET", &format!("/v1/search?q={q}&workspace_id=ws-bulkry"), Some(&ro), None, None))
                .await
                .unwrap();
            body_json(r).await.to_string()
        }
    };
    assert!(hits("PDF".into()).await.contains(&id_a));
    assert!(hits("温湿度".into()).await.contains(&id_b));

    // 轮次 1：delete id_a → RYOW 即刻退出检索
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/preview",
            Some(&admin),
            None,
            Some(json!({"workspace_id": "ws-bulkry", "op": "delete", "ids": [id_a]})),
        ))
        .await
        .unwrap();
    let pv = body_json(r).await;
    let rev_a = pv["items"][0]["revision"].as_str().unwrap().to_string();
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/commit",
            Some(&admin),
            None,
            Some(json!({
                "workspace_id": "ws-bulkry", "op": "delete", "idempotency_key": "k-ry-1",
                "expected": [{"id": id_a, "revision": rev_a}]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(body_json(r).await["ok"], 1);
    assert!(
        !hits("PDF".into()).await.contains(&id_a),
        "批删后 RYOW 即刻退出检索"
    );

    // 轮次 2：move id_b → archived → 同样退出检索
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/preview",
            Some(&admin),
            None,
            Some(json!({
                "workspace_id": "ws-bulkry", "op": "move", "target_state": "archived",
                "ids": [id_b]
            })),
        ))
        .await
        .unwrap();
    let pv = body_json(r).await;
    let rev_b = pv["items"][0]["revision"].as_str().unwrap().to_string();
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/commit",
            Some(&admin),
            None,
            Some(json!({
                "workspace_id": "ws-bulkry", "op": "move", "target_state": "archived",
                "idempotency_key": "k-ry-2",
                "expected": [{"id": id_b, "revision": rev_b}]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(
        !hits("温湿度".into()).await.contains(&id_b),
        "归档后 RYOW 即刻退出检索"
    );

    // 轮次 3：move id_b → active（复活）→ SemanticUpsert 重索引，恢复可检索
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/preview",
            Some(&admin),
            None,
            Some(json!({
                "workspace_id": "ws-bulkry", "op": "move", "target_state": "active",
                "ids": [id_b]
            })),
        ))
        .await
        .unwrap();
    let pv = body_json(r).await;
    let rev_b2 = pv["items"][0]["revision"].as_str().unwrap().to_string();
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/bulk/commit",
            Some(&admin),
            None,
            Some(json!({
                "workspace_id": "ws-bulkry", "op": "move", "target_state": "active",
                "idempotency_key": "k-ry-3",
                "expected": [{"id": id_b, "revision": rev_b2}]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(
        hits("温湿度".into()).await.contains(&id_b),
        "复活后 SemanticUpsert 恢复检索"
    );

    std::fs::remove_dir_all(&env.dir).ok();
}

/// L1 认识论归因：admin 回填端点（read_only 403）+ 列表消费面
/// （已标注带 epistemics，不可判诚实 null）+ 幂等重跑零写入。
#[tokio::test]
async fn memories_epistemics_backfill_and_list_surface() {
    let env = test_env();
    let app = router(env.state.clone());
    let ro = env.state.tokens.read_only_token();
    let admin = env.state.tokens.admin_token();

    // 种子：distill / note / 不可判 各一（直接 INSERT 模拟存量）
    env.state
        .engine
        .writer()
        .write_json(|conn| {
            for (id, origin, meta) in [
                ("su_ep_d", "thread://t1", r#"{"distill":{"candidate_id":"dc_9","msg_seq":2}}"#),
                ("su_ep_n", "note://desktop", "{}"),
                ("su_ep_x", "mystery://x", "{}"),
            ] {
                conn.execute(
                    "INSERT INTO semantic_units (id, workspace_id, space_id, scope_tier, unit_type, gist,
                        lifecycle_state, created_at, updated_at, last_accessed_at, origin_uri, content_sha256, metadata_json)
                     VALUES (?1, 'ws-ep', 'default', 'company', 'learning', ?1, 'active',
                             '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z',
                             '2026-12-01T00:00:00.000Z', ?2, 'sha', ?3)",
                    rusqlite::params![id, origin, meta],
                )?;
            }
            Ok(json!({}))
        })
        .unwrap();

    // read_only → 403（admin 专属治理路径）
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/epistemics-backfill",
            Some(&ro),
            None,
            Some(json!({"workspace_id": "ws-ep"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // admin 回填：2 标注、1 不可判（诚实跳过）
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/epistemics-backfill",
            Some(&admin),
            None,
            Some(json!({"workspace_id": "ws-ep"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["units_scanned"], 3);
    assert_eq!(v["units_annotated"], 2);
    assert_eq!(v["skipped_unknown"], 1);

    // 幂等重跑：零新写入
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/memories/epistemics-backfill",
            Some(&admin),
            None,
            Some(json!({"workspace_id": "ws-ep"})),
        ))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["units_annotated"], 0, "已标注跳过——first-write-wins");

    // 列表消费面：归因可读，不可判诚实 null
    let r = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/memories?workspace_id=ws-ep",
            Some(&ro),
            None,
            None,
        ))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["total"], 3);
    let d = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "su_ep_d")
        .unwrap();
    assert_eq!(d["epistemics"]["speaker"], "user");
    assert_eq!(d["epistemics"]["adoption"], "human_accepted");
    assert_eq!(d["epistemics"]["basis"]["candidate_id"], "dc_9");
    let n = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "su_ep_n")
        .unwrap();
    assert_eq!(n["epistemics"]["speaker"], "note");
    assert_eq!(n["epistemics"]["adoption"], "proposed");
    let x = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "su_ep_x")
        .unwrap();
    assert!(x["epistemics"].is_null(), "不可判应诚实 null：{x}");

    std::fs::remove_dir_all(&env.dir).ok();
}

/// 性能门禁：10k 行种子下列表 p95 < 100ms（PARITY-PLAN P2 验收）。
#[tokio::test]
async fn memories_list_p95_below_100ms_at_10k_rows() {
    let env = test_env();
    let app = router(env.state.clone());
    let ro = env.state.tokens.read_only_token();

    env.state
        .engine
        .writer()
        .write_json(|conn| {
            conn.execute(
                "WITH RECURSIVE n(i) AS (
                    SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10000)
                 INSERT INTO semantic_units
                    (id, workspace_id, space_id, scope_tier, unit_type, gist, lifecycle_state,
                     created_at, updated_at, last_accessed_at, origin_uri, content_sha256)
                 SELECT 'su_p' || i, 'ws-perf', 'default', 'workspace', 'fact',
                        'seed perf memory ' || i, 'active',
                        '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z',
                        '2026-12-01T00:00:00.000Z', 'seed://perf', 'sha'
                 FROM n",
                [],
            )?;
            Ok(json!({}))
        })
        .unwrap();

    let mut lat = Vec::new();
    for _ in 0..60 {
        let t0 = std::time::Instant::now();
        let r = app
            .clone()
            .oneshot(req(
                "GET",
                "/v1/memories?workspace_id=ws-perf&limit=50",
                Some(&ro),
                None,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let _ = body_json(r).await;
        lat.push(t0.elapsed().as_millis() as u64);
    }
    lat.sort_unstable();
    let p95 = lat[(lat.len() as f64 * 0.95).ceil() as usize - 1];
    println!(
        "memories_list p95 = {p95}ms @ 10k rows (n=60, max={}ms)",
        lat[lat.len() - 1]
    );
    assert!(p95 < 100, "p95 {p95}ms >= 100ms gate");
    std::fs::remove_dir_all(&env.dir).ok();
}

// ── P1b 首页只读聚合（stats / activity） ───────────────────────────────

#[tokio::test]
async fn stats_and_activity_endpoints_readonly() {
    let env = test_env();
    let app = router(env.state.clone());
    let ro = env.state.tokens.read_only_token();

    // 无 token → 401
    let resp = app
        .clone()
        .oneshot(req("GET", "/v1/stats", None, None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // read_only → 200，空库如实零
    let resp = app
        .clone()
        .oneshot(req("GET", "/v1/stats?workspace_id=ws", Some(ro), None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["memories"], 0);
    assert_eq!(v["keywords"], 0);
    assert_eq!(v["crystals"], 0);
    assert_eq!(v["wiki_topics"], 0);

    // 日历：91 天零填充序列
    let resp = app
        .clone()
        .oneshot(req("GET", "/v1/activity?workspace_id=ws", Some(ro), None, None))
        .await
        .unwrap();
    let v = body_json(resp).await;
    let days = v["days"].as_array().unwrap();
    assert_eq!(days.len(), 91);
    assert!(days.iter().all(|d| d["count"] == 0));

    // observe（agent 档）后今日 +1，总计 1
    let as_ = env.state.tokens.agent_standard_token();
    let resp = app
        .clone()
        .oneshot(req("POST", "/v1/observe", Some(&as_), None, Some(json!({
            "workspace_id": "ws", "stream_id": "s1", "event_type": "turn"
        }))))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = app
        .oneshot(req("GET", "/v1/activity?workspace_id=ws", Some(ro), None, None))
        .await
        .unwrap();
    let v = body_json(resp).await;
    let days = v["days"].as_array().unwrap();
    let total: i64 = days.iter().map(|d| d["count"].as_i64().unwrap()).sum();
    assert_eq!(total, 1);
    assert_eq!(days.last().unwrap()["count"], 1);
    std::fs::remove_dir_all(&env.dir).ok();
}
