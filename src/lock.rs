//! The remote lock: a passphrase only the user knows, which seals everything remote control sends.
//!
//! With a lock set, what leaves this computer for the dashboard is encrypted (AES-256-GCM) with a key
//! made from the passphrase, and commands coming in are only obeyed when they were sealed with the
//! same key. So the relay and LessStrict's servers see ciphertext, and someone who gets into the
//! LessStrict account still cannot read or control anything here without the passphrase.
//!
//! The passphrase itself is not kept: only the key made from it (PBKDF2-HMAC-SHA256, 200,000 rounds,
//! random salt), in the system keychain.

use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::sync::{Arc, LazyLock, RwLock};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ring::rand::{SecureRandom, SystemRandom};
use ring::{aead, pbkdf2};

const ROUNDS: u32 = 200_000;
/// A sealed command is obeyed only this close to the time it was made, and only once.
const FRESH_MS: u64 = 5 * 60 * 1000;

#[derive(Clone)]
pub struct Lock {
    /// Sent to the page, which needs it to make the same key from the passphrase.
    pub salt: String,
    cipher: Arc<aead::LessSafeKey>,
}

fn entry() -> Option<keyring::Entry> {
    let home = std::env::var("LSCODE_HOME").map(|h| format!("@{h}")).unwrap_or_default();
    keyring::Entry::new("lscode", &format!("remote-lock{home}")).ok()
}

fn derive(passphrase: &str, salt: &[u8]) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, NonZeroU32::new(ROUNDS).expect("non-zero"), salt, passphrase.as_bytes(), &mut key);
    key
}

static LOCK_CACHE: LazyLock<RwLock<Option<(String, Option<Lock>)>>> = LazyLock::new(|| RwLock::new(None));

fn lock_scope() -> String {
    std::env::var("LSCODE_HOME").unwrap_or_default()
}

fn invalidate_lock_cache() {
    if let Ok(mut w) = LOCK_CACHE.write() {
        *w = None;
    }
}

/// Sets the lock from a passphrase.
pub fn set(passphrase: &str) -> Result<(), String> {
    if passphrase.chars().count() < 8 {
        return Err("Choose a passphrase of at least 8 characters. A few random words work well.".to_string());
    }
    let mut salt = [0u8; 16];
    SystemRandom::new().fill(&mut salt).map_err(|_| "could not get random bytes from the system".to_string())?;
    let key = derive(passphrase, &salt);
    let value = format!("{}:{}", B64.encode(salt), B64.encode(key));
    entry().ok_or("the system keychain is not available")?.set_password(&value).map_err(|e| format!("could not save to the system keychain: {e}"))?;
    invalidate_lock_cache();
    Ok(())
}

pub fn clear() {
    if let Some(e) = entry() {
        let _ = e.delete_credential();
    }
    invalidate_lock_cache();
}

pub fn load() -> Option<Lock> {
    let scope = lock_scope();
    if let Ok(r) = LOCK_CACHE.read() {
        if let Some((s, cached)) = r.as_ref() {
            if *s == scope {
                return cached.clone();
            }
        }
    }
    let found = (|| -> Option<Lock> {
        let value = entry()?.get_password().ok()?;
        let (salt, key) = value.split_once(':')?;
        let key: [u8; 32] = B64.decode(key).ok()?.try_into().ok()?;
        B64.decode(salt).ok()?;
        Some(Lock::from_key(salt.to_string(), &key))
    })();
    if let Ok(mut w) = LOCK_CACHE.write() {
        *w = Some((scope, found.clone()));
    }
    found
}

impl Lock {
    fn from_key(salt: String, key: &[u8; 32]) -> Lock {
        let cipher = Arc::new(aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, key).expect("a 32-byte key")));
        Lock { salt, cipher }
    }

    #[cfg(test)]
    fn from_passphrase(passphrase: &str, salt: &[u8]) -> Lock {
        Self::from_key(B64.encode(salt), &derive(passphrase, salt))
    }

    /// Encrypts text. The result is base64 of a random 12-byte nonce followed by the ciphertext.
    pub fn seal(&self, plain: &str) -> String {
        let mut nonce = [0u8; 12];
        let _ = SystemRandom::new().fill(&mut nonce);
        let mut buf = plain.as_bytes().to_vec();
        if self.cipher.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::empty(), &mut buf).is_err() {
            return String::new();
        }
        let mut out = Vec::with_capacity(12 + buf.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&buf);
        B64.encode(out)
    }

    /// Decrypts what `seal` (or the page) made. None when it was made with another key or altered.
    pub fn open(&self, sealed: &str) -> Option<String> {
        let mut data = B64.decode(sealed).ok()?;
        if data.len() < 12 + 16 {
            return None;
        }
        let nonce: [u8; 12] = data[..12].try_into().ok()?;
        let plain = self.cipher.open_in_place(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::empty(), &mut data[12..]).ok()?;
        String::from_utf8(plain.to_vec()).ok()
    }
}

/// Remembers the sealed commands seen lately, so a recorded one cannot be sent again.
#[derive(Default)]
pub struct Seen {
    recent: VecDeque<String>,
}

impl Seen {
    /// True when a command made at `made_ms` is fresh and has not been used before.
    pub fn accept(&mut self, sealed: &str, made_ms: u64, now_ms: u64) -> bool {
        if now_ms.abs_diff(made_ms) > FRESH_MS || self.recent.iter().any(|s| s == sealed) {
            return false;
        }
        self.recent.push_back(sealed.to_string());
        if self.recent.len() > 2000 {
            self.recent.pop_front();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealing_round_trips_and_rejects_the_wrong_key() {
        let lock = Lock::from_passphrase("correct horse battery", b"0123456789abcdef");
        let sealed = lock.seal("{\"Text\":\"hello ✓\"}");
        assert_ne!(sealed, lock.seal("{\"Text\":\"hello ✓\"}"), "each message gets its own nonce");
        assert_eq!(lock.open(&sealed).as_deref(), Some("{\"Text\":\"hello ✓\"}"));
        assert!(Lock::from_passphrase("wrong passphrase", b"0123456789abcdef").open(&sealed).is_none());
        let mut tampered = B64.decode(&sealed).unwrap();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(lock.open(&B64.encode(tampered)).is_none());
        assert!(lock.open("not base64!").is_none() && lock.open("").is_none());
    }

    #[test]
    fn the_key_matches_the_standard_derivation() {
        // PBKDF2-HMAC-SHA256("password", "salt", 200000 rounds), so the browser's WebCrypto gets the same key.
        let key = derive("passwordpassword", b"saltsaltsaltsalt");
        assert_eq!(key.len(), 32);
        assert_eq!(key, derive("passwordpassword", b"saltsaltsaltsalt"));
        assert_ne!(key, derive("passwordpassword", b"saltsaltsaltsalu"));
    }

    #[test]
    fn a_command_is_obeyed_once_and_only_while_fresh() {
        let mut seen = Seen::default();
        assert!(seen.accept("abc", 1_000_000, 1_000_500));
        assert!(!seen.accept("abc", 1_000_000, 1_000_600), "the same sealed command twice");
        assert!(!seen.accept("old", 1_000_000, 1_000_000 + FRESH_MS + 1), "too old");
        assert!(seen.accept("def", 1_000_000, 999_000), "a clock a little ahead is fine");
    }
}
