//! C4 skill_match 向量语义分集成测试（SPEC §3.3.3 严门槛，C4 波）：
//! mock OpenAI 兼容 /embeddings（alpha→[1,0,0] / beta→[0,1,0] / 其余→[0,0,1]）
//! → 三档断言：向量路径 ready_to_hand（余弦 1.0 过 0.76）+ 触发向量幂等
//! 回填落库；正交查询 0 分 breakdown 带向量阈值 reason；无凭据环境降
//! Dice 路径（0.88 原口径，铁律 8 fail-soft）。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use tower::ServiceExt;

struct TestEnv {
    state: AppState,
    dir: std::path::PathBuf,
}

fn test_env() -> TestEnv {
    let dir = std::env::temp_dir().join(format!("cogmem-skm-test-{}", ulid::Ulid::new()));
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
    b.body(Body::from(body.map(|v| v.to_string()).unwrap_or_default()))
        .unwrap()
}

/// mock OpenAI 兼容 /embeddings：alpha→[1,0,0]、beta→[0,1,0]、其余→[0,0,1]
fn spawn_mock_embeddings() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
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
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let inputs: Vec<String> = v
                .get("input")
                .and_then(|i| i.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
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
            let payload = json!({
                "data": data,
                "model": v.get("model").cloned().unwrap_or(json!("")),
                "usage": { "prompt_tokens": inputs.len() as u64 * 3 }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn seed_skill(state: &AppState, ws: &str) {
    let ws = ws.to_string(); // write_json 闭包需 'static（owned 捕获）
    state
        .engine
        .writer()
        .write_json(move |conn| {
            conn.execute(
                "INSERT INTO procedural_skills
                   (id, workspace_id, name, trigger_description, skill_markdown, recipe_kind,
                    state, updated_at)
                 VALUES ('sk_v', ?1, 'alpha skill', 'alpha report workflow', '# md',
                         'deterministic_steps', 'verified', 't')",
                rusqlite::params![ws],
            )?;
            Ok(json!({}))
        })
        .unwrap();
}

fn write_creds(dir: &std::path::Path, base_url: &str) {
    let creds = json!({
        "provider": "custom",
        "api_key": "sk-test-embed",
        "reflex_model": "m-reflex",
        "synthesis_model": "m-synthesis",
        "embedding_model": "test-embed",
        "embedding_base_url": base_url
    });
    std::fs::write(dir.join("credentials.json"), creds.to_string()).unwrap();
}

#[tokio::test]
async fn skill_match_vector_path_end_to_end() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let mock = spawn_mock_embeddings();
    seed_skill(&env.state, "ws-vm");
    write_creds(&env.dir, &format!("{mock}/v1"));

    let app = router(env.state.clone());
    let body = json!({
        "workspace_id": "ws-vm", "caller_id": "c1", "session_id": "s1",
        "query": "alpha report please", "params": {}
    });

    // 向量路径：余弦 1.0 过 0.76 → ready_to_hand；触发向量回填落库
    let r = app
        .clone()
        .oneshot(req("POST", "/v1/cognition/skill-match", Some(&agent), Some(body.clone())))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["mode"], "ready_to_hand", "{v}");
    assert!((v["semantic_score"].as_f64().unwrap() - 1.0).abs() < 1e-9, "{v}");
    let emb: String = {
        let conn = env.state.engine.read_conn().unwrap();
        conn.query_row(
            "SELECT trigger_embedding_json FROM procedural_skills WHERE id='sk_v'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(!emb.is_empty(), "触发向量应幂等回填落库");

    // 正交查询：余弦 0 → breakdown 带向量阈值 0.76 reason
    let body2 = json!({
        "workspace_id": "ws-vm", "caller_id": "c1", "session_id": "s1",
        "query": "beta unrelated", "params": {}
    });
    let r = app
        .clone()
        .oneshot(req("POST", "/v1/cognition/skill-match", Some(&agent), Some(body2)))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["mode"], "breakdown", "{v}");
    assert!(
        v["reasons"].as_array().unwrap().iter().any(|x| x.as_str().unwrap_or("").contains("0.76")),
        "reason 应带向量阈值: {v}"
    );

    // 无凭据环境：降 Dice 路径（0.88 原口径，铁律 8）
    let env2 = test_env();
    let agent2 = env2.state.tokens.agent_standard_token();
    seed_skill(&env2.state, "ws-vm2");
    let app2 = router(env2.state.clone());
    let body3 = json!({
        "workspace_id": "ws-vm2", "caller_id": "c1", "session_id": "s1",
        "query": "alpha report please", "params": {}
    });
    let r = app2.oneshot(req("POST", "/v1/cognition/skill-match", Some(&agent2), Some(body3))).await.unwrap();
    let v = body_json(r).await;
    assert_eq!(v["mode"], "breakdown", "{v}");
    assert!(
        v["reasons"].as_array().unwrap().iter().any(|x| x.as_str().unwrap_or("").contains("0.88")),
        "无凭据应降 Dice 0.88 口径: {v}"
    );

    std::fs::remove_dir_all(&env.dir).ok();
    std::fs::remove_dir_all(&env2.dir).ok();
}