//! Field-level encryption for sensitive columns such as salary, bank and ID numbers
//! (docs/SECURITY.md). The key comes from `FIELD_KEY` in the environment and is never stored
//! in the database. Each value is sealed with XChaCha20-Poly1305 and bound to its table,
//! column and row, so a ciphertext copied to another row or column fails to open.
//!
//! A sealed value is `nonce (24 bytes) || ciphertext+tag`. Plaintext never leaves this
//! module except as the `Zeroizing` buffer `open` returns.
use crate::actions::ActionError;
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, OsRng, Payload, rand_core::RngCore},
};
use std::sync::OnceLock;
use uuid::Uuid;
use zeroize::Zeroizing;

const NONCE: usize = 24;
/// A sealed value never holds more plaintext than this.
pub const MAX_PLAIN: usize = 1024;

static KEY: OnceLock<Zeroizing<[u8; 32]>> = OnceLock::new();

/// Install the key once at start-up. A second call with the same key is fine; a different
/// key is refused, so a running process can never mix two keys.
pub fn install(key: &[u8; 32]) -> Result<(), ActionError> {
    let stored = KEY.get_or_init(|| Zeroizing::new(*key));
    if stored.as_slice() == key.as_slice() {
        Ok(())
    } else {
        Err(ActionError::Invalid)
    }
}

/// Read the 64-hex-digit `FIELD_KEY` and install it.
pub fn install_from_env() -> Result<(), ActionError> {
    let encoded = Zeroizing::new(std::env::var("FIELD_KEY").map_err(|_| ActionError::Invalid)?);
    let mut key = Zeroizing::new([0u8; 32]);
    hex::decode_to_slice(encoded.as_bytes(), key.as_mut()).map_err(|_| ActionError::Invalid)?;
    install(&key)
}

fn cipher() -> Result<XChaCha20Poly1305, ActionError> {
    let key = KEY.get().ok_or(ActionError::Storage)?;
    Ok(XChaCha20Poly1305::new(key.as_slice().into()))
}

/// Associated data. The layout `{purpose}:{id}` with purpose `{table}.{column}` is the same
/// one `FieldKey::seal` in `actions::intake` uses on `milestone/M4`, so values sealed by either
/// open with the other. When M4 merges, this module keeps its public functions and holds a
/// `FieldKey` inside instead of its own cipher code.
fn context(table: &str, column: &str, row: Uuid) -> String {
    format!("{table}.{column}:{row}")
}

/// Encrypt `plain` for one column of one row.
pub fn seal(table: &str, column: &str, row: Uuid, plain: &[u8]) -> Result<Vec<u8>, ActionError> {
    if plain.len() > MAX_PLAIN {
        return Err(ActionError::TooLarge);
    }
    let mut nonce = [0u8; NONCE];
    OsRng.fill_bytes(&mut nonce);
    let sealed = cipher()?
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: plain,
                aad: context(table, column, row).as_bytes(),
            },
        )
        .map_err(|_| ActionError::Storage)?;
    let mut out = nonce.to_vec();
    out.extend(sealed);
    Ok(out)
}

/// Decrypt a value sealed for exactly this table, column and row.
pub fn open(
    table: &str,
    column: &str,
    row: Uuid,
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>, ActionError> {
    let (nonce, body) = sealed.split_at_checked(NONCE).ok_or(ActionError::Denied)?;
    cipher()?
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: body,
                aad: context(table, column, row).as_bytes(),
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| ActionError::Denied)
}

/// Seal a text value.
pub fn seal_text(table: &str, column: &str, row: Uuid, text: &str) -> Result<Vec<u8>, ActionError> {
    seal(table, column, row, text.as_bytes())
}

/// Open a text value.
pub fn open_text(
    table: &str,
    column: &str,
    row: Uuid,
    sealed: &[u8],
) -> Result<Zeroizing<String>, ActionError> {
    let bytes = open(table, column, row, sealed)?;
    String::from_utf8(bytes.to_vec())
        .map(Zeroizing::new)
        .map_err(|_| ActionError::Denied)
}

/// A keyed hash of `bytes` for one purpose, for matching a value without storing it. Same
/// construction as `FieldKey::hmac` on `milestone/M4`: HMAC-SHA256 over purpose, a zero byte, then bytes.
pub fn hmac(purpose: &str, bytes: &[u8]) -> Result<[u8; 32], ActionError> {
    use hmac::{Hmac, Mac};
    let key = KEY.get().ok_or(ActionError::Storage)?;
    let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(key.as_slice())
        .map_err(|_| ActionError::Storage)?;
    mac.update(purpose.as_bytes());
    mac.update(&[0]);
    mac.update(bytes);
    Ok(mac.finalize().into_bytes().into())
}

/// Install a fixed key for tests in any crate. Never call from the app.
#[cfg(any(test, feature = "test-support"))]
pub fn install_test_key() {
    install(&[7u8; 32]).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_binds_to_its_row_and_column() {
        install_test_key();
        let row = Uuid::now_v7();
        let sealed = seal_text("t", "salary", row, "2500000").unwrap();
        assert!(!sealed.windows(7).any(|w| w == b"2500000"));
        assert_eq!(&*open_text("t", "salary", row, &sealed).unwrap(), "2500000");
        assert_eq!(open("t", "bank", row, &sealed), Err(ActionError::Denied));
        assert_eq!(
            open("t", "salary", Uuid::now_v7(), &sealed),
            Err(ActionError::Denied)
        );
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(open("t", "salary", row, &bad), Err(ActionError::Denied));
        assert_eq!(
            open("t", "salary", row, &sealed[..10]),
            Err(ActionError::Denied)
        );
    }

    #[test]
    fn hmac_depends_on_purpose_and_bytes() {
        install_test_key();
        assert_eq!(hmac("a", b"x").unwrap(), hmac("a", b"x").unwrap());
        assert_ne!(hmac("a", b"x").unwrap(), hmac("b", b"x").unwrap());
        assert_ne!(hmac("a", b"x").unwrap(), hmac("a", b"y").unwrap());
    }

    #[test]
    fn two_seals_of_one_value_differ_and_the_key_cannot_change() {
        install_test_key();
        let row = Uuid::now_v7();
        assert_ne!(
            seal("t", "c", row, b"x").unwrap(),
            seal("t", "c", row, b"x").unwrap()
        );
        assert_eq!(install(&[9u8; 32]), Err(ActionError::Invalid));
        assert_eq!(
            seal("t", "c", row, &[0; MAX_PLAIN + 1]),
            Err(ActionError::TooLarge)
        );
    }
}
