//! 双模型路由（SPEC §3.1.1：`reflex_model` 轻量快模型 + `synthesis_model` 强模型）。
//!
//! 基于 rig-core 一等供应商方言：DeepSeek（OpenAI 兼容）与 Anthropic（Messages）。
//! 构造是纯本地的（不发请求）；任何调用失败由上层 fail-soft 降级，
//! 确定性路径（Zero-LLM 铁律 8）不受影响。

use super::credentials::Credentials;
use crate::error::{CogMemError, Result};

enum Backend {
    DeepSeek(rig_core::providers::openai::OpenAI),
    /// Messages 方言；`bearer_auth` 时走 `Authorization: Bearer`（AUTH_TOKEN 型网关）。
    Anthropic(rig_core::providers::anthropic::Anthropic),
}

pub struct LlmRouter {
    backend: Backend,
    /// 轻量快模型：Critic / 重排等高频任务。
    pub reflex_model: String,
    /// 强模型：合成类任务。
    pub synthesis_model: String,
    /// ContextPack LLM 重排开关（credentials.rerank）。
    pub rerank: bool,
}

/// 一轮补全的结果（文本 + token 用量，供 `llm_tokens_spent` 计量）。
pub struct LlmReply {
    pub text: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl LlmRouter {
    /// 从凭据构造（校验 provider；不触网）。
    pub fn from_credentials(c: &Credentials) -> Result<Self> {
        c.validated()?;
        let backend = match c.provider.as_str() {
            "deepseek" => Backend::DeepSeek(rig_core::providers::deepseek::new(
                c.api_key.clone(),
            )),
            "anthropic" => {
                use rig_core::providers::anthropic::wire::{
                    ANTHROPIC, AnthropicConfig, Auth, MaxTokens,
                };
                let mut dialect = ANTHROPIC;
                if c.bearer_auth {
                    dialect.quirks.auth = Auth::OptionalBearer;
                }
                // ByModel 只对 rig 目录内的 Anthropic 模型有默认值；网关/自定义
                // 模型名会因缺 max_tokens 被拒。Critic/重排都是短 JSON 输出，
                // 固定 4096 对官方 API 与网关 alike 安全。
                dialect.quirks.max_tokens = MaxTokens::Fixed(4096);
                let config = AnthropicConfig::with_key(&dialect, c.api_key.clone());
                // 显式 base_url 优先；否则尊重 ANTHROPIC_BASE_URL（方言 env 约定）
                let config = match &c.base_url {
                    Some(u) if !u.is_empty() => config.with_base_url(u),
                    _ => config,
                };
                Backend::Anthropic(config.client())
            }
            other => {
                return Err(CogMemError::Invalid(format!(
                    "unsupported llm provider: {other}"
                )))
            }
        };
        Ok(Self {
            backend,
            reflex_model: c.reflex_model.clone(),
            synthesis_model: c.synthesis_model.clone(),
            rerank: c.rerank,
        })
    }

    /// 单轮补全。`synthesis=false` 走 reflex 模型（默认，高频路径）。
    pub async fn complete(&self, prompt: &str, synthesis: bool) -> Result<LlmReply> {
        let model = if synthesis {
            self.synthesis_model.clone()
        } else {
            self.reflex_model.clone()
        };
        let resp = match &self.backend {
            Backend::DeepSeek(c) => c
                .chat(model)
                .call(rig_core::completion::CompletionRequest::new(prompt))
                .await,
            Backend::Anthropic(c) => {
                // Critic/重排都是短 JSON 判定：关闭 thinking，避免推理模型
                // 在 max_tokens 预算内思考不完导致超时（网关实测 4096 预算 >10s）
                use rig_core::completion::Reasoning;
                let mut req = rig_core::completion::CompletionRequest::new(prompt);
                req.options.reasoning = Some(Reasoning::Off);
                c.completion(model).call(req).await
            }
        }
        .map_err(|e| CogMemError::Invalid(format!("llm call failed: {e}")))?;
        Ok(LlmReply {
            text: resp.text(),
            input_tokens: resp.usage.input_tokens.unwrap_or(0),
            output_tokens: resp.usage.output_tokens.unwrap_or(0),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds(provider: &str) -> Credentials {
        Credentials {
            provider: provider.into(),
            api_key: "sk-unit-test".into(),
            reflex_model: "m-reflex".into(),
            synthesis_model: "m-synthesis".into(),
            rerank: true,
            base_url: None,
            bearer_auth: false,
        }
    }

    #[test]
    fn constructs_offline_from_credentials() {
        let r = LlmRouter::from_credentials(&creds("deepseek")).expect("construct");
        assert_eq!(r.reflex_model, "m-reflex");
        assert!(r.rerank);
        // anthropic 两种认证模式均可离线构造
        assert!(LlmRouter::from_credentials(&creds("anthropic")).is_ok());
        let mut c = creds("anthropic");
        c.bearer_auth = true;
        c.base_url = Some("https://proxy.example".into());
        assert!(LlmRouter::from_credentials(&c).is_ok());
    }

    #[test]
    fn rejects_unsupported_provider() {
        assert!(LlmRouter::from_credentials(&creds("openai")).is_err());
    }
}