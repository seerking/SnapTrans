use crate::assets::validate_remote_endpoint;
use crate::error::AppResult;
use crate::config::{ProviderConfig, ProviderKind};
use reqwest::Client;
use std::sync::OnceLock;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

use super::types::TranslateChunkEvent;

pub fn shared_http_client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .user_agent(format!("SnapTrans/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .tcp_keepalive(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_else(|_| Client::new())
    })
}

/// Dedicated HTTP client with `.no_proxy()` for localhost requests (`llama-server`, Ollama, etc.),
/// preventing system proxies (e.g. Clash/V2Ray) from hijacking 127.0.0.1/localhost.
pub fn shared_local_client() -> &'static Client {
    static LOCAL_CLIENT: OnceLock<Client> = OnceLock::new();
    LOCAL_CLIENT.get_or_init(|| {
        Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(3))
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_else(|_| Client::new())
    })
}

pub(super) fn is_local_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    matches!(
        parsed.host_str(),
        Some("localhost" | "127.0.0.1" | "::1" | "[::1]")
    )
}

pub(super) fn client_for_url(url: &str) -> &'static Client {
    if is_local_url(url) {
        shared_local_client()
    } else {
        shared_http_client()
    }
}

pub(super) fn truncate_snippet(body: &str, max_chars: usize) -> String {
    let trimmed = body.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}

pub(super) fn emit_chunk(app: &AppHandle, event: TranslateChunkEvent) {
    let _ = app.emit_to("main", "translate:chunk", event);
}

/// Rejects plaintext-HTTP public endpoints (and malformed URLs) before an
/// API key or user text leaves the machine. Local Hunyuan talks to its own
/// loopback sidecar and is exempt.
pub(super) fn validate_provider_endpoint(provider: &ProviderConfig) -> AppResult<()> {
    match provider.kind {
        ProviderKind::LocalHunyuan => Ok(()),
        _ => validate_remote_endpoint(&provider.base_url, "翻译接口"),
    }
}
