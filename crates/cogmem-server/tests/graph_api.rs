//! P5 知识图谱 REST 黄金测试：能力分级（401/403）、重算触发器、
//! 总览/社区/节点详情读取、词表与消歧子 tab 数据源。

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
    let dir = std::env::temp_dir().join(format!("cogmem-graph-test-{}", ulid::Ulid::new()));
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

fn req(method: &str, uri: &str, token: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::from("")).unwrap()
}

/// POST 一律带 JSON 空体（`Json<Option<..>>` 不接受空 body）。
fn post_json(uri: &str, token: Option<&str>) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {}", token.unwrap_or("")))
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap()
}

/// 直接 SQL 播种 fixture（测试夹具，非用户路径；用户路径由 recompute 触发器证明）。
/// gist 互不相关（Dice < 关联阈值）：recompute 的关联边回填不产生计划外边。
fn seed(env: &TestEnv) {
    let conn = env.state.engine.read_conn().unwrap();
    let gists = [
        ("n0", "采购付款红线制度"),
        ("n1", "物流跟踪节点说明"),
        ("n2", "发票税率计算规则"),
        ("n3", "仓库盘点作业指导"),
        ("n4", "供应商资质审查"),
        ("n5", "设备维护计划"),
        ("n9", "毫不相关话题"),
    ];
    for (id, gist) in gists {
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'default', 'fact', ?2, 'x', 't', 'active', 't', 't', 't')",
            rusqlite::params![id, gist],
        )
        .unwrap();
    }
    let edges = [
        ("n0", "n1"), ("n1", "n2"), ("n0", "n2"),
        ("n3", "n4"), ("n4", "n5"), ("n3", "n5"),
    ];
    for (i, (f, t)) in edges.iter().enumerate() {
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES (?1, 'default', ?2, ?3, 'lineage', 'confirms', 't')",
            rusqlite::params![format!("ce_g{i}"), f, t],
        )
        .unwrap();
    }
}

#[tokio::test]
async fn graph_scope_enforcement() {
    let env = test_env();
    let app = router(env.state.clone());

    // 无令牌 → 401
    let r = app.clone().oneshot(req("GET", "/v1/graph/overview", None)).await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // read_only：可读总览，不可重算
    let ro = env.state.tokens.read_only_token();
    let r = app.clone().oneshot(req("GET", "/v1/graph/overview", Some(ro))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(req("POST", "/v1/graph/communities/recompute", Some(ro)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // agent_standard 同样不可重算
    let ag = env.state.tokens.agent_standard_token();
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/communities/recompute", Some(ag)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn graph_recompute_overview_and_detail() {
    let env = test_env();
    seed(&env);
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token();

    // 重算触发器（admin）
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/communities/recompute", Some(admin)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["nodes"], 7);
    assert_eq!(v["edges"], 6);
    assert_eq!(v["communities"], 2);

    // 总览：社区已分配、孤立节点 -1
    let r = app.clone().oneshot(req("GET", "/v1/graph/overview", Some(admin))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    let nodes = v["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 7);
    let community_of = |id: &str| -> i64 {
        nodes
            .iter()
            .find(|n| n["id"] == id)
            .unwrap()["community"]
            .as_i64()
            .unwrap()
    };
    assert_eq!(community_of("n0"), community_of("n1"));
    assert_eq!(community_of("n0"), community_of("n2"));
    assert_ne!(community_of("n0"), community_of("n3"));
    assert_eq!(community_of("n9"), -1);
    assert_eq!(v["edges"].as_array().unwrap().len(), 6);

    // 社区列表
    let r = app.clone().oneshot(req("GET", "/v1/graph/communities", Some(admin))).await.unwrap();
    let v = body_json(r).await;
    let cs = v["communities"].as_array().unwrap();
    assert_eq!(cs.len(), 2);
    assert_eq!(cs[0]["size"], 3);

    // 节点详情：出边 2、入边 0
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/node/n0", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["node"]["id"], "n0");
    assert_eq!(v["outgoing"].as_array().unwrap().len(), 2);
    assert_eq!(v["incoming"].as_array().unwrap().len(), 0);

    // 未知节点 → 4xx
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/node/nope", Some(admin)))
        .await
        .unwrap();
    assert!(r.status().is_client_error());

    // 子 tab 数据源（空库也须 200）
    let r = app.clone().oneshot(req("GET", "/v1/graph/objects", Some(admin))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(body_json(r).await["objects"], json!([]));
    let r = app.clone().oneshot(req("GET", "/v1/graph/entities", Some(admin))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["entities"], json!([]));
    assert_eq!(v["xrefs"], json!([]));

    // 同步连接器结构触发器（read_only 即可）
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/sync-connectors", Some(env.state.tokens.read_only_token())))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert!(v.get("systems").is_some());
    assert_eq!(v["links"], 0);
    std::fs::remove_dir_all(&env.dir).ok();
}

/// 口径统一（直接 SQL 播种 fixture）：crystal 边计入总览；节点详情的家族集
/// 与总览一致；白名单外家族与 removed 对端边两处都不可见。
#[tokio::test]
async fn graph_caliber_unified_across_overview_and_detail() {
    let env = test_env();
    let conn = env.state.engine.read_conn().unwrap();
    // gist 互不相关（Dice < 阈值）：recompute 的关联边回填不会给本测试
    // 添加计划外边，口径断言只针对手工播种的边
    let unit = |id: &str, state: &str, gist: &str| {
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'default', 'fact', ?2, 'x', 't', ?3, 't', 't', 't')",
            rusqlite::params![id, gist, state],
        )
        .unwrap();
    };
    unit("u_src", "active", "供应商资质审查流程");
    unit("u_crys", "active", "物流跟踪节点说明");
    unit("u_l1", "active", "发票税率计算规则");
    unit("u_l2", "active", "仓库盘点作业指导");
    unit("u_old", "removed", "设备维护计划");
    let edge = |eid: &str, f: &str, t: &str, family: &str| {
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES (?1, 'default', ?2, ?3, ?4, 'confirms', 't')",
            rusqlite::params![eid, f, t, family],
        )
        .unwrap();
    };
    edge("ce_c1", "u_src", "u_crys", "crystal"); // 可见：两端 active
    edge("ce_l1", "u_l1", "u_l2", "lineage"); // 可见
    edge("ce_e1", "u_l1", "u_old", "evolves"); // 隐藏：对端 removed
    edge("ce_o1", "u_crys", "u_l1", "ontology_anchor"); // 可见：ontology_anchor 已入图视图白名单（实体锚定）
    drop(conn);

    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token();

    // 重算：只计可见的 3 条（crystal + lineage + ontology_anchor；evolves 对端 removed 不计）
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/communities/recompute", Some(admin)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["edges"], 3, "crystal/lineage/ontology_anchor 应计入重算");

    // 总览：3 条边，家族 = {crystal, lineage, ontology_anchor}
    let r = app.clone().oneshot(req("GET", "/v1/graph/overview", Some(admin))).await.unwrap();
    let v = body_json(r).await;
    let ov_edges = v["edges"].as_array().unwrap();
    assert_eq!(ov_edges.len(), 3);
    let mut families: Vec<&str> = ov_edges.iter().map(|e| e["family"].as_str().unwrap()).collect();
    families.sort_unstable();
    assert_eq!(families, vec!["crystal", "lineage", "ontology_anchor"]);

    // 节点详情与总览同节点家族集相等（口径不漂移）
    let overview_families = |id: &str| -> Vec<String> {
        let mut out: Vec<String> = ov_edges
            .iter()
            .filter(|e| e["source"] == id || e["target"] == id)
            .map(|e| e["family"].as_str().unwrap().to_string())
            .collect();
        out.sort();
        out
    };
    let detail_families = |v: &Value| -> Vec<String> {
        let mut out: Vec<String> = v["outgoing"]
            .as_array()
            .unwrap()
            .iter()
            .chain(v["incoming"].as_array().unwrap())
            .map(|e| e["family"].as_str().unwrap().to_string())
            .collect();
        out.sort();
        out
    };

    for node in ["u_src", "u_crys", "u_l1"] {
        let r = app
            .clone()
            .oneshot(req("GET", &format!("/v1/graph/node/{node}"), Some(admin)))
            .await
            .unwrap();
        let v = body_json(r).await;
        assert_eq!(
            detail_families(&v),
            overview_families(node),
            "节点 {node} 详情家族集应与总览一致"
        );
    }

    // u_src 详情：唯一出边是 crystal
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/node/u_src", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["outgoing"].as_array().unwrap().len(), 1);
    assert_eq!(v["outgoing"][0]["family"], "crystal");
    assert_eq!(v["incoming"].as_array().unwrap().len(), 0);

    // u_l1 详情：evolves→removed 对端不可见，只剩 lineage
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/node/u_l1", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    let fams: Vec<&str> = v["outgoing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["family"].as_str().unwrap())
        .collect();
    assert_eq!(fams, vec!["lineage"], "removed 对端的 evolves 边应被口径排除");

    // u_crys 详情：ontology_anchor 现已入白名单 → 出边 u_crys→u_l1 可见
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/node/u_crys", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["outgoing"].as_array().unwrap().len(), 1);
    assert_eq!(v["outgoing"][0]["family"], "ontology_anchor");
    assert_eq!(v["incoming"].as_array().unwrap().len(), 1);
    assert_eq!(v["incoming"][0]["family"], "crystal");

    std::fs::remove_dir_all(&env.dir).ok();
}

/// 重算回填 associate 边：同会话相关单位点亮总览（family=associate，
/// 节点详情同口径），孤立单位不连。
#[tokio::test]
async fn graph_recompute_backfills_associate_edges() {
    let env = test_env();
    {
        let conn = env.state.engine.read_conn().unwrap();
        for (id, gist, origin) in [
            ("as_a", "采购付款红线制度", "thread://thr-x"),
            ("as_b", "特批过审补充条款", "thread://thr-x"),
            ("as_c", "毫不相关的物流话题", "doc://y"),
        ] {
            conn.execute(
                "INSERT INTO semantic_units
                 (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
                  lifecycle_state, created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'default', 'learning', ?2, 'x', ?3, 'active', 't', 't', 't')",
                rusqlite::params![id, gist, origin],
            )
            .unwrap();
        }
    }

    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token();

    // 重算：回填 1 条同会话关联边并聚成 1 个社区
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/communities/recompute", Some(admin)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["linked"], 1);
    assert_eq!(v["edges"], 1);
    assert_eq!(v["communities"], 1);

    // 总览：associate 边可见（family/kind 如实）
    let r = app.clone().oneshot(req("GET", "/v1/graph/overview", Some(admin))).await.unwrap();
    let v = body_json(r).await;
    let edges = v["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0]["family"], "associate");
    assert_eq!(edges[0]["kind"], "related");

    // 节点详情同口径：as_a 一条出边
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/node/as_a", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["outgoing"].as_array().unwrap().len(), 1);
    assert_eq!(v["outgoing"][0]["family"], "associate");

    std::fs::remove_dir_all(&env.dir).ok();
}

/// 知识图谱实体层：unit↔entity 锚定（ontology_anchor）后，overview 应显示
/// 实体节点（unit_type="entity"、label=canonical_name）+ 锚定边；实体节点详情
/// 可查（入边锚定指向相连文档单元）。验证「文档→实体」在图视图可见。
#[tokio::test]
async fn graph_entity_nodes_and_anchor_edges() {
    let env = test_env();
    {
        let conn = env.state.engine.read_conn().unwrap();
        conn.execute(
            "INSERT INTO semantic_units (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES ('u1', 'default', 'context', '伍培境演讲', 'x', 'ingest://talk.md#0', 'active', 't', 't', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_wupeijing', 'default', '人', '伍培境', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES ('ce_a1', 'default', 'u1', 'ent_wupeijing', 'ontology_anchor', 'mentions', 't')",
            [],
        )
        .unwrap();
        // 第二实体 + 其锚定边 + 实体间关系边（伍培境—创立→卷屋科技）
        conn.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_juanwu', 'default', '组织', '卷屋科技', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
             VALUES ('ce_a2', 'default', 'u1', 'ent_juanwu', 'ontology_anchor', 'mentions', 0.8, 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
             VALUES ('ce_r1', 'default', 'ent_wupeijing', 'ent_juanwu', 'ontology_anchor', '创立', 0.7, 't')",
            [],
        )
        .unwrap();
        // 仅关系边实体（无 mentions 边）：新口径下仍入节点集、关系边不被悬空过滤
        conn.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_lone', 'default', '产品', '孤实体产品', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
             VALUES ('ce_r2', 'default', 'ent_juanwu', 'ent_lone', 'ontology_anchor', '所属', 0.7, 't')",
            [],
        )
        .unwrap();
    }

    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token();

    // 总览：实体节点（unit_type=entity、label=canonical_name）+ 锚定边（unit→entity）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/overview", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    let nodes = v["nodes"].as_array().unwrap();
    let ent_node = nodes
        .iter()
        .find(|n| n["id"] == "ent_wupeijing")
        .expect("实体节点应入总览");
    assert_eq!(ent_node["unit_type"], "entity");
    assert_eq!(ent_node["gist"], "伍培境");
    let edges = v["edges"].as_array().unwrap();
    let anchor = edges
        .iter()
        .find(|e| e["family"] == "ontology_anchor" && e["kind"] == "mentions")
        .expect("锚定边应入总览");
    assert_eq!(anchor["source"], "u1");
    assert_eq!(anchor["target"], "ent_wupeijing");
    // 实体↔entity 关系边（kind=关系词）同入总览
    let rel = edges
        .iter()
        .find(|e| e["family"] == "ontology_anchor" && e["kind"] == "创立")
        .expect("关系边应入总览");
    assert_eq!(rel["source"], "ent_wupeijing");
    assert_eq!(rel["target"], "ent_juanwu");
    // 仅关系边实体（无 mentions 边）按新口径入节点集，其关系边不被过滤
    let lone = nodes
        .iter()
        .find(|n| n["id"] == "ent_lone")
        .expect("仅关系边实体应入总览");
    assert_eq!(lone["unit_type"], "entity");
    assert!(
        edges.iter().any(|e| e["family"] == "ontology_anchor" && e["kind"] == "所属"
            && e["source"] == "ent_juanwu" && e["target"] == "ent_lone"),
        "关系边两端都在节点集内"
    );

    // 实体节点详情：入边锚定指向相连文档单元；出边 = 关系边（对端实体）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/node/ent_wupeijing", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["node"]["unit_type"], "entity");
    assert_eq!(v["node"]["gist"], "伍培境");
    let outgoing = v["outgoing"].as_array().unwrap();
    assert_eq!(outgoing.len(), 1, "实体出边应只有关系边");
    assert_eq!(outgoing[0]["peer_id"], "ent_juanwu");
    assert_eq!(outgoing[0]["peer_type"], "entity");
    assert_eq!(outgoing[0]["kind"], "创立");
    let incoming = v["incoming"].as_array().unwrap();
    assert_eq!(incoming.len(), 1, "实体详情应显示相连文档单元");
    assert_eq!(incoming[0]["peer_id"], "u1");

    // 单元侧详情：mentions 边（对端实体）入 outgoing——点资料单元可见提及实体
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/node/u1", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    let out = v["outgoing"].as_array().unwrap();
    assert!(
        out.iter()
            .any(|e| e["peer_id"] == "ent_wupeijing" && e["peer_type"] == "entity" && e["kind"] == "mentions"),
        "单元出边应含 mentions 实体对端"
    );

    // entities 端点 relation_count（实体↔entity 关系边，入+出口径）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/entities", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    let ents = v["entities"].as_array().unwrap();
    let rel_of = |name: &str| -> i64 {
        ents.iter()
            .find(|e| e["canonical_name"] == name)
            .expect("实体应在列")["relation_count"]
            .as_i64()
            .unwrap()
    };
    assert_eq!(rel_of("伍培境"), 1, "伍培境 1 条关系边（创立出）");
    assert_eq!(rel_of("卷屋科技"), 2, "卷屋科技 2 条（创立入 + 所属出）");
    assert_eq!(rel_of("孤实体产品"), 1, "仅关系边实体也有计数");

    // relation-stats 端点：关系词表计数 + 不同实体对数
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/relation-stats", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    let vocab = v["vocab"].as_array().unwrap();
    assert_eq!(vocab.len(), 2, "两种关系词：{v}");
    assert_eq!(vocab[0]["kind"], "创立", "{v}");
    assert_eq!(vocab[0]["count"], 1, "{v}");
    assert_eq!(vocab[1]["kind"], "所属", "{v}");
    assert_eq!(vocab[1]["count"], 1, "{v}");
    assert_eq!(v["pairs"], 2, "{v}");

    std::fs::remove_dir_all(&env.dir).ok();
}
/// 存量相似扫描：相似名对 → entity_merge 提案入队（不动图）；
/// 幂等（重跑跳过）；权限降级（read_only → 403）。
#[tokio::test]
async fn graph_merge_scan_queues_existing_duplicates() {
    let env = test_env();
    // 夹具：相似名两实体（追溯扫描为治理工具；dice 12/13 ≈ 0.92）
    {
        let conn = env.state.engine.read_conn().unwrap();
        for (id, name) in [("ent_scan_a", "Agent编排"), ("ent_scan_b", "Agent编排器")] {
            conn.execute(
                "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
                 VALUES (?1, 'default', '产品', ?2, '[]', '{}', 't')",
                rusqlite::params![id, name],
            )
            .unwrap();
        }
    }
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token();

    // read_only 令牌 → 403（治理动作仅 admin）
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/graph/entities/merge-scan",
            Some(env.state.tokens.read_only_token()),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // merge-scan → 1 提案（度平手 → id 小者幸存，候选 = ent_scan_b）
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/entities/merge-scan", Some(admin)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["entities_scanned"], 2, "{v}");
    assert_eq!(v["similar_pairs"], 1, "{v}");
    assert_eq!(v["proposed"], 1, "{v}");
    assert_eq!(v["skipped_pending"], 0, "{v}");

    // 审阅队列可见 + payload 与锚定路同形（审查 UI 直接渲染）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/proposals", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    let ps = v.as_array().unwrap();
    assert_eq!(ps.len(), 1, "{v}");
    assert_eq!(ps[0]["proposal_kind"], "entity_merge", "{v}");
    assert_eq!(ps[0]["payload"]["candidate"]["entity_id"], "ent_scan_b", "{v}");
    assert_eq!(ps[0]["payload"]["existing_entity_id"], "ent_scan_a", "{v}");
    assert!(ps[0]["payload"]["similarity"].as_f64().unwrap() >= 0.85, "{v}");
    // 不动图：实体仍为 2（批准才合并）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/entities", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["entities"].as_array().unwrap().len(), 2, "{v}");

    // 幂等：重扫跳过（pending 提案已覆盖）
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/entities/merge-scan", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["proposed"], 0, "{v}");
    assert_eq!(v["skipped_pending"], 1, "{v}");

    std::fs::remove_dir_all(&env.dir).ok();
}

/// 记忆锚定回填：记忆类单元（fact/preference/learning）名匹配 → mentions 边
/// （文档块 context 不扫、不动实体图）；幂等重跑；权限降级（read_only → 403）。
#[tokio::test]
async fn graph_anchor_memories_backfills_memory_units() {
    let env = test_env();
    // 夹具：实体 + 记忆单元（learning/fact，名命中）+ 文档单元（context，不扫）
    {
        let conn = env.state.engine.read_conn().unwrap();
        conn.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_juanwu', 'default', '组织', '卷屋科技', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        for (id, utype, gist) in [
            ("su_m1", "learning", "卷屋科技 的报表格式偏好"),
            ("su_m2", "fact", "卷屋科技 的报表口径"),
            ("su_d1", "context", "卷屋科技 出现在文档里"),
        ] {
            conn.execute(
                "INSERT INTO semantic_units
                 (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
                  lifecycle_state, created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'default', ?2, ?3, 'x', 't', 'active', 't', 't', 't')",
                rusqlite::params![id, utype, gist],
            )
            .unwrap();
        }
    }
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token();

    // read_only 令牌 → 403（治理动作仅 admin）
    let r = app
        .clone()
        .oneshot(post_json(
            "/v1/graph/entities/anchor-memories",
            Some(env.state.tokens.read_only_token()),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // anchor-memories → 2 记忆单元锚定（learning+fact），文档单元不扫
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/entities/anchor-memories", Some(admin)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["units_scanned"], 2, "{v}");
    assert_eq!(v["units_anchored"], 2, "{v}");
    assert_eq!(v["edges_created"], 2, "{v}");

    // 图谱可见：mentions 边 su_m1 → ent_juanwu（记忆↔文档实体桥接）
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/graph/overview", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    let edges = v["edges"].as_array().unwrap();
    assert!(
        edges.iter().any(|e| e["family"] == "ontology_anchor"
            && e["kind"] == "mentions"
            && e["source"] == "su_m1"
            && e["target"] == "ent_juanwu"),
        "learning 记忆 mentions 边应入总览：{v}"
    );
    assert!(
        edges.iter().any(|e| e["family"] == "ontology_anchor"
            && e["kind"] == "mentions"
            && e["source"] == "su_m2"
            && e["target"] == "ent_juanwu"),
        "fact 记忆 mentions 边应入总览：{v}"
    );
    assert!(
        !edges.iter().any(|e| e["source"] == "su_d1"),
        "文档单元不被回填触碰"
    );

    // 幂等重跑：增量跳过已锚定（规模化探针修复）——两单元均已有
    // mentions 边，扫描 0、零新写入
    let r = app
        .clone()
        .oneshot(post_json("/v1/graph/entities/anchor-memories", Some(admin)))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["units_scanned"], 0, "{v}");
    assert_eq!(v["units_anchored"], 0, "{v}");
    assert_eq!(v["edges_created"], 0, "{v}");

    std::fs::remove_dir_all(&env.dir).ok();
}
