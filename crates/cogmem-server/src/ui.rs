//! 内置控制台 UI（SPEC §4.2 `GET /ui/*`、§5.1）。
//!
//! 编译期把 `ui/` 下的静态资产焊进二进制（rust-embed），axum 挂载在 `/ui`。
//! 仅承载静态页面；一切数据走 `/v1/*`（Bearer 能力分级不变），
//! 页面本身不含任何真相数据。

use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

#[derive(rust_embed::RustEmbed)]
#[folder = "ui"]
pub struct UiAssets;

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

pub async fn serve(Path(path): Path<String>) -> Response {
    // 空路径 → index；rust-embed 是编译期映射表查找，天然免疫目录穿越
    let key = if path.is_empty() { "index.html" } else { path.as_str() };
    match UiAssets::get(key) {
        Some(asset) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, content_type(key))],
            asset.data.into_owned(),
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

pub async fn index() -> Response {
    serve(Path(String::new())).await
}