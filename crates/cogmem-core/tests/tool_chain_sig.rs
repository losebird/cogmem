//! 工具链签名生产者回归（2026-12-14，A 批 #10）。
//!
//! 缺陷族同「写进去读不出」：晋升链（tool_chain_runs success_count≥3 →
//! 睡眠周期晋升技能）完整存在，但 observe 路径从不送 tool_chain_sig，
//! 台账恒零行——技能晋升在 hook-only 部署里数学上永不触发（生产库
//! tool_chain_runs=0、procedural_skills=0 实证）。
//!
//! 修复：observe 服务端从同流最近 ≤3 个 tool_result 的工具名推导 sig。
//! 本测试断言：重复的三工具序列三轮后台账累计到晋升阈值，且 trace 行
//! 携带推导出的 sig（审计可溯源）。

use cogmem_core::store::actor::ObserveRequest;
use cogmem_core::store::db::Engine;

fn observe(engine: &Engine, stream: &str, tool: &str, round: i64) {
    engine
        .writer()
        .observe(ObserveRequest {
            workspace_id: "ws".into(),
            stream_id: stream.into(),
            caller_id: "chain-eval".into(),
            event_type: "tool_result".into(),
            actor: "evaluator".into(),
            input_json: serde_json::json!({"tool": tool, "input": format!("arg{round}")}),
            expected_outcome: String::new(),
            actual_outcome: format!("done {round} {tool}"),
            origin_uri: "t://chain-eval".into(),
            surprise_score: 0.0,
            novelty_flag: false,
            tool_chain_sig: String::new(),
            causal_parents: vec![],
        })
        .expect("observe");
}

#[test]
fn repeated_tool_sequence_feeds_chain_ledger_to_threshold() {
    let dir = std::env::temp_dir().join(format!("cogmem-chain-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let engine = Engine::open(&dir).expect("engine open");

    // A,B,C × 3 轮：滑动窗口自第 3 次起稳定在 "A>B>C"，第 9 次累计到 3。
    for round in 0..3 {
        for tool in ["A", "B", "C"] {
            observe(&engine, "s1", tool, round);
        }
    }

    let conn = engine.read_conn().expect("read conn");
    let count: i64 = conn
        .query_row(
            "SELECT success_count FROM tool_chain_runs
             WHERE workspace_id='ws' AND tool_chain_sig='A>B>C'",
            [],
            |r| r.get(0),
        )
        .expect("A>B>C ledger row must exist");
    assert_eq!(
        count, 3,
        "repeated 3-tool sequence must reach the promotion threshold"
    );

    // trace 行携带推导 sig（审计可溯源，非仅台账侧）
    let stored: String = conn
        .query_row(
            "SELECT tool_chain_sig FROM event_traces
             WHERE workspace_id='ws' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("last trace");
    assert_eq!(stored, "A>B>C");

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn explicit_sig_and_non_tool_events_keep_legacy_behavior() {
    let dir = std::env::temp_dir().join(format!("cogmem-chain2-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let engine = Engine::open(&dir).expect("engine open");

    // 客户端显式送 sig：服务端不覆盖
    engine
        .writer()
        .observe(ObserveRequest {
            workspace_id: "ws".into(),
            stream_id: "s2".into(),
            caller_id: "chain-eval".into(),
            event_type: "tool_result".into(),
            actor: "evaluator".into(),
            input_json: serde_json::json!({"tool": "X"}),
            expected_outcome: String::new(),
            actual_outcome: "done".into(),
            origin_uri: "t://".into(),
            surprise_score: 0.0,
            novelty_flag: false,
            tool_chain_sig: "CLIENT>SIG".into(),
            causal_parents: vec![],
        })
        .expect("observe");
    // turn 事件（非 tool_result）：不推导
    engine
        .writer()
        .observe(ObserveRequest {
            workspace_id: "ws".into(),
            stream_id: "s2".into(),
            caller_id: "chain-eval".into(),
            event_type: "turn".into(),
            actor: "evaluator".into(),
            input_json: serde_json::json!({"q": "hello"}),
            expected_outcome: String::new(),
            actual_outcome: String::new(),
            origin_uri: "t://".into(),
            surprise_score: 0.0,
            novelty_flag: false,
            tool_chain_sig: String::new(),
            causal_parents: vec![],
        })
        .expect("observe");

    let conn = engine.read_conn().expect("read conn");
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM tool_chain_runs WHERE workspace_id='ws'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(n >= 1, "explicit sig must still bump the ledger");
    let sig: String = conn
        .query_row(
            "SELECT tool_chain_sig FROM tool_chain_runs WHERE workspace_id='ws' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sig, "CLIENT>SIG", "server must not override client sig");
    let turn_sig: String = conn
        .query_row(
            "SELECT tool_chain_sig FROM event_traces WHERE event_type='turn'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(turn_sig, "", "turn events carry no derived sig");

    drop(engine);
    std::fs::remove_dir_all(&dir).ok();
}