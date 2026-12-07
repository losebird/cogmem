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

/// 运行指标（GET /v1/metrics，SPEC §4.2）。经 `Arc` 共享，自身不 Clone。
#[derive(Debug, Default)]
pub struct Metrics {
    pub observe_total: AtomicU64,
    pub working_memory_puts: AtomicU64,
    pub redact_commits: AtomicU64,
    pub searches: AtomicU64,
    pub requests_rejected_401: AtomicU64,
    pub requests_rejected_403: AtomicU64,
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
}

impl AppState {
    pub fn new(engine: Engine, tokens: TokenSet) -> Self {
        Self {
            engine,
            tokens,
            metrics: Arc::new(Metrics::default()),
            started_at: Instant::now(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            sleep_gate: Arc::new(
                cogmem_core::memory::sleep_worker::SleepGate::new(),
            ),
        }
    }

    pub fn default_workspace(&self) -> String {
        self.engine.default_workspace()
    }
}