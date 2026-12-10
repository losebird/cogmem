//! VLM 图片摄取（多模态导入主路径）集成测试：png → mock VLM 网关（OpenAI
//! 方言）→ 转录 Markdown 落档（context/untrusted_corpus/全文 delta）+
//! parsed_by=vlm；无凭据 = 清晰拒绝（铁律 8：Zero-LLM 无视觉路径）。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_core::store::okf::base64_encode;
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// 临时 home + 指向 mock 网关的 custom 凭据（AppState::new 自动构造 LlmRouter）。
fn test_env_with_mock_vlm() -> (AppState, std::path::PathBuf) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for mut stream in listener.incoming().flatten() {
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {
                head.push(byte[0]);
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let head_str = String::from_utf8_lossy(&head).to_ascii_lowercase();
            let clen: usize = head_str
                .lines()
                .find(|l| l.starts_with("content-length:"))
                .and_then(|l| l.split(':').nth(1))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            if clen > 0 {
                let mut b = vec![0u8; clen];
                let _ = stream.read_exact(&mut b);
            }
            let resp = json!({
                "id": "chatcmpl-vlm", "object": "chat.completion", "created": 0,
                "model": "m-vlm",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "图中是红色色块，摄于仓库现场。"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15},
            });
            let resp_bytes = serde_json::to_vec(&resp).unwrap();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                resp_bytes.len()
            );
            let _ = stream.write_all(&resp_bytes);
            let _ = stream.flush();
        }
    });
    let dir = std::env::temp_dir().join(format!("cogmem-vlm-test-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("credentials.json"),
        json!({
            "provider": "custom",
            "api_key": "k-test",
            "reflex_model": "m-vlm",
            "synthesis_model": "m-vlm",
            "rerank": false,
            "base_url": format!("http://127.0.0.1:{port}/v1"),
            "bearer_auth": false,
        })
        .to_string(),
    )
    .unwrap();
    let engine = Engine::open(&dir).expect("engine");
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    (AppState::new(engine, tokens), dir)
}

fn png_request(state: &AppState) -> Request<Body> {
    let admin = state.tokens.admin_token();
    let body = json!({
        "filename": "现场照片.png",
        "content_base64": base64_encode(b"\x89PNG\r\n\x1a\nfake bytes"),
    });
    let mut b = Request::builder().method("POST").uri("/v1/ingest/document");
    b = b.header("authorization", format!("Bearer {admin}"));
    b = b.header("content-type", "application/json");
    b.body(Body::from(body.to_string())).unwrap()
}

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test]
async fn png_via_vlm_ingests_transcription() {
    let (state, dir) = test_env_with_mock_vlm();
    assert!(state.llm.is_some(), "credentials must build router");
    let app = router(state.clone());

    let resp = app.oneshot(png_request(&state)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["parsed_by"], "vlm", "{v}");

    // 落档面：context + untrusted_corpus + 转录全文入 delta
    let conn = state.engine.read_conn().unwrap();
    let ws = state.default_workspace();
    let (t, u, delta): (String, String, String) = conn
        .query_row(
            "SELECT unit_type, trust_tier, delta FROM semantic_units
              WHERE workspace_id = ?1 AND unit_type = 'context' LIMIT 1",
            rusqlite::params![ws],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("vlm transcription must land as context unit");
    assert_eq!(t, "context");
    assert_eq!(u, "untrusted_corpus");
    assert!(delta.contains("红色色块"), "transcription must persist: {delta}");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn png_without_credentials_is_clear_rejection() {
    let dir = std::env::temp_dir().join(format!("cogmem-vlm-nokey-{}", ulid::Ulid::new()));
    let engine = Engine::open(&dir).expect("engine");
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    let state = AppState::new(engine, tokens);
    assert!(state.llm.is_none(), "no credentials → zero-LLM");
    let app = router(state.clone());

    let resp = app.oneshot(png_request(&state)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = body_json(resp).await;
    let msg = v.to_string();
    assert!(
        msg.contains("VLM") || msg.contains("image"),
        "rejection must name the cause: {msg}"
    );
    std::fs::remove_dir_all(&dir).ok();
}