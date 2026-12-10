//! LLM 凭据（SPEC §3.1.1 铁律 8）：仅存 `0600`（unix）独立凭据文件
//! `~/.cogmem/credentials.json`，内存结构 `ZeroizeOnDrop` 清零；
//! **严禁**写入 SQLite 或进入 `/v1/export`。未配置 = Zero-LLM 全功能降级。

use std::path::Path;

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::error::{CogMemError, Result};

/// DeepSeek 双路由默认模型（rig-core providers::deepseek 常量）。
pub const DEFAULT_REFLEX_MODEL: &str = "deepseek-flash";
pub const DEFAULT_SYNTHESIS_MODEL: &str = "deepseek-v4-pro";

#[derive(Debug, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Credentials {
    /// "deepseek"（OpenAI 兼容方言）或 "anthropic"（Messages 方言），均为 rig-core 一等公民；
    /// "custom" = 用户自建 OpenAI 兼容网关（base_url 必填）。
    pub provider: String,
    /// API key：内存中 ZeroizeOnDrop 清零，绝不落日志/导出。
    pub api_key: String,
    /// 轻量快模型（Critic / 重排等高频低复杂任务）。
    pub reflex_model: String,
    /// 强模型（合成类任务预留）。
    pub synthesis_model: String,
    /// ContextPack LLM 重排开关（默认关：重排增加秒级延迟）。
    #[serde(default)]
    pub rerank: bool,
    /// 自定义 API 根（网关/代理；缺省用方言默认，anthropic 还认 ANTHROPIC_BASE_URL）。
    #[serde(default)]
    pub base_url: Option<String>,
    /// anthropic 专用：`Authorization: Bearer` 认证（AUTH_TOKEN 型网关）而非 `x-api-key`。
    #[serde(default)]
    pub bearer_auth: bool,
    /// 显示名（custom 服务商自由填写，如「内部网关」）；仅展示用，不参与路由。
    #[serde(default)]
    pub label: Option<String>,
    /// Embedding 模型名（A2 API embeddings 档，SPEC §3.1.2）。None/空 = 向量
    /// 路径关闭——检索恒为纯 BM25（铁律 8），rebuild 端点清晰拒绝。
    #[serde(default)]
    pub embedding_model: Option<String>,
    /// Embeddings 独立 API 根（OpenAI 兼容 `{base}/embeddings`）。显式配置时
    /// 向量档与 LLM 网关解耦（如本地 Ollama），且不受 Messages 方言门限制；
    /// None/空 = 回落 `base_url` 并按 provider 方言解析（既有行为）。
    #[serde(default)]
    pub embedding_base_url: Option<String>,
}

impl Credentials {
    pub fn path(home: &Path) -> std::path::PathBuf {
        home.join("credentials.json")
    }

    /// 读取凭据；文件不存在或损坏均返回 `None`（Zero-LLM 降级，不报错）。
    pub fn load(home: &Path) -> Option<Credentials> {
        let raw = std::fs::read(Self::path(home)).ok()?;
        serde_json::from_slice(&raw).ok()
    }

    /// 写入凭据文件；unix 下 chmod 600。
    pub fn save(&self, home: &Path) -> Result<()> {
        let path = Self::path(home);
        let body = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, body)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    /// 校验并给出可读错误（provider 支持面）。
    pub fn validated(&self) -> Result<&Self> {
        match self.provider.as_str() {
            "deepseek" | "anthropic" => {}
            "custom" => {
                // OpenAI 兼容方言无默认根地址可回落：base_url 必填
                let has_base = self
                    .base_url
                    .as_deref()
                    .is_some_and(|u| !u.trim().is_empty());
                if !has_base {
                    return Err(CogMemError::Invalid(
                        "custom provider requires base_url (OpenAI-compatible API root)"
                            .into(),
                    ));
                }
            }
            other => {
                return Err(CogMemError::Invalid(format!(
                    "unsupported llm provider: {other} (deepseek | anthropic | custom)"
                )));
            }
        }
        if self.api_key.trim().is_empty() {
            return Err(CogMemError::Invalid("empty api_key".into()));
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Credentials {
        Credentials {
            provider: "deepseek".into(),
            api_key: "sk-test-key".into(),
            reflex_model: DEFAULT_REFLEX_MODEL.into(),
            synthesis_model: DEFAULT_SYNTHESIS_MODEL.into(),
            rerank: false,
            base_url: None,
            bearer_auth: false,
            label: None,
            embedding_model: None,
            embedding_base_url: None,
        }
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("cogmem-creds-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut c = sample();
        c.embedding_model = Some("embed-m".into());
        c.embedding_base_url = Some("http://127.0.0.1:11434/v1".into());
        c.save(&dir).unwrap();
        let loaded = Credentials::load(&dir).expect("load");
        assert_eq!(loaded.provider, "deepseek");
        assert_eq!(loaded.api_key, "sk-test-key");
        assert_eq!(loaded.reflex_model, DEFAULT_REFLEX_MODEL);
        assert!(!loaded.rerank);
        assert_eq!(loaded.embedding_model.as_deref(), Some("embed-m"));
        assert_eq!(
            loaded.embedding_base_url.as_deref(),
            Some("http://127.0.0.1:11434/v1")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_or_corrupt_is_none() {
        let dir = std::env::temp_dir().join(format!("cogmem-creds-x-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(Credentials::load(&dir).is_none());
        std::fs::write(Credentials::path(&dir), b"not json").unwrap();
        assert!(Credentials::load(&dir).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn validation_rejects_bad_provider_and_key() {
        let mut c = sample();
        assert!(c.validated().is_ok());
        c.provider = "anthropic".into();
        assert!(c.validated().is_ok());
        c.provider = "openai".into();
        assert!(c.validated().is_err());
        c.provider = "deepseek".into();
        c.api_key = "  ".into();
        assert!(c.validated().is_err());
    }

    #[test]
    fn validation_custom_requires_base_url() {
        let mut c = sample();
        c.provider = "custom".into();
        // 无 base_url / 空白 base_url 均拒
        assert!(c.validated().is_err());
        c.base_url = Some("  ".into());
        assert!(c.validated().is_err());
        c.base_url = Some("https://gw.example.com/v1".into());
        assert!(c.validated().is_ok());
    }

    #[test]
    fn label_roundtrips_and_old_files_still_load() {
        let dir = std::env::temp_dir().join(format!("cogmem-creds-label-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut c = sample();
        c.provider = "custom".into();
        c.base_url = Some("https://gw.example.com/v1".into());
        c.label = Some("内部网关".into());
        c.save(&dir).unwrap();
        let loaded = Credentials::load(&dir).expect("load");
        assert_eq!(loaded.label.as_deref(), Some("内部网关"));
        // 无 label 字段的旧凭据文件仍可解析（serde default）
        std::fs::write(
            Credentials::path(&dir),
            r#"{"provider":"deepseek","api_key":"k","reflex_model":"a","synthesis_model":"b","rerank":false}"#,
        )
        .unwrap();
        let old = Credentials::load(&dir).expect("load old");
        assert_eq!(old.label, None);
        std::fs::remove_dir_all(&dir).ok();
    }
}