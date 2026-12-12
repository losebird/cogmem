//! 百轮对话压测（PRD M4「百轮对话成本/性能压测验收」、KPI-02 对话形态口径）。
//!
//! 100 轮 = observe（对话事件）+ search（当轮检索）各一次，三阶段：
//! - 轮 1-60：重复已知操作（低惊异同内容）→ 双门控零新增语义记忆；
//! - 轮 61-70：10 条不同高惊异事实 → 逐条 RYOW 即刻可检索；
//! - 轮 71-100：纯检索轮（混合查询）→ 每轮检索计时，p95 < 100ms。
//!
//! 成本面：零 LLM 环境 daily_token_spent 恒 0（无凭据即零花费）；
//! 真相源面：event_traces 恰 +100 且 seq 单调无冲突（单写者铁律）。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cogmem_core::store::db::Engine;
use cogmem_server::routes::router;
use cogmem_server::state::{AppState, TokenSet};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::time::Instant;
use tower::ServiceExt;

struct TestEnv {
    state: AppState,
    dir: std::path::PathBuf,
}

fn test_env() -> TestEnv {
    let dir = std::env::temp_dir().join(format!("cogmem-load-test-{}", ulid::Ulid::new()));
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

const KNOWN_OP: &str = "每日经营日报已自动发送成功";
const FACTS: [&str; 10] = [
    "仓库消防通道每月检查保持畅通",
    "客户对账周期固定为每月五号",
    "服务器巡检窗口定在凌晨两点",
    "备件采购特批上限十万元",
    "周报格式统一用简洁表格",
    "网关地址测试环境走内网段",
    "供应商分类改动须留项目代号",
    "发版窗口定在周五下午",
    "温湿度记录每日两次",
    "激活码授权仅用离线签名",
];

#[tokio::test]
async fn hundred_round_dialogue_load() {
    let env = test_env();
    let agent = env.state.tokens.agent_standard_token();
    let ro = env.state.tokens.read_only_token();
    let admin = env.state.tokens.admin_token();
    let app = router(env.state.clone());

    let semantic_count = || -> i64 {
        let v = env
            .state
            .engine
            .writer()
            .write_json(|conn| {
                let c: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM semantic_units WHERE workspace_id='ws-load'",
                    [],
                    |r| r.get(0),
                )?;
                Ok(json!(c))
            })
            .unwrap();
        v.as_i64().unwrap()
    };

    let mut latencies: Vec<std::time::Duration> = Vec::with_capacity(100);
    let mut learned_ids: Vec<(String, String)> = Vec::new(); // (fact, unit_id)

    for round in 1..=100u32 {
        // observe：轮 1-60 低惊异重复已知操作；61-70 高惊异新事实；71-100 低惊异轮
        let (outcome, surprise) = match round {
            1..=60 => (KNOWN_OP, 0.1),
            61..=70 => (FACTS[(round - 61) as usize], 0.9),
            _ => (KNOWN_OP, 0.1),
        };
        let t0 = Instant::now();
        let r = app
            .clone()
            .oneshot(req(
                "POST",
                "/v1/observe",
                Some(&agent),
                Some(json!({
                    "workspace_id": "ws-load", "stream_id": "s-load", "caller_id": "c-load",
                    "event_type": "turn", "actual_outcome": outcome, "surprise_score": surprise
                })),
            ))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "轮 {round} observe 失败");
        let v = body_json(r).await;
        latencies.push(t0.elapsed()); // observe+响应体全收集计入本轮耗时
        if round >= 61 && round <= 70 {
            let uid = v["gate"]["semantic_unit_id"].as_str().unwrap_or("").to_string();
            assert!(!uid.is_empty(), "高惊异轮 {round} 应落档: {v}");
            learned_ids.push((outcome.to_string(), uid));
        }

        // search：当轮检索计时（消费完响应体才算完整服务端处理）
        let q = if round <= 70 { "日报" } else { "授权" };
        let t1 = Instant::now();
        let r = app
            .clone()
            .oneshot(req(
                "GET",
                &format!("/v1/search?q={q}&workspace_id=ws-load"),
                Some(&ro),
                None,
            ))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "轮 {round} search 失败");
        body_json(r).await;
        latencies.push(t1.elapsed());
    }

    // ── 双门控：低惊异重复 70 轮零新增语义记忆 ──
    assert_eq!(semantic_count(), 10, "重复已知操作不得沉淀新记忆卡");

    // ── RYOW：10 条高惊异事实即刻可检索 ──
    for (fact, uid) in &learned_ids {
        let kw: String = fact.chars().take(4).collect();
        // URI 必须 ASCII：按 UTF-8 字节百分号编码（codepoint 编码是错的）
        let enc: String = kw
            .bytes()
            .map(|b| format!("%{:02X}", b))
            .collect::<Vec<_>>()
            .join("");
        let r = app
            .clone()
            .oneshot(req(
                "GET",
                &format!("/v1/search?q={enc}&workspace_id=ws-load"),
                Some(&ro),
                None,
            ))
            .await
            .unwrap();
        let v = body_json(r).await;
        let ids: Vec<String> = v["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["ref_id"].as_str().unwrap_or("").to_string())
            .collect();
        assert!(ids.contains(&uid.to_string()), "RYOW 破口: {fact} 轮后不可检索");
    }

    // ── 单写者铁律：seq 原子单调，恰 100 条 ──
    let tv = env
        .state
        .engine
        .writer()
        .write_json(|conn| {
            let (n, mx): (i64, i64) = conn.query_row(
                "SELECT COUNT(*), COALESCE(MAX(seq), 0) FROM event_traces WHERE workspace_id='ws-load'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            Ok(json!({"n": n, "max_seq": mx}))
        })
        .unwrap();
    assert_eq!(tv["n"], 100, "event_traces 应恰 +100");
    assert_eq!(tv["max_seq"], 100, "seq 应单调至 100（单写者原子分配）");

    // ── 成本面：零 LLM 环境当日花费恒 0 ──
    let r = app
        .oneshot(req("GET", "/v1/metrics", Some(&admin), None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let m = body_json(r).await;
    assert_eq!(
        m["daily_token_spent"], 0,
        "零 LLM 环境不得产生 token 花费: {m}"
    );

    // ── 性能面：200 次请求（100 observe + 100 search）p95 < 100ms ──
    let mut sorted = latencies.clone();
    sorted.sort();
    let p95 = sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)];
    eprintln!(
        "LOAD STATS: rounds=100 requests={} p50={:?} p95={:?} max={:?}",
        latencies.len(),
        sorted[sorted.len() / 2],
        p95,
        sorted[sorted.len() - 1]
    );
    assert!(
        p95.as_millis() < 100,
        "对话形态 p95 超 100ms: {p95:?}"
    );

    std::fs::remove_dir_all(&env.dir).ok();
}