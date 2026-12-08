//! 技能目录 REST 黄金测试（P8）：401 鉴权、能力分级、创建→Dry-run→verified
//! 晋升、outcome 台账、curator 提案幂等审批、依赖失效自动翻转。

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
    let dir = std::env::temp_dir().join(format!("cogmem-skills-test-{}", ulid::Ulid::new()));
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

fn skill_body(name: &str) -> Value {
    json!({
        "workspace_id": "ws-sk",
        "name": name,
        "trigger_description": "提交紧急备件单",
        "skill_markdown": format!("# {name}\n\n- 检查金额\n- 提交\n"),
    })
}

/// 同步本体（对象 + 动作），返回 (object_id, action_id)。
async fn seed_ontology(app: &axum::Router, admin: &str) -> (String, String) {
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/ontology/sync",
            Some(admin),
            Some(json!({
                "workspace_id": "ws-sk",
                "system_id": "erp",
                "objects": [{"name": "order", "display_name": "单据", "primary_key": "id"}],
                "actions": [{"object": "order", "name": "submit", "risk_level": "low",
                             "input_schema": {"required": ["amount"]}}],
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = app
        .clone()
        .oneshot(req(
            "GET",
            "/v1/ontology/inspect?workspace_id=ws-sk",
            Some(admin),
            None,
        ))
        .await
        .unwrap();
    let v = body_json(resp).await;
    let object_id = v["objects"][0]["id"].as_str().unwrap().to_string();
    let resp = app
        .clone()
        .oneshot(req(
            "GET",
            &format!("/v1/ontology/inspect?workspace_id=ws-sk&object_id={object_id}"),
            Some(admin),
            None,
        ))
        .await
        .unwrap();
    let v = body_json(resp).await;
    let action_id = v["actions"][0]["id"].as_str().unwrap().to_string();
    (object_id, action_id)
}

#[tokio::test]
async fn skills_endpoints_require_token() {
    let env = test_env();
    let app = router(env.state.clone());
    for (method, uri) in [
        ("GET", "/v1/skills"),
        ("GET", "/v1/skills/sk_1"),
        ("POST", "/v1/skills"),
        ("GET", "/v1/skills/proposals"),
    ] {
        let resp = app
            .clone()
            .oneshot(req(method, uri, None, Some(json!({}))))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn read_only_token_reads_but_cannot_write() {
    let env = test_env();
    let app = router(env.state.clone());
    let ro = env.state.tokens.read_only_token().to_string();
    let resp = app
        .clone()
        .oneshot(req("GET", "/v1/skills?workspace_id=ws-sk", Some(&ro), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = app
        .clone()
        .oneshot(req("POST", "/v1/skills", Some(&ro), Some(skill_body("x"))))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn create_dryrun_promotes_and_outcomes_record() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();

    let resp = app
        .clone()
        .oneshot(req("POST", "/v1/skills", Some(&admin), Some(skill_body("提交备件单"))))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    let id = v["skill_id"].as_str().unwrap().to_string();
    assert_eq!(v["state"], "draft");

    // 列表含新技能（draft 徽章源）
    let resp = app
        .clone()
        .oneshot(req("GET", "/v1/skills?workspace_id=ws-sk", Some(&admin), None))
        .await
        .unwrap();
    let rows = body_json(resp).await;
    assert!(rows.as_array().unwrap().iter().any(|r| r["id"] == id));

    // 详情：SKILL.md 原文可见
    let resp = app
        .clone()
        .oneshot(req("GET", &format!("/v1/skills/{id}?workspace_id=ws-sk"), Some(&admin), None))
        .await
        .unwrap();
    let detail = body_json(resp).await;
    assert!(detail["skill_markdown"].as_str().unwrap().contains("检查金额"));

    // Dry-run 记录：静态沙箱通过 → 晋升 verified，台账留痕
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/skills/{id}/dry-run?workspace_id=ws-sk"),
            Some(&admin),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["passed"], true);
    assert_eq!(v["state"], "verified");

    // outcome 记录：成功 + 失败各一次
    for (success, expect) in [(true, 1), (false, 1)] {
        let resp = app
            .clone()
            .oneshot(req(
                "POST",
                &format!("/v1/skills/{id}/outcomes?workspace_id=ws-sk"),
                Some(&admin),
                Some(json!({"workspace_id": "ws-sk", "success": success, "note": "n"})),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert_eq!(v["success_count"], expect);
    }

    // 详情 outcome 台账：dry-run + 两条 outcome，晋升路径不隐藏
    let resp = app
        .clone()
        .oneshot(req("GET", &format!("/v1/skills/{id}?workspace_id=ws-sk"), Some(&admin), None))
        .await
        .unwrap();
    let detail = body_json(resp).await;
    let outcomes = detail["outcomes"].as_array().unwrap();
    assert_eq!(outcomes.len(), 3);
    assert!(outcomes
        .iter()
        .any(|o| o["eval_kind"] == "skill_dry_run" && o["passed"] == true));
    assert_eq!(detail["state"], "verified");
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn curator_proposal_approve_is_idempotent() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();

    let proposal = json!({
        "workspace_id": "ws-sk",
        "name": "curator 候选",
        "trigger_description": "每周一导出周报",
        "skill_markdown": "# 周报\n\n- 拉数据\n",
    });
    let r1 = app
        .clone()
        .oneshot(req("POST", "/v1/skills/proposals", Some(&admin), Some(proposal.clone())))
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let p1 = body_json(r1).await["proposal_id"].as_str().unwrap().to_string();
    // 同 payload 再提案 → 复用同一 pending 提案（幂等）
    let r2 = app
        .clone()
        .oneshot(req("POST", "/v1/skills/proposals", Some(&admin), Some(proposal)))
        .await
        .unwrap();
    let p2 = body_json(r2).await["proposal_id"].as_str().unwrap().to_string();
    assert_eq!(p1, p2);

    // 审阅队列可见
    let resp = app
        .clone()
        .oneshot(req("GET", "/v1/skills/proposals?workspace_id=ws-sk", Some(&admin), None))
        .await
        .unwrap();
    let v = body_json(resp).await;
    assert_eq!(v["proposals"].as_array().unwrap().len(), 1);
    assert_eq!(v["proposals"][0]["proposal_kind"], "skill");

    // 批准 → 技能落目录
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/proposals/{p1}/approve"),
            Some(&admin),
            Some(json!({"workspace_id": "ws-sk"})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["applied"], true);
    let skill_id = v["result"]["skill_id"].as_str().unwrap().to_string();

    // 重放批准 → 200 幂等（不重复落技能）
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/proposals/{p1}/approve"),
            Some(&admin),
            Some(json!({"workspace_id": "ws-sk"})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["applied"], false);
    assert_eq!(v["result"]["replayed"], true);
    let rows = body_json(
        app.clone()
            .oneshot(req("GET", "/v1/skills?workspace_id=ws-sk", Some(&admin), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        rows.as_array().unwrap().iter().filter(|r| r["id"] == skill_id).count(),
        1,
        "replayed approve must not duplicate the skill"
    );

    // 驳回路径：新提案 reject 后再 approve → 409
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/skills/proposals",
            Some(&admin),
            Some(json!({
                "workspace_id": "ws-sk",
                "name": "被驳提案",
                "trigger_description": "t",
                "skill_markdown": "md",
            })),
        ))
        .await
        .unwrap();
    let p3 = body_json(resp).await["proposal_id"].as_str().unwrap().to_string();
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/proposals/{p3}/reject"),
            Some(&admin),
            Some(json!({"workspace_id": "ws-sk"})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/proposals/{p3}/approve"),
            Some(&admin),
            Some(json!({"workspace_id": "ws-sk"})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    std::fs::remove_dir_all(&env.dir).ok();
}

#[tokio::test]
async fn dep_version_change_flips_to_needs_reverify() {
    let env = test_env();
    let app = router(env.state.clone());
    let admin = env.state.tokens.admin_token().to_string();
    let (object_id, action_id) = seed_ontology(&app, &admin).await;

    // 创建绑定对象/动作的技能 → Dry-run 晋升 verified
    let mut body = skill_body("绑定动作的技能");
    body["target_object_id"] = json!(object_id);
    body["target_action_id"] = json!(action_id);
    let resp = app
        .clone()
        .oneshot(req("POST", "/v1/skills", Some(&admin), Some(body)))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let id = body_json(resp).await["skill_id"].as_str().unwrap().to_string();
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/skills/{id}/dry-run?workspace_id=ws-sk"),
            Some(&admin),
            Some(json!({})),
        ))
        .await
        .unwrap();
    assert_eq!(body_json(resp).await["state"], "verified");

    // 批准一条 precondition 提案 → action_version +1 → 依赖版本漂移
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            "/v1/ontology/propose",
            Some(&admin),
            Some(json!({
                "workspace_id": "ws-sk",
                "kind": "precondition",
                "payload": {"action_id": action_id, "precondition": "必须有特批单号"},
            })),
        ))
        .await
        .unwrap();
    let pid = body_json(resp).await["proposal_id"].as_str().unwrap().to_string();
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/v1/proposals/{pid}/approve"),
            Some(&admin),
            Some(json!({"workspace_id": "ws-sk"})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 列表读取触发重验 → needs_reverify 自动翻转并在列表/详情可见
    let resp = app
        .clone()
        .oneshot(req("GET", "/v1/skills?workspace_id=ws-sk", Some(&admin), None))
        .await
        .unwrap();
    let rows = body_json(resp).await;
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap();
    assert_eq!(row["state"], "needs_reverify");

    let resp = app
        .clone()
        .oneshot(req("GET", &format!("/v1/skills/{id}?workspace_id=ws-sk"), Some(&admin), None))
        .await
        .unwrap();
    let detail = body_json(resp).await;
    assert_eq!(detail["state"], "needs_reverify");
    let bad = detail["dep_status"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| !d["valid"].as_bool().unwrap())
        .unwrap();
    assert!(bad["reason"].as_str().unwrap().contains("版本漂移"));
    std::fs::remove_dir_all(&env.dir).ok();
}