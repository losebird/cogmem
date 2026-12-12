//! 睡眠巩固自主周期集成测试（C10 清零 + 自主性证明）：
//! `sleep_sched::run_sleep_cycle` 是 tick 循环与测试共用的真相路径——
//! 门允许时执行 consolidate 并发 SSE cognition.digest_ready 帧；
//! 静默期/日预算/前台让路三门各验证空转不发帧。

use cogmem_core::memory::sleep_worker::SleepGate;
use cogmem_core::store::actor::ObserveRequest;
use cogmem_core::store::db::Engine;
use cogmem_server::events::{CogEvent, SeededEvent};
use cogmem_server::sleep_sched::run_sleep_cycle;
use cogmem_server::state::{AppState, TokenSet};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;

struct TestEnv {
    state: AppState,
    dir: std::path::PathBuf,
}

fn test_env() -> TestEnv {
    let dir = std::env::temp_dir().join(format!("cogmem-sleep-test-{}", ulid::Ulid::new()));
    let engine = Engine::open(&dir).expect("engine");
    let tokens = TokenSet::load_or_create(&dir).expect("tokens");
    TestEnv {
        state: AppState::new(engine, tokens),
        dir,
    }
}

fn observe(state: &AppState, outcome: &str, surprise: f64) {
    state
        .engine
        .writer()
        .observe(ObserveRequest {
            workspace_id: "default".into(),
            stream_id: "s-sleep".into(),
            caller_id: "t".into(),
            event_type: "human_edit".into(),
            actor: String::new(),
            input_json: json!({}),
            expected_outcome: String::new(),
            actual_outcome: outcome.into(),
            origin_uri: "test://sleep".into(),
            surprise_score: surprise,
            novelty_flag: false,
            tool_chain_sig: String::new(),
            causal_parents: Vec::new(),
        })
        .unwrap();
}

fn drain_digest(rx: &mut broadcast::Receiver<SeededEvent>) -> Vec<String> {
    let mut ws = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let CogEvent::DigestReady { workspace_id, .. } = ev.event {
            ws.push(workspace_id);
        }
    }
    ws
}

#[tokio::test]
async fn autonomous_cycle_runs_emits_sse_and_respects_all_gates() {
    let mut env = test_env();
    observe(&env.state, "仓库消防通道每月检查保持畅通", 0.9);
    let mut rx = env.state.events.subscribe();

    // 默认门（last_activity=0 → Allowed）：周期执行 + DigestReady 帧
    let st = Arc::new(env.state.clone());
    let reports = run_sleep_cycle(&st).await;
    assert!(!reports.is_empty(), "门允许时应有工作区报告");
    assert!(reports.iter().any(|r| r.workspace_id == "default"));
    let frames = drain_digest(&mut rx);
    assert!(
        frames.contains(&"default".to_string()),
        "自主周期必须发 cognition.digest_ready（C10）: {frames:?}"
    );

    // 静默期：observe 心跳后窗口内 → 让路空转不发帧
    env.state.sleep_gate.note_activity();
    let st2 = Arc::new(env.state.clone());
    let r2 = run_sleep_cycle(&st2).await;
    assert!(r2.is_empty(), "静默期内必须让路");
    assert!(drain_digest(&mut rx).is_empty());

    // 日预算：quiet=0/budget=1 的新门——第一次跑、第二次 Exhausted
    env.state.sleep_gate = Arc::new(SleepGate::with_limits(Duration::ZERO, 1));
    let st3 = Arc::new(env.state.clone());
    assert!(!run_sleep_cycle(&st3).await.is_empty(), "新门首次应允许");
    assert!(
        drain_digest(&mut rx).contains(&"default".to_string()),
        "新门首次允许也应发帧"
    );
    let st4 = Arc::new(env.state.clone());
    assert!(
        run_sleep_cycle(&st4).await.is_empty(),
        "日预算耗尽必须让路"
    );
    assert!(drain_digest(&mut rx).is_empty());

    // 前台让路
    env.state.sleep_gate.set_foreground(true);
    let st5 = Arc::new(env.state.clone());
    assert!(run_sleep_cycle(&st5).await.is_empty(), "前台活跃必须让路");
    assert!(drain_digest(&mut rx).is_empty());
    env.state.sleep_gate.set_foreground(false);

    std::fs::remove_dir_all(&env.dir).ok();
}