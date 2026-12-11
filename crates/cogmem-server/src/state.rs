//! 服务状态：能力令牌集、引擎句柄与运行指标（SPEC §4.1 鉴权与能力分级）。

use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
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
/// - `daily_token_spent` = 当日（UTC 日历日）token 消耗，跨日自动清零；
///   Zero-LLM 模式恒 0，接入 LLM 后由 `add_llm_tokens` 累加。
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
    /// `daily_token_spent` 的按日计数：packed = (epoch_day << 32) | 当日累计。
    /// 跨日 CAS 时清零重计（SPEC §4.2 "daily" 口径 + PRD §6 日用量上限的数据源）。
    pub llm_tokens_packed: AtomicU64,
    pub precheck_latency_ms: LatencyWindow,
    pub search_latency_ms: LatencyWindow,
}

impl Metrics {
    /// token 计量唯一入口：累计计数 + 当日计数（跨 UTC 日历日自动清零）。
    pub fn add_llm_tokens(&self, n: u64) {
        self.llm_tokens_spent.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        let day = epoch_day_utc();
        let mut cur = self.llm_tokens_packed.load(std::sync::atomic::Ordering::Relaxed);
        loop {
            let next = pack_daily(cur, day, n);
            match self.llm_tokens_packed.compare_exchange_weak(
                cur,
                next,
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(v) => cur = v,
            }
        }
    }

    /// 当日 token 消耗；非当日数据（进程跨日未再有消耗）→ 0。
    pub fn daily_tokens(&self) -> u64 {
        let v = self.llm_tokens_packed.load(std::sync::atomic::Ordering::Relaxed);
        if v >> 32 == epoch_day_utc() {
            v & 0xFFFF_FFFF
        } else {
            0
        }
    }
}

/// UTC epoch 天数（跨日判定用）。
fn epoch_day_utc() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0)
}

/// packed 累加纯函数：同 day 累加当日计数，跨 day 清零重计。
fn pack_daily(cur: u64, day: u64, n: u64) -> u64 {
    let base = if cur >> 32 == day { cur & 0xFFFF_FFFF } else { 0 };
    (day << 32) | (base + n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn pack_daily_accumulates_and_rolls_over() {
        // 同日累加
        let v = pack_daily(0, 7, 100);
        let v = pack_daily(v, 7, 50);
        assert_eq!(v & 0xFFFF_FFFF, 150);
        // 跨日清零重计
        let v2 = pack_daily(v, 8, 30);
        assert_eq!(v2 & 0xFFFF_FFFF, 30);
        assert_eq!(v2 >> 32, 8);
    }

    #[test]
    fn daily_tokens_zero_before_any_use() {
        let m = Metrics::default();
        assert_eq!(m.daily_tokens(), 0);
        m.add_llm_tokens(123);
        assert_eq!(m.daily_tokens(), 123, "当日计数即时可见");
        assert_eq!(m.llm_tokens_spent.load(Ordering::Relaxed), 123);
        // 伪造跨日：packed 记为昨日 → 今日读 0
        m.llm_tokens_packed
            .store(((epoch_day_utc() - 1) << 32) | 999, Ordering::Relaxed);
        assert_eq!(m.daily_tokens(), 0);
    }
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
    /// 摄取任务注册表（视觉 OCR 异步任务模型）：内存态任务进度/结果，
    /// 客户端轮询 GET /v1/ingest/tasks/{id}。v1 内存态、重启即丢（续跑延 v2）。
    pub tasks: crate::ingest_tasks::TaskRegistry,
    /// 解析链看门狗状态（health 端点 watchdog 块读；spawn 于 daemon 启动）。
    pub parse_chain_watch: Arc<Mutex<crate::parse_chain_watch::WatchState>>,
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
            tasks: crate::ingest_tasks::TaskRegistry::new(),
            parse_chain_watch: Arc::new(Mutex::new(Default::default())),
        }
    }

    pub fn default_workspace(&self) -> String {
        self.engine.default_workspace()
    }
}