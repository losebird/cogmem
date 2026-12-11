//! parser-service（Docling 适配器，SPEC §3.1.2 可选远端解析服务）集成测试：
//! PDF → 解析服务 → Markdown → 标准摄取管道（untrusted_corpus 落档、全文持久化）；
//! 以及未配置 / 服务报错 / 不可达三条降级边界（铁律 8）。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_core::store::okf::base64_encode;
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
    let dir = std::env::temp_dir().join(format!("cogmem-psvc-test-{}", ulid::Ulid::new()));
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

/// mock docling-serve（手写 HTTP 线程，不引入 axum::serve 依赖面）：
/// 校验 X-Api-Key（配置了才校验），按 mode 返回 ConvertDocumentResponse
/// 形态 JSON（0=成功）或 500（1）。
fn spawn_mock(api_key: Option<&str>, mode: u8) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let expected = api_key.map(|s| s.to_string());
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let mut stream = match stream {
                Ok(s) => s,
                Err(_) => continue,
            };
            // 读请求头（至 \r\n\r\n）
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {
                buf.push(byte[0]);
                if buf.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let headers = String::from_utf8_lossy(&buf).to_ascii_lowercase();
            // 按 content-length 读完 body（不校验 multipart 内容，客户端契约由 reqwest 保证）
            let clen: usize = headers
                .lines()
                .find(|l| l.starts_with("content-length:"))
                .and_then(|l| l.split(':').nth(1))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            if clen > 0 {
                let mut body = vec![0u8; clen];
                let _ = stream.read_exact(&mut body);
            }
            let has_key = headers.contains("x-api-key:");
            let (status, payload) = if expected.is_some() && !has_key {
                ("401 Unauthorized", r#"{"detail":"bad key"}"#.to_string())
            } else if mode == 1 {
                ("500 Internal Server Error", "boom".to_string())
            } else {
                (
                    "200 OK",
                    json!({
                        "document": {"filename": "x.pdf", "md_content": "# 采购制度\n\n报销需总监审批。\n"},
                        "status": "success",
                        "errors": [],
                        "processing_time": 0.1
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

fn write_cfg(dir: &std::path::Path, base_url: &str, api_key: Option<&str>) {
    let v = json!({
        "provider": "docling",
        "base_url": base_url,
        "api_key": api_key,
        "timeout_secs": 15,
        "extensions": ["pdf"],
    });
    std::fs::write(dir.join("parser-service.json"), v.to_string()).unwrap();
}

fn pdf_body() -> Value {
    json!({"filename": "报告.pdf", "content_base64": base64_encode(b"%PDF-1.4 fake bytes")})
}

/// 主链路：pdf → mock Docling → Markdown 落档（context/untrusted_corpus/
/// 全文入 delta）→ 响应带 parsed_by。mock 同时验证 X-Api-Key 被送达。
#[tokio::test]
async fn pdf_via_docling_service_ingests_searchable_markdown() {
    let mock = spawn_mock(Some("k123"), 0);
    let env = test_env();
    write_cfg(&env.dir, &mock, Some("k123"));
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    let resp = app
        .oneshot(req(
            "POST",
            "/v1/ingest/document",
            Some(admin),
            Some(pdf_body()),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["parsed_by"], "docling", "{v}");
    assert!(v["inserted"].as_u64().unwrap() >= 1, "{v}");

    // 落档面：context + untrusted_corpus + 全文入 delta（Markdown 正文持久化）
    let conn = env.state.engine.read_conn().unwrap();
    let ws = env.state.default_workspace();
    let (t, u, delta): (String, String, String) = conn
        .query_row(
            "SELECT unit_type, trust_tier, delta FROM semantic_units
              WHERE workspace_id = ?1 AND unit_type = 'context' LIMIT 1",
            rusqlite::params![ws],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("parsed markdown must land as context unit");
    assert_eq!(t, "context");
    assert_eq!(u, "untrusted_corpus");
    assert!(delta.contains("总监审批"), "full text must persist: {delta}");
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 未配置服务：pdf 走 core 清晰拒绝（铁律 8 —— Zero-LLM 管道不变）。
#[tokio::test]
async fn pdf_without_service_config_is_clear_rejection() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());
    let resp = app
        .oneshot(req(
            "POST",
            "/v1/ingest/document",
            Some(admin),
            Some(pdf_body()),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = body_json(resp).await;
    let msg = v.to_string();
    assert!(
        msg.contains("parser service") || msg.contains("PDF"),
        "rejection must name the cause: {msg}"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 服务报错（500）与不可达：如实报错，不静默降级。
#[tokio::test]
async fn service_error_and_unreachable_report_honestly() {
    let mock = spawn_mock(None, 1);
    let env = test_env();
    write_cfg(&env.dir, &mock, None);
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());
    let resp = app
        .oneshot(req(
            "POST",
            "/v1/ingest/document",
            Some(admin),
            Some(pdf_body()),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = body_json(resp).await;
    assert!(v.to_string().contains("500"), "{v}");
    std::fs::remove_dir_all(&env.dir).ok();

    // 不可达：discard 端口（连接拒绝）
    let env2 = test_env();
    write_cfg(&env2.dir, "http://127.0.0.1:9", None);
    let admin2 = env2.state.tokens.admin_token();
    let app2 = router(env2.state.clone());
    let resp = app2
        .oneshot(req(
            "POST",
            "/v1/ingest/document",
            Some(admin2),
            Some(pdf_body()),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = body_json(resp).await;
    assert!(v.to_string().contains("unreachable"), "{v}");
    std::fs::remove_dir_all(&env2.dir).ok();
}

// ── 解析链健康探测端点（GET /v1/settings/parser-service/health） ──────────
// daemon 实探 wrapper /health（wrapper 自活探 docling 回 docling_up），一次报
// 全链存活；供 UI/运维可见「配置在不在」之外的「链活不活」。

/// mock wrapper：GET /health 回 {ok, docling_up}（GET 无体，读到头尾即回）。
fn spawn_health_mock(docling_up: bool) -> String {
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
            let payload = json!({"ok": true, "docling": "http://mock", "docling_up": docling_up})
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

/// 已配置 + 链健康：报 configured/wrapper_up/docling_up 全 true。
#[tokio::test]
async fn health_endpoint_reports_healthy_chain() {
    let mock = spawn_health_mock(true);
    let env = test_env();
    write_cfg(&env.dir, &mock, None);
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());
    let resp = app
        .oneshot(req(
            "GET",
            "/v1/settings/parser-service/health",
            Some(admin),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["configured"], true, "{v}");
    assert_eq!(v["wrapper_up"], true, "{v}");
    assert_eq!(v["docling_up"], true, "{v}");
    // 看门狗块恒在（测试 harness 不 spawn 看门狗任务 → enabled=false 如实）
    assert!(v["watchdog"].is_object(), "{v}");
    assert_eq!(v["watchdog"]["enabled"], false, "{v}");
    std::fs::remove_dir_all(&env.dir).ok();
}

/// docling 挂（wrapper 活）：wrapper_up=true 但 docling_up=false（如实分报）。
#[tokio::test]
async fn health_endpoint_reports_docling_down() {
    let mock = spawn_health_mock(false);
    let env = test_env();
    write_cfg(&env.dir, &mock, None);
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());
    let resp = app
        .oneshot(req(
            "GET",
            "/v1/settings/parser-service/health",
            Some(admin),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["wrapper_up"], true, "{v}");
    assert_eq!(v["docling_up"], false, "{v}");
    std::fs::remove_dir_all(&env.dir).ok();
}

/// wrapper 不可达：wrapper_up=false（如实，不抛错拖垮状态端点 → 仍 200）。
#[tokio::test]
async fn health_endpoint_reports_wrapper_down() {
    let env = test_env();
    write_cfg(&env.dir, "http://127.0.0.1:9", None); // discard 端口，连接拒绝
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());
    let resp = app
        .oneshot(req(
            "GET",
            "/v1/settings/parser-service/health",
            Some(admin),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["configured"], true, "{v}");
    assert_eq!(v["wrapper_up"], false, "{v}");
    assert_eq!(v["docling_up"], false, "{v}");
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 未配置：configured=false（不探测）。
#[tokio::test]
async fn health_endpoint_unconfigured() {
    let env = test_env();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());
    let resp = app
        .oneshot(req(
            "GET",
            "/v1/settings/parser-service/health",
            Some(admin),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["configured"], false, "{v}");
    std::fs::remove_dir_all(&env.dir).ok();
}