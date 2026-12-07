//! 统一错误类型（SPEC §0.2 铁律 1/6：真相源写入与并发冲突必须可判别）。

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CogMemError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("not found: {0}")]
    NotFound(String),

    /// 乐观并发冲突（如 `expected_revision` 不匹配）→ HTTP 409。
    #[error("conflict: {0}")]
    Conflict(String),

    #[error("invalid request: {0}")]
    Invalid(String),

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("writer actor channel closed")]
    ChannelClosed,
}

pub type Result<T> = std::result::Result<T, CogMemError>;

impl CogMemError {
    /// 供 server 层映射 HTTP 状态码。
    pub fn status_code(&self) -> u16 {
        match self {
            CogMemError::NotFound(_) => 404,
            CogMemError::Conflict(_) => 409,
            CogMemError::Forbidden(_) => 403,
            CogMemError::Invalid(_) => 400,
            _ => 500,
        }
    }
}