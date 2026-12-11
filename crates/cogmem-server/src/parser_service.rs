//! 可选外部文档解析服务适配器（SPEC §3.1.2「可选远端 Docling HTTP 接口」、
//! PRD P0 PDF 导入）。首个实现：Docling（docling-serve）；MinerU 等后续
//! 可挂同一接口。
//!
//! 铁律 8 语义：
//! - **未配置** = PDF 走 core 的清晰拒绝（Zero-LLM 管道全不变）；
//! - **已配置但服务失败** = 如实报错（用户显式配置了服务，不静默降级）；
//! - 解析产物回灌标准摄取管道：脱敏/sha 去重/`untrusted_corpus`/RYOW 全复用。
//!
//! 配置 `~/.cogmem/parser-service.json`（独立文件——LLM 凭据文件在无 LLM
//! 配置时不存在，不能捎带）：
//! ```json
//! { "provider": "docling",
//!   "base_url": "http://127.0.0.1:5001",
//!   "api_key": "可选，docling-serve X-Api-Key",
//!   "timeout_secs": 300,
//!   "extensions": ["pdf"] }
//! ```
//!
//! docling-serve 契约（对照上游源码 docling_serve/app.py 与
//! docling/datamodel/service/responses.py 核实，2026-12）：
//! `POST {base_url}/v1/convert/file`，multipart 字段 `files`；
//! `to_formats` 缺省即 Markdown；响应 `document.md_content`
//! （旧 wire 别名 `content.md_content`）；鉴权头 `X-Api-Key`（服务端
//! 未配 key 时无需）。

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use cogmem_core::error::{CogMemError, Result};

const CONFIG_FILE: &str = "parser-service.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParserServiceConfig {
    /// 目前仅实现 "docling"（其余值 load 时视为未配置）
    #[serde(default = "default_provider")]
    pub provider: String,
    /// 服务根地址（如 http://127.0.0.1:5001）
    pub base_url: String,
    /// docling-serve X-Api-Key（可选）
    #[serde(default)]
    pub api_key: Option<String>,
    /// 单次转换超时（大文档 OCR 可达分钟级）
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    /// 哪些扩展名走解析服务（默认仅 pdf）
    #[serde(default = "default_extensions")]
    pub extensions: Vec<String>,
}

fn default_provider() -> String {
    "docling".into()
}
fn default_timeout() -> u64 {
    300
}
fn default_extensions() -> Vec<String> {
    vec!["pdf".into()]
}

impl ParserServiceConfig {
    pub fn path(home: &Path) -> std::path::PathBuf {
        home.join(CONFIG_FILE)
    }

    /// 加载配置；缺失/损坏/provider 不支持/base_url 空 → None（降级不报错）。
    pub fn load(home: &Path) -> Option<Self> {
        let raw = std::fs::read(Self::path(home)).ok()?;
        let cfg: Self = serde_json::from_slice(&raw).ok()?;
        if cfg.provider != "docling" || cfg.base_url.trim().is_empty() {
            return None;
        }
        Some(cfg)
    }

    pub fn handles(&self, ext: &str) -> bool {
        self.extensions
            .iter()
            .any(|e| e.eq_ignore_ascii_case(ext))
    }

    /// 写入配置文件（unix 0600，与 credentials 同待遇——api_key 可能敏感）。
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

    /// 移除配置（回到未配置 = Zero-LLM 清晰拒绝行为）；不存在视为已移除。
    pub fn remove(home: &Path) -> Result<()> {
        match std::fs::remove_file(Self::path(home)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// `POST /v1/convert/file` → 解析结果（Markdown 全文，或薄文本层 PDF 的
    /// 页图——视觉 OCR 通道，适配器侧逐页 VLM 转录）。
    pub async fn convert(&self, filename: &str, bytes: &[u8]) -> Result<ParsedDoc> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(self.timeout_secs.max(1)))
            .build()
            .map_err(|e| CogMemError::Invalid(format!("docling client: {e}")))?;
        let part = reqwest::multipart::Part::bytes(bytes.to_vec())
            .file_name(filename.to_string());
        let form = reqwest::multipart::Form::new().part("files", part);
        let url = format!("{}/v1/convert/file", self.base_url.trim_end_matches('/'));
        let mut req = client.post(&url).multipart(form);
        if let Some(key) = self.api_key.as_deref().filter(|k| !k.trim().is_empty()) {
            req = req.header("X-Api-Key", key);
        }
        let resp = req.send().await.map_err(|e| {
            CogMemError::Invalid(format!("docling service unreachable ({url}): {e}"))
        })?;
        let status = resp.status();
        let body = resp
            .bytes()
            .await
            .map_err(|e| CogMemError::Invalid(format!("docling response read failed: {e}")))?;
        if !status.is_success() {
            let snippet = String::from_utf8_lossy(&body[..body.len().min(300)]);
            return Err(CogMemError::Invalid(format!(
                "docling HTTP {status}: {snippet}"
            )));
        }
        let json: Value = serde_json::from_slice(&body)
            .map_err(|e| CogMemError::Invalid(format!("docling response not JSON: {e}")))?;
        // 视觉 OCR 通道优先：薄文本层 PDF 的响应 md_content 恒为空，页图在
        // vision_pages——有页图即走视觉转录，不触发 extract_markdown 的空缺失报错。
        let vision_pages: Vec<String> = json
            .get("vision_pages")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default();
        if !vision_pages.is_empty() {
            return Ok(ParsedDoc {
                md: String::new(),
                vision_pages,
            });
        }
        let md = extract_markdown(&json)?;
        Ok(ParsedDoc { md, vision_pages })
    }
}

/// 解析结果：Markdown 正文，或薄文本层 PDF 的页图（视觉 OCR 通道）。
#[derive(Debug, Clone, Default)]
pub struct ParsedDoc {
    pub md: String,
    /// 页图（base64 PNG，按页序）；非空 = 适配器侧逐页 VLM 转录。
    pub vision_pages: Vec<String>,
}

/// 响应契约抽取：`document.md_content`（现行）/ `content.md_content`（旧别名）。
pub fn extract_markdown(v: &Value) -> Result<String> {
    for key in ["document", "content"] {
        if let Some(md) = v
            .get(key)
            .and_then(|d| d.get("md_content"))
            .and_then(Value::as_str)
        {
            let md = md.trim();
            if !md.is_empty() {
                return Ok(md.to_string());
            }
        }
    }
    let st = v.get("status").and_then(Value::as_str).unwrap_or("?");
    let errs = v
        .get("errors")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    Err(CogMemError::Invalid(format!(
        "docling response has no md_content (status={st}, errors={errs})"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extract_markdown_current_and_legacy_shapes() {
        // 现行 wire：document.md_content
        let v = json!({"document": {"filename": "a.pdf", "md_content": "# 标题\n正文"},
                       "status": "success", "errors": []});
        assert_eq!(extract_markdown(&v).unwrap(), "# 标题\n正文");
        // 旧别名：content.md_content
        let v2 = json!({"content": {"md_content": "旧版内容"}, "status": "success"});
        assert_eq!(extract_markdown(&v2).unwrap(), "旧版内容");
    }

    #[test]
    fn extract_markdown_failure_surfaces_status() {
        let v = json!({"document": {"md_content": null}, "status": "failure",
                       "errors": [{"message": "boom"}]});
        let e = extract_markdown(&v).unwrap_err().to_string();
        assert!(e.contains("status=failure"), "{e}");
        assert!(e.contains("errors=1"), "{e}");
        // 空白 md 视为缺失
        let v2 = json!({"document": {"md_content": "   "}});
        assert!(extract_markdown(&v2).is_err());
    }

    #[test]
    fn config_load_defaults_and_guards() {
        let dir = std::env::temp_dir().join(format!("cogmem-psvc-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        // 缺失 → None
        assert!(ParserServiceConfig::load(&dir).is_none());
        // 最小配置 → 默认值补齐
        std::fs::write(
            ParserServiceConfig::path(&dir),
            r#"{"base_url":"http://127.0.0.1:5001"}"#,
        )
        .unwrap();
        let cfg = ParserServiceConfig::load(&dir).expect("load");
        assert_eq!(cfg.provider, "docling");
        assert_eq!(cfg.timeout_secs, 300);
        assert_eq!(cfg.extensions, vec!["pdf".to_string()]);
        assert!(cfg.handles("PDF") && cfg.handles("pdf") && !cfg.handles("md"));
        // 不支持的 provider / 空 base_url / 损坏 JSON → None
        std::fs::write(
            ParserServiceConfig::path(&dir),
            r#"{"provider":"mineru","base_url":"http://x"}"#,
        )
        .unwrap();
        assert!(ParserServiceConfig::load(&dir).is_none());
        std::fs::write(
            ParserServiceConfig::path(&dir),
            r#"{"provider":"docling","base_url":"  "}"#,
        )
        .unwrap();
        assert!(ParserServiceConfig::load(&dir).is_none());
        std::fs::write(ParserServiceConfig::path(&dir), b"not json").unwrap();
        assert!(ParserServiceConfig::load(&dir).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }
}