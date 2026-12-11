//! 摄取后实体抽取锚定（知识图谱实体层）端到端：.md 摄取 → 后台 LLM 抽取
//! （mock 网关回实体 JSON）→ canonical_entities 去重入库 + ontology_anchor
//! 锚定边。抽取是 fire-and-forget 后台（不阻塞摄取、摄取仍同步 200），测试
//! 轮询 DB 候结果；无凭据 → 跳过抽取（fail-soft，铁律 8：文档簇仍在）。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_core::store::okf::base64_encode;
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// 临时 home + 指向 mock 网关的 custom 凭据（complete 返回实体 JSON 数组）。
fn test_env_with_mock_extractor() -> (AppState, std::path::PathBuf) {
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
                "id": "chatcmpl-ext", "object": "chat.completion", "created": 0, "model": "m-ext",
                "choices": [{"index": 0, "message": {"role": "assistant",
                    "content": "[{\"name\":\"伍培境\",\"type\":\"人\"},{\"name\":\"卷屋科技\",\"type\":\"组织\"}]"},
                    "finish_reason": "stop"}],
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
    let dir = std::env::temp_dir().join(format!("cogmem-ext-test-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("credentials.json"),
        json!({
            "provider": "custom", "api_key": "k-test",
            "reflex_model": "m-ext", "synthesis_model": "m-ext", "rerank": false,
            "base_url": format!("http://127.0.0.1:{port}/v1"), "bearer_auth": false,
        })
        .to_string(),
    )
    .unwrap();
    let engine = Engine::open(&dir).expect("engine");
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    (AppState::new(engine, tokens), dir)
}

fn ingest_req(state: &AppState, filename: &str, md: &str) -> Request<Body> {
    let admin = state.tokens.admin_token();
    let body = json!({"filename": filename, "content_base64": base64_encode(md.as_bytes())});
    let mut b = Request::builder().method("POST").uri("/v1/ingest/document");
    b = b.header("authorization", format!("Bearer {admin}"));
    b = b.header("content-type", "application/json");
    b.body(Body::from(body.to_string())).unwrap()
}

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

/// 轮询 DB 候后台锚定结果（抽取 fire-and-forget，用 tokio sleep 让出运行时
/// 使后台任务推进——不能 thread::sleep 阻塞 current-thread 运行时）。
async fn wait_anchor_edges(state: &AppState, timeout_ms: u64) -> i64 {
    let ws = state.default_workspace();
    let mut n = 0;
    for _ in 0..(timeout_ms / 25).max(1) {
        if let Ok(conn) = state.engine.read_conn() {
            n = conn
                .query_row(
                    "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id=?1 AND edge_family='ontology_anchor'",
                    rusqlite::params![ws],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if n > 0 {
                return n;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    n
}

#[tokio::test]
async fn ingest_markdown_extracts_and_anchors_entities() {
    let (state, dir) = test_env_with_mock_extractor();
    assert!(state.llm.is_some(), "credentials must build router");
    let app = router(state.clone());
    let md = "# 演讲\n\n## 第一节\n伍培境在卷屋科技讲了 AI Agent。\n\n## 第二节\n卷屋科技的未来。\n";

    let resp = app.oneshot(ingest_req(&state, "talk.md", md)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "摄取本身同步成功（200），抽取在后台");
    let _ = body_json(resp).await;

    let edges = wait_anchor_edges(&state, 8000).await;
    assert!(edges > 0, "后台抽取应产出 ontology_anchor 锚定边");

    let conn = state.engine.read_conn().unwrap();
    let ws = state.default_workspace();
    // 两实体入库（伍培境=人、卷屋科技=组织）
    let ent_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM canonical_entities WHERE workspace_id=?1 AND canonical_name IN ('伍培境','卷屋科技')",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ent_count, 2, "两实体应入库");
    // 锚定边 from 端是文档单元、to 端是实体
    let unit_side: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id=?1 AND edge_family='ontology_anchor'
               AND from_id IN (SELECT id FROM semantic_units WHERE unit_type='context')
               AND to_id IN (SELECT id FROM canonical_entities)",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap();
    assert!(unit_side > 0, "锚定边应连 文档单元↔实体");

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn no_llm_ingest_succeeds_without_extraction() {
    let dir = std::env::temp_dir().join(format!("cogmem-ext-nollm-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::open(&dir).expect("engine");
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    let state = AppState::new(engine, tokens);
    assert!(state.llm.is_none(), "no credentials → zero-LLM");

    let app = router(state.clone());
    let md = "# 演讲\n\n## 第一节\n伍培境在卷屋科技。\n";
    let resp = app.oneshot(ingest_req(&state, "talk.md", md)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "无 LLM 摄取仍成功（fail-soft）");
    let _ = body_json(resp).await;

    // 稍候确认无锚定边（抽取跳过），但单元已落档
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let conn = state.engine.read_conn().unwrap();
    let ws = state.default_workspace();
    let edges: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id=?1 AND edge_family='ontology_anchor'",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(edges, 0, "无 LLM → 跳过抽取，无锚定边");
    let units: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM semantic_units WHERE workspace_id=?1 AND unit_type='context'",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap();
    assert!(units >= 1, "文档单元仍落档");

    std::fs::remove_dir_all(&dir).ok();
}