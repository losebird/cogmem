//! P9 设置/实验室/Onboarding/诊断 REST。
//!
//! - 服务商配置：凭据仍走既有 `<home>/credentials.json` 通道（[`Credentials`]），
//!   响应**绝不**回显 api_key；保存后运行中的路由器不热替换（重启生效，UI 如实标注），
//!   验证/取模型列表用请求内凭据即时执行；
//! - 实验室：`<home>/labs.json` 开关，实验特性以 [`LabsConfig::enabled`] 为门隔离；
//! - Onboarding：首启标记 `<home>/onboarding.json`；fresh = 真相源无任何数据；
//! - 诊断：只读聚合真相源计数 / FTS 投影健康 / 投影状态，恢复动作复用既有
//!   `/v1/rebuild`、`/v1/export`、`/v1/restore`。

use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::Json;
use cogmem_core::config::credentials::{
    DEFAULT_REFLEX_MODEL, DEFAULT_SYNTHESIS_MODEL, Credentials,
};
use crate::parser_service::ParserServiceConfig;
use cogmem_core::config::labs::{KNOWN_LABS, LabsConfig};
use cogmem_core::error::{CogMemError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::state::AppState;


/// 运行期策略持久化文件（<home>/runtime_policy.json）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RuntimePolicy {
    pub distill_cycles_per_day: usize,
    pub yield_foreground: bool,
}

pub fn load_policy(home: &std::path::Path) -> Option<(usize, bool)> {
    let raw = std::fs::read_to_string(home.join("runtime_policy.json")).ok()?;
    let p: RuntimePolicy = serde_json::from_str(&raw).ok()?;
    Some((p.distill_cycles_per_day, p.yield_foreground))
}

pub fn save_policy(home: &std::path::Path, p: &RuntimePolicy) -> std::io::Result<()> {
    std::fs::write(
        home.join("runtime_policy.json"),
        serde_json::to_string_pretty(p)?,
    )
}

#[derive(Deserialize)]
struct PolicyBody {
    #[serde(default)]
    distill_cycles_per_day: Option<usize>,
    #[serde(default)]
    yield_foreground: Option<bool>,
}

/// GET /v1/settings/policy — 运行期策略当前值（read_only）。
async fn get_policy(State(state): State<AppState>) -> Response {
    let gate = &state.sleep_gate;
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "distill_cycles_per_day": gate.max_cycles_per_day(),
            "yield_foreground": gate.yields_foreground(),
        })),
    )
        .into_response()
}

/// PUT /v1/settings/policy — 写入并即时生效（admin）：滑块与让路开关。
async fn put_policy(
    State(state): State<AppState>,
    Json(body): Json<PolicyBody>,
) -> Response {
    let cycles = body
        .distill_cycles_per_day
        .unwrap_or_else(|| state.sleep_gate.max_cycles_per_day())
        .clamp(1, 2000);
    let yield_fg = body.yield_foreground.unwrap_or_else(|| state.sleep_gate.yields_foreground());
    state.sleep_gate.set_max_cycles_per_day(cycles);
    state.sleep_gate.set_yield_foreground(yield_fg);
    let p = RuntimePolicy {
        distill_cycles_per_day: cycles,
        yield_foreground: yield_fg,
    };
    match save_policy(state.engine.home(), &p) {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/settings/llm",
            get(get_llm_settings).post(save_llm_settings),
        )
        .route("/v1/settings/llm/validate", post(validate_llm))
        .route("/v1/settings/llm/models", post(list_models))
        .route("/v1/labs", get(get_labs).put(put_labs))
        .route("/v1/settings/policy", get(get_policy).put(put_policy))
        .route(
            "/v1/settings/parser-service",
            get(get_parser_service)
                .put(put_parser_service)
                .delete(delete_parser_service),
        )
        .route(
            "/v1/settings/parser-service/health",
            get(get_parser_service_health),
        )
        .route("/v1/onboarding/status", get(onboarding_status))
        .route("/v1/onboarding/complete", post(onboarding_complete))
        .route("/v1/diagnostics", get(diagnostics))
}

fn err(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(json!({ "error": e.to_string() }))).into_response()
}

fn ok(v: Value) -> Response {
    (StatusCode::OK, Json(v)).into_response()
}

// ── 服务商配置 ─────────────────────────────────────────────────────────

/// `GET /v1/settings/llm` — 当前服务商状态（read_only；绝不含 api_key）。
async fn get_llm_settings(State(state): State<AppState>) -> Response {
    let creds = Credentials::load(state.engine.home());
    ok(match creds {
        Some(c) => json!({
            "configured": true,
            "provider": c.provider,
            "label": c.label,
            "reflex_model": c.reflex_model,
            "synthesis_model": c.synthesis_model,
            "base_url_set": c.base_url.as_deref().unwrap_or("").trim().chars().count() > 0,
            "bearer_auth": c.bearer_auth,
            "rerank": c.rerank,
            "embedding_model": c.embedding_model,
            // 与 base_url_set 同口径：URL 只回显在位与否（不回显值）
            "embedding_base_url_set": c
                .embedding_base_url
                .as_deref()
                .unwrap_or("")
                .trim()
                .chars()
                .count()
                > 0,
        }),
        None => json!({ "configured": false }),
    })
}

#[derive(Debug, Deserialize)]
struct LlmBody {
    provider: String,
    api_key: String,
    #[serde(default)]
    reflex_model: Option<String>,
    #[serde(default)]
    synthesis_model: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    bearer_auth: bool,
    #[serde(default)]
    rerank: bool,
    /// custom 服务商显示名（仅展示，不参与路由）
    #[serde(default)]
    label: Option<String>,
    /// Embedding 模型名（A2 API embeddings 档；空 = 向量路径关闭，检索纯 BM25）
    #[serde(default)]
    embedding_model: Option<String>,
    /// Embeddings 独立 API 根（向量档与 LLM 网关解耦，如本地 Ollama；
    /// 空 = 回落 base_url 按 provider 方言解析）
    #[serde(default)]
    embedding_base_url: Option<String>,
}

impl LlmBody {
    fn to_credentials(&self) -> Result<Credentials> {
        let c = Credentials {
            provider: self.provider.clone(),
            api_key: self.api_key.clone(),
            reflex_model: self
                .reflex_model
                .clone()
                .unwrap_or_else(|| DEFAULT_REFLEX_MODEL.to_string()),
            synthesis_model: self
                .synthesis_model
                .clone()
                .unwrap_or_else(|| DEFAULT_SYNTHESIS_MODEL.to_string()),
            rerank: self.rerank,
            base_url: self.base_url.clone(),
            bearer_auth: self.bearer_auth,
            label: self.label.clone(),
            embedding_model: self.embedding_model.clone(),
            embedding_base_url: self.embedding_base_url.clone(),
        };
        c.validated()?;
        // 离线构造复验（provider 方言支持面）
        cogmem_core::config::model_router::LlmRouter::from_credentials(&c)?;
        Ok(c)
    }
}

/// `POST /v1/settings/llm` — 保存凭据（admin）。响应不含 api_key。
async fn save_llm_settings(State(state): State<AppState>, Json(body): Json<LlmBody>) -> Response {
    let creds = match body.to_credentials() {
        Ok(c) => c,
        Err(e) => return err(e),
    };
    if let Err(e) = creds.save(state.engine.home()) {
        return err(CogMemError::Invalid(format!("save credentials: {e}")));
    }
    ok(json!({
        "saved": true,
        "provider": creds.provider,
        // 运行中的 LlmRouter 不热替换：重启守护进程后 critic/rerank 生效（如实标注）
        "applies_after_restart": true,
    }))
}

/// `POST /v1/settings/llm/validate` — 验证凭据（admin）。
/// body 缺省用已保存凭据；先离线构造，再 15s 超时活体探针（零成本单轮补全）。
/// 响应只含 ok/error/延迟，绝不含 api_key。
async fn validate_llm(State(state): State<AppState>, Json(body): Json<Option<LlmBody>>) -> Response {
    let creds = match body {
        Some(b) => match b.to_credentials() {
            Ok(c) => c,
            Err(e) => return err(e),
        },
        None => match Credentials::load(state.engine.home()) {
            Some(c) => c,
            None => {
                return err(CogMemError::Invalid(
                    "no credentials saved; submit provider + api_key".into(),
                ))
            }
        },
    };
    let router = match cogmem_core::config::model_router::LlmRouter::from_credentials(&creds) {
        Ok(r) => r,
        Err(e) => return err(e),
    };
    let t0 = std::time::Instant::now();
    let probe = tokio::time::timeout(
        Duration::from_secs(15),
        router.complete("Reply with the single word: OK", false),
    )
    .await;
    match probe {
        Ok(Ok(_)) => ok(json!({
            "ok": true,
            "provider": creds.provider,
            "latency_ms": t0.elapsed().as_millis() as u64,
        })),
        Ok(Err(e)) => ok(json!({
            "ok": false,
            "provider": creds.provider,
            "error": e.to_string(),
            "latency_ms": t0.elapsed().as_millis() as u64,
        })),
        Err(_) => ok(json!({
            "ok": false,
            "provider": creds.provider,
            "error": "probe timeout (15s)",
            "latency_ms": 15_000u64,
        })),
    }
}

/// `POST /v1/settings/llm/models` — 拉取模型列表（admin；仅网络动作）。
/// OpenAI 兼容方言走 GET {base}/models；anthropic 走 GET {base}/v1/models。
/// body 缺省用已保存凭据。失败返回错误信息（UI 回落手输模型名）。
async fn list_models(State(state): State<AppState>, Json(body): Json<Option<LlmBody>>) -> Response {
    let creds = match body {
        Some(b) => match b.to_credentials() {
            Ok(c) => c,
            Err(e) => return err(e),
        },
        None => match Credentials::load(state.engine.home()) {
            Some(c) => c,
            None => {
                return err(CogMemError::Invalid(
                    "no credentials saved; submit provider + api_key".into(),
                ))
            }
        },
    };
    let base = creds
        .base_url
        .as_deref()
        .filter(|u| !u.trim().is_empty())
        .map(|u| u.trim_end_matches('/').to_string())
        .unwrap_or_else(|| {
            if creds.provider == "anthropic" {
                "https://api.anthropic.com".to_string()
            } else {
                "https://api.deepseek.com".to_string()
            }
        });
    let url = if creds.provider == "anthropic" {
        format!("{base}/v1/models")
    } else {
        format!("{base}/models")
    };
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(e) => return err(CogMemError::Invalid(format!("http client: {e}"))),
    };
    let mut req = client.get(&url);
    if creds.provider == "anthropic" {
        req = req.header("anthropic-version", "2023-06-01");
        if creds.bearer_auth {
            req = req.bearer_auth(&creds.api_key);
        } else {
            req = req.header("x-api-key", &creds.api_key);
        }
    } else {
        req = req.bearer_auth(&creds.api_key);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            let models: Vec<String> = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| {
                    v.get("data")
                        .and_then(|d| d.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|m| m.get("id").and_then(|i| i.as_str()))
                                .map(|s| s.to_string())
                                .collect()
                        })
                })
                .unwrap_or_default();
            ok(json!({ "models": models }))
        }
        Ok(resp) => err(CogMemError::Invalid(format!(
            "model list fetch failed: HTTP {}",
            resp.status()
        ))),
        Err(e) => err(CogMemError::Invalid(format!("model list fetch failed: {e}"))),
    }
}

// ── 实验室开关 ─────────────────────────────────────────────────────────

/// `GET /v1/labs` — 注册表 + 当前开关（read_only）。
async fn get_labs(State(state): State<AppState>) -> Response {
    let labs = LabsConfig::load(state.engine.home());
    ok(json!({
        "labs": KNOWN_LABS.iter().map(|id| json!({
            "id": id,
            "enabled": labs.enabled(id),
        })).collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Deserialize)]
struct LabsBody {
    flags: std::collections::BTreeMap<String, bool>,
}

/// `PUT /v1/labs` — 置开关（admin；未登记 ID 拒绝）。
async fn put_labs(State(state): State<AppState>, Json(body): Json<LabsBody>) -> Response {
    let mut labs = LabsConfig::load(state.engine.home());
    for (id, on) in &body.flags {
        if let Err(e) = labs.set(id, *on) {
            return err(e);
        }
    }
    if let Err(e) = labs.save(state.engine.home()) {
        return err(CogMemError::Invalid(format!("save labs: {e}")));
    }
    ok(json!({
        "labs": KNOWN_LABS.iter().map(|id| json!({
            "id": id,
            "enabled": labs.enabled(id),
        })).collect::<Vec<_>>(),
    }))
}

// ── Onboarding ─────────────────────────────────────────────────────────

/// `GET /v1/onboarding/status` — 首启状态（read_only）。
/// fresh = 真相源无任何语义记忆/事件/会话；completed = onboarding.json 已落盘。
async fn onboarding_status(State(state): State<AppState>) -> Response {
    let home = state.engine.home().to_path_buf();
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<Value> {
        let conn = engine.read_conn()?;
        let count = |sql: &str| -> i64 {
            conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0)
        };
        let fresh = count("SELECT COUNT(*) FROM semantic_units") == 0
            && count("SELECT COUNT(*) FROM event_traces") == 0
            && count("SELECT COUNT(*) FROM threads") == 0;
        Ok(json!({
            "fresh": fresh,
            "completed": home.join("onboarding.json").exists(),
        }))
    });
    match fut.await {
        Ok(Ok(v)) => ok(v),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// `POST /v1/onboarding/complete` — 落盘首启完成标记（admin；幂等）。
async fn onboarding_complete(State(state): State<AppState>) -> Response {
    let home = state.engine.home().to_path_buf();
    let body = json!({
        "completed_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    });
    match std::fs::write(home.join("onboarding.json"), body.to_string()) {
        Ok(_) => ok(json!({ "completed": true })),
        Err(e) => err(CogMemError::Invalid(format!("write onboarding.json: {e}"))),
    }
}

// ── 存储诊断 ───────────────────────────────────────────────────────────

/// `GET /v1/diagnostics` — 存储诊断只读聚合（read_only）。
/// 恢复动作复用既有端点：`POST /v1/rebuild`（admin）、`/v1/export`、`/v1/restore`（admin）。
async fn diagnostics(State(state): State<AppState>) -> Response {
    let home = state.engine.home().to_path_buf();
    let engine = state.engine.clone();
    let projection = state.engine.projection_status().ok();
    let fut = tokio::task::spawn_blocking(move || -> Result<Value> {
        let conn = engine.read_conn()?;
        let count = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, [], |r| r.get(0))?) };
        let db_bytes = std::fs::metadata(home.join("cogmem.db")).map(|m| m.len()).unwrap_or(0);
        let fts_exists: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='search_fts'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)?;
        let fts_rows: i64 = if fts_exists {
            conn.query_row("SELECT COUNT(*) FROM search_fts", [], |r| r.get(0))?
        } else {
            0
        };
        // FTS 是纯投影：真相源应索引行数（active/draft 非静音语义 + 非 tombstone 事件）
        let expected: i64 = count(
            "SELECT (SELECT COUNT(*) FROM semantic_units
                      WHERE lifecycle_state IN ('active','draft') AND muted = 0)
                  + (SELECT COUNT(*) FROM event_traces WHERE event_type != 'tombstone')",
        )?;
        let onboarding_done = home.join("onboarding.json").exists();
        // A2 向量层覆盖率（诊断）：未配 embedding_model → configured=false（纯 BM25 默认）
        let embed_model = Credentials::load(&home)
            .and_then(|c| c.embedding_model.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let embeddings = match &embed_model {
            Some(m) => {
                let (vec_n, total) =
                    cogmem_core::embed::embedder::embedding_coverage(&conn, m).unwrap_or((0, 0));
                json!({
                    "configured": true,
                    "model": m,
                    "vectorized": vec_n,
                    "active_units": total,
                })
            }
            None => json!({ "configured": false }),
        };
        Ok(json!({
            "db_bytes": db_bytes,
            "counts": {
                "semantic_units": count("SELECT COUNT(*) FROM semantic_units")?,
                "semantic_active": count("SELECT COUNT(*) FROM semantic_units WHERE lifecycle_state='active' AND muted=0")?,
                "event_traces": count("SELECT COUNT(*) FROM event_traces")?,
                "procedural_skills": count("SELECT COUNT(*) FROM procedural_skills")?,
                "threads": count("SELECT COUNT(*) FROM threads")?,
                "policies_active": count("SELECT COUNT(*) FROM world_policies WHERE lifecycle_state='active'")?,
                "policies_superseded": count("SELECT COUNT(*) FROM world_policies WHERE lifecycle_state='superseded'")?,
                "distill_queue": count("SELECT COUNT(*) FROM distill_queue")?,
            },
            "search_index": {
                "exists": fts_exists,
                "rows": fts_rows,
                "expected": expected,
                "consistent": fts_exists && fts_rows == expected,
            },
            "credentials_configured": Credentials::load(&home).is_some(),
            "embeddings": embeddings,
            "onboarding_completed": onboarding_done,
            "projection": projection.map(|p| serde_json::to_value(p).unwrap_or(Value::Null)),
        }))
    });
    match fut.await {
        Ok(Ok(v)) => ok(v),
        Ok(Err(e)) => err(e),
        Err(join) => err(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}
// ── 文档解析服务（parser-service.json；PRD P0 PDF/多模态导入） ─────────

/// `GET /v1/settings/parser-service` — 解析服务状态（read_only；绝不含 api_key）。
async fn get_parser_service(State(state): State<AppState>) -> Response {
    let cfg = ParserServiceConfig::load(state.engine.home());
    ok(match cfg {
        Some(c) => json!({
            "configured": true,
            "provider": c.provider,
            "base_url": c.base_url,
            "api_key_set": c.api_key.as_deref().unwrap_or("").trim().chars().count() > 0,
            "timeout_secs": c.timeout_secs,
            "extensions": c.extensions,
        }),
        None => json!({ "configured": false }),
    })
}

/// `GET /v1/settings/parser-service/health` — 解析链活体探测（read_only；绝不含
/// api_key）。实探 wrapper `/health`（wrapper 自活探 docling 回 docling_up），
/// 一次报全链：wrapper_up（wrapper 可达否）/ docling_up（Docling 可达否）。
/// 不可达/超时 = false（如实，铁律 8）；未配置 parser-service → configured=false。
async fn get_parser_service_health(State(state): State<AppState>) -> Response {
    // 看门狗态（enabled/attempts/last_ok/last_error/fail_streak）一并暴露
    let watchdog = {
        let s = crate::parse_chain_watch::lock(&state);
        serde_json::to_value(&*s).unwrap_or(json!({}))
    };
    let Some(c) = ParserServiceConfig::load(state.engine.home()) else {
        return ok(json!({ "configured": false, "watchdog": watchdog }));
    };
    let url = format!("{}/health", c.base_url.trim_end_matches('/'));
    let (wrapper_up, docling_up) = probe_parse_chain(&url).await;
    ok(json!({
        "configured": true,
        "provider": c.provider,
        "base_url": c.base_url,
        "wrapper_up": wrapper_up,
        "docling_up": docling_up,
        "watchdog": watchdog,
    }))
}

/// 实探 wrapper `/health` → (wrapper 可达, docling 可达)。短超时（4s）；任何
/// 失败/非 2xx = (false, false)——健康探测绝不抛错拖垮状态端点。
async fn probe_parse_chain(url: &str) -> (bool, bool) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
    else {
        return (false, false);
    };
    match client.get(url).send().await {
        Ok(resp) if resp.status().is_success() => {
            let docling_up = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("docling_up").and_then(|b| b.as_bool()))
                .unwrap_or(false);
            (true, docling_up)
        }
        _ => (false, false),
    }
}

#[derive(Debug, Deserialize)]
struct ParserServiceBody {
    #[serde(default)]
    provider: Option<String>,
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    extensions: Option<Vec<String>>,
}

/// `PUT /v1/settings/parser-service` — 保存（admin）。保存即时生效
/// （每次摄取时读文件，无缓存），api_key 绝不回显。
async fn put_parser_service(
    State(state): State<AppState>,
    Json(b): Json<ParserServiceBody>,
) -> Response {
    if b.base_url.trim().is_empty() {
        return err(CogMemError::Invalid("base_url required".into()));
    }
    let provider = b.provider.unwrap_or_else(|| "docling".into());
    // 仅支持 docling：收下其它 provider 名会让消费侧（load 的
    // provider=="docling" 判定）静默不生效，UI「已保存」与行为背离
    if provider != "docling" {
        return err(CogMemError::Invalid(format!(
            "unsupported parser provider: {provider} (only docling)"
        )));
    }
    let cfg = ParserServiceConfig {
        provider,
        base_url: b.base_url.trim().to_string(),
        api_key: b.api_key.filter(|k| !k.trim().is_empty()),
        // 钳制 1..3600：0 → 摄取即刻超时；巨值 → 摄取请求悬挂过久
        timeout_secs: b.timeout_secs.unwrap_or(300).clamp(1, 3600),
        extensions: b.extensions.unwrap_or_else(|| vec!["pdf".into()]),
    };
    match cfg.save(state.engine.home()) {
        Ok(()) => ok(json!({ "saved": true })),
        Err(e) => err(e),
    }
}

/// `DELETE /v1/settings/parser-service` — 移除配置（admin；回到未配置 =
/// PDF 清晰拒绝的 Zero-LLM 行为）。
async fn delete_parser_service(State(state): State<AppState>) -> Response {
    match ParserServiceConfig::remove(state.engine.home()) {
        Ok(()) => ok(json!({ "removed": true })),
        Err(e) => err(e),
    }
}
