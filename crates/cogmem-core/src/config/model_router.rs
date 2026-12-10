//! 双模型路由（SPEC §3.1.1：`reflex_model` 轻量快模型 + `synthesis_model` 强模型）。
//!
//! 基于 rig-core 一等供应商方言：DeepSeek（OpenAI 兼容）与 Anthropic（Messages）。
//! 构造是纯本地的（不发请求）；任何调用失败由上层 fail-soft 降级，
//! 确定性路径（Zero-LLM 铁律 8）不受影响。

use super::credentials::Credentials;
use crate::error::{CogMemError, Result};

enum Backend {
    DeepSeek(rig_core::providers::openai::OpenAI),
    /// 用户自建 OpenAI 兼容网关：chat completions 方言 + 显式 base_url（Bearer 认证）。
    Custom(rig_core::providers::openai::OpenAI),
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
            "custom" => {
                use rig_core::providers::openai::wire::{OPENAI, OpenAIConfig};
                // validated() 已保证 base_url 非空；OpenAI 兼容网关统一
                // Bearer 认证 + {base}/chat/completions（OPENAI 方言默认）
                let base = c.base_url.as_deref().unwrap_or("");
                let config =
                    OpenAIConfig::with_key(&OPENAI, c.api_key.clone()).with_base_url(base);
                Backend::Custom(config.client())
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
            Backend::DeepSeek(c) | Backend::Custom(c) => c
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

    /// 图片转录/描述（VLM）：图片字节 → 文本。`media_ext` 为小写扩展名
    /// （png/jpg/jpeg/webp/gif）。走 reflex 模型（图片通道高频低复杂）。
    /// provider 不支持图片时 rig 报错，由调用方 fail-soft（铁律 8）。
    pub async fn transcribe_image(
        &self,
        prompt: &str,
        bytes: &[u8],
        media_ext: &str,
    ) -> Result<LlmReply> {
        use rig_core::completion::message::{
            DocumentSourceKind, Image, ImageMediaType, Message, UserContent,
        };
        let media = match media_ext {
            "png" => ImageMediaType::PNG,
            "jpg" | "jpeg" => ImageMediaType::JPEG,
            "webp" => ImageMediaType::WEBP,
            "gif" => ImageMediaType::GIF,
            other => {
                return Err(CogMemError::Invalid(format!(
                    "unsupported image type '.{other}' (png/jpg/jpeg/webp/gif)"
                )))
            }
        };
        let msg = Message::User {
            content: vec![
                UserContent::Image(Image {
                    data: DocumentSourceKind::Raw(bytes.to_vec()),
                    media_type: Some(media),
                    detail: None,
                    native: None,
                }),
                UserContent::text(prompt),
            ],
        };
        let model = self.reflex_model.clone();
        let resp = match &self.backend {
            Backend::DeepSeek(c) | Backend::Custom(c) => c
                .chat(model)
                .call(rig_core::completion::CompletionRequest::new(msg))
                .await,
            Backend::Anthropic(c) => {
                use rig_core::completion::Reasoning;
                let mut req = rig_core::completion::CompletionRequest::new(msg);
                req.options.reasoning = Some(Reasoning::Off);
                c.completion(model).call(req).await
            }
        }
        .map_err(|e| CogMemError::Invalid(format!("llm vision call failed: {e}")))?;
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
            label: None,
            embedding_model: None,
            embedding_base_url: None,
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

    #[test]
    fn custom_requires_base_url_and_constructs_with_it() {
        // 无 base_url：validated() 拒绝（无默认根地址可回落）
        assert!(LlmRouter::from_credentials(&creds("custom")).is_err());
        let mut c = creds("custom");
        c.base_url = Some("https://gw.example.com/v1".into());
        c.label = Some("内部网关".into());
        let r = LlmRouter::from_credentials(&c).expect("construct");
        assert_eq!(r.reflex_model, "m-reflex");
        assert!(r.rerank);
    }

    /// 真实线形验证：mock OpenAI 兼容网关，断言请求路径 `{base}/chat/completions`、
    /// Bearer 认证头与模型字段，并解析 chat completions 应答。
    #[tokio::test]
    async fn custom_backend_speaks_openai_chat_completions() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // 读到空行为止的请求头，再按 content-length 读体
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                if stream.read(&mut byte).unwrap() == 0 {
                    panic!("client closed early");
                }
                head.push(byte[0]);
            }
            let head_str = String::from_utf8_lossy(&head).to_string();
            let content_length: usize = head_str
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.eq_ignore_ascii_case("content-length") {
                        v.trim().parse().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            let mut body = vec![0u8; content_length];
            stream.read_exact(&mut body).unwrap();
            let body_str = String::from_utf8(body).unwrap();

            assert!(
                head_str.starts_with("POST /v1/chat/completions "),
                "head: {head_str}"
            );
            assert!(head_str
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-unit-test"));
            let req: serde_json::Value = serde_json::from_str(&body_str).unwrap();
            assert_eq!(req["model"], "m-reflex");
            assert!(req["messages"].is_array());

            let resp = serde_json::json!({
                "id": "chatcmpl-mock",
                "object": "chat.completion",
                "created": 0,
                "model": "m-reflex",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "OK" },
                    "finish_reason": "stop",
                }],
                "usage": { "prompt_tokens": 3, "completion_tokens": 1, "total_tokens": 4 },
            });
            let resp_bytes = serde_json::to_vec(&resp).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                resp_bytes.len()
            )
            .unwrap();
            stream.write_all(&resp_bytes).unwrap();
            stream.flush().unwrap();
        });

        let mut c = creds("custom");
        c.base_url = Some(format!("http://{addr}/v1"));
        let router = LlmRouter::from_credentials(&c).expect("construct");
        let reply = router.complete("ping", false).await.expect("complete");
        assert_eq!(reply.text, "OK");
        assert_eq!(reply.input_tokens, 3);
        server.join().unwrap();
    }

    /// VLM 线形：图片走 multimodal content part（OpenAI 方言 image_url +
    /// base64 data URL），提示词随行为同消息发送。
    #[tokio::test]
    async fn transcribe_image_sends_image_part() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                if stream.read(&mut byte).unwrap() == 0 {
                    panic!("client closed early");
                }
                head.push(byte[0]);
            }
            let head_str = String::from_utf8_lossy(&head).to_string();
            let content_length: usize = head_str
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.eq_ignore_ascii_case("content-length") {
                        v.trim().parse().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            let mut body = vec![0u8; content_length];
            stream.read_exact(&mut body).unwrap();
            let req: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let content = req["messages"][0]["content"].as_array().expect("multimodal parts");
            // 图片 part：data URL + base64；文本 part：提示词
            let img = content
                .iter()
                .find(|p| p["type"] == "image_url")
                .expect("image_url part");
            let url = img["image_url"]["url"].as_str().expect("data url");
            assert!(url.starts_with("data:image/png;base64,"), "{url}");
            assert!(content
                .iter()
                .any(|p| p["type"] == "text" && p["text"].as_str().unwrap().contains("转录")));
            let resp = serde_json::json!({
                "id": "chatcmpl-vlm", "object": "chat.completion", "created": 0,
                "model": "m-reflex",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "图中是红色色块。"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15},
            });
            let resp_bytes = serde_json::to_vec(&resp).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                resp_bytes.len()
            )
            .unwrap();
            stream.write_all(&resp_bytes).unwrap();
            stream.flush().unwrap();
        });

        let mut c = creds("custom");
        c.base_url = Some(format!("http://{addr}/v1"));
        let router = LlmRouter::from_credentials(&c).expect("construct");
        let reply = router
            .transcribe_image("把图片转录为 Markdown", b"\x89PNG\r\n\x1a\nfake", "png")
            .await
            .expect("transcribe");
        assert_eq!(reply.text, "图中是红色色块。");
        assert_eq!(reply.input_tokens, 10);
        server.join().unwrap();
    }

    #[test]
    fn transcribe_image_rejects_unknown_type() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let router = rt.block_on(async {
            let mut c = creds("custom");
            c.base_url = Some("http://127.0.0.1:1/v1".into());
            LlmRouter::from_credentials(&c).expect("construct")
        });
        let e = match rt.block_on(router.transcribe_image("p", b"x", "bmp")) {
            Ok(_) => panic!("unknown image type must fail"),
            Err(e) => e.to_string(),
        };
        assert!(e.contains("unsupported image type"), "{e}");
    }
}