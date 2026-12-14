//! 首页三 tab 数据源 E2E：feed 双窗口回归（记忆不被事件洪水挤出）、
//! home-extras workspace 参数、/v1/timeline 合并+分页、/v1/traces 明细+分页、
//! read_only 档位。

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
    let dir = std::env::temp_dir().join(format!("cogmem-hometabs-test-{}", ulid::Ulid::new()));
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

fn seed_memory(conn: &rusqlite::Connection, id: &str, ws: &str, gist: &str, at: &str) {
    conn.execute(
        "INSERT INTO semantic_units
           (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
            lifecycle_state, created_at, updated_at, last_accessed_at)
         VALUES (?1, ?2, 'fact', ?3, 'x', 't', 'active', ?4, ?4, ?4)",
        rusqlite::params![id, ws, gist, at],
    )
    .unwrap();
}

fn seed_trace(
    conn: &rusqlite::Connection,
    id: &str,
    ws: &str,
    event_type: &str,
    outcome: &str,
    input: &str,
    at: &str,
) {
    conn.execute(
        "INSERT INTO event_traces
           (id, stream_id, seq, workspace_id, caller_id, event_type, actor,
            input_json, expected_outcome, actual_outcome, origin_uri, created_at)
         VALUES (?1, ?1, 1, ?2, 'claude-code', ?3, 'agent', ?4, '', ?5, 't', ?6)",
        rusqlite::params![id, ws, event_type, input, outcome, at],
    )
    .unwrap();
}

/// 回归（生产「最近活动」恒空的根因）：活跃宿主的机器形态事件洪水
/// （42 分钟 trace 占满全局 20 条窗口）不得把记忆挤出 feed——
/// 双窗口配额后记忆恒有席位。
#[tokio::test]
async fn feed_memory_quota_survives_event_flood() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let app = router(env.state.clone());
    {
        let conn = env.state.engine.read_conn().unwrap();
        // 40 条机器形态 trace（input 为 JSON 转储、无 outcome），时间全部更新
        for i in 0..40 {
            seed_trace(
                &conn,
                &format!("tr_flood_{i}"),
                "default",
                "tool_call",
                "",
                &format!("{{\"tool\": \"x\", \"seq\": {i}}}"),
                &format!("2026-12-10T10:{i:02}:00.000Z"),
            );
        }
        // 3 条记忆，更旧
        for i in 0..3 {
            seed_memory(
                &conn,
                &format!("su_flood_{i}"),
                "default",
                &format!("记忆内容 {i}"),
                &format!("2026-12-10T09:{i:02}:00.000Z"),
            );
        }
    }
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            "/v1/labs",
            Some(admin.as_str()),
            Some(json!({"flags": {"home_feed": true}})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let v = body_json(
        app.oneshot(req("GET", "/v1/home-extras", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    let feed = v["feed"].as_array().cloned().unwrap_or_default();
    assert!(
        !feed.is_empty(),
        "feed must not be empty while memories exist despite event flood"
    );
    let memories: Vec<&Value> = feed.iter().filter(|f| f["kind"] == "memory").collect();
    assert_eq!(memories.len(), 3, "all 3 memories must keep a seat: {feed:?}");
    assert!(feed.len() <= 20, "feed cap regression: {}", feed.len());
    // 机器形态事件仍不进阅读列
    assert!(
        feed.iter().all(|f| f["kind"] == "memory"),
        "machine-shaped events must stay filtered: {feed:?}"
    );
    std::fs::remove_dir_all(&env.dir).ok();
}

/// home-extras 尊重 workspace_id 参数（与 /v1/stats、/v1/activity 同口径；
/// 修复前硬编码 default 工作区）。
#[tokio::test]
async fn home_extras_respects_workspace_param() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let app = router(env.state.clone());
    {
        let conn = env.state.engine.read_conn().unwrap();
        seed_memory(
            &conn,
            "su_wsb",
            "ws-b",
            "B 区记忆",
            "2026-12-10T09:00:00.000Z",
        );
    }
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            "/v1/labs",
            Some(admin.as_str()),
            Some(json!({"flags": {"home_feed": true}})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let v = body_json(
        app.clone()
            .oneshot(req(
                "GET",
                "/v1/home-extras?workspace_id=ws-b",
                Some(admin.as_str()),
                None,
            ))
            .await
            .unwrap(),
    )
    .await;
    let feed = v["feed"].as_array().cloned().unwrap_or_default();
    assert_eq!(feed.len(), 1, "ws-b feed must carry its own memory");
    assert_eq!(feed[0]["title"], "B 区记忆");

    // 默认工作区无数据 → 空数组（labs 开、非 null）
    let v = body_json(
        app.oneshot(req("GET", "/v1/home-extras", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    assert!(v["feed"].as_array().unwrap().is_empty());
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn timeline_merge_scope_and_pagination() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let ro = env.state.tokens.read_only_token().to_string();
    let app = router(env.state.clone());
    {
        let conn = env.state.engine.read_conn().unwrap();
        for i in 0..4 {
            seed_memory(
                &conn,
                &format!("su_tl_{i}"),
                "default",
                &format!("时间线记忆 {i}"),
                &format!("2026-12-10T09:0{i}:00.000Z"),
            );
        }
        // 人话事件（newer）+ 更旧事件
        for (i, at) in ["09:10", "09:11", "09:12", "09:13"].into_iter().enumerate() {
            seed_trace(
                &conn,
                &format!("tr_tl_new_{i}"),
                "default",
                "turn",
                &format!("人工确认结果 {i}"),
                "{}",
                &format!("2026-12-10T{at}:00.000Z"),
            );
        }
        for (i, at) in ["08:00", "08:01"].into_iter().enumerate() {
            seed_trace(
                &conn,
                &format!("tr_tl_old_{i}"),
                "default",
                "turn",
                &format!("旧确认 {i}"),
                "{}",
                &format!("2026-12-10T{at}:00.000Z"),
            );
        }
        // 机器形态（最新）与 tombstone：都不得进阅读列
        seed_trace(
            &conn,
            "tr_tl_machine",
            "default",
            "tool_result",
            "",
            "{\"stdout\": \"big dump\"}",
            "2026-12-10T09:20:00.000Z",
        );
        seed_trace(
            &conn,
            "tr_tl_tomb",
            "default",
            "tombstone",
            "",
            "{}",
            "2026-12-10T09:30:00.000Z",
        );
    }

    // 档位：read_only 可读；无令牌 401
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/timeline", Some(ro.as_str()), None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/timeline", None, None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 全量页：4 记忆 + 6 人话事件；机器形态/tombstone 排除；降序
    let v = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/timeline", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    let items = v["items"].as_array().cloned().unwrap_or_default();
    assert_eq!(items.len(), 10, "expected 4 memories + 6 human events: {items:?}");
    assert!(items.iter().all(|i| i["id"] != "tr_tl_machine" && i["id"] != "tr_tl_tomb"));
    let ats: Vec<&str> = items.iter().map(|i| i["at"].as_str().unwrap()).collect();
    let mut sorted = ats.clone();
    sorted.sort_by(|a, b| b.cmp(a));
    assert_eq!(ats, sorted, "items must be ordered by `at` desc");
    assert!(items.iter().any(|i| i["kind"] == "memory" && i["unit_type"] == "fact"));
    assert!(items.iter().any(|i| i["kind"] == "event" && i["event_type"] == "turn"));

    // 游标分页：limit=2 → 每侧 2 条（至多 4）；下一页无重叠、覆盖更旧
    let v1 = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/timeline?limit=2", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    let p1 = v1["items"].as_array().cloned().unwrap_or_default();
    assert_eq!(p1.len(), 4);
    assert_eq!(v1["has_more"], true, "both sides full → more may exist");
    let cursor = v1["next_before"].as_str().unwrap().to_string();
    assert_eq!(Some(cursor.as_str()), p1.last().unwrap()["at"].as_str());
    let v2 = body_json(
        app.oneshot(req(
            "GET",
            &format!("/v1/timeline?limit=2&before={cursor}"),
            Some(admin.as_str()),
            None,
        ))
        .await
        .unwrap(),
    )
    .await;
    let p2 = v2["items"].as_array().cloned().unwrap_or_default();
    assert!(!p2.is_empty());
    assert_eq!(v2["has_more"], false, "cursor exhausted → no more");
    let ids1: std::collections::HashSet<String> =
        p1.iter().map(|i| i["id"].as_str().unwrap().to_string()).collect();
    assert!(
        p2.iter().all(|i| !ids1.contains(i["id"].as_str().unwrap())),
        "pages must be disjoint"
    );
    assert!(p2.iter().all(|i| i["at"].as_str().unwrap() < cursor.as_str()));
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn traces_list_pagination_and_scope() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let ro = env.state.tokens.read_only_token().to_string();
    let app = router(env.state.clone());
    {
        let conn = env.state.engine.read_conn().unwrap();
        for i in 0..5 {
            seed_trace(
                &conn,
                &format!("tr_act_{i}"),
                "default",
                if i % 2 == 0 { "tool_call" } else { "human_edit" },
                "",
                &format!("{{\"tool\": \"t{i}\"}}"),
                &format!("2026-12-10T09:0{i}:00.000Z"),
            );
        }
        seed_trace(
            &conn,
            "tr_act_tomb",
            "default",
            "tombstone",
            "",
            "{}",
            "2026-12-10T09:09:00.000Z",
        );
    }

    // 档位
    let r = app
        .clone()
        .oneshot(req("GET", "/v1/traces", Some(ro.as_str()), None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app.clone().oneshot(req("GET", "/v1/traces", None, None)).await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 全量：5 条（tombstone 排除）、降序；明细面不过滤机器形态（title 有内容）
    let v = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/traces", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    let items = v["items"].as_array().cloned().unwrap_or_default();
    assert_eq!(items.len(), 5);
    assert!(items.iter().all(|i| i["id"] != "tr_act_tomb"));
    assert!(items.iter().all(|i| i["title"].as_str().unwrap_or("").len() > 0));
    assert!(items.iter().all(|i| i["caller_id"] == "claude-code"));
    let ats: Vec<&str> = items.iter().map(|i| i["at"].as_str().unwrap()).collect();
    let mut sorted = ats.clone();
    sorted.sort_by(|a, b| b.cmp(a));
    assert_eq!(ats, sorted);

    // 游标分页
    let v1 = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/traces?limit=2", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    let p1 = v1["items"].as_array().cloned().unwrap_or_default();
    assert_eq!(p1.len(), 2);
    assert_eq!(v1["has_more"], true);
    let cursor = v1["next_before"].as_str().unwrap().to_string();
    // 第二页不带 limit（默认 30）：cursor 之后剩余 3 条全部回来
    let v2 = body_json(
        app.oneshot(req(
            "GET",
            &format!("/v1/traces?before={cursor}"),
            Some(admin.as_str()),
            None,
        ))
        .await
        .unwrap(),
    )
    .await;
    let p2 = v2["items"].as_array().cloned().unwrap_or_default();
    assert_eq!(p2.len(), 3);
    assert_eq!(v2["has_more"], false);
    let ids1: std::collections::HashSet<String> =
        p1.iter().map(|i| i["id"].as_str().unwrap().to_string()).collect();
    assert!(p2.iter().all(|i| !ids1.contains(i["id"].as_str().unwrap())));
    std::fs::remove_dir_all(&env.dir).ok();
}

/// types 白名单过滤（ISSUE 2 服务端面）：首页「我的活动」默认只传人本
/// 事件类型，工具流水经开关按需展开。断言：白名单生效且降序、tombstone
/// 恒排除、游标分页与过滤正交、缺省 types = 全量（遗留行为不变）。
#[tokio::test]
async fn traces_types_filter_whitelist() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let app = router(env.state.clone());
    {
        let conn = env.state.engine.read_conn().unwrap();
        seed_trace(&conn, "tr_tf_turn", "default", "turn", "", "{\"prompt\":\"hi\"}", "2026-12-10T09:04:00.000Z");
        seed_trace(&conn, "tr_tf_tr", "default", "tool_result", "", "{\"stdout\":\"ok\"}", "2026-12-10T09:03:00.000Z");
        seed_trace(&conn, "tr_tf_he", "default", "human_edit", "", "edited", "2026-12-10T09:02:00.000Z");
        seed_trace(&conn, "tr_tf_tc", "default", "tool_call", "", "{\"tool\":\"t\"}", "2026-12-10T09:01:00.000Z");
        seed_trace(&conn, "tr_tf_tomb", "default", "tombstone", "", "{}", "2026-12-10T09:05:00.000Z");
    }

    // 白名单：turn+human_edit → 只剩两条、时间降序；tombstone 恒排除
    let v = body_json(
        app.clone()
            .oneshot(req(
                "GET",
                "/v1/traces?types=turn,human_edit",
                Some(admin.as_str()),
                None,
            ))
            .await
            .unwrap(),
    )
    .await;
    let items = v["items"].as_array().cloned().unwrap_or_default();
    let ids: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["tr_tf_turn", "tr_tf_he"], "whitelist must filter and keep DESC order: {items:?}");

    // 游标分页 × 过滤正交：游标早于白名单内最旧条目 → 空页
    let v2 = body_json(
        app.clone()
            .oneshot(req(
                "GET",
                "/v1/traces?types=turn,human_edit&before=2026-12-10T09:02:00.000Z",
                Some(admin.as_str()),
                None,
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(v2["items"].as_array().unwrap().is_empty());
    assert_eq!(v2["has_more"], false);

    // 缺省 types：全部 4 条非 tombstone（遗留行为不变）
    let v3 = body_json(
        app.oneshot(req("GET", "/v1/traces", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(v3["items"].as_array().unwrap().len(), 4);
    std::fs::remove_dir_all(&env.dir).ok();
}

/// redacted 语义可见化（边界缺陷 7）：写入时已脱敏的 trace 必须在
/// /v1/traces 原样透出 redacted 标志，UI 据此渲染「已脱敏」徽章
/// （语义定档见 stats.rs traces_handler 文档注释）。
#[tokio::test]
async fn traces_redacted_flag_surfaces() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let app = router(env.state.clone());
    {
        let conn = env.state.engine.read_conn().unwrap();
        seed_trace(&conn, "tr_red", "default", "tool_result", "", "{\"secret\": \"x\"}", "2026-12-10T09:00:00.000Z");
        seed_trace(&conn, "tr_clean", "default", "turn", "", "{\"prompt\":\"hi\"}", "2026-12-10T08:00:00.000Z");
        conn.execute("UPDATE event_traces SET redacted = 1 WHERE id = 'tr_red'", [])
            .unwrap();
    }
    let v = body_json(
        app.oneshot(req("GET", "/v1/traces", Some(admin.as_str()), None))
            .await
            .unwrap(),
    )
    .await;
    let items = v["items"].as_array().cloned().unwrap_or_default();
    assert_eq!(items.len(), 2);
    let red = items.iter().find(|i| i["id"] == "tr_red").unwrap();
    let clean = items.iter().find(|i| i["id"] == "tr_clean").unwrap();
    assert_eq!(red["redacted"], true, "redacted=1 must surface on the traces API");
    assert_eq!(clean["redacted"], false, "untouched traces stay unflagged");
    std::fs::remove_dir_all(&env.dir).ok();
}