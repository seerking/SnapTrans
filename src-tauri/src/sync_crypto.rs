//! Password-based encryption for the GitHub config-sync payload.
//!
//! The whole `AppConfig` JSON (with API keys decrypted in memory) is
//! encrypted locally before it ever leaves the machine:
//!
//! * Key derivation: **Argon2id** (64 MiB, t=3, p=1) with a random
//!   16-byte salt, producing a 256-bit key.
//! * Cipher: **AES-256-GCM** with a random 12-byte nonce. The envelope
//!   header (version, KDF parameters, salt, nonce) is bound as
//!   additional authenticated data, so tampering with any of it fails
//!   authentication just like tampering with the ciphertext.
//! * Wire format: a JSON envelope, stored as
//!   `yida-config.json.enc` in the user's private GitHub repo:
//!
//! ```json
//! {
//!   "version": 1,
//!   "kdf": { "algorithm": "argon2id", "m_cost_kib": 65536,
//!            "t_cost": 3, "p_cost": 1 },
//!   "cipher": "aes-256-gcm",
//!   "salt": "<base64, 16 bytes>",
//!   "nonce": "<base64, 12 bytes>",
//!   "ciphertext": "<base64>"
//! }
//! ```
//!
//! The password itself is never stored in the envelope, on disk, or in
//! logs; it only exists in memory for the duration of one call.

use aes_gcm::aead::{Aead, Key, KeyInit, Payload};
use aes_gcm::Aes256Gcm;
use argon2::{Algorithm, Argon2, Params, Version};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Current envelope format version. Anything else is rejected so a
/// future format change fails loudly instead of mis-decrypting.
pub const ENVELOPE_VERSION: u32 = 1;

const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

/// Production Argon2id parameters: 64 MiB memory, 3 passes, 1 lane.
/// Deliberately stronger than the OWASP minimum (19 MiB, t=2) because
/// the ciphertext lives in a git repository whose history is forever;
/// the cost is a fraction of a second on a desktop CPU, paid only on
/// manual sync / startup auto-pull.
const DEFAULT_M_COST_KIB: u32 = 64 * 1024;
const DEFAULT_T_COST: u32 = 3;
const DEFAULT_P_COST: u32 = 1;

/// Bounds accepted when *decrypting*. The envelope comes from a remote
/// repository; without bounds a tampered file could claim e.g. 4 TiB
/// of Argon2 memory and hang/OOM the app before authentication fails.
const MIN_M_COST_KIB: u32 = 1024;
const MAX_M_COST_KIB: u32 = 1024 * 1024;
const MAX_T_COST: u32 = 10;
const MAX_P_COST: u32 = 8;
/// Sanity cap on the decoded ciphertext (a config JSON is a few KiB).
const MAX_CIPHERTEXT_LEN: usize = 5 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncCryptoError {
    /// Password was empty (or only whitespace).
    EmptyPassword,
    /// Envelope `version` is not one this build understands.
    UnsupportedVersion(u32),
    /// Envelope JSON / base64 / parameter shape is invalid.
    InvalidFormat(String),
    /// AES-GCM authentication failed: wrong password, or the envelope
    /// was tampered with. Deliberately indistinguishable.
    WrongPasswordOrTampered,
    /// Local crypto failure (RNG, KDF parameter rejection, …).
    Crypto(String),
}

impl std::fmt::Display for SyncCryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncCryptoError::EmptyPassword => write!(f, "加密密码不能为空"),
            SyncCryptoError::UnsupportedVersion(v) => {
                write!(f, "同步文件格式版本 {v} 不受支持，请升级 Yida 后重试")
            }
            SyncCryptoError::InvalidFormat(msg) => write!(f, "同步文件格式不正确：{msg}"),
            SyncCryptoError::WrongPasswordOrTampered => {
                write!(f, "加密密码不正确，或远端同步文件已损坏")
            }
            SyncCryptoError::Crypto(msg) => write!(f, "加密处理失败：{msg}"),
        }
    }
}

impl std::error::Error for SyncCryptoError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KdfParams {
    algorithm: String,
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Envelope {
    version: u32,
    kdf: KdfParams,
    cipher: String,
    salt: String,
    nonce: String,
    ciphertext: String,
}

/// AAD prefix for new envelopes (post-rename). Envelopes written by
/// SnapTrans (pre-rename) used the legacy prefix; decryption accepts
/// both so existing sync files keep working after the rename.
const AAD_PREFIX: &str = "yida-config-sync";
const LEGACY_AAD_PREFIX: &str = "snaptrans-config-sync";

/// Canonical header string bound into AES-GCM as associated data.
fn associated_data(
    prefix: &str,
    version: u32,
    kdf: &KdfParams,
    cipher: &str,
    salt: &[u8],
    nonce: &[u8],
) -> Vec<u8> {
    format!(
        "{prefix}:v{version}:{}:{}:{}:{}:{cipher}:{}:{}",
        kdf.algorithm,
        kdf.m_cost_kib,
        kdf.t_cost,
        kdf.p_cost,
        BASE64.encode(salt),
        BASE64.encode(nonce),
    )
    .into_bytes()
}

fn derive_key(
    password: &str,
    salt: &[u8],
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
) -> Result<Zeroizing<[u8; KEY_LEN]>, SyncCryptoError> {
    let params = Params::new(m_cost_kib, t_cost, p_cost, Some(KEY_LEN))
        .map_err(|e| SyncCryptoError::Crypto(format!("Argon2 参数无效：{e}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    argon2
        .hash_password_into(password.as_bytes(), salt, key.as_mut_slice())
        .map_err(|e| SyncCryptoError::Crypto(format!("Argon2 派生密钥失败：{e}")))?;
    Ok(key)
}

fn random_bytes<const N: usize>() -> Result<[u8; N], SyncCryptoError> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf)
        .map_err(|e| SyncCryptoError::Crypto(format!("生成随机数失败：{e}")))?;
    Ok(buf)
}

/// Encrypts `plaintext` under `password`, returning the JSON envelope
/// text to store in the GitHub repository.
pub fn encrypt_config(plaintext: &[u8], password: &str) -> Result<String, SyncCryptoError> {
    encrypt_with_params(
        plaintext,
        password,
        DEFAULT_M_COST_KIB,
        DEFAULT_T_COST,
        DEFAULT_P_COST,
    )
}

fn encrypt_with_params(
    plaintext: &[u8],
    password: &str,
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
) -> Result<String, SyncCryptoError> {
    if password.trim().is_empty() {
        return Err(SyncCryptoError::EmptyPassword);
    }
    let salt = random_bytes::<SALT_LEN>()?;
    let nonce = random_bytes::<NONCE_LEN>()?;
    let kdf = KdfParams {
        algorithm: "argon2id".into(),
        m_cost_kib,
        t_cost,
        p_cost,
    };
    let cipher_name = "aes-256-gcm";
    let aad = associated_data(AAD_PREFIX, ENVELOPE_VERSION, &kdf, cipher_name, &salt, &nonce);

    let key = derive_key(password, &salt, m_cost_kib, t_cost, p_cost)?;
    let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(*key));
    let ciphertext = cipher
        .encrypt(
            &nonce.into(),
            Payload {
                msg: plaintext,
                aad: &aad,
            },
        )
        .map_err(|_| SyncCryptoError::Crypto("AES-256-GCM 加密失败".into()))?;

    let envelope = Envelope {
        version: ENVELOPE_VERSION,
        kdf,
        cipher: cipher_name.into(),
        salt: BASE64.encode(salt),
        nonce: BASE64.encode(nonce),
        ciphertext: BASE64.encode(ciphertext),
    };
    serde_json::to_string_pretty(&envelope)
        .map_err(|e| SyncCryptoError::Crypto(format!("序列化同步文件失败：{e}")))
}

/// Decrypts a JSON envelope produced by [`encrypt_config`].
/// Returns the plaintext bytes (the `AppConfig` JSON).
pub fn decrypt_config(envelope_json: &str, password: &str) -> Result<Vec<u8>, SyncCryptoError> {
    if password.trim().is_empty() {
        return Err(SyncCryptoError::EmptyPassword);
    }
    let envelope: Envelope = serde_json::from_str(envelope_json.trim())
        .map_err(|e| SyncCryptoError::InvalidFormat(format!("不是有效的同步文件 JSON（{e}）")))?;
    if envelope.version != ENVELOPE_VERSION {
        return Err(SyncCryptoError::UnsupportedVersion(envelope.version));
    }
    if envelope.kdf.algorithm != "argon2id" {
        return Err(SyncCryptoError::InvalidFormat(format!(
            "不支持的密钥派生算法：{}",
            envelope.kdf.algorithm
        )));
    }
    if envelope.cipher != "aes-256-gcm" {
        return Err(SyncCryptoError::InvalidFormat(format!(
            "不支持的加密算法：{}",
            envelope.cipher
        )));
    }
    let (m, t, p) = (
        envelope.kdf.m_cost_kib,
        envelope.kdf.t_cost,
        envelope.kdf.p_cost,
    );
    if !(MIN_M_COST_KIB..=MAX_M_COST_KIB).contains(&m)
        || t == 0
        || t > MAX_T_COST
        || p == 0
        || p > MAX_P_COST
    {
        return Err(SyncCryptoError::InvalidFormat(
            "密钥派生参数超出安全范围".into(),
        ));
    }
    let salt = BASE64
        .decode(envelope.salt.trim())
        .map_err(|_| SyncCryptoError::InvalidFormat("salt 不是有效的 base64".into()))?;
    if salt.len() != SALT_LEN {
        return Err(SyncCryptoError::InvalidFormat("salt 长度不正确".into()));
    }
    let nonce = BASE64
        .decode(envelope.nonce.trim())
        .map_err(|_| SyncCryptoError::InvalidFormat("nonce 不是有效的 base64".into()))?;
    if nonce.len() != NONCE_LEN {
        return Err(SyncCryptoError::InvalidFormat("nonce 长度不正确".into()));
    }
    let ciphertext = BASE64
        .decode(envelope.ciphertext.trim())
        .map_err(|_| SyncCryptoError::InvalidFormat("ciphertext 不是有效的 base64".into()))?;
    if ciphertext.is_empty() || ciphertext.len() > MAX_CIPHERTEXT_LEN {
        return Err(SyncCryptoError::InvalidFormat("ciphertext 长度异常".into()));
    }

    let key = derive_key(password, &salt, m, t, p)?;
    let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(*key));
    let nonce_array: [u8; NONCE_LEN] = nonce
        .as_slice()
        .try_into()
        .map_err(|_| SyncCryptoError::InvalidFormat("nonce 长度不正确".into()))?;
    // New envelopes bind the Yida AAD prefix; pre-rename SnapTrans
    // envelopes bind the legacy prefix. Try current first, then
    // legacy — a wrong password fails both, indistinguishable.
    for prefix in [AAD_PREFIX, LEGACY_AAD_PREFIX] {
        let aad = associated_data(
            prefix,
            envelope.version,
            &envelope.kdf,
            &envelope.cipher,
            &salt,
            &nonce,
        );
        if let Ok(plaintext) = cipher.decrypt(
            &nonce_array.into(),
            Payload {
                msg: &ciphertext,
                aad: &aad,
            },
        ) {
            return Ok(plaintext);
        }
    }
    Err(SyncCryptoError::WrongPasswordOrTampered)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fast-but-real Argon2id parameters so the suite stays quick;
    /// production parameters are covered by `production_params_are_strong`.
    fn encrypt_fast(plaintext: &[u8], password: &str) -> String {
        encrypt_with_params(plaintext, password, MIN_M_COST_KIB, 1, 1).unwrap()
    }

    #[test]
    fn round_trip_recovers_plaintext() {
        let plaintext = br#"{"activeProviderId":"openai-default","apiKey":"sk-test"}"#;
        let envelope = encrypt_fast(plaintext, "correct horse battery staple");
        // Envelope is self-describing JSON and leaks no plaintext.
        let parsed: serde_json::Value = serde_json::from_str(&envelope).unwrap();
        assert_eq!(parsed["version"], ENVELOPE_VERSION);
        assert_eq!(parsed["kdf"]["algorithm"], "argon2id");
        assert_eq!(parsed["cipher"], "aes-256-gcm");
        assert!(!envelope.contains("sk-test"));
        assert!(!envelope.contains("correct horse"));

        let recovered = decrypt_config(&envelope, "correct horse battery staple").unwrap();
        assert_eq!(recovered, plaintext);
    }

    #[test]
    fn round_trip_with_chinese_password_and_plaintext() {
        let plaintext = "配置内容：中文也可以".as_bytes();
        let envelope = encrypt_fast(plaintext, "我的同步密码123");
        assert_eq!(
            decrypt_config(&envelope, "我的同步密码123").unwrap(),
            plaintext
        );
    }

    #[test]
    fn each_encryption_uses_fresh_salt_and_nonce() {
        let a = encrypt_fast(b"same", "pw123456");
        let b = encrypt_fast(b"same", "pw123456");
        assert_ne!(a, b);
        assert_eq!(decrypt_config(&a, "pw123456").unwrap(), b"same");
        assert_eq!(decrypt_config(&b, "pw123456").unwrap(), b"same");
    }

    #[test]
    fn wrong_password_is_rejected() {
        let envelope = encrypt_fast(b"secret config", "right-password");
        assert_eq!(
            decrypt_config(&envelope, "wrong-password"),
            Err(SyncCryptoError::WrongPasswordOrTampered)
        );
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let envelope = encrypt_fast(b"secret config", "pw123456");
        let mut value: serde_json::Value = serde_json::from_str(&envelope).unwrap();
        let mut ct = BASE64
            .decode(value["ciphertext"].as_str().unwrap())
            .unwrap();
        ct[0] ^= 0x01;
        value["ciphertext"] = serde_json::Value::String(BASE64.encode(ct));
        assert_eq!(
            decrypt_config(&value.to_string(), "pw123456"),
            Err(SyncCryptoError::WrongPasswordOrTampered)
        );
    }

    #[test]
    fn tampered_header_is_rejected() {
        // KDF parameters are bound as AAD: quietly weakening them (or
        // swapping the salt) must fail authentication, not just derive
        // a different key that happens to be accepted.
        let envelope = encrypt_fast(b"secret config", "pw123456");
        let mut value: serde_json::Value = serde_json::from_str(&envelope).unwrap();
        value["kdf"]["t_cost"] = serde_json::json!(2);
        assert_eq!(
            decrypt_config(&value.to_string(), "pw123456"),
            Err(SyncCryptoError::WrongPasswordOrTampered)
        );

        let mut value: serde_json::Value = serde_json::from_str(&envelope).unwrap();
        value["salt"] = serde_json::Value::String(BASE64.encode([7u8; SALT_LEN]));
        assert_eq!(
            decrypt_config(&value.to_string(), "pw123456"),
            Err(SyncCryptoError::WrongPasswordOrTampered)
        );
    }

    #[test]
    fn unsupported_version_is_rejected() {
        let envelope = encrypt_fast(b"secret config", "pw123456");
        let mut value: serde_json::Value = serde_json::from_str(&envelope).unwrap();
        value["version"] = serde_json::json!(ENVELOPE_VERSION + 1);
        assert_eq!(
            decrypt_config(&value.to_string(), "pw123456"),
            Err(SyncCryptoError::UnsupportedVersion(ENVELOPE_VERSION + 1))
        );
    }

    #[test]
    fn malformed_envelopes_are_rejected() {
        assert!(matches!(
            decrypt_config("not json", "pw123456"),
            Err(SyncCryptoError::InvalidFormat(_))
        ));
        assert!(matches!(
            decrypt_config("{}", "pw123456"),
            Err(SyncCryptoError::InvalidFormat(_))
        ));
        // Absurd KDF parameters are refused before any allocation.
        let envelope = encrypt_fast(b"secret config", "pw123456");
        let mut value: serde_json::Value = serde_json::from_str(&envelope).unwrap();
        value["kdf"]["m_cost_kib"] = serde_json::json!(u32::MAX);
        assert!(matches!(
            decrypt_config(&value.to_string(), "pw123456"),
            Err(SyncCryptoError::InvalidFormat(_))
        ));
    }

    #[test]
    fn empty_password_is_rejected() {
        assert_eq!(
            encrypt_config(b"x", "  "),
            Err(SyncCryptoError::EmptyPassword)
        );
        let envelope = encrypt_fast(b"x", "pw123456");
        assert_eq!(
            decrypt_config(&envelope, ""),
            Err(SyncCryptoError::EmptyPassword)
        );
    }

    #[test]
    fn production_params_are_strong() {
        // Guard against accidentally weakening the shipped parameters.
        assert!(DEFAULT_M_COST_KIB >= 64 * 1024);
        assert!(DEFAULT_T_COST >= 3);
        assert_eq!(DEFAULT_P_COST, 1);
        assert_eq!(SALT_LEN, 16);
        assert_eq!(NONCE_LEN, 12);
        assert_eq!(KEY_LEN, 32);
    }

    #[test]
    fn legacy_snaptrans_envelope_still_decrypts() {
        // Envelope exactly as pre-rename SnapTrans wrote it: legacy
        // AAD prefix. Must keep decrypting after the rename.
        let password = "correct horse battery staple";
        let salt = [7u8; SALT_LEN];
        let nonce = [9u8; NONCE_LEN];
        let kdf = KdfParams {
            algorithm: "argon2id".into(),
            m_cost_kib: MIN_M_COST_KIB,
            t_cost: 1,
            p_cost: 1,
        };
        let aad = associated_data(
            LEGACY_AAD_PREFIX,
            ENVELOPE_VERSION,
            &kdf,
            "aes-256-gcm",
            &salt,
            &nonce,
        );
        let key = derive_key(password, &salt, MIN_M_COST_KIB, 1, 1).unwrap();
        let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(*key));
        let ciphertext = cipher
            .encrypt(
                &nonce.into(),
                Payload {
                    msg: b"legacy-config".as_slice(),
                    aad: &aad,
                },
            )
            .unwrap();
        let envelope = serde_json::to_string(&Envelope {
            version: ENVELOPE_VERSION,
            kdf,
            cipher: "aes-256-gcm".into(),
            salt: BASE64.encode(salt),
            nonce: BASE64.encode(nonce),
            ciphertext: BASE64.encode(ciphertext),
        })
        .unwrap();
        assert_eq!(
            decrypt_config(&envelope, password).unwrap(),
            b"legacy-config"
        );
        assert_eq!(
            decrypt_config(&envelope, "wrong-password"),
            Err(SyncCryptoError::WrongPasswordOrTampered)
        );
    }
}
