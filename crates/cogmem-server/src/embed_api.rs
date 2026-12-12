//! API embeddings 客户端（A2 首档，SPEC §3.1.2 三级降级；2026-12-10 用户
//! 拍板「API embeddings 方案」）：OpenAI 兼容 `POST {base}/embeddings`。
//! 分层：core 只做存储与融合（`cogmem_core::embed::embedder`），网络调用
//! 全部聚合在本模块——core 零新增依赖。
//!
//! 铁律 8 fail-soft：无凭据 / 未配 embedding_model / 方言不支持 / 网络
//! 失败 → 一律回落纯 BM25，主路径绝不阻塞。查询路径 5s 超时静默降级
//! （热路径不为向量档等待）；rebuild 路径如实报错（治理动作要看得见）。
//!
//! 地址解析（2026-12-10 选项 B）：`embedding_base_url` 显式配置时向量档
//! 独立指向该 OpenAI 兼容服务（如本地 Ollama），与 LLM 方言解耦；未配置
//! 时回落 `base_url` 并按 provider 方言解析（anthropic Messages 方言无
//! embeddings 端点 = 不可用）。

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use cogmem_core::config::credentials::Credentials;
use cogmem_core::embed::embedder::QueryEmbedding;
use cogmem_core::error::{CogMemError, Result};

use crate::state::AppState;

/// OpenAI 兼容 embeddings 端点的分批上限（保守值；网关自行可再分）。
const BATCH: usize = 64;
/// 查询路径超时：检索是热路径，向量档失败立即降级 BM25。
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
/// rebuild 路径超时：批量转换，宽一些。
const REBUILD_TIMEOUT: Duration = Duration::from_secs(60);
/// rebuild 单次调用缺省上限（可被 body.limit 覆盖；分批循环直到做完或到顶）。
const REBUILD_DEFAULT_CAP: i64 = 5000;

pub struct EmbeddingClient {
    base: String,
    api_key: String,
    pub model: String,
    http: reqwest::Client,
    timeout: Duration,
}

impl EmbeddingClient {
    /// 从凭据构造（rebuild 超时档）；None = 不可用（未配 embedding_model /
    /// 地址无法解析）——调用方回落纯 BM25。
    pub fn from_credentials(c: &Credentials) -> Option<Self> {
        Self::with_timeout(c, REBUILD_TIMEOUT)
    }

    pub fn with_timeout(c: &Credentials, timeout: Duration) -> Option<Self> {
        let model = c.embedding_model.as_deref()?.trim().to_string();
        if model.is_empty() {
            return None;
        }
        // 地址解析：embedding_base_url 显式配置时向量档独立指向该服务
        // （OpenAI 兼容契约，与 LLM 方言解耦——Messages 方言门只约束复用
        // LLM base 的路径）；未配置回落 base_url + provider 方言规则。
        let base = match explicit_embedding_base(c) {
            Some(b) => b,
            None => {
                if c.provider == "anthropic" {
                    return None; // Messages 方言无 embeddings 端点
                }
                resolve_base(c)?
            }
        };
        Some(Self {
            base,
            api_key: c.api_key.clone(),
            model,
            http: reqwest::Client::new(),
            timeout,
        })
    }

    /// 批量文本 → 向量（BATCH 分块，按输入序返回）；附带消耗的
    /// prompt_tokens（当日计量，C13 口径）。失败如实报错，调用方决定降级。
    pub async fn embed(&self, texts: &[String]) -> Result<(Vec<Vec<f32>>, u64)> {
        let mut out: Vec<Vec<f32>> = Vec::with_capacity(texts.len());
        let mut tokens = 0u64;
        for chunk in texts.chunks(BATCH) {
            let body = json!({ "model": self.model, "input": chunk });
            let resp = self
                .http
                .post(format!("{}/embeddings", self.base))
                .bearer_auth(&self.api_key)
                .json(&body)
                .timeout(self.timeout)
                .send()
                .await
                .map_err(|e| {
                    CogMemError::Invalid(format!("embeddings unreachable at {}: {e}", self.base))
                })?;
            let status = resp.status();
            let raw = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                let snip: String = raw.chars().take(300).collect();
                return Err(CogMemError::Invalid(format!(
                    "embeddings HTTP {status}: {snip}"
                )));
            }
            let v: Value = serde_json::from_str(&raw)
                .map_err(|_| CogMemError::Invalid("embeddings response is not JSON".into()))?;
            if let Some(t) = v
                .get("usage")
                .and_then(|u| u.get("prompt_tokens"))
                .and_then(|t| t.as_u64())
            {
                tokens += t;
            }
            let data = v
                .get("data")
                .and_then(|d| d.as_array())
                .ok_or_else(|| CogMemError::Invalid("embeddings response missing data[]".into()))?;
            let mut items: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
            for (i, d) in data.iter().enumerate() {
                let idx = d
                    .get("index")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(i as u64) as usize;
                let emb: Vec<f32> = d
                    .get("embedding")
                    .and_then(|e| e.as_array())
                    .ok_or_else(|| {
                        CogMemError::Invalid("embeddings data[] missing embedding[]".into())
                    })?
                    .iter()
                    .filter_map(|x| x.as_f64())
                    .map(|x| x as f32)
                    .collect();
                items.push((idx, emb));
            }
            items.sort_by_key(|(i, _)| *i);
            if items.len() != chunk.len() {
                return Err(CogMemError::Invalid(format!(
                    "embeddings returned {} vectors for {} inputs",
                    items.len(),
                    chunk.len()
                )));
            }
            for (_, emb) in items {
                if emb.is_empty() {
                    return Err(CogMemError::Invalid("empty embedding vector".into()));
                }
                out.push(emb);
            }
        }
        Ok((out, tokens))
    }
}

/// 显式 embedding_base_url（去空白；空白 = 未配置，回落 base_url 路径）。
/// 配置即视为 OpenAI 兼容服务根，不论 LLM 方言。
fn explicit_embedding_base(c: &Credentials) -> Option<String> {
    c.embedding_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('/').to_string())
}

/// base_url 解析（embedding_base_url 未配置时的回落路径）：custom 必须
/// 显式配置（凭据 validated() 已保证）；deepseek 尊重用户覆盖、否则官方根；
/// 其余方言无 embeddings 支持面。
fn resolve_base(c: &Credentials) -> Option<String> {
    let explicit = c
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match c.provider.as_str() {
        "custom" => explicit.map(|s| s.trim_end_matches('/').to_string()),
        "deepseek" => Some(
            explicit
                .unwrap_or("https://api.deepseek.com")
                .trim_end_matches('/')
                .to_string(),
        ),
        _ => None,
    }
}

/// 查询向量（检索热路径）：无配置/不可用/失败/超时 → None（纯 BM25，
/// 铁律 8 静默降级——热路径不为向量档等待；显式错误可见面在 rebuild）。
/// token 消耗计入当日计量。
/// C4：技能触发向量幂等回填（只embed空列；fail-soft：无 embeddings 服务
/// → 返回 0 不报错，铁律 8——skill_match 自动降 Dice 路径）。返回本次回填数。
pub async fn ensure_skill_trigger_embeddings(state: &AppState, ws: &str) -> usize {
    let missing: Vec<(String, String)> = state
        .engine
        .read_conn()
        .and_then(|conn| {
            let mut st = conn.prepare(
                "SELECT id, trigger_description FROM procedural_skills
                 WHERE workspace_id = ?1 AND state IN ('verified','draft')
                   AND trigger_embedding_json = ''",
            )?;
            Ok(st
                .query_map(rusqlite::params![ws], |r| Ok((r.get(0)?, r.get(1)?)))?
                .filter_map(|r| r.ok())
                .collect())
        })
        .unwrap_or_default();
    let mut done = 0usize;
    for (id, trigger) in missing {
        let Some(q) = query_embedding(state, &trigger).await else {
            continue;
        };
        let payload = serde_json::to_string(&q.vec).unwrap_or_default();
        if payload.is_empty() {
            continue;
        }
        let engine = state.engine.clone();
        let res = tokio::task::spawn_blocking(move || {
            engine.writer().write_json(move |conn| {
                conn.execute(
                    "UPDATE procedural_skills SET trigger_embedding_json = ?2 WHERE id = ?1",
                    rusqlite::params![id, payload],
                )?;
                Ok(serde_json::json!({}))
            })
        })
        .await;
        if let Err(e) = res {
            tracing::warn!(error = %e, "skill trigger embedding write failed");
        }
        done += 1;
    }
    done
}

pub async fn query_embedding(state: &AppState, text: &str) -> Option<QueryEmbedding> {
    let creds = Credentials::load(state.engine.home())?;
    let client = EmbeddingClient::with_timeout(&creds, QUERY_TIMEOUT)?;
    let model = client.model.clone();
    let (vecs, tokens) = client.embed(&[text.to_string()]).await.ok()?;
    state.metrics.add_llm_tokens(tokens);
    Some(QueryEmbedding {
        vec: vecs.into_iter().next()?,
        model_id: model,
    })
}

#[derive(Deserialize)]
pub struct RebuildBody {
    #[serde(default)]
    pub workspace_id: Option<String>,
    /// 本次上限（缺省 5000；分批 64 循环直到做完或到顶）
    #[serde(default)]
    pub limit: Option<i64>,
}

fn err_msg(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": msg })),
    )
        .into_response()
}

/// `POST /v1/embed/rebuild` — 向量索引重建（admin；A2 API embeddings 档）。
/// 分批选「活跃未静音且缺当前模型向量」的单元 → API 嵌入 → 经 Writer Actor
/// 写 `unit_embeddings`（派生数据，不触真相源；换模型自动重嵌覆盖）。
/// 无配置/方言不支持 = 清晰拒绝（铁律 8）；API 失败如实报错并带已嵌入数。
pub async fn embed_rebuild(
    State(state): State<AppState>,
    Json(body): Json<RebuildBody>,
) -> Response {
    let home = state.engine.home().to_path_buf();
    let ws = body
        .workspace_id
        .unwrap_or_else(|| state.default_workspace());
    let cap = body.limit.unwrap_or(REBUILD_DEFAULT_CAP).clamp(1, 100_000);
    let creds = match Credentials::load(&home) {
        Some(c) => c,
        None => {
            return err_msg(
                "embeddings not configured: credentials.json missing (zero-LLM mode has no vector path; search stays BM25)",
            )
        }
    };
    let client = match EmbeddingClient::from_credentials(&creds) {
        Some(c) => c,
        None => {
            return err_msg(
                "embeddings unavailable: embedding_model must be set, and the address must resolve (OpenAI-compatible provider custom/deepseek with base_url, or an explicit embedding_base_url)",
            )
        }
    };
    let model = client.model.clone();

    let mut embedded = 0usize;
    let mut tokens_total = 0u64;
    for round in 0..500u32 {
        let remaining = cap - embedded as i64;
        if remaining <= 0 {
            break;
        }
        let batch = remaining.min(BATCH as i64) as usize;
        // 选缺向量单元（只读连接）
        let missing = {
            let engine = state.engine.clone();
            let (ws_c, model_c) = (ws.clone(), model.clone());
            match tokio::task::spawn_blocking(move || -> Result<Vec<(String, String)>> {
                let conn = engine.read_conn()?;
                cogmem_core::embed::embedder::units_missing_vectors(
                    &conn, &ws_c, &model_c, batch as i64,
                )
            })
            .await
            {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => return err_msg(&e.to_string()),
                Err(j) => return err_msg(&format!("task join failed: {j}")),
            }
        };
        if missing.is_empty() {
            break;
        }
        let texts: Vec<String> = missing.iter().map(|(_, t)| t.clone()).collect();
        let (vecs, tokens) = match client.embed(&texts).await {
            Ok(v) => v,
            Err(e) => {
                return err_msg(&format!(
                    "embeddings failed at round {round}: {e} (embedded {embedded} so far)"
                ))
            }
        };
        tokens_total += tokens;
        state.metrics.add_llm_tokens(tokens);
        // 落库经 Writer Actor（单写者铁律；派生表同门出入）
        let rows: Vec<(String, Vec<f32>)> = missing
            .into_iter()
            .map(|(id, _)| id)
            .zip(vecs.into_iter())
            .collect();
        let n = rows.len();
        let engine = state.engine.clone();
        let (ws_c, model_c) = (ws.clone(), model.clone());
        let now = cogmem_core::store::actor::now_rfc3339();
        match tokio::task::spawn_blocking(move || -> Result<()> {
            engine.writer().write_json(move |conn| {
                for (id, v) in &rows {
                    cogmem_core::embed::embedder::upsert_embedding(
                        conn, id, &ws_c, &model_c, v, &now,
                    )?;
                }
                Ok(Value::Null)
            })?;
            Ok(())
        })
        .await
        {
            Ok(Ok(())) => embedded += n,
            Ok(Err(e)) => return err_msg(&e.to_string()),
            Err(j) => return err_msg(&format!("task join failed: {j}")),
        }
        if n < batch {
            break; // 不足一批 = 已做完
        }
    }

    // 覆盖率回显（diagnostics 同口径）
    let coverage = {
        let engine = state.engine.clone();
        let model_c = model.clone();
        tokio::task::spawn_blocking(move || -> Result<Value> {
            let conn = engine.read_conn()?;
            let (vec_n, total) =
                cogmem_core::embed::embedder::embedding_coverage(&conn, &model_c)?;
            Ok(json!({ "vectorized": vec_n, "active_units": total }))
        })
        .await
        .ok()
        .and_then(|r| r.ok())
    };
    (
        StatusCode::OK,
        Json(json!({
            "embedded": embedded,
            "tokens_used": tokens_total,
            "model": model,
            "coverage": coverage,
        })),
    )
        .into_response()
}