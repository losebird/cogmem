//! 薄文本层 PDF 视觉 OCR（2026-12-11 路径 B + 视觉波）集成测试：
//! parser-service（mock）返回页图 → 逐页 VLM 转录（mock 网关，OpenAI 方言）→
//! 逐页 Markdown 回灌标准管道（context/untrusted_corpus、parsed_by=vision-ocr、
//! 页节标题 page:N）；无凭据 = 清晰拒绝（铁律 8，与图片通道同 doctrine）。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_core::store::okf::base64_encode;
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// mock VLM 网关：按调用次序回不同转录（真实页各不同；相同文本会被 sha
/// 去重合并，故这里递增页号使每页可分）。OpenAI chat.completion 线形。
fn spawn_vlm_mock(base: &str) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = base.to_string();
    let call = std::sync::atomic::AtomicUsize::new(0);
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
            let n = call.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let content = if n == 0 {
                base.to_string()
            } else {
                format!("{base}（第{}页补充）", n + 1)
            };
            let resp = json!({
                "id": "chatcmpl-vlm", "object": "chat.completion", "created": 0,
                "model": "m-vlm",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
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
    port
}

/// mock parser-service：回薄文本层 PDF 的页图响应（vision_pages 契约）。
fn spawn_parser_mock(pages: Vec<String>) -> u16 {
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
                "document": {"filename": "deck.pdf", "md_content": ""},
                "vision_pages": pages,
                "vision": {"pages": pages.len(), "dpi": 150},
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
    port
}

fn test_env(parser_port: u16, with_creds: bool, vlm_port: Option<u16>) -> (AppState, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("cogmem-pdfvis-test-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&dir).unwrap();
    if with_creds {
        std::fs::write(
            dir.join("credentials.json"),
            json!({
                "provider": "custom",
                "api_key": "k-test",
                "reflex_model": "m-vlm",
                "synthesis_model": "m-vlm",
                "rerank": false,
                "base_url": format!("http://127.0.0.1:{}/v1", vlm_port.unwrap()),
                "bearer_auth": false,
            })
            .to_string(),
        )
        .unwrap();
    }
    std::fs::write(
        dir.join("parser-service.json"),
        json!({
            "provider": "docling",
            "base_url": format!("http://127.0.0.1:{parser_port}"),
            "timeout_secs": 60,
            "extensions": ["pdf"],
        })
        .to_string(),
    )
    .unwrap();
    let engine = Engine::open(&dir).expect("engine");
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    (AppState::new(engine, tokens), dir)
}

fn pdf_request(state: &AppState) -> Request<Body> {
    let admin = state.tokens.admin_token();
    let body = json!({
        "filename": "deck.pdf",
        "content_base64": base64_encode(b"%PDF-1.4 fake bytes"),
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

const TRANSCRIPTION: &str = "治理系统负责权限审批与红线拦截。";

#[tokio::test]
async fn image_based_pdf_via_vision_pages() {
    let vlm = spawn_vlm_mock(TRANSCRIPTION);
    let pages = vec![
        base64_encode(b"\x89PNG\r\n\x1a\npage1"),
        base64_encode(b"\x89PNG\r\n\x1a\npage2"),
    ];
    let parser = spawn_parser_mock(pages);
    let (state, dir) = test_env(parser, true, Some(vlm));
    assert!(state.llm.is_some(), "credentials must build router");
    let app = router(state.clone());

    // 异步任务模型：POST 立即回 202 + 任务回执（不阻塞逐页转录）
    let resp = app.clone().oneshot(pdf_request(&state)).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::ACCEPTED,
        "vision ingest must be accepted as an async task"
    );
    let v = body_json(resp).await;
    let task_id = v["task_id"].as_str().expect("task_id receipt").to_string();
    assert_eq!(v["status"], "transcribing");
    assert_eq!(v["pages_total"], 2);

    // 轮询任务至终态（后台转录 + 落库），带上限防挂死
    let admin = state.tokens.admin_token().to_string();
    let mut task = Value::Null;
    for _ in 0..200 {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/v1/ingest/tasks/{task_id}"))
                    .header("authorization", format!("Bearer {admin}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        task = body_json(r).await;
        let st = task["status"].as_str().unwrap_or("");
        if st == "done" || st == "failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(task["status"], "done", "task must complete: {task}");
    assert_eq!(task["pages_done"], 2);
    assert_eq!(task["result"]["parsed_by"], "vision-ocr", "{task}");

    // 落档面：逐页一节（page:N 标题）→ 2 个 context 单元，转录全文入 delta
    let conn = state.engine.read_conn().unwrap();
    let ws = state.default_workspace();
    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT gist, trust_tier, delta FROM semantic_units
                  WHERE workspace_id = ?1 AND unit_type = 'context'
                  ORDER BY created_at, id",
            )
            .unwrap();
        stmt.query_map(rusqlite::params![ws], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap()
    };
    assert_eq!(rows.len(), 2, "one unit per page section: {rows:?}");
    // 页节顺序不假定（created_at/id 不保证页序）——两页标记各在其一即可
    let gists: Vec<&str> = rows.iter().map(|(g, _, _)| g.as_str()).collect();
    assert!(gists.iter().any(|g| g.contains("page:1")), "{gists:?}");
    assert!(gists.iter().any(|g| g.contains("page:2")), "{gists:?}");
    for (_, tier, delta) in &rows {
        assert_eq!(tier, "untrusted_corpus");
        assert!(delta.contains("权限审批"), "transcription must persist: {delta}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn unknown_task_id_is_clear_rejection() {
    let (state, dir) = test_env(1, false, None); // parser port 1 (unused), no creds
    let app = router(state.clone());
    let admin = state.tokens.admin_token().to_string();
    let r = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/ingest/tasks/does-not-exist")
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let v = body_json(r).await;
    assert!(v.to_string().contains("unknown"), "must name the cause: {v}");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn image_based_pdf_without_credentials_is_clear_rejection() {
    let vlm = spawn_vlm_mock(TRANSCRIPTION); // 不会被调用，仅占位端口
    let pages = vec![base64_encode(b"\x89PNG\r\n\x1a\npage1")];
    let parser = spawn_parser_mock(pages);
    let (state, dir) = test_env(parser, false, Some(vlm));
    assert!(state.llm.is_none(), "no credentials → zero-LLM");
    let app = router(state.clone());

    let resp = app.oneshot(pdf_request(&state)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = body_json(resp).await;
    let msg = v.to_string();
    assert!(
        msg.contains("VLM") || msg.contains("image-based"),
        "rejection must name the cause: {msg}"
    );
    std::fs::remove_dir_all(&dir).ok();
}