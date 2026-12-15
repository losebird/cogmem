//! 蒸馏队列 REST 黄金测试（P4）：能力分级、入队幂等、消费与让路、
//! 分诊三选一（幂等重放 + 409 陈旧 revision）、origin_uri chips 联结。
//!
//! 测试环境无模型凭据（fresh home）→ 全部在 Zero-LLM 降级态下运行：
//! 蒸馏为确定性抽取，队列照常消费（不假装失败）。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tower::ServiceExt;

struct TestEnv {
    state: AppState,
    dir: std::path::PathBuf,
}

fn test_env() -> TestEnv {
    let dir = std::env::temp_dir().join(format!("cogmem-distill-test-{}", ulid::Ulid::new()));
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

fn req(
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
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

/// 合成含蒸馏标记词的 Claude Code jsonl（.claude/projects 下 → host 自动探测）。
/// 返回 (路径, 期望候选数)：偏好 ×1、报错/规则 ×1、无标记长消息 ×0、短消息 ×0。
fn write_fixture(dir: &std::path::Path, tag: &str) -> std::path::PathBuf {
    let proj = dir.join(".claude").join("projects").join("demo-proj");
    std::fs::create_dir_all(&proj).unwrap();
    let path = proj.join(format!("sess-{tag}.jsonl"));
    let msgs = [
        ("user", "我偏好 PDF 报表，一律用 PDF 格式"),
        ("assistant", "好的，已按 PDF 格式生成"),
        ("user", "创建单据失败：库存不足，必须补货后再提交"),
        ("user", "今天的会议安排已经全部确认了"),
        ("user", "好的"),
    ];
    let mut content = String::new();
    for (i, (role, text)) in msgs.iter().enumerate() {
        content.push_str(
            &serde_json::json!({
                "type": role,
                "timestamp": format!("2026-12-01T10:{:02}:00.000Z", i),
                "sessionId": format!("sess-{tag}"),
                "message": { "role": role, "content": text }
            })
            .to_string(),
        );
        content.push('\n');
    }
    std::fs::write(&path, content).unwrap();
    path
}

/// n 消息 fixture（G4 perf 盒）：user/assistant 交替 + user 侧含蒸馏标记词
/// （偏好/需要调整），使确定性抽取有真实工作量（非全空转）。时间戳按 i 单调
/// 展开（8 时 + i/60 分 + i%60 秒），支持 n > 60。
fn write_fixture_n(dir: &std::path::Path, tag: &str, n: usize) -> std::path::PathBuf {
    let proj = dir.join(".claude").join("projects").join("demo-proj");
    std::fs::create_dir_all(&proj).unwrap();
    let path = proj.join(format!("sess-{tag}.jsonl"));
    let mut content = String::new();
    for i in 0..n {
        let (role, text) = if i % 2 == 0 {
            (
                "user",
                format!("记录 {i}：我偏好使用方案 {i}，但偶尔需要调整"),
            )
        } else {
            ("assistant", format!("好的，已按方案 {i} 处理"))
        };
        content.push_str(
            &serde_json::json!({
                "type": role,
                "timestamp": format!("2026-12-01T{:02}:{:02}:{:02}.000Z", 8 + i / 3600, (i / 60) % 60, i % 60),
                "sessionId": format!("sess-{tag}"),
                "message": { "role": role, "content": text }
            })
            .to_string(),
        );
        content.push('\n');
    }
    std::fs::write(&path, content).unwrap();
    path
}

/// 导入 fixture → 返回 thread_id。
async fn import_fixture(env: &TestEnv, tag: &str) -> String {
    let path = write_fixture(&env.dir, tag);
    let admin = env.state.tokens.admin_token().to_string();
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/threads/import",
            Some(&admin),
            Some(json!({ "paths": [path.to_str().unwrap()] })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    let rep = &v["results"][0]["report"];
    assert_eq!(v["results"][0]["ok"], json!(true), "导入失败: {v}");
    rep["thread_id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn distill_scope_tiers() {
    let env = test_env();
    let ro = env.state.tokens.read_only_token().to_string();

    // 只读档：队列/候选可看
    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/distill/queue", Some(&ro), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/distill/candidates", Some(&ro), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 治理动作：只读档一律 403
    for (method, uri, body) in [
        ("POST", "/v1/distill/enqueue", json!({"thread_id": "thr_x"})),
        ("POST", "/v1/distill/process", json!({})),
        (
            "POST",
            "/v1/distill/candidates/dc_x/decide",
            json!({"decision": "accept", "idempotency_key": "k", "expected_revision": 1}),
        ),
    ] {
        let resp = router(env.state.clone())
            .oneshot(req(method, uri, Some(&ro), Some(body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {uri}");
    }
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn enqueue_process_decide_e2e_zero_llm() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();

    // Zero-LLM 降级态如实暴露（无凭据 → configured=false）
    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/health", None, None))
        .await
        .unwrap();
    let health = body_json(resp).await;
    assert_eq!(health["llm"]["configured"], json!(false));

    let tid = import_fixture(&env, "e2e").await;

    // 入队（整段）→ queued；重复入队幂等
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/enqueue",
            Some(&admin),
            Some(json!({ "thread_id": tid })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let enq = body_json(resp).await;
    assert_eq!(enq["status"], json!("queued"));
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/enqueue",
            Some(&admin),
            Some(json!({ "thread_id": tid })),
        ))
        .await
        .unwrap();
    assert_eq!(body_json(resp).await["status"], json!("existing"));

    // 消费 → done（Zero-LLM 确定性抽取：偏好 ×1 + 报错/规则 ×1）
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/process",
            Some(&admin),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let sum = body_json(resp).await;
    assert_eq!(sum["processed"], json!(1));
    assert_eq!(sum["reports"][0]["state"], json!("done"));
    assert_eq!(sum["reports"][0]["created"], json!(2));

    // 队列状态：done + 候选计数
    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/distill/queue", Some(&admin), None))
        .await
        .unwrap();
    let q = body_json(resp).await;
    assert_eq!(q["counts"]["done"], json!(1));
    assert_eq!(q["items"][0]["state"], json!("done"));
    assert_eq!(q["items"][0]["candidate_count"], json!(2));
    assert_eq!(q["candidates_pending"], json!(2));

    // 候选列表（pending）
    let resp = router(env.state.clone())
        .oneshot(req(
            "GET",
            &format!("/v1/distill/candidates?state=pending"),
            Some(&admin),
            None,
        ))
        .await
        .unwrap();
    let cands = body_json(resp).await;
    assert_eq!(cands["items"].as_array().unwrap().len(), 2);
    let pref = cands["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["unit_type"] == "preference")
        .unwrap()
        .clone();

    // 裁决 accept → 记忆入库（origin_uri='thread://<id>'）
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            &format!("/v1/distill/candidates/{}/decide", pref["id"].as_str().unwrap()),
            Some(&admin),
            Some(json!({
                "decision": "accept",
                "idempotency_key": "e2e-key-1",
                "expected_revision": pref["revision"],
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let rep = body_json(resp).await;
    assert_eq!(rep["replayed"], json!(false));
    let memory_id = rep["memory_id"].as_str().unwrap().to_string();
    assert!(!memory_id.is_empty());

    // 幂等重放：同 key → replayed，不再入库
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            &format!("/v1/distill/candidates/{}/decide", pref["id"].as_str().unwrap()),
            Some(&admin),
            Some(json!({
                "decision": "accept",
                "idempotency_key": "e2e-key-1",
                "expected_revision": 999,
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let rep2 = body_json(resp).await;
    assert_eq!(rep2["replayed"], json!(true));
    assert_eq!(rep2["memory_id"], json!(memory_id));

    // 陈旧 revision（新 key，候选已裁决）→ 409
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            &format!("/v1/distill/candidates/{}/decide", pref["id"].as_str().unwrap()),
            Some(&admin),
            Some(json!({
                "decision": "reject",
                "idempotency_key": "e2e-key-2",
                "expected_revision": pref["revision"],
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // P3 结果 chips 联结：偏好提取 chip 即刻可见（RYOW over REST）
    let resp = router(env.state.clone())
        .oneshot(req(
            "GET",
            &format!("/v1/threads/{tid}"),
            Some(&admin),
            None,
        ))
        .await
        .unwrap();
    let row = body_json(resp).await;
    assert_eq!(row["outcomes"]["preference_extractions"], json!(1));

    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn process_manual_bypasses_foreground_yield() {
    let mut env = test_env();
    // 零静默期门：set_foreground(false) 后立即解除让路（默认 30s 静默期
    // 会被 set_foreground(true) 的心跳触发，测试不等待）
    env.state.sleep_gate = std::sync::Arc::new(
        cogmem_core::memory::sleep_worker::SleepGate::with_limits(
            std::time::Duration::ZERO,
            8,
        ),
    );
    let admin = env.state.tokens.admin_token().to_string();
    let tid = import_fixture(&env, "yield").await;

    router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/enqueue",
            Some(&admin),
            Some(json!({ "thread_id": tid })),
        ))
        .await
        .unwrap();

    // 前台会话活跃 → 手动触发不让路（显式意图优先；让路只约束后台 worker）：
    // processed=1、yielded=null、队列直接 done（三轮真机反馈：手动还让路
    // 在体验上等于「点了没反应」）
    env.state.sleep_gate.set_foreground(true);
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/process",
            Some(&admin),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let sum = body_json(resp).await;
    assert_eq!(sum["processed"], json!(1));
    assert!(sum["yielded"].is_null());
    assert_eq!(sum["reports"][0]["state"], json!("done"));

    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/distill/queue", Some(&admin), None))
        .await
        .unwrap();
    let q = body_json(resp).await;
    assert_eq!(q["items"][0]["state"], json!("done"));
    assert_eq!(q["counts"]["queued"], json!(0));
    assert_eq!(q["counts"]["failed"], json!(0));

    // 队列已空 → 再点一次 processed=0（UI 据此给「队列空」诚实反馈）
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/process",
            Some(&admin),
            Some(json!({})),
        ))
        .await
        .unwrap();
    let sum = body_json(resp).await;
    assert_eq!(sum["processed"], json!(0));
    assert!(sum["yielded"].is_null());

    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn per_message_distill_and_unknown_thread() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let tid = import_fixture(&env, "perm").await;

    // 不存在的线程 → 404
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/enqueue",
            Some(&admin),
            Some(json!({ "thread_id": "thr_ghost" })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 单条蒸馏（seq 2 = assistant 消息，无标记词）：显式触发也成候选
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/enqueue",
            Some(&admin),
            Some(json!({ "thread_id": tid, "msg_seq": 2 })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/process",
            Some(&admin),
            Some(json!({})),
        ))
        .await
        .unwrap();
    let sum = body_json(resp).await;
    assert_eq!(sum["reports"][0]["created"], json!(1));

    let resp = router(env.state.clone())
        .oneshot(req("GET", "/v1/distill/candidates", Some(&admin), None))
        .await
        .unwrap();
    let cands = body_json(resp).await;
    assert_eq!(cands["items"].as_array().unwrap().len(), 1);
    assert_eq!(cands["items"][0]["msg_seq"], json!(2));
    assert_eq!(cands["items"][0]["role"], json!("assistant"));

    std::fs::remove_dir_all(&env.dir).ok();
}

/// G4 收口：161 消息蒸馏 perf 盒（PARITY-PLAN P4 验收「161 消息 < 2min」）。
/// 零 LLM 确定性抽取路径（enqueue → process），计 process 墙钟。测试环境无凭据
/// → Zero-LLM 降级态（同 e2e_zero_llm），测的是确定性抽取吞吐、无模型延迟。
/// 印出真实耗时供记档；< 2min 为验收门槛（debug 构建保守，release 更快）。
#[tokio::test]
async fn distill_161_messages_under_2min() {
    let env = test_env();
    let admin = env.state.tokens.admin_token().to_string();
    let path = write_fixture_n(&env.dir, "perf161", 161);

    // 导入 161 消息线程
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/threads/import",
            Some(&admin),
            Some(json!({ "paths": [path.to_str().unwrap()] })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["results"][0]["ok"], json!(true), "导入失败: {v}");
    let tid = v["results"][0]["report"]["thread_id"]
        .as_str()
        .unwrap()
        .to_string();
    let imported = v["results"][0]["report"]["message_count"]
        .as_u64()
        .unwrap_or(0);

    // 入队（整段）
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/enqueue",
            Some(&admin),
            Some(json!({ "thread_id": tid })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 计时消费（零 LLM 确定性抽取）
    let t = Instant::now();
    let resp = router(env.state.clone())
        .oneshot(req(
            "POST",
            "/v1/distill/process",
            Some(&admin),
            Some(json!({})),
        ))
        .await
        .unwrap();
    let elapsed = t.elapsed();
    assert_eq!(resp.status(), StatusCode::OK);
    let sum = body_json(resp).await;
    println!(
        "DISTILL_PERF_161: messages={imported} process_elapsed={:?} processed={} created={}",
        elapsed,
        sum["processed"],
        sum["reports"][0]["created"].as_u64().unwrap_or(0)
    );
    assert!(
        elapsed < Duration::from_secs(120),
        "161 消息蒸馏 process {:?} 超 2min 门槛",
        elapsed
    );
    std::fs::remove_dir_all(&env.dir).ok();
}