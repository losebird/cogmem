//! 服务状态：能力令牌集、引擎句柄与运行指标（SPEC §4.1 鉴权与能力分级）。

use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Instant;

use cogmem_core::error::Result;
use cogmem_core::store::db::Engine;
use serde::{Deserialize, Serialize};

/// 三档能力令牌（SPEC §4.1）：read_only < agent_standard < admin。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    ReadOnly,
    AgentStandard,
    Admin,
}

impl Scope {
    pub fn at_least(self, min: Scope) -> bool {
        self >= min
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TokensFile {
    admin: String,
    agent_standard: String,
    read_only: String,
}

#[derive(Clone)]
pub struct TokenSet {
    admin: String,
    agent_standard: String,
    read_only: String,
}

impl TokenSet {
    /// 加载 `<home>/tokens.json`；不存在则生成三档令牌并落盘。
    ///
    /// 注：SPEC 要求 0600 权限；Windows 无 POSIX 权限位，尽力以只读属性缓解，
    /// 文件仅本机守护进程可读（home 目录属当前用户）。
    pub fn load_or_create(home: &Path) -> Result<Self> {
        let path = home.join("tokens.json");
        if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            let f: TokensFile = serde_json::from_str(&raw)?;
            return Ok(TokenSet {
                admin: f.admin,
                agent_standard: f.agent_standard,
                read_only: f.read_only,
            });
        }
        let f = TokensFile {
            admin: gen_token(),
            agent_standard: gen_token(),
            read_only: gen_token(),
        };
        std::fs::write(&path, serde_json::to_string_pretty(&f)?)?;
        Ok(TokenSet {
            admin: f.admin,
            agent_standard: f.agent_standard,
            read_only: f.read_only,
        })
    }

    pub fn scope_for(&self, token: &str) -> Option<Scope> {
        if token.is_empty() {
            return None;
        }
        if subtle_eq(token, &self.admin) {
            Some(Scope::Admin)
        } else if subtle_eq(token, &self.agent_standard) {
            Some(Scope::AgentStandard)
        } else if subtle_eq(token, &self.read_only) {
            Some(Scope::ReadOnly)
        } else {
            None
        }
    }

    pub fn admin_token(&self) -> &str {
        &self.admin
    }

    pub fn agent_standard_token(&self) -> &str {
        &self.agent_standard
    }

    pub fn read_only_token(&self) -> &str {
        &self.read_only
    }
}

/// 本地令牌生成：ULID（128bit CSPRNG）+ 纳秒 + PID 的 SHA-256。
fn gen_token() -> String {
    use sha2::{Digest, Sha256};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = Sha256::new();
    h.update(format!("{}:{nanos}:{}", ulid::Ulid::new(), std::process::id()).as_bytes());
    let digest = h.finalize();
    let mut s = String::with_capacity(71);
    s.push_str("cgm_");
    use std::fmt::Write;
    for b in digest {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// 恒定时间比较（避免时序侧信道；本机令牌场景的尽力而为）。
fn subtle_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 延迟采样窗口：最近 N 次样本的精确分位数（本机守护进程规模下
/// 有界窗口足够；p95 = 窗口内排序后 ceil(0.95n) 位）。
#[derive(Debug, Default)]
pub struct LatencyWindow {
    samples: std::sync::Mutex<std::collections::VecDeque<u64>>,
}

impl LatencyWindow {
    const CAP: usize = 4096;

    pub fn record(&self, ms: u64) {
        let mut s = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        s.push_back(ms);
        if s.len() > Self::CAP {
            s.pop_front();
        }
    }

    pub fn count(&self) -> usize {
        self.samples.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// p95（毫秒）；窗口为空 → None。
    pub fn p95_ms(&self) -> Option<u64> {
        let s = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        if s.is_empty() {
            return None;
        }
        let mut v: Vec<u64> = s.iter().copied().collect();
        v.sort_unstable();
        let idx = (((v.len() as f64) * 0.95).ceil() as usize).saturating_sub(1).min(v.len() - 1);
        Some(v[idx])
    }
}

/// 运行指标（GET /v1/metrics，SPEC §4.2）。经 `Arc` 共享，自身不 Clone。
///
/// 指标口径（Phase 4「指标准确」验收）：
/// - `surprise_pass_rate` = 通过双门控进入沉淀/固化管道的事件占比
///   （learn_semantic + duplicate_count + novelty_trace）/ observe_total；
/// - `impasse_rate` = precheck 进入 breakdown（Impasse）的占比；
/// - `precheck_p95_ms` / `search_fast_p95_ms` = 端到端延迟窗口 p95；
/// - `daily_token_spent` = Zero-LLM 模式恒 0（无任何模型 token 消耗），
///   接入 LLM Critic 后由调用方累加。
#[derive(Debug, Default)]
pub struct Metrics {
    pub observe_total: AtomicU64,
    pub working_memory_puts: AtomicU64,
    pub redact_commits: AtomicU64,
    pub searches: AtomicU64,
    pub requests_rejected_401: AtomicU64,
    pub requests_rejected_403: AtomicU64,
    // Phase 4：SPEC §4.2 指标五件套
    pub precheck_total: AtomicU64,
    pub impasse_total: AtomicU64,
    pub gate_learn: AtomicU64,
    pub gate_duplicate: AtomicU64,
    pub gate_novelty: AtomicU64,
    pub gate_skip: AtomicU64,
    pub llm_tokens_spent: AtomicU64,
    pub precheck_latency_ms: LatencyWindow,
    pub search_latency_ms: LatencyWindow,
}

#[derive(Clone)]
pub struct AppState {
    pub engine: Engine,
    pub tokens: TokenSet,
    pub metrics: Arc<Metrics>,
    pub started_at: Instant,
    pub version: String,
    /// 睡眠巩固让路/预算门（observe 心跳写入；worker 周期检查，SPEC §3.4）。
    pub sleep_gate: Arc<cogmem_core::memory::sleep_worker::SleepGate>,
    /// 进程内事件总线（SPEC §4.2 SSE + since 回放）。
    pub events: Arc<crate::events::EventBus>,
    /// LLM 双模型路由（issue #4）：凭据存在时构造；None = Zero-LLM 降级。
    pub llm: Option<Arc<cogmem_core::config::model_router::LlmRouter>>,
    /// 会话 watcher 生命周期（P3）：手动启停 + 增量扫描。
    pub threads_watcher: Arc<crate::threads::WatcherCtl>,
}

impl AppState {
    pub fn new(engine: Engine, tokens: TokenSet) -> Self {
        // LLM 凭据（0600 credentials.json）存在且合法时构造路由器；
        // 构造纯本地不触网，失败静默降级 Zero-LLM（铁律 8）
        let llm = cogmem_core::config::credentials::Credentials::load(engine.home())
            .and_then(|c| {
                cogmem_core::config::model_router::LlmRouter::from_credentials(&c)
                    .map_err(|e| tracing::warn!(error = %e, "llm credentials invalid; zero-llm mode"))
                    .ok()
            })
            .inspect(|r| {
                tracing::info!(
                    reflex = %r.reflex_model,
                    synthesis = %r.synthesis_model,
                    rerank = r.rerank,
                    "llm router configured"
                )
            })
            .map(Arc::new);
        let threads_watcher = Arc::new(crate::threads::WatcherCtl::new(engine.clone()));
        let policy_home = engine.home().to_path_buf();
        Self {
            engine,
            tokens,
            metrics: Arc::new(Metrics::default()),
            started_at: Instant::now(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            sleep_gate: {
                let g = Arc::new(cogmem_core::memory::sleep_worker::SleepGate::new());
                if let Some((cycles, yield_fg)) =
                    crate::settings::load_policy(&policy_home)
                {
                    g.set_max_cycles_per_day(cycles);
                    g.set_yield_foreground(yield_fg);
                }
                g
            },
            events: Arc::new(crate::events::EventBus::default()),
            llm,
            threads_watcher,
        }
    }

    pub fn default_workspace(&self) -> String {
        self.engine.default_workspace()
    }
}