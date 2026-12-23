//! Bearer token: 32 random bytes (64 hex chars) kept in the macOS Keychain.

use std::process::Command;

use anyhow::{bail, Context, Result};
use subtle::ConstantTimeEq;

pub const KEYCHAIN_SERVICE: &str = "Kommand";
pub const KEYCHAIN_ACCOUNT: &str = "kommandd-token";
const SECURITY: &str = "/usr/bin/security";

pub trait SecretStore {
    fn get(&self) -> Result<Option<String>>;
    fn set(&self, v: &str) -> Result<()>;
}

#[derive(Clone)]
pub struct Token(String);

impl Token {
    pub fn new(v: impl Into<String>) -> Self {
        Token(v.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Constant-time comparison against a candidate.
    pub fn matches(&self, candidate: &str) -> bool {
        self.0.as_bytes().ct_eq(candidate.as_bytes()).into()
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(***)")
    }
}

fn generate() -> Result<String> {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).map_err(|e| anyhow::anyhow!("system randomness unavailable: {e}"))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn load_or_create(store: &dyn SecretStore) -> Result<Token> {
    if let Some(v) = store.get()? {
        let v = v.trim();
        if !v.is_empty() {
            return Ok(Token(v.to_string()));
        }
    }
    let v = generate()?;
    store.set(&v)?;
    tracing::info!("kommandd token created");
    Ok(Token(v))
}

/// Token taken from `KOMMANDD_TOKEN` (spike/bench only). Compiled in only with
/// the `test-token` feature; the default build has no such path and ignores the
/// variable. Requires at least 16 characters.
#[cfg(feature = "test-token")]
pub fn token_override() -> Option<Token> {
    let v = std::env::var("KOMMANDD_TOKEN").ok()?;
    let v = v.trim();
    if v.len() < 16 {
        tracing::warn!("KOMMANDD_TOKEN ignored: fewer than 16 characters");
        return None;
    }
    tracing::warn!("token given by KOMMANDD_TOKEN (test-token build): do not use in production");
    Some(Token(v.to_string()))
}

#[cfg(not(feature = "test-token"))]
pub fn token_override() -> Option<Token> {
    None
}

/// macOS Keychain via `/usr/bin/security`.
pub struct KeychainStore;

/// The key of the history's marks: in the Keychain, so that the history file alone tells nothing
/// about the values it was made from.
#[cfg(not(feature = "test-token"))]
struct HistoryKeyStore;
#[cfg(not(feature = "test-token"))]
const HISTORY_ACCOUNT: &str = "kommandd-history-key";

#[cfg(not(feature = "test-token"))]
impl SecretStore for HistoryKeyStore {
    fn get(&self) -> Result<Option<String>> {
        keychain_get(HISTORY_ACCOUNT)
    }
    fn set(&self, v: &str) -> Result<()> {
        keychain_set(HISTORY_ACCOUNT, v)
    }
}

/// The history's folder and key.
#[cfg(not(feature = "test-token"))]
pub fn history() -> Result<(&'static str, Token)> {
    Ok(("history", load_or_create(&HistoryKeyStore)?))
}

/// A test build leaves the Keychain and the user's own history file alone.
#[cfg(feature = "test-token")]
pub fn history() -> Result<(&'static str, Token)> {
    let key = token_override().context("test-token build: no history without KOMMANDD_TOKEN")?;
    Ok(("history-test", key))
}

impl SecretStore for KeychainStore {
    fn get(&self) -> Result<Option<String>> {
        keychain_get(KEYCHAIN_ACCOUNT)
    }
    fn set(&self, v: &str) -> Result<()> {
        keychain_set(KEYCHAIN_ACCOUNT, v)
    }
}

fn keychain_get(account: &str) -> Result<Option<String>> {
    let out = Command::new(SECURITY)
        .args([
            "find-generic-password",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            account,
            "-w",
        ])
        .output()
        .context("running /usr/bin/security")?;
    if out.status.success() {
        return Ok(Some(
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
        ));
    }
    // 44 = errSecItemNotFound
    if out.status.code() == Some(44) {
        return Ok(None);
    }
    bail!(
        "reading the Keychain: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
}

fn keychain_set(account: &str, v: &str) -> Result<()> {
    let out = Command::new(SECURITY)
        .args([
            "add-generic-password",
            "-U",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            account,
            "-w",
            v,
        ])
        .output()
        .context("running /usr/bin/security")?;
    if !out.status.success() {
        bail!(
            "writing the Keychain: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// In-memory store for tests (never touches the real Keychain).
#[derive(Default)]
pub struct MemStore(std::sync::Mutex<Option<String>>);

impl SecretStore for MemStore {
    fn get(&self) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn set(&self, v: &str) -> Result<()> {
        *self.0.lock().unwrap() = Some(v.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_created_once() {
        let store = MemStore::default();
        let a = load_or_create(&store).unwrap();
        assert_eq!(a.as_str().len(), 64);
        assert!(a.as_str().chars().all(|c| c.is_ascii_hexdigit()));
        let b = load_or_create(&store).unwrap();
        assert_eq!(a.as_str(), b.as_str());
    }

    #[cfg(not(feature = "test-token"))]
    #[test]
    fn default_build_ignores_env_token() {
        // SAFETY: only this test touches the variable.
        unsafe { std::env::set_var("KOMMANDD_TOKEN", "0123456789abcdef0123456789abcdef") };
        assert!(token_override().is_none());
    }

    #[cfg(feature = "test-token")]
    #[test]
    fn feature_build_needs_16_chars() {
        unsafe { std::env::set_var("KOMMANDD_TOKEN", "short") };
        assert!(token_override().is_none());
        assert!(history().is_err(), "no key made in the Keychain instead");
        unsafe { std::env::set_var("KOMMANDD_TOKEN", "0123456789abcdef0123") };
        assert!(token_override().unwrap().matches("0123456789abcdef0123"));
        let (dir, key) = history().unwrap();
        assert!(dir != "history" && key.matches("0123456789abcdef0123"));
    }

    #[test]
    fn matches_is_exact() {
        let t = Token::new("abc");
        assert!(t.matches("abc"));
        assert!(!t.matches("abd"));
        assert!(!t.matches("abcd"));
        assert!(!t.matches(""));
    }
}
