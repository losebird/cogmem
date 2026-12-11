//! 实体辅助检索端到端：GET /v1/search 查询命中实体名 → 锚定单元补召回
//! （via_entity 归因，词面零重叠也召回；文档单元与记忆单元同口径——
//! 记忆↔文档实体桥接的检索侧）；POST /v1/cognition/context-pack
//! 查询命中文档实体 → doc_entities（关系 + 锚定单元）；无命中 → 无扩展/不序列化。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use http_body_util::BodyExt;
use rusqlite::params;
use serde_json::{json, Value};
use tower::ServiceExt;

fn pct(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// 临时 home + SQL 播种：单元词面不含 ACME（FTS 亦不命中）+ 实体 ACME/Beta
/// + mentions/关系边——查询「ACME」纯词面零命中，只能经实体扩展召回。
fn test_env() -> (AppState, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("cogmem-earch-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::open(&dir).expect("engine");
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    let state = AppState::new(engine, tokens);
    let conn = state.engine.read_conn().unwrap();
    conn.execute(
        "INSERT INTO semantic_units (id, workspace_id, unit_type, gist, delta, content_sha256, origin_uri, lifecycle_state, created_at, updated_at, last_accessed_at)
         VALUES ('u0', 'default', 'context', '采购制度说明', '', 'x', 'ingest://doc.md#0', 'active', 't', 't', 't')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO search_fts (kind, ref_id, workspace_id, content, raw)
         VALUES ('semantic', 'u0', 'default', '采购制度说明', '采购制度说明')",
        [],
    )
    .unwrap();
    // 记忆单元（learning/verified_memory）：无 FTS 行（词面零命中口径不变）
    // + 实体锚定边——实体扩展应同样召回（记忆↔文档实体桥接）
    conn.execute(
        "INSERT INTO semantic_units (id, workspace_id, unit_type, gist, delta, content_sha256, origin_uri, lifecycle_state, trust_tier, created_at, updated_at, last_accessed_at)
         VALUES ('um1', 'default', 'learning', '用户偏好 ACME 的报表格式', '', 'x', 'observe://evt-1', 'active', 'verified_memory', 't', 't', 't')",
        [],
    )
    .unwrap();
    for (id, name, ty) in [("e_acme", "ACME", "组织"), ("e_beta", "Beta", "组织")] {
        conn.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES (?1, 'default', ?2, ?3, '[]', '{}', 't')",
            params![id, ty, name],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
         VALUES ('ce1', 'default', 'u0', 'e_acme', 'ontology_anchor', 'mentions', 0.8, 't')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
         VALUES ('ce2', 'default', 'e_acme', 'e_beta', 'ontology_anchor', '创立', 0.7, 't')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
         VALUES ('ce3', 'default', 'um1', 'e_acme', 'ontology_anchor', 'mentions', 0.8, 't')",
        [],
    )
    .unwrap();
    (state, dir)
}

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test]
async fn search_expands_entity_anchored_units() {
    let (state, dir) = test_env();
    let app = router(state.clone());
    let admin = state.tokens.admin_token();

    // 查询「ACME 发布」：FTS 词面零命中 → 仅实体扩展补召回
    let uri = format!("/v1/search?q={}", pct("ACME 发布"));
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(&uri)
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    let hits = v["hits"].as_array().unwrap().clone();
    assert_eq!(hits.len(), 2, "文档单元 + 记忆单元同经实体扩展补召回（桥接）");
    assert_eq!(hits[0]["ref_id"], "u0");
    assert_eq!(hits[0]["via_entity"], "ACME");
    assert_eq!(hits[1]["ref_id"], "um1");
    assert_eq!(hits[1]["via_entity"], "ACME");

    // 查询不命中实体 → 无扩展（词面也不命中 → 空）
    let uri = format!("/v1/search?q={}", pct("毫不相关查询"));
    let r = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(&uri)
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["hits"].as_array().unwrap().len(), 0);

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn context_pack_includes_doc_entities() {
    let (state, dir) = test_env();
    let app = router(state.clone());
    let admin = state.tokens.admin_token();

    let body = json!({ "workspace_id": "default", "query": "ACME" });
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/cognition/context-pack")
                .header("authorization", format!("Bearer {admin}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    let des = v["doc_entities"].as_array().unwrap().clone();
    assert_eq!(des.len(), 1, "查询命中文档实体");
    assert_eq!(des[0]["canonical_name"], "ACME");
    assert_eq!(des[0]["relations"][0]["rel"], "创立");
    assert_eq!(des[0]["relations"][0]["peer_name"], "Beta");
    assert_eq!(des[0]["anchored_units"][0]["id"], "u0");

    // 无命中查询 → doc_entities 不序列化（skip_if_empty）
    let body = json!({ "workspace_id": "default", "query": "毫不相关" });
    let r = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/cognition/context-pack")
                .header("authorization", format!("Bearer {admin}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let v = body_json(r).await;
    assert!(v.get("doc_entities").is_none(), "无命中不序列化");

    std::fs::remove_dir_all(&dir).ok();
}