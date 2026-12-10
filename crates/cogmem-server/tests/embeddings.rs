//! A2 API embeddings 档 E2E（SPEC §3.1.2 首档，2026-12-10 用户拍板方案）：
//! mock OpenAI 兼容 /embeddings → rebuild 落向量 → 检索 RRF 融合出
//! 「向量独有命中」（词面零重叠也能召回）；零配置清晰拒绝 + 纯 BM25 正常
//! （铁律 8）；API 失败如实报错且检索不受累。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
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
    let dir = std::env::temp_dir().join(format!("cogmem-embed-test-{}", ulid::Ulid::new()));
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

/// mock OpenAI 兼容 embeddings 端点（手写 HTTP 线程，同 parser_service 测试
/// harness）：按输入文本关键词给 one-hot 向量——
/// alpha → [1,0,0]，beta → [0,1,0]，其余（含 gamma 查询）→ [0,0,1]。
/// mode=1 → 500（诚实报错路径）。
fn spawn_mock_embeddings(mode: u8) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let mut stream = match stream {
                Ok(s) => s,
                Err(_) => continue,
            };
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {
                buf.push(byte[0]);
                if buf.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let headers = String::from_utf8_lossy(&buf).to_ascii_lowercase();
            let clen: usize = headers
                .lines()
                .find(|l| l.starts_with("content-length:"))
                .and_then(|l| l.split(':').nth(1))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let mut body = vec![0u8; clen];
            if clen > 0 {
                let _ = stream.read_exact(&mut body);
            }
            let (status, payload) = if mode == 1 {
                ("500 Internal Server Error", "boom".to_string())
            } else {
                let v: Value =
                    serde_json::from_slice(&body).unwrap_or(Value::Null);
                let inputs: Vec<String> = v
                    .get("input")
                    .and_then(|i| i.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                let data: Vec<Value> = inputs
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let vec = if t.contains("alpha") {
                            vec![1.0, 0.0, 0.0]
                        } else if t.contains("beta") {
                            vec![0.0, 1.0, 0.0]
                        } else {
                            vec![0.0, 0.0, 1.0]
                        };
                        json!({ "index": i, "embedding": vec, "object": "embedding" })
                    })
                    .collect();
                (
                    "200 OK",
                    json!({
                        "data": data,
                        "model": v.get("model").cloned().unwrap_or(json!("")),
                        "usage": { "prompt_tokens": inputs.len() as u64 * 3 }
                    })
                    .to_string(),
                )
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn write_creds(dir: &std::path::Path, base_url: &str) {
    let creds = json!({
        "provider": "custom",
        "api_key": "sk-test-embed",
        "reflex_model": "m-reflex",
        "synthesis_model": "m-synthesis",
        "base_url": base_url,
        "embedding_model": "test-embed"
    });
    std::fs::write(dir.join("credentials.json"), creds.to_string()).unwrap();
}

fn seed_unit(conn: &rusqlite::Connection, id: &str, gist: &str) {
    conn.execute(
        "INSERT INTO semantic_units
           (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
            lifecycle_state, created_at, updated_at, last_accessed_at)
         VALUES (?1, 'default', 'fact', ?2, 'x', 't', 'active',
                 '2026-12-10T09:00:00.000Z', '2026-12-10T09:00:00.000Z', '2026-12-10T09:00:00.000Z')",
        rusqlite::params![id, gist],
    )
    .unwrap();
}

#[tokio::test]
async fn rebuild_and_vector_recall_via_api() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let agent = env.state.tokens.agent_standard_token().to_string();
    let app = router(env.state.clone());
    let mock = spawn_mock_embeddings(0);
    write_creds(&env.dir, &mock);
    {
        let conn = env.state.engine.read_conn().unwrap();
        seed_unit(&conn, "su_beta", "beta content betakey");
        seed_unit(&conn, "su_zeta", "pure vector content zeta");
    }

    // 治理档位：agent_standard → 403（rebuild 消耗当日 token 预算）
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/embed/rebuild",
            Some(agent.as_str()),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // rebuild：两个单元落向量
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/embed/rebuild",
            Some(admin.as_str()),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["embedded"], 2, "{v}");
    assert_eq!(v["model"], "test-embed");
    assert_eq!(v["coverage"]["vectorized"], 2);
    assert_eq!(v["coverage"]["active_units"], 2);
    assert!(v["tokens_used"].as_u64().unwrap_or(0) > 0, "usage 计量");

    // 向量独有召回：查询 "gamma" 词面零命中（FTS 空），纯靠向量方向 [0,0,1]
    // 召回 su_zeta——词面检索做不到的正是向量层的增量价值
    let r = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/search?q=gamma",
            Some(admin.as_str()),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    let hits = v["hits"].as_array().cloned().unwrap_or_default();
    assert_eq!(hits.len(), 1, "vector-only recall must surface su_zeta: {v}");
    assert_eq!(hits[0]["ref_id"], "su_zeta");
    assert_eq!(hits[0]["kind"], "semantic");

    // 另一方向：查询 "betakey" → [0,1,0] 召回 su_beta（alpha 向量正交不扰）
    let v = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/search?q=betakey", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    let hits = v["hits"].as_array().cloned().unwrap_or_default();
    assert_eq!(hits.len(), 1, "{v}");
    assert_eq!(hits[0]["ref_id"], "su_beta");

    // 幂等：再 rebuild 零新增（缺向量集合已空）
    let v = body_json(
        app.clone()
            .oneshot(req(
                "POST",
                "/v1/embed/rebuild",
                Some(admin.as_str()),
                Some(json!({})),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(v["embedded"], 0, "rebuild must be idempotent: {v}");

    // diagnostics：覆盖率在位；metrics：当日 token 计量 > 0
    let v = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/diagnostics", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(v["embeddings"]["configured"], true);
    assert_eq!(v["embeddings"]["model"], "test-embed");
    assert_eq!(v["embeddings"]["vectorized"], 2);
    let v = body_json(
        app.oneshot(req("GET", "/v1/metrics", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    assert!(
        v["daily_token_spent"].as_u64().unwrap_or(0) > 0,
        "embedding tokens must meter: {v}"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn zero_config_clear_rejection_and_bm25_normal() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let app = router(env.state.clone());

    // 无凭据（Zero-LLM 默认）：rebuild 清晰拒绝，检索照常
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/embed/rebuild",
            Some(admin.as_str()),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let v = body_json(r).await;
    assert!(
        v["error"].as_str().unwrap_or("").contains("not configured"),
        "{v}"
    );
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/search?q=anything", Some(admin.as_str()), None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // 有凭据但未配 embedding_model：同样清晰拒绝（向量档显式开关）
    let creds = json!({
        "provider": "custom",
        "api_key": "sk-x",
        "reflex_model": "m",
        "synthesis_model": "m",
        "base_url": "http://127.0.0.1:9"
    });
    std::fs::write(env.dir.join("credentials.json"), creds.to_string()).unwrap();
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/embed/rebuild",
            Some(admin.as_str()),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let v = body_json(r).await;
    assert!(
        v["error"]
            .as_str()
            .unwrap_or("")
            .contains("embedding_model must be set"),
        "{v}"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 选项 B（2026-12-10）：embedding_base_url 让向量档与 LLM 方言解耦——
/// anthropic provider + 显式 embedding_base_url → rebuild 指向独立服务
/// （本地 Ollama 场景）可用；缺 embedding_base_url 时 Messages 方言门
/// 仍生效（清晰拒绝）。
#[tokio::test]
async fn anthropic_provider_with_explicit_embedding_base_url() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let app = router(env.state.clone());
    let mock = spawn_mock_embeddings(0);
    {
        let conn = env.state.engine.read_conn().unwrap();
        seed_unit(&conn, "su_alpha", "alpha content alphacontent");
    }

    // anthropic + embedding_model 但无 embedding_base_url：方言门 → 清晰拒绝
    let creds = json!({
        "provider": "anthropic",
        "api_key": "sk-ant-test",
        "reflex_model": "m-reflex",
        "synthesis_model": "m-synthesis",
        "embedding_model": "test-embed"
    });
    std::fs::write(env.dir.join("credentials.json"), creds.to_string()).unwrap();
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/embed/rebuild",
            Some(admin.as_str()),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let v = body_json(r).await;
    assert!(
        v["error"]
            .as_str()
            .unwrap_or("")
            .contains("embeddings unavailable"),
        "{v}"
    );

    // 显式 embedding_base_url：向量档独立指向该地址（Ollama 形态，带 /v1 后缀），
    // 不受 anthropic 方言门约束——rebuild 走通
    let creds = json!({
        "provider": "anthropic",
        "api_key": "sk-ant-test",
        "reflex_model": "m-reflex",
        "synthesis_model": "m-synthesis",
        "embedding_model": "test-embed",
        "embedding_base_url": format!("{mock}/v1")
    });
    std::fs::write(env.dir.join("credentials.json"), creds.to_string()).unwrap();
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/embed/rebuild",
            Some(admin.as_str()),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["embedded"], 1, "{v}");
    assert_eq!(v["coverage"]["vectorized"], 1);

    // 查询路径同走 with_timeout 同一构造口径：检索不受累（铁律 8 冒烟）
    let r = app
        .oneshot(req(
            "GET",
            "/v1/search?q=alphacontent",
            Some(admin.as_str()),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert!(v["hits"].as_array().is_some(), "{v}");
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn mock_failure_is_honest_and_search_stays_up() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let app = router(env.state.clone());
    let mock = spawn_mock_embeddings(1); // 500
    write_creds(&env.dir, &mock);
    {
        let conn = env.state.engine.read_conn().unwrap();
        seed_unit(&conn, "su_x", "some content xkey");
    }

    // rebuild：如实报错（HTTP 状态码可见），不静默
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/embed/rebuild",
            Some(admin.as_str()),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let v = body_json(r).await;
    assert!(
        v["error"].as_str().unwrap_or("").contains("embeddings"),
        "{v}"
    );

    // 检索不受累：查询向量档失败 → 静默降级纯 BM25（铁律 8）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/search?q=xkey", Some(admin.as_str()), None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert!(v["hits"].as_array().is_some(), "{v}");
    std::fs::remove_dir_all(&env.dir).ok();
}