//! 摄取后实体抽取锚定（知识图谱实体层）端到端：.md 摄取 → 后台 LLM 抽取
//! （mock 网关回实体 JSON）→ canonical_entities 去重入库 + ontology_anchor
//! 锚定边。抽取是 fire-and-forget 后台（不阻塞摄取、摄取仍同步 200），测试
//! 轮询 DB 候结果；无凭据 → 跳过抽取（fail-soft，铁律 8：文档簇仍在）。
//! 另覆盖回填端点 `POST /v1/graph/entities/backfill`（存量文档补抽）：
//! 无 LLM → 明确 400 拒绝；有 LLM → 逐文档抽取锚定、重复跑幂等。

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
                    "content": "[{\"name\":\"伍培境\",\"type\":\"人\",\"relations\":[{\"to\":\"卷屋科技\",\"type\":\"创立\"}]},{\"name\":\"卷屋科技\",\"type\":\"组织\"}]"},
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
    // 实体间关系边（同一次 LLM 调用顺带产出）
    let rel: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id=?1
               AND edge_family='ontology_anchor' AND edge_kind='创立'
               AND from_id IN (SELECT id FROM canonical_entities)
               AND to_id IN (SELECT id FROM canonical_entities)",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rel, 1, "关系边（伍培境—创立→卷屋科技）应入库");

    std::fs::remove_dir_all(&dir).ok();
}

/// 轮询至锚定边数达标（后台抽取 fire-and-forget，tokio sleep 让出运行时）。
async fn wait_edges(state: &AppState, target: i64, timeout_ms: u64) -> i64 {
    let ws = state.default_workspace();
    let mut n = 0;
    for _ in 0..(timeout_ms / 50).max(1) {
        if let Ok(conn) = state.engine.read_conn() {
            n = conn
                .query_row(
                    "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id=?1 AND edge_family='ontology_anchor'",
                    rusqlite::params![ws],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if n >= target {
                return n;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    n
}

/// 直接 SQL 播种文档单元（测试夹具，非用户路径）：模拟实体特性上线前落档的
/// 存量文档——无实体、无锚定边。gist/delta 含实体名，供锚定名匹配。
fn seed_backfill_docs(state: &AppState) {
    let conn = state.engine.read_conn().unwrap();
    let ws = state.default_workspace();
    let units = [
        ("backfill-a.md", 0, "伍培境演讲", "伍培境在卷屋科技讲了AI Agent。"),
        ("backfill-a.md", 1, "卷屋科技展望", "卷屋科技的未来规划。"),
        ("backfill-b.md", 0, "伍培境到访", "伍培境到访卷屋科技。"),
    ];
    for (file, i, gist, delta) in units {
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, delta, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, ?2, 'context', ?3, ?4, 'x', ?5, 'active', 't', 't', 't')",
            rusqlite::params![
                format!("seed_{file}_{i}"),
                ws,
                gist,
                delta,
                format!("ingest://{file}#{i}")
            ],
        )
        .unwrap();
    }
}

fn backfill_req(state: &AppState) -> Request<Body> {
    let admin = state.tokens.admin_token();
    Request::builder()
        .method("POST")
        .uri("/v1/graph/entities/backfill")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap()
}

#[tokio::test]
async fn backfill_extracts_existing_docs_and_is_idempotent() {
    let (state, dir) = test_env_with_mock_extractor();
    assert!(state.llm.is_some(), "credentials must build router");
    let app = router(state.clone());
    seed_backfill_docs(&state);

    let resp = app.clone().oneshot(backfill_req(&state)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "回填受理（抽取在后台）");
    let v = body_json(resp).await;
    assert_eq!(v["queued"], json!(2), "枚举出两篇存量文档");
    assert_eq!(v["merged"], json!(0), "治理归并数（mock 关系单向 → 0）");
    let docs = v["documents"].as_array().unwrap().clone();
    assert!(docs.contains(&json!("backfill-a.md")) && docs.contains(&json!("backfill-b.md")));

    // 两文档后台抽取完成：mentions a(3) + b(2) = 5，关系边 1（跨文档幂等）= 6
    let edges = wait_edges(&state, 6, 8000).await;
    assert_eq!(edges, 6, "两文档单元全部锚定 + 关系边");

    let conn = state.engine.read_conn().unwrap();
    let ws = state.default_workspace();
    let mentions: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id=?1
               AND edge_family='ontology_anchor' AND edge_kind='mentions'",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(mentions, 5);
    let rels: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id=?1
               AND edge_family='ontology_anchor' AND edge_kind='创立'",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rels, 1, "关系边仅写一次（跨文档幂等）");
    let ents: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM canonical_entities WHERE workspace_id=?1
               AND canonical_name IN ('伍培境','卷屋科技')",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ents, 2, "两文档同名实体去重为同一实体");

    // 幂等：重复回填零新增边、零新增实体
    let resp2 = app.oneshot(backfill_req(&state)).await.unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let _ = body_json(resp2).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let conn = state.engine.read_conn().unwrap();
    let edges2: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id=?1 AND edge_family='ontology_anchor'",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(edges2, 6, "二次回填幂等零新增");
    let ents2: i64 = conn
        .query_row("SELECT COUNT(*) FROM canonical_entities WHERE workspace_id=?1", rusqlite::params![ws], |r| r.get(0))
        .unwrap();
    assert_eq!(ents2, 2, "二次回填实体零新增");

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn backfill_without_llm_is_clearly_rejected() {
    let dir = std::env::temp_dir().join(format!("cogmem-ext-bfnollm-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::open(&dir).expect("engine");
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    let state = AppState::new(engine, tokens);
    assert!(state.llm.is_none(), "no credentials → zero-LLM");
    let app = router(state.clone());
    seed_backfill_docs(&state);

    let resp = app.oneshot(backfill_req(&state)).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "零 LLM 回填明确拒绝（铁律 8：显式管理动作不静默）"
    );
    let v = body_json(resp).await;
    assert!(
        v["error"].as_str().unwrap_or("").contains("LLM"),
        "错误信息如实说明依赖 LLM"
    );

    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let conn = state.engine.read_conn().unwrap();
    let edges: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id=?1 AND edge_family='ontology_anchor'",
            rusqlite::params![state.default_workspace()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(edges, 0, "拒绝后无任何写入");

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
    /// v2 回填限流收口（2026-12-14）：抽取并发受进程级信号量封顶
    /// （EXTRACT_MAX_CONCURRENCY=2，backfill 与摄取钩子共用）。mock 网关每次
    /// complete 持 250ms 并记并发峰值：6 文档 fire-and-forget 并发——无限流
    /// 峰值会是 6；限流后峰值必须 ≤2，且 6 文档最终全锚定（限流是背压非拒绝）。
    #[tokio::test]
    async fn extraction_concurrency_capped() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let inflight = std::sync::Arc::new(AtomicUsize::new(0));
        let peak = std::sync::Arc::new(AtomicUsize::new(0));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (fi, pk) = (inflight.clone(), peak.clone());
        // 每连接一线程：串行 accept 会让并发计数失真（客户端并发持连接、
        // 监听线程却逐个处理 → 峰值恒 1，测不出封顶）
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (fi, pk) = (fi.clone(), pk.clone());
                std::thread::spawn(move || {
                    use std::io::{Read, Write};
                    let mut stream = stream;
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
                    let n = fi.fetch_add(1, Ordering::SeqCst) + 1;
                    pk.fetch_max(n, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    fi.fetch_sub(1, Ordering::SeqCst);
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
                });
            }
        });
        let dir = std::env::temp_dir().join(format!("cogmem-cap-test-{}", ulid::Ulid::new()));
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
        let state = AppState::new(engine, tokens);
        assert!(state.llm.is_some(), "credentials must build router");
        let app = router(state.clone());

        for i in 0..6 {
            // 内容互异：摄取层按内容哈希去重幂等，近同文档会合并成 1 单元
            let md = format!("# 文档{i}\n伍培境在卷屋科技讲了 AI Agent，记录编号 {i}。\n");
            let resp = app
                .clone()
                .oneshot(ingest_req(&state, &format!("doc{i}.md"), &md))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let _ = body_json(resp).await;
        }
        // 候全 6 文档锚定（2 实体 × 6 单元 = 12 锚定边；限流下排队不拒绝）
        let ws = state.default_workspace();
        let mut edges = 0;
        for _ in 0..2400 {
            if let Ok(conn) = state.engine.read_conn() {
                edges = conn
                    .query_row(
                        "SELECT COUNT(*) FROM cognitive_edges
                         WHERE workspace_id=?1 AND edge_family='ontology_anchor'",
                        rusqlite::params![ws],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                if edges == 12 {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let (units, ents) = if let Ok(conn) = state.engine.read_conn() {
            let u: i64 = conn.query_row(
                "SELECT COUNT(*) FROM semantic_units WHERE workspace_id=?1 AND unit_type='context'",
                rusqlite::params![ws], |r| r.get(0)).unwrap_or(-1);
            let e: i64 = conn.query_row(
                "SELECT COUNT(*) FROM canonical_entities", [], |r| r.get(0)).unwrap_or(-1);
            (u, e)
        } else { (-1, -1) };
        eprintln!("DIAG edges={edges} units={units} entities={ents} peak={}", peak.load(Ordering::SeqCst));
        assert_eq!(edges, 12, "6 文档必须最终全锚定（限流是背压非拒绝）");
        let p = peak.load(Ordering::SeqCst);
        assert!(
            p >= 1 && p <= 2,
            "抽取并发峰值必须 ≤2（实际 {p}）；无限流时会是 6"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
