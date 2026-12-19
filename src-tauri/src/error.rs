//! Structured application errors.
//!
//! Internal key paths (providers, downloaders, engine install/start, and the
//! commands that expose them) return [`AppError`] instead of bare `String`s so
//! the category survives to the IPC boundary. At that boundary an `AppError`
//! serializes as `{ "code": ..., "message": ... }`; the frontend maps `code`
//! to an actionable hint while showing `message` verbatim, so existing user
//! facing wording is unchanged.
//!
//! Modules not yet migrated still return `Result<_, String>`; the
//! `From<String>` conversion wraps those as [`AppError::Internal`] at the
//! boundary, preserving the message.

use serde::{ser::SerializeStruct, Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppError {
    /// Remote endpoint unreachable, timed out, or returned an error status.
    #[error("{0}")]
    Network(String),
    /// Missing/invalid API key or token (including HTTP 401/403).
    #[error("{0}")]
    Auth(String),
    /// A translation/OCR/local-model engine failed or is unavailable.
    #[error("{0}")]
    Engine(String),
    /// User configuration is missing or invalid (endpoint, provider, input).
    #[error("{0}")]
    Config(String),
    /// Downloading an engine/model/update failed or failed verification.
    #[error("{0}")]
    Download(String),
    /// Local filesystem failure.
    #[error("{0}")]
    Io(String),
    /// Anything not yet classified (including legacy `String` errors).
    #[error("{0}")]
    Internal(String),
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    /// Stable machine-readable category sent over IPC.
    pub fn code(&self) -> &'static str {
        match self {
            AppError::Network(_) => "network",
            AppError::Auth(_) => "auth",
            AppError::Engine(_) => "engine",
            AppError::Config(_) => "config",
            AppError::Download(_) => "download",
            AppError::Io(_) => "io",
            AppError::Internal(_) => "internal",
        }
    }

    /// The user-facing message, exactly as previously returned as a `String`.
    pub fn message(&self) -> &str {
        match self {
            AppError::Network(m)
            | AppError::Auth(m)
            | AppError::Engine(m)
            | AppError::Config(m)
            | AppError::Download(m)
            | AppError::Io(m)
            | AppError::Internal(m) => m,
        }
    }

    /// Same category with a replaced message (e.g. appending fallback
    /// context while keeping the original `code` for the UI hint).
    pub fn with_message(self, message: impl Into<String>) -> Self {
        let message = message.into();
        match self {
            AppError::Network(_) => AppError::Network(message),
            AppError::Auth(_) => AppError::Auth(message),
            AppError::Engine(_) => AppError::Engine(message),
            AppError::Config(_) => AppError::Config(message),
            AppError::Download(_) => AppError::Download(message),
            AppError::Io(_) => AppError::Io(message),
            AppError::Internal(_) => AppError::Internal(message),
        }
    }

    pub fn network(message: impl Into<String>) -> Self {
        AppError::Network(message.into())
    }

    pub fn auth(message: impl Into<String>) -> Self {
        AppError::Auth(message.into())
    }

    pub fn engine(message: impl Into<String>) -> Self {
        AppError::Engine(message.into())
    }

    pub fn config(message: impl Into<String>) -> Self {
        AppError::Config(message.into())
    }

    pub fn download(message: impl Into<String>) -> Self {
        AppError::Download(message.into())
    }

    pub fn io(message: impl Into<String>) -> Self {
        AppError::Io(message.into())
    }

    pub fn internal(message: impl Into<String>) -> Self {
        AppError::Internal(message.into())
    }

    /// Classifies a remote HTTP error status: 401/403 mean the credential is
    /// missing or rejected (`auth`, so the UI can point at the API key
    /// setting); every other status is a `network` failure.
    pub fn from_http_status(status: u16, message: impl Into<String>) -> Self {
        match status {
            401 | 403 => AppError::auth(message),
            _ => AppError::network(message),
        }
    }
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("AppError", 2)?;
        state.serialize_field("code", self.code())?;
        state.serialize_field("message", self.message())?;
        state.end()
    }
}

/// Legacy `String` errors crossing a migrated boundary keep their message.
impl From<String> for AppError {
    fn from(message: String) -> Self {
        AppError::Internal(message)
    }
}

impl From<&str> for AppError {
    fn from(message: &str) -> Self {
        AppError::Internal(message.to_string())
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        AppError::Io(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_as_code_and_message() {
        let err = AppError::auth("请先填写 API Key");
        assert_eq!(
            serde_json::to_value(&err).unwrap(),
            serde_json::json!({ "code": "auth", "message": "请先填写 API Key" })
        );
    }

    #[test]
    fn display_and_message_are_verbatim() {
        for err in [
            AppError::network("连接超时"),
            AppError::engine("引擎异常"),
            AppError::config("地址不正确"),
            AppError::download("下载中断"),
            AppError::io("写入失败"),
            AppError::internal("未知"),
        ] {
            assert_eq!(err.to_string(), err.message());
        }
        assert_eq!(AppError::download("x").code(), "download");
        assert_eq!(AppError::io("x").code(), "io");
    }

    #[test]
    fn http_status_classification() {
        assert_eq!(AppError::from_http_status(401, "x").code(), "auth");
        assert_eq!(AppError::from_http_status(403, "x").code(), "auth");
        assert_eq!(AppError::from_http_status(429, "x").code(), "network");
        assert_eq!(AppError::from_http_status(500, "x").code(), "network");
    }

    #[test]
    fn legacy_string_errors_keep_message() {
        let err: AppError = "旧错误".to_string().into();
        assert_eq!(err.code(), "internal");
        assert_eq!(err.message(), "旧错误");
    }
}
