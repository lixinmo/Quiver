use crate::util::redact::redact_secrets;
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum QuiverError {
    #[error("{0}")]
    Message(String),

    #[error("数据库错误: {0}")]
    Db(String),

    #[error("文件读写失败: {0}")]
    Io(String),

    #[error("系统钥匙串错误: {0}")]
    Keychain(String),

    #[error("CLI 执行失败: {0}")]
    Cli(String),

    #[error("未找到账号: {0}")]
    NotFound(String),

    #[error("操作冲突: {0}")]
    Conflict(String),

    #[error("{0}")]
    Deferred(String),
}

impl QuiverError {
    pub fn safe_message(&self) -> String {
        redact_secrets(&self.to_string())
    }
}

impl From<std::io::Error> for QuiverError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(redact_secrets(&err.to_string()))
    }
}

impl From<rusqlite::Error> for QuiverError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Db(redact_secrets(&err.to_string()))
    }
}

impl From<serde_json::Error> for QuiverError {
    fn from(err: serde_json::Error) -> Self {
        Self::Message(format!("JSON 解析失败: {}", redact_secrets(&err.to_string())))
    }
}

impl Serialize for QuiverError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.safe_message())
    }
}

pub type QuiverResult<T> = Result<T, QuiverError>;
