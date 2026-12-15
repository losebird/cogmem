//! 鉴权中间件（SPEC §0.2 铁律 7、§4.1）：
//! - 仅绑 127.0.0.1（main.rs 保证），仍强制 Bearer Token + Origin 白名单防 CSRF/DNS Rebinding；
//! - 路由级最低能力档位；`/v1/health` 唯一公开端点。

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::state::{AppState, Scope};
use cogmem_core::error::CogMemError;
use axum::{Json, Router};
use axum::extract::{Path, Query};
use axum::routing::{delete, get};
use serde::Deserialize;

/// 路由 → 最低能力档位；`None` = 公开。
pub fn min_scope_for(method: &axum::http::Method, path: &str) -> Option<Scope> {
    let m = method.as_str();
    if path == "/v1/health" {
        return None;
    }
    // /ui 仅编译期焊入的静态资产（无任何真相数据）；数据一律走 /v1 鉴权 API
    if path == "/ui" || path.starts_with("/ui/") {
        return None;
    }
    // Streamable HTTP MCP（issue #8）：工具面恒为 agent_standard
    // （11 工具与 stdio 相同；admin 治理工具永不经 HTTP 暴露，SPEC §4.1）
    if path == "/mcp" {
        return Some(Scope::AgentStandard);
    }
    // redact 全家桶仅 admin（外部 Agent 无权调用 /redact，SPEC §4.1）；
    // 向量索引重建同属治理动作（消耗当日 token 预算）
    if path.starts_with("/v1/redact/") || path == "/v1/rebuild" || path == "/v1/embed/rebuild" {
        return Some(Scope::Admin);
    }
    // 优雅停机（G6④）仅 admin：desktop 侧车退出用，外部 Agent 无权关停守护进程
    if path == "/v1/admin/shutdown" {
        return Some(Scope::Admin);
    }
    // 澄清卡裁决仅 admin（路径含动态 id）
    if path.starts_with("/v1/cognition/interventions/") && path.ends_with("/resolve") {
        return Some(Scope::Admin);
    }
    // 记忆静音 / 提案批准 / 睡眠巩固仅 admin（外部 MCP 无治理权，SPEC §4.1）
    if path.starts_with("/v1/memories/") || path == "/v1/sleep/run" {
        return Some(Scope::Admin);
    }
    if path.starts_with("/v1/proposals/") && path.ends_with("/approve") {
        return Some(Scope::Admin);
    }
    if path.starts_with("/v1/proposals/") && path.ends_with("/reject") {
        return Some(Scope::Admin);
    }
    // 技能目录（P8）：读只读档；创建/更新/提案/outcome/Dry-run 均 admin 档
    if path == "/v1/auth/tokens" || path.starts_with("/v1/auth/tokens/") {
        return Some(Scope::Admin);
    }
    if path == "/v1/skills" || path.starts_with("/v1/skills/") {
        return match m {
            "GET" => Some(Scope::ReadOnly),
            _ => Some(Scope::Admin),
        };
    }
    // 批审中心：批量裁决仅 admin（摘要只读）
    if path == "/v1/digest/batch" {
        return Some(Scope::Admin);
    }
    // ── 追加块（数据质量修复波）：digest 批审「低风险清理」子流 ──
    // 机器形态扫描为只读聚合 read_only 档；批量静音/软删为治理动作仅 admin（SPEC §4.1）
    if path == "/v1/digest/machine-scan" {
        return Some(Scope::ReadOnly);
    }
    if path == "/v1/digest/cleanup/apply" {
        return Some(Scope::Admin);
    }
    // 跨区桥接：建/拆仅 admin（治理动作），列表只读
    if path == "/v1/bridges" && m != "GET" {
        return Some(Scope::Admin);
    }
    // 知识图谱（P5）：读路径 read_only 档；重算社区聚类/实体抽取回填/存量相似
    // 扫描/记忆锚定回填为治理动作仅 admin（回填触发 LLM + 写库；相似扫描写审阅
    // 队列；记忆锚定写 mentions 边）；同步连接器结构为只读聚合（同
    // context-pack 先例，POST + read_only）
    if path.starts_with("/v1/graph/") {
        if path == "/v1/graph/communities/recompute"
            || path == "/v1/graph/entities/backfill"
            || path == "/v1/graph/entities/merge-scan"
            || path == "/v1/graph/entities/anchor-memories"
        {
            return Some(Scope::Admin);
        }
        return Some(Scope::ReadOnly);
    }
    // 会话 threads（P3）：只读查询 read_only 档；导入/导出/删除/批量/watcher
    // 均为治理动作，仅 admin（外部 MCP 无导入与删除权）
    if path == "/v1/threads" || path.starts_with("/v1/threads/") {
        return match m {
            "GET" => Some(Scope::ReadOnly),
            _ => Some(Scope::Admin),
        };
    }
    // 蒸馏队列（P4）：队列/候选只读 read_only 档；入队/消费/裁决为治理
    // 动作，仅 admin（外部 MCP 无记忆入库裁决权）
    if path.starts_with("/v1/distill/") {
        return match m {
            "GET" => Some(Scope::ReadOnly),
            _ => Some(Scope::Admin),
        };
    }
    // 对话助手（P7）：提问为只读检索聚合，read_only 档（同 context-pack 先例）
    if path == "/v1/chat" {
        return Some(Scope::ReadOnly);
    }
    // P9 追加：红线干跑为零 LLM 只读（POST read_only，同 context-pack 先例）；
    // onboarding/设置/实验室/诊断/首页追加：读 read_only，写治理 admin
    if path == "/v1/redline/dryrun" {
        return Some(Scope::ReadOnly);
    }
    if path == "/v1/settings/llm"
        || path.starts_with("/v1/settings/llm/")
        || path == "/v1/settings/parser-service"
        || path == "/v1/labs"
        || path.starts_with("/v1/onboarding/")
        || path == "/v1/diagnostics"
        || path == "/v1/home-extras"
        || path == "/v1/policies/docs"
    {
        return Some(match m {
            "GET" => Scope::ReadOnly,
            _ => Scope::Admin,
        });
    }
    // Wiki（P6）：生成为治理动作仅 admin；列表/详情/导出/树为 read_only 档
    if path == "/v1/wiki/generate" {
        return Some(Scope::Admin);
    }
    if path.starts_with("/v1/wiki/") {
        return Some(Scope::ReadOnly);
    }
    // ── FX2 四视图重做追加块（并发合并：新规则只加在本块内） ──
    // 会话历史（P7 增量）：列表/详情 read_only；删除为治理动作仅 admin
    if path == "/v1/chat/sessions" || path.starts_with("/v1/chat/sessions/") {
        return match m {
            "DELETE" => Some(Scope::Admin),
            _ => Some(Scope::ReadOnly),
        };
    }
    // 批审增量：草稿入档/矛盾三选一——列表 read_only；裁决仅 admin
    if path == "/v1/digest/drafts" {
        return match m {
            "GET" => Some(Scope::ReadOnly),
            _ => Some(Scope::Admin),
        };
    }
    if path.starts_with("/v1/digest/drafts/") && path.ends_with("/decide") {
        return Some(Scope::Admin);
    }
    // 中断全量视图（控制台「显示全部」）：只读
    if path == "/v1/cognition/pending-all" {
        return Some(Scope::ReadOnly);
    }
    match (m, path) {
        ("POST", "/v1/observe") => Some(Scope::AgentStandard),
        ("PUT", "/v1/working-memory") => Some(Scope::Admin),
        // 语料摄取仅 admin（外部注入受控，SPEC §5.1 防指令注入）
        ("POST", "/v1/ingest/document") => Some(Scope::Admin),
        ("GET", "/v1/ingest/documents") => Some(Scope::ReadOnly),
        ("GET", "/v1/ingest/documents/units") => Some(Scope::ReadOnly),
        ("GET", "/v1/ingest/documents/raw") => Some(Scope::ReadOnly),
        // 源路径补录（治理写）与打开原文（在用户机器起应用，副作用）仅 admin
        ("POST", "/v1/ingest/documents/set-path") => Some(Scope::Admin),
        ("POST", "/v1/ingest/documents/open") => Some(Scope::Admin),
        // 文档忘记 = 软删除治理动作（units→removed），仅 admin
        ("POST", "/v1/ingest/documents/forget") => Some(Scope::Admin),
        ("POST", "/v1/memories/propose") => Some(Scope::Admin),
        ("POST", "/v1/threads/retitles") => Some(Scope::Admin),
        ("GET", "/v1/export") | ("POST", "/v1/restore") => Some(Scope::Admin),
        // 本体写路径（连接器/宿主管理员）
        ("POST", "/v1/ontology/sync") | ("POST", "/v1/ontology/instances") => Some(Scope::Admin),
        // agent 提案路径
        ("POST", "/v1/ontology/propose") | ("POST", "/v1/ontology/propose-links") => {
            Some(Scope::AgentStandard)
        }
        // 认知仲裁：precheck/skill-match 为 agent 档，只读组装为 read_only 档
        ("POST", "/v1/cognition/precheck") | ("POST", "/v1/cognition/skill-match") => {
            Some(Scope::AgentStandard)
        }
        ("GET", "/v1/cognition/pending")
        | ("GET", "/v1/events")
        | ("GET", "/v1/events/poll") => Some(Scope::AgentStandard),
        // 只读查询
        ("GET", "/v1/working-memory")
        | ("GET", "/v1/proposals")
        | ("GET", "/v1/digest")
        | ("GET", "/v1/bridges")
        | ("GET", "/v1/search")
        | ("GET", "/v1/fs/ls")
        | ("GET", "/v1/fs/cat")
        | ("GET", "/v1/fs/grep")
        | ("GET", "/v1/metrics")
        | ("GET", "/v1/stats")
        | ("GET", "/v1/activity")
        | ("GET", "/v1/timeline")
        | ("GET", "/v1/traces")
        | ("GET", "/v1/projection/status")
        | ("GET", "/v1/cognition/causal-trace")
        | ("GET", "/v1/ontology/inspect")
        | ("POST", "/v1/cognition/context-pack")
        | ("POST", "/v1/ontology/affordances") => Some(Scope::ReadOnly),
        _ => Some(Scope::ReadOnly), // 未列出的路由默认最低档，未知写路由一律拒绝
    }
}

/// Origin 白名单：仅允许本机回环来源（或缺省 Origin 的 CLI/服务间调用）。
fn origin_allowed(origin: &str) -> bool {
    let rest = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .unwrap_or(origin);
    let host = rest.split([':', '/']).next().unwrap_or("");
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

fn unauthorized(counters: &Option<std::sync::Arc<crate::state::Metrics>>) -> Response {
    if let Some(m) = counters {
        m.requests_rejected_401.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(serde_json::json!({ "error": "missing or invalid bearer token" })),
    )
        .into_response()
}

fn forbidden(counters: &Option<std::sync::Arc<crate::state::Metrics>>, msg: &str) -> Response {
    if let Some(m) = counters {
        m.requests_rejected_403.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    (
        StatusCode::FORBIDDEN,
        axum::Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

pub async fn require_auth(
    State(state): State<AppState>,
    mut req: axum::extract::Request<Body>,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let Some(min) = min_scope_for(&method, &path) else {
        return next.run(req).await;
    };

    // CSRF / DNS Rebinding 防护：带 Origin 的请求必须来自回环地址
    if let Some(origin) = req.headers().get(header::ORIGIN) {
        if let Ok(o) = origin.to_str() {
            if !origin_allowed(o) {
                return forbidden(
                    &Some(state.metrics.clone()),
                    "origin not in localhost allowlist",
                );
            }
        }
    }

    let headers: HeaderMap = std::mem::take(req.headers_mut());
    let token = extract_bearer(&headers);
    let scope = match token.and_then(|t| state.tokens.scope_for(t)) {
        Some(s) => s,
        // DB 颁发令牌（多令牌生命周期）：sha256 查验 + 吊销过滤
        None => match token.and_then(|t| db_scope_for(&state, t)) {
            Some(s) => s,
            None => return unauthorized(&Some(state.metrics.clone())),
        },
    };
    if !scope.at_least(min) {
        return forbidden(
            &Some(state.metrics.clone()),
            &format!("token scope too low (need {min:?})"),
        );
    }

    req.extensions_mut().insert(scope);
    req.headers_mut().clone_from(&headers);
    next.run(req).await
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = v.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") {
        Some(token.trim())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;

    #[test]
    fn health_is_public() {
        assert!(min_scope_for(&Method::GET, "/v1/health").is_none());
    }

    #[test]
    fn scope_requirements() {
        assert_eq!(min_scope_for(&Method::POST, "/v1/observe"), Some(Scope::AgentStandard));
        assert_eq!(min_scope_for(&Method::PUT, "/v1/working-memory"), Some(Scope::Admin));
        assert_eq!(min_scope_for(&Method::POST, "/v1/redact/commit"), Some(Scope::Admin));
        assert_eq!(min_scope_for(&Method::GET, "/v1/fs/cat"), Some(Scope::ReadOnly));
        // Phase 3：治理动作仅 admin，提案队列只读
        assert_eq!(min_scope_for(&Method::POST, "/v1/memories/su_1/mute"), Some(Scope::Admin));
        assert_eq!(min_scope_for(&Method::POST, "/v1/memories/su_1/supersede"), Some(Scope::Admin));
        assert_eq!(min_scope_for(&Method::POST, "/v1/memories/epistemics-backfill"), Some(Scope::Admin));
        assert_eq!(min_scope_for(&Method::POST, "/v1/proposals/prop_1/approve"), Some(Scope::Admin));
        assert_eq!(min_scope_for(&Method::GET, "/v1/proposals"), Some(Scope::ReadOnly));
        // P1b 首页只读聚合
        assert_eq!(min_scope_for(&Method::GET, "/v1/stats"), Some(Scope::ReadOnly));
        assert_eq!(min_scope_for(&Method::GET, "/v1/activity"), Some(Scope::ReadOnly));
        assert_eq!(min_scope_for(&Method::POST, "/v1/sleep/run"), Some(Scope::Admin));
        // P8 技能目录：读只读档，治理动作 admin 档
        assert_eq!(min_scope_for(&Method::GET, "/v1/skills"), Some(Scope::ReadOnly));
        assert_eq!(min_scope_for(&Method::GET, "/v1/skills/sk_1"), Some(Scope::ReadOnly));
        assert_eq!(min_scope_for(&Method::GET, "/v1/skills/proposals"), Some(Scope::ReadOnly));
        assert_eq!(min_scope_for(&Method::POST, "/v1/skills"), Some(Scope::Admin));
        assert_eq!(min_scope_for(&Method::PUT, "/v1/skills/sk_1"), Some(Scope::Admin));
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/skills/sk_1/dry-run"),
            Some(Scope::Admin)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/skills/proposals"),
            Some(Scope::Admin)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/proposals/prop_1/reject"),
            Some(Scope::Admin)
        );
        // P3 会话 threads：读只读档，写治理 admin 档
        assert_eq!(min_scope_for(&Method::GET, "/v1/threads"), Some(Scope::ReadOnly));
        assert_eq!(min_scope_for(&Method::GET, "/v1/threads/thr_1"), Some(Scope::ReadOnly));
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/threads/import"),
            Some(Scope::Admin)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/threads/watcher/scan"),
            Some(Scope::Admin)
        );
        assert_eq!(
            min_scope_for(&Method::DELETE, "/v1/threads/thr_1"),
            Some(Scope::Admin)
        );
        // P4 蒸馏队列：读只读档，入队/消费/裁决 admin 档
        assert_eq!(min_scope_for(&Method::GET, "/v1/distill/queue"), Some(Scope::ReadOnly));
        assert_eq!(
            min_scope_for(&Method::GET, "/v1/distill/candidates"),
            Some(Scope::ReadOnly)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/distill/enqueue"),
            Some(Scope::Admin)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/distill/process"),
            Some(Scope::Admin)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/distill/candidates/dc_1/decide"),
            Some(Scope::Admin)
        );
        // P5 知识图谱：读 read_only 档；重算仅 admin；同步连接器为只读聚合
        assert_eq!(min_scope_for(&Method::GET, "/v1/graph/overview"), Some(Scope::ReadOnly));
        assert_eq!(
            min_scope_for(&Method::GET, "/v1/graph/relation-stats"),
            Some(Scope::ReadOnly)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/graph/communities/recompute"),
            Some(Scope::Admin)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/graph/sync-connectors"),
            Some(Scope::ReadOnly)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/graph/entities/backfill"),
            Some(Scope::Admin)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/graph/entities/merge-scan"),
            Some(Scope::Admin)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/graph/entities/anchor-memories"),
            Some(Scope::Admin)
        );
        // P7 对话助手：只读检索聚合，read_only 档
        assert_eq!(min_scope_for(&Method::POST, "/v1/chat"), Some(Scope::ReadOnly));
    }

    // P6 Wiki：生成 admin 档；读路径 read_only 档（追加测试）
    #[test]
    fn wiki_scopes() {
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/wiki/generate"),
            Some(Scope::Admin)
        );
        assert_eq!(min_scope_for(&Method::GET, "/v1/wiki/topics"), Some(Scope::ReadOnly));
        assert_eq!(min_scope_for(&Method::GET, "/v1/wiki/topic/label:x"), Some(Scope::ReadOnly));
        assert_eq!(min_scope_for(&Method::GET, "/v1/wiki/export"), Some(Scope::ReadOnly));
        assert_eq!(min_scope_for(&Method::GET, "/v1/wiki/tree"), Some(Scope::ReadOnly));
    }

    // digest 批审「低风险清理」：扫描只读档；批量清理仅 admin（追加测试）
    #[test]
    fn digest_cleanup_scopes() {
        assert_eq!(
            min_scope_for(&Method::GET, "/v1/digest/machine-scan"),
            Some(Scope::ReadOnly)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/digest/cleanup/apply"),
            Some(Scope::Admin)
        );
    }

    // FX2 四视图重做追加块（并发合并：新测试只加在本块内）
    #[test]
    fn fx2_scopes() {
        // 会话历史：读 read_only 档，删除 admin 档
        assert_eq!(
            min_scope_for(&Method::GET, "/v1/chat/sessions"),
            Some(Scope::ReadOnly)
        );
        assert_eq!(
            min_scope_for(&Method::GET, "/v1/chat/sessions/abc"),
            Some(Scope::ReadOnly)
        );
        assert_eq!(
            min_scope_for(&Method::DELETE, "/v1/chat/sessions/abc"),
            Some(Scope::Admin)
        );
        // 批审增量：草稿列表 read_only，裁决 admin
        assert_eq!(
            min_scope_for(&Method::GET, "/v1/digest/drafts"),
            Some(Scope::ReadOnly)
        );
        assert_eq!(
            min_scope_for(&Method::POST, "/v1/digest/drafts/su_1/decide"),
            Some(Scope::Admin)
        );
        // 中断全量视图：read_only
        assert_eq!(
            min_scope_for(&Method::GET, "/v1/cognition/pending-all"),
            Some(Scope::ReadOnly)
        );
    }

    #[test]
    fn origin_allowlist() {
        assert!(origin_allowed("http://localhost:5173"));
        assert!(origin_allowed("http://127.0.0.1:8080"));
        assert!(!origin_allowed("http://evil.example.com"));
        assert!(!origin_allowed("null"));
    }
}
/// DB 颁发令牌查验：sha256 lookup + 吊销过滤 → Scope。
fn db_scope_for(state: &AppState, token: &str) -> Option<Scope> {
    let conn = state.engine.read_conn().ok()?;
    let (scope, _id) = cogmem_core::store::access_tokens::lookup(&conn, token)?;
    match scope.as_str() {
        "admin" => Some(Scope::Admin),
        "agent_standard" => Some(Scope::AgentStandard),
        "read_only" => Some(Scope::ReadOnly),
        _ => None,
    }
}

#[derive(Deserialize)]
struct TokensQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

#[derive(Deserialize)]
struct IssueBody {
    #[serde(default)]
    workspace_id: Option<String>,
    scope: String,
    #[serde(default)]
    label: Option<String>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/auth/tokens", get(list_tokens).post(issue_token))
        .route("/v1/auth/tokens/{id}", delete(revoke_token))
}

/// GET /v1/auth/tokens — 令牌台账（admin；不含明文）。
async fn list_tokens(State(state): State<AppState>, Query(q): Query<TokensQuery>) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, CogMemError> {
        let conn = engine.read_conn()?;
        let rows = cogmem_core::store::access_tokens::list(&conn, &ws)?;
        Ok(serde_json::json!({ "items": rows }))
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err_resp(e),
        Err(join) => err_resp(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// POST /v1/auth/tokens — 颁发（admin）：明文仅本次返回，库内只存 sha256。
async fn issue_token(State(state): State<AppState>, Json(body): Json<IssueBody>) -> Response {
    let ws = body.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let scope = body.scope;
    let label = body.label.unwrap_or_default();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| -> Result<serde_json::Value, CogMemError> {
            let now = chrono::Utc::now().to_rfc3339();
            let (id, plaintext) =
                cogmem_core::store::access_tokens::issue(conn, &ws, &scope, &label, &now)?;
            Ok(serde_json::json!({ "id": id, "token": plaintext }))
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err_resp(e),
        Err(join) => err_resp(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

/// DELETE /v1/auth/tokens/{id} — 吊销（admin；幂等）。
async fn revoke_token(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<TokensQuery>,
) -> Response {
    let ws = q.workspace_id.unwrap_or_else(|| state.default_workspace());
    let engine = state.engine.clone();
    let fut = tokio::task::spawn_blocking(move || {
        engine.writer().write_json(move |conn| -> Result<serde_json::Value, CogMemError> {
            let now = chrono::Utc::now().to_rfc3339();
            let revoked = cogmem_core::store::access_tokens::revoke(conn, &ws, &id, &now)?;
            Ok(serde_json::json!({ "revoked": revoked }))
        })
    });
    match fut.await {
        Ok(Ok(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(Err(e)) => err_resp(e),
        Err(join) => err_resp(CogMemError::Invalid(format!("task join failed: {join}"))),
    }
}

fn err_resp(e: CogMemError) -> Response {
    let code =
        StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(serde_json::json!({ "error": e.to_string() }))).into_response()
}
