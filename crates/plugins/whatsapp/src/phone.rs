//! A WhatsApp number as the plugin stores it: normalised digits are never kept. Matching uses
//! a keyed hash (the same one decision 0024 uses for the marketing tables), sending uses a
//! sealed copy, and the inbox shows only the last four digits.
use backbone_core::actions::{ActionError, intake::FieldKey};
use serde::Deserialize;
use uuid::Uuid;
use zeroize::Zeroizing;

/// The marketing identifier purpose: the hash here must equal the one in `marketing_permission`.
const HASH_PURPOSE: &str = "marketing.whatsapp";
pub const SEAL_PURPOSE: &str = "whatsapp.phone";

/// The digits of a phone number with the country code, `00` read as `+`. Spaces, dashes, dots
/// and brackets are ignored; any other character makes the number invalid.
pub fn normalise(text: &str) -> Option<String> {
    let mut digits = String::new();
    for (i, c) in text.trim().chars().enumerate() {
        match c {
            '0'..='9' => digits.push(c),
            '+' if i == 0 => {}
            ' ' | '-' | '.' | '(' | ')' => {}
            _ => return None,
        }
    }
    let digits = digits.strip_prefix("00").unwrap_or(&digits).to_owned();
    (7..=15).contains(&digits.len()).then_some(digits)
}

/// A number ready for an action: built by the server with the field key, because an action
/// never sees the key. `id` is the contact id the sealed copy is bound to.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Number {
    pub id: Uuid,
    pub hash: Vec<u8>,
    pub sealed: Vec<u8>,
    pub tail: String,
}

impl Number {
    /// `None` when `text` is not a phone number.
    pub fn new(key: &FieldKey, text: &str) -> Result<Self, ActionError> {
        let digits = normalise(text).ok_or(ActionError::Invalid)?;
        let id = Uuid::now_v7();
        Ok(Self {
            id,
            hash: key.hmac(HASH_PURPOSE, digits.as_bytes()).to_vec(),
            sealed: key.seal(SEAL_PURPOSE, id, digits.as_bytes())?,
            tail: digits[digits.len() - 4..].to_owned(),
        })
    }

    pub fn check(&self) -> Result<(), ActionError> {
        if self.id.is_nil()
            || self.hash.len() != 32
            || self.sealed.len() <= 24
            || self.tail.len() != 4
            || !self.tail.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }

    pub fn hash32(&self) -> Result<[u8; 32], ActionError> {
        self.hash
            .as_slice()
            .try_into()
            .map_err(|_| ActionError::Invalid)
    }
}

/// Open a contact's sealed number. Only the worker calls this, when it hands a message over.
pub fn open(
    key: &FieldKey,
    contact: Uuid,
    sealed: &[u8],
) -> Result<Zeroizing<String>, ActionError> {
    let bytes = key.open(SEAL_PURPOSE, contact, sealed)?;
    String::from_utf8(bytes.to_vec())
        .map(Zeroizing::new)
        .map_err(|_| ActionError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_normalised_and_bad_ones_refused() {
        assert_eq!(
            normalise("+44 7700 900-123").as_deref(),
            Some("447700900123")
        );
        assert_eq!(normalise("00447700900123").as_deref(), Some("447700900123"));
        for bad in ["", "12", "abc", "+44 77x", "1234567890123456"] {
            assert_eq!(normalise(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_same_number_hashes_the_same_and_seals_differently() {
        let key = FieldKey::from_hex(&"07".repeat(32)).unwrap();
        let a = Number::new(&key, "+44 7700 900123").unwrap();
        let b = Number::new(&key, "00447700900123").unwrap();
        assert_eq!(a.hash, b.hash);
        assert_ne!(a.sealed, b.sealed);
        assert_eq!(a.tail, "0123");
        a.check().unwrap();
        assert_eq!(
            open(&key, a.id, &a.sealed).unwrap().as_str(),
            "447700900123"
        );
        assert!(open(&key, b.id, &a.sealed).is_err());
    }
}
