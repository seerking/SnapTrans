//! Pinned third-party assets and remote-endpoint validation.
//!
//! Everything SnapTrans downloads and then executes or loads (llama.cpp
//! binaries, the RapidOCR sidecar, the Hunyuan GGUF model) is pinned here to
//! an exact version, byte size, and SHA-256 digest. Mirrors/proxies are only
//! a transport accelerator: bytes are trusted solely because they match the
//! digest compiled into the app, never because of where they came from.
//!
//! To upgrade an asset: download the new release from the upstream project,
//! record its size and SHA-256 here, bump `version`, and smoke-test the
//! engine on Windows before merging. Never point these URLs at a floating
//! "latest" release.

use sha2::{Digest, Sha256};

use crate::error::{AppError, AppResult};
use std::fs::File;
use std::io::Read;
use std::net::IpAddr;
use std::path::Path;

pub struct PinnedAsset {
    /// Human-readable name used in error messages.
    pub label: &'static str,
    /// Pinned upstream version (never a floating "latest").
    pub version: &'static str,
    pub size_bytes: u64,
    pub sha256_hex: &'static str,
    /// Canonical upstream download URL.
    pub url: &'static str,
    /// Optional mirror URL serving the identical bytes (verified by digest).
    pub mirror_url: Option<&'static str>,
}

/// llama.cpp Windows x64 CPU build (llama-server.exe + DLLs).
/// Upstream: https://github.com/ggml-org/llama.cpp/releases/tag/b13144
pub const LLAMA_CPP: PinnedAsset = PinnedAsset {
    label: "llama.cpp 推理引擎",
    version: "b13144",
    size_bytes: 25_666_299,
    sha256_hex: "ef9f60c6caa438accfc94aa398137167fe3a257ba8687093e539835346e5d463",
    url: "https://github.com/ggml-org/llama.cpp/releases/download/b13144/llama-b13144-bin-win-cpu-x64.zip",
    mirror_url: Some(
        "https://gh-proxy.com/https://github.com/ggml-org/llama.cpp/releases/download/b13144/llama-b13144-bin-win-cpu-x64.zip",
    ),
};

/// RapidOCR-json sidecar (RapidOCR-json.exe + PP-OCR ONNX models).
/// Upstream: https://github.com/hiroi-sora/RapidOCR-json/releases/tag/v0.2.0
pub const RAPID_OCR: PinnedAsset = PinnedAsset {
    label: "RapidOCR 离线引擎",
    version: "v0.2.0",
    size_bytes: 73_461_693,
    sha256_hex: "7ad9b283d03436c6cd0296723188699299cb4e5cf9140b410c59543aa5793c40",
    url: "https://github.com/hiroi-sora/RapidOCR-json/releases/download/v0.2.0/RapidOCR-json_v0.2.0.7z",
    mirror_url: Some(
        "https://gh-proxy.com/https://github.com/hiroi-sora/RapidOCR-json/releases/download/v0.2.0/RapidOCR-json_v0.2.0.7z",
    ),
};

/// Tencent HY-MT1.5-1.8B Q4_K_M GGUF model.
/// Upstream: https://huggingface.co/tencent/HY-MT1.5-1.8B-GGUF
/// (revision 265b2e615a7dc9b06c435dc878829ad99a512ba2; digest is the
/// Git LFS SHA-256 published in the repo metadata.)
pub const HUNYUAN_MODEL: PinnedAsset = PinnedAsset {
    label: "混元 HY-MT1.5-1.8B 模型",
    version: "HY-MT1.5-1.8B-Q4_K_M",
    size_bytes: 1_133_080_512,
    sha256_hex: "4383ac0c3c8e476de98ff979c2a3f069f8c4fb385e7860cf2d28da896cc477c7",
    url: "https://huggingface.co/tencent/HY-MT1.5-1.8B-GGUF/resolve/265b2e615a7dc9b06c435dc878829ad99a512ba2/HY-MT1.5-1.8B-Q4_K_M.gguf",
    mirror_url: Some(
        "https://hf-mirror.com/tencent/HY-MT1.5-1.8B-GGUF/resolve/265b2e615a7dc9b06c435dc878829ad99a512ba2/HY-MT1.5-1.8B-Q4_K_M.gguf",
    ),
};

/// Streams `path` and checks it against the pinned size and SHA-256 digest.
/// Callers must delete the file and abort installation on `Err` — a mismatch
/// means the bytes are corrupted or were tampered with in transit/mirror.
pub fn verify_pinned_file(path: &Path, asset: &PinnedAsset) -> AppResult<()> {
    let meta =
        std::fs::metadata(path).map_err(|e| AppError::io(format!("无法读取 {} 文件信息: {e}", asset.label)))?;
    if meta.len() != asset.size_bytes {
        return Err(AppError::download(format!(
            "{} 文件大小校验失败（期望 {} 字节，实际 {} 字节），已拒绝安装，请切换下载源重试",
            asset.label,
            asset.size_bytes,
            meta.len()
        )));
    }

    let mut file =
        File::open(path).map_err(|e| AppError::io(format!("无法打开 {} 文件校验: {e}", asset.label)))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 256 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| AppError::io(format!("读取 {} 文件校验失败: {e}", asset.label)))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if !digest.eq_ignore_ascii_case(asset.sha256_hex) {
        return Err(AppError::download(format!(
            "{} SHA-256 校验失败，下载内容与官方 {} 版本不一致，已拒绝安装，请切换下载源重试",
            asset.label, asset.version
        )));
    }
    Ok(())
}

/// Validates a user-configured remote endpoint (translation provider or
/// remote OCR) before any API key or user content is sent to it.
///
/// Rules:
/// - `https://` is always allowed.
/// - `http://` is allowed only for loopback / private-network / `.local`
///   hosts (e.g. a LAN Ollama), so keys and text never cross the public
///   internet in plaintext.
/// - Other schemes, missing hosts, and embedded credentials are rejected.
pub fn validate_remote_endpoint(raw_url: &str, label: &str) -> AppResult<()> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(AppError::config(format!("未配置{label}地址")));
    }
    let parsed =
        reqwest::Url::parse(trimmed).map_err(|_| AppError::config(format!("{label}地址格式不正确: {trimmed}")))?;

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AppError::config(format!("{label}地址不能包含用户名/密码")));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| AppError::config(format!("{label}地址缺少主机名: {trimmed}")))?;

    match parsed.scheme() {
        "https" => Ok(()),
        "http" if is_private_host(host) => Ok(()),
        "http" => Err(AppError::config(format!(
            "{label}地址使用了不安全的 http://，API Key 与文本会明文传输；请改用 https://（本机/局域网地址除外）"
        ))),
        scheme => Err(AppError::config(format!(
            "{label}地址协议不受支持: {scheme}://"
        ))),
    }
}

fn is_private_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".local") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
        }
        // ::1, ::, fc00::/7 (unique-local), fe80::/10 (link-local)
        Ok(IpAddr::V6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || (ip.segments()[0] & 0xfe00) == 0xfc00
                || (ip.segments()[0] & 0xffc0) == 0xfe80
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(bytes: &[u8]) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "snaptrans-assets-test-{}-{}.bin",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let mut f = File::create(&path).unwrap();
        f.write_all(bytes).unwrap();
        path
    }

    #[test]
    fn verify_accepts_matching_digest() {
        // SHA-256("abc") is a well-known test vector.
        let asset = PinnedAsset {
            label: "test",
            version: "v0",
            size_bytes: 3,
            sha256_hex: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            url: "https://example.com/a",
            mirror_url: None,
        };
        let path = temp_file(b"abc");
        assert!(verify_pinned_file(&path, &asset).is_ok());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn verify_rejects_tampered_bytes() {
        let asset = PinnedAsset {
            label: "test",
            version: "v0",
            size_bytes: 3,
            sha256_hex: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            url: "https://example.com/a",
            mirror_url: None,
        };
        let path = temp_file(b"abd");
        assert!(verify_pinned_file(&path, &asset).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn verify_rejects_wrong_size() {
        let asset = PinnedAsset {
            label: "test",
            version: "v0",
            size_bytes: 4,
            sha256_hex: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            url: "https://example.com/a",
            mirror_url: None,
        };
        let path = temp_file(b"abc");
        assert!(verify_pinned_file(&path, &asset).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn endpoint_validation() {
        assert!(validate_remote_endpoint("https://api.openai.com/v1", "接口").is_ok());
        assert!(validate_remote_endpoint("http://127.0.0.1:11434/v1", "接口").is_ok());
        assert!(validate_remote_endpoint("http://192.168.1.10:11434/v1", "接口").is_ok());
        assert!(validate_remote_endpoint("http://my-pc.local:8080", "接口").is_ok());
        assert!(validate_remote_endpoint("http://api.example.com/v1", "接口").is_err());
        assert!(validate_remote_endpoint("ftp://example.com", "接口").is_err());
        assert!(validate_remote_endpoint("https://user:pass@example.com", "接口").is_err());
        assert!(validate_remote_endpoint("", "接口").is_err());
        assert!(validate_remote_endpoint("not a url", "接口").is_err());
    }
}
