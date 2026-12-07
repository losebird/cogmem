//! 双模型路由（SPEC §3.1.1：`reflex_model` 轻量快模型 + `synthesis_model` 强模型）。
//!
//! 基于 rig-core 一等 DeepSeek 方言（OpenAI 兼容，`https://api.deepseek.com`）。
//! 构造是纯本地的（不发请求）；任何调用失败由上层 fail-soft 降级，
//! 确定性路径（Zero-LLM 铁律 8）不受影响。

use super::credentials::Credentials;
use crate::error::{CogMemError, Result};

pub struct LlmRouter {
    client: rig_core::providers::openai::OpenAI,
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
        Ok(Self {
            client: rig_core::providers::deepseek::new(c.api_key.clone()),
            reflex_model: c.reflex_model.clone(),
            synthesis_model: c.synthesis_model.clone(),
            rerank: c.rerank,
        })
    }

    /// 单轮补全。`synthesis=false` 走 reflex 模型（默认，高频路径）。
    pub async fn complete(&self, prompt: &str, synthesis: bool) -> Result<LlmReply> {
        let model = self.client.chat(if synthesis {
            self.synthesis_model.clone()
        } else {
            self.reflex_model.clone()
        });
        let resp = model
            .call(rig_core::completion::CompletionRequest::new(prompt))
            .await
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

    #[test]
    fn constructs_offline_from_credentials() {
        let c = Credentials {
            provider: "deepseek".into(),
            api_key: "sk-unit-test".into(),
            reflex_model: "deepseek-flash".into(),
            synthesis_model: "deepseek-v4-pro".into(),
            rerank: true,
        };
        let r = LlmRouter::from_credentials(&c).expect("construct");
        assert_eq!(r.reflex_model, "deepseek-flash");
        assert!(r.rerank);
    }

    #[test]
    fn rejects_unsupported_provider() {
        let c = Credentials {
            provider: "openai".into(),
            api_key: "sk-x".into(),
            reflex_model: "m".into(),
            synthesis_model: "m".into(),
            rerank: false,
        };
        assert!(LlmRouter::from_credentials(&c).is_err());
    }
}