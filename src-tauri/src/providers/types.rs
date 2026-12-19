use serde::Serialize;

use crate::error::AppError;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateChunkEvent {
    pub request_id: String,
    pub delta: String,
    pub done: bool,
    /// Structured `{code, message}` error; see `crate::error`.
    pub error: Option<AppError>,
}
