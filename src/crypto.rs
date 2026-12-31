use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::models::SessionPayload;

/// Prefix prepended to all exported FocusLock Session Codes.
pub const SESSION_CODE_PREFIX: &str = "FL1:";
/// Envelope format version byte.
const FORMAT_VERSION: u8 = 1;
/// Key mode byte: built-in application-level key (plug-and-play).
const MODE_APP_KEY: u8 = 0x00;
/// Key mode byte: instructor passphrase-derived key (salted iterated SHA-256).
const MODE_PASSPHRASE: u8 = 0x01;
/// Default Admin Mode PIN (stored as salted SHA-256 hash in SQLite, never plaintext).
pub const DEFAULT_ADMIN_PIN: &str = "0510";

const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
/// Key-stretching iterations for optional instructor passphrases.
const KDF_ROUNDS: u32 = 10_000;

/// Built-in app-level seed for plug-and-play Session Codes.
/// Note: Honest limitation — any symmetric key compiled into a client binary
/// can be extracted via reverse engineering. For strict cohort isolation,
/// instructors can supply an optional passphrase.
const APP_KEY_SEED: &[u8] = b"FocusLock-PureRust-AntiProcrastination-KeySeed-v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    InvalidPrefix,
    InvalidBase64(String),
    InvalidEnvelope(&'static str),
    UnsupportedVersion(u8),
    PassphraseRequired,
    DecryptionFailed,
    SerializationError(String),
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPrefix => write!(f, "Session code must start with '{SESSION_CODE_PREFIX}'"),
            Self::InvalidBase64(e) => write!(f, "Invalid base64 encoding: {e}"),
            Self::InvalidEnvelope(msg) => write!(f, "Malformed session code: {msg}"),
            Self::UnsupportedVersion(v) => write!(f, "Unsupported session code version: {v}"),
            Self::PassphraseRequired => {
                write!(f, "This session code requires an instructor passphrase")
            }
            Self::DecryptionFailed => {
                write!(f, "Failed to decrypt session code (wrong passphrase or corrupted code)")
            }
            Self::SerializationError(e) => write!(f, "Payload serialization error: {e}"),
        }
    }
}

impl std::error::Error for CryptoError {}

fn derive_app_key() -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(APP_KEY_SEED);
    hasher.finalize().into()
}

fn derive_passphrase_key(passphrase: &str, salt: &[u8]) -> [u8; 32] {
    let mut state: [u8; 32] = {
        let mut h = Sha256::new();
        h.update(b"FocusLock-Passphrase-KDF-v1");
        h.update(salt);
        h.update(passphrase.as_bytes());
        h.finalize().into()
    };
    for round in 0..KDF_ROUNDS {
        let mut h = Sha256::new();
        h.update(state);
        h.update(salt);
        h.update(round.to_le_bytes());
        state = h.finalize().into();
    }
    state
}

/// Returns `true` if the given Session Code was encrypted with an instructor passphrase.
pub fn requires_passphrase(code: &str) -> Result<bool, CryptoError> {
    let trimmed = code.trim();
    let encoded = trimmed
        .strip_prefix(SESSION_CODE_PREFIX)
        .ok_or(CryptoError::InvalidPrefix)?;
    let raw = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|e| CryptoError::InvalidBase64(e.to_string()))?;
    if raw.len() < 2 {
        return Err(CryptoError::InvalidEnvelope("envelope too short"));
    }
    if raw[0] != FORMAT_VERSION {
        return Err(CryptoError::UnsupportedVersion(raw[0]));
    }
    match raw[1] {
        MODE_APP_KEY => Ok(false),
        MODE_PASSPHRASE => Ok(true),
        _ => Err(CryptoError::InvalidEnvelope("unknown key mode")),
    }
}

/// Encrypts a `SessionPayload` into an opaque `FL1:<base64>` Session Code using AES-256-GCM.
///
/// Envelope layout:
/// - `MODE_APP_KEY (0x00)`: `[version(1)] [mode(1)] [nonce(12)] [ciphertext+tag]`
/// - `MODE_PASSPHRASE (0x01)`: `[version(1)] [mode(1)] [salt(16)] [nonce(12)] [ciphertext+tag]`
pub fn encrypt_session_code(
    payload: &SessionPayload,
    passphrase: Option<&str>,
) -> Result<String, CryptoError> {
    let plaintext =
        serde_json::to_vec(payload).map_err(|e| CryptoError::SerializationError(e.to_string()))?;

    let mut nonce_bytes = [0u8; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);

    let pass = passphrase.map(str::trim).filter(|s| !s.is_empty());
    let mut envelope = Vec::with_capacity(2 + SALT_LEN + NONCE_LEN + plaintext.len() + 16);
    envelope.push(FORMAT_VERSION);

    let key_bytes = if let Some(p) = pass {
        envelope.push(MODE_PASSPHRASE);
        let mut salt = [0u8; SALT_LEN];
        rand::thread_rng().fill_bytes(&mut salt);
        envelope.extend_from_slice(&salt);
        derive_passphrase_key(p, &salt)
    } else {
        envelope.push(MODE_APP_KEY);
        derive_app_key()
    };

    envelope.extend_from_slice(&nonce_bytes);

    let cipher = Aes256Gcm::new_from_slice(&key_bytes)
        .map_err(|_| CryptoError::InvalidEnvelope("invalid key length"))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_ref())
        .map_err(|_| CryptoError::InvalidEnvelope("encryption failed"))?;

    envelope.extend_from_slice(&ciphertext);
    Ok(format!("{SESSION_CODE_PREFIX}{}", URL_SAFE_NO_PAD.encode(envelope)))
}

/// Decrypts an opaque `FL1:<base64>` Session Code back into a `SessionPayload`.
pub fn decrypt_session_code(
    code: &str,
    passphrase: Option<&str>,
) -> Result<SessionPayload, CryptoError> {
    let trimmed = code.trim();
    let encoded = trimmed
        .strip_prefix(SESSION_CODE_PREFIX)
        .ok_or(CryptoError::InvalidPrefix)?;
    let raw = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|e| CryptoError::InvalidBase64(e.to_string()))?;

    if raw.len() < 2 + NONCE_LEN + 16 {
        return Err(CryptoError::InvalidEnvelope("envelope too short"));
    }

    let version = raw[0];
    if version != FORMAT_VERSION {
        return Err(CryptoError::UnsupportedVersion(version));
    }

    let mode = raw[1];
    let (key_bytes, nonce_start) = match mode {
        MODE_APP_KEY => (derive_app_key(), 2),
        MODE_PASSPHRASE => {
            if raw.len() < 2 + SALT_LEN + NONCE_LEN + 16 {
                return Err(CryptoError::InvalidEnvelope("missing passphrase salt"));
            }
            let p = passphrase
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(CryptoError::PassphraseRequired)?;
            let salt = &raw[2..2 + SALT_LEN];
            (derive_passphrase_key(p, salt), 2 + SALT_LEN)
        }
        _ => return Err(CryptoError::InvalidEnvelope("unknown key mode")),
    };

    let nonce_end = nonce_start + NONCE_LEN;
    let nonce = Nonce::from_slice(&raw[nonce_start..nonce_end]);
    let ciphertext = &raw[nonce_end..];

    let cipher = Aes256Gcm::new_from_slice(&key_bytes)
        .map_err(|_| CryptoError::InvalidEnvelope("invalid key length"))?;
    let plaintext = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|_| CryptoError::DecryptionFailed)?;

    serde_json::from_slice(&plaintext).map_err(|e| CryptoError::SerializationError(e.to_string()))
}

/// Generates a random hex-encoded salt (16 bytes -> 32 hex chars) for Admin PIN hashing.
pub fn generate_salt_hex() -> String {
    let mut salt = [0u8; SALT_LEN];
    rand::thread_rng().fill_bytes(&mut salt);
    to_hex(&salt)
}

/// Computes a salted SHA-256 hex digest for the Admin PIN.
pub fn hash_pin(pin: &str, salt_hex: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"FocusLock-AdminPIN-v1");
    hasher.update(salt_hex.as_bytes());
    hasher.update(pin.trim().as_bytes());
    to_hex(&hasher.finalize())
}

/// Verifies a candidate PIN against a stored salt + hex SHA-256 digest in constant time.
pub fn verify_pin(candidate_pin: &str, salt_hex: &str, expected_hash_hex: &str) -> bool {
    let actual = hash_pin(candidate_pin, salt_hex);
    constant_time_eq(actual.as_bytes(), expected_hash_hex.as_bytes())
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn sample_payload() -> SessionPayload {
        SessionPayload {
            title: "Week 1: Ownership & Borrowing".to_string(),
            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            deadline_utc: Some(Utc::now()),
        }
    }

    #[test]
    fn round_trip_app_key_hides_raw_url() {
        let payload = sample_payload();
        let code = encrypt_session_code(&payload, None).expect("encrypt should succeed");

        assert!(code.starts_with(SESSION_CODE_PREFIX));
        assert!(!code.contains("youtube.com"), "raw URL must never appear in code");
        assert!(!code.contains(&payload.url));
        assert!(!requires_passphrase(&code).unwrap());

        let decoded = decrypt_session_code(&code, None).expect("decrypt should succeed");
        assert_eq!(decoded.title, payload.title);
        assert_eq!(decoded.url, payload.url);
    }

    #[test]
    fn round_trip_with_instructor_passphrase() {
        let payload = sample_payload();
        let code = encrypt_session_code(&payload, Some("cohort-2026"))
            .expect("passphrase encrypt should succeed");

        assert!(requires_passphrase(&code).unwrap());
        assert_eq!(
            decrypt_session_code(&code, None),
            Err(CryptoError::PassphraseRequired)
        );
        assert_eq!(
            decrypt_session_code(&code, Some("wrong-pass")),
            Err(CryptoError::DecryptionFailed)
        );

        let decoded = decrypt_session_code(&code, Some("cohort-2026"))
            .expect("correct passphrase should decrypt");
        assert_eq!(decoded.url, payload.url);
    }

    #[test]
    fn tampered_session_code_fails_gcm_auth() {
        let payload = sample_payload();
        let code = encrypt_session_code(&payload, None).unwrap();
        let mut bytes = code.into_bytes();
        let last = bytes.len() - 1;
        bytes[last] = if bytes[last] == b'A' { b'B' } else { b'A' };
        let tampered = String::from_utf8(bytes).unwrap();

        let err = decrypt_session_code(&tampered, None).unwrap_err();
        assert!(matches!(
            err,
            CryptoError::DecryptionFailed | CryptoError::InvalidBase64(_)
        ));
    }

    #[test]
    fn invalid_prefix_is_rejected() {
        let err = decrypt_session_code("NOTFL:abc123", None).unwrap_err();
        assert_eq!(err, CryptoError::InvalidPrefix);
    }

    #[test]
    fn default_admin_pin_hashes_and_verifies() {
        let salt = generate_salt_hex();
        let digest = hash_pin(DEFAULT_ADMIN_PIN, &salt);

        assert_ne!(digest, DEFAULT_ADMIN_PIN);
        assert!(verify_pin("0510", &salt, &digest));
        assert!(!verify_pin("1234", &salt, &digest));
    }

    #[test]
    fn cross_device_portable_round_trip_no_machine_binding() {
        // Generate with app key and decrypt cleanly without any local DB/machine state.
        let payload = sample_payload();
        let code_a = encrypt_session_code(&payload, None).unwrap();
        let code_b = encrypt_session_code(&payload, None).unwrap();
        // Random nonce produces distinct ciphertexts, both decrypting identically on any device.
        assert_ne!(code_a, code_b);
        assert_eq!(decrypt_session_code(&code_a, None).unwrap().url, payload.url);
        assert_eq!(decrypt_session_code(&code_b, None).unwrap().url, payload.url);

        // Cohort passphrase is also portable across devices.
        let cohort_code = encrypt_session_code(&payload, Some("shared-cohort-key")).unwrap();
        assert_eq!(
            decrypt_session_code(&cohort_code, Some("shared-cohort-key"))
                .unwrap()
                .title,
            payload.title
        );
    }
}
