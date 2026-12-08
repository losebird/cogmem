//! 会话 threads REST 黄金测试（P3）：能力分级、导入去重、转录、
//! 导出 roundtrip、bulk preview-then-commit、watcher 状态。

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
    let dir = std::env::temp_dir().join(format!("cogmem-threads-test-{}", ulid::Ulid::new()));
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

/// 合成 Claude Code 项目 jsonl（放在 .claude/projects 下以验证 host 探测）。
fn write_fixture(dir: &std::path::Path, tag: &str, n: usize) -> std::path::PathBuf {
    let proj = dir.join(".claude").join("projects").join("demo-proj");
    std::fs::create_dir_all(&proj).unwrap();
    let path = proj.join(format!("sess-{tag}.jsonl"));
    let mut content = String::new();
    for i in 0..n {
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        content.push_str(
            &serde_json::json!({
                "type": role,
                "timestamp": format!("2026-12-01T10:{:02}:00.000Z", i),
                "sessionId": format!("sess-{tag}"),
                "message": { "role": role, "content": format!("{tag} msg {i}") }
            })
            .to_string(),
        );
        content.push('\n');
    }
    std::fs::write(&path, content).unwrap();
    path
}

#[tokio::test]
async fn threads_scope_tiers() {
    let env = test_env();
    let ro = env.state.tokens.read_only_token().to_string();

    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/threads", Some(&ro), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = router(env.state.clone())
        .oneshot(req("POST", "/v1/threads/import", Some(&ro), Some(json!({"paths": []}))))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let resp = router(env.state.clone())
        .oneshot(req("DELETE", "/v1/threads/thr_x", Some(&ro), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn import_list_transcript_export_roundtrip_bulk() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let fixture = write_fixture(&env.dir, "alpha", 6);

    // 导入（host 由路径探测，不显式传）
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/threads/import",
            Some(&admin),
            Some(json!({ "paths": [fixture.to_string_lossy()] })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["results"][0]["ok"], true);
    assert_eq!(v["results"][0]["report"]["status"], "imported");
    assert_eq!(v["results"][0]["report"]["message_count"], 6);
    let tid = v["results"][0]["report"]["thread_id"].as_str().unwrap().to_string();

    // 列表 + host 过滤
    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/threads", Some(&admin), None))
        .await
        .unwrap();
    let v = body_json(resp).await;
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["id"], tid);
    assert_eq!(v["items"][0]["source_host"], "claude-code");
    assert_eq!(v["hosts"], json!(["claude-code"]));

    // 转录
    let resp = router(env.state.clone())
        .oneshot(req("GET", &format!("/v1/threads/{tid}/transcript"), Some(&admin), None))
        .await
        .unwrap();
    let v = body_json(resp).await;
    assert_eq!(v["messages"].as_array().unwrap().len(), 6);
    assert_eq!(v["messages"][0]["role"], "user");

    // 导出 → 落盘 → 同库重导入应去重；第二库重导入应成功且转录哈希一致
    let resp = router(env.state.clone())
        .oneshot(req("GET", &format!("/v1/threads/{tid}/export"), Some(&admin), None))
        .await
        .unwrap();
    let doc1 = body_json(resp).await;
    assert_eq!(doc1["cogmem_thread_export"], 1);
    let sha1 = doc1["transcript_sha256"].as_str().unwrap().to_string();
    let export_path = env.dir.join("export-alpha.json");
    std::fs::write(&export_path, serde_json::to_string_pretty(&doc1).unwrap()).unwrap();

    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/threads/import",
            Some(&admin),
            Some(json!({ "paths": [export_path.to_string_lossy()] })),
        ))
        .await
        .unwrap();
    let v = body_json(resp).await;
    assert_eq!(v["results"][0]["report"]["status"], "skipped");
    assert_eq!(v["results"][0]["report"]["reason"], "duplicate_transcript");

    let env2_dir =
        std::env::temp_dir().join(format!("cogmem-threads-test2-{}", ulid::Ulid::new()));
    let engine2 = Engine::open(&env2_dir).unwrap();
    let tokens2 = TokenSet::load_or_create(&env2_dir).unwrap();
    let state2 = AppState::new(engine2, tokens2);
    let admin2 = state2.tokens.admin_token().to_string();
    let router2 = router(state2);
    let resp = router2
        .clone()
        .oneshot(req(
            "POST",
            "/v1/threads/import",
            Some(&admin2),
            Some(json!({ "paths": [export_path.to_string_lossy()] })),
        ))
        .await
        .unwrap();
    let v = body_json(resp).await;
    assert_eq!(v["results"][0]["report"]["status"], "imported");
    let tid2 = v["results"][0]["report"]["thread_id"].as_str().unwrap().to_string();
    // roundtrip：第二库导出文档的转录哈希与第一库一致
    let resp = router2
        .oneshot(req(
            "GET",
            &format!("/v1/threads/{tid2}/export"),
            Some(&admin2),
            None,
        ))
        .await
        .unwrap();
    let doc2 = body_json(resp).await;
    assert_eq!(doc2["transcript_sha256"].as_str().unwrap(), sha1);
    assert_eq!(doc2["messages"], doc1["messages"]);

    // bulk preview-then-commit（delete）
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/threads/bulk",
            Some(&admin),
            Some(json!({ "ids": [tid], "action": "delete", "dry_run": true })),
        ))
        .await
        .unwrap();
    let v = body_json(resp).await;
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["affected"].as_array().unwrap().len(), 1);
    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/threads", Some(&admin), None))
        .await
        .unwrap();
    assert_eq!(body_json(resp).await["total"], 1);
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/threads/bulk",
            Some(&admin),
            Some(json!({ "ids": [tid], "action": "delete", "dry_run": false })),
        ))
        .await
        .unwrap();
    let v = body_json(resp).await;
    assert_eq!(v["affected"].as_array().unwrap().len(), 1);
    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/threads", Some(&admin), None))
        .await
        .unwrap();
    assert_eq!(body_json(resp).await["total"], 0);

    std::fs::remove_dir_all(&env.dir).ok();
    std::fs::remove_dir_all(&env2_dir).ok();
}

#[tokio::test]
async fn watcher_status_endpoint() {
    let env = test_env();
    let ro = env.state.tokens.read_only_token().to_string();
    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/threads/watcher/status", Some(&ro), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["running"], false);
    assert_eq!(v["busy"], false);
    std::fs::remove_dir_all(&env.dir).ok();
}