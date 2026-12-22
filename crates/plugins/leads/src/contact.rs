//! How an email address or phone number is compared. Two leads with the same normalised
//! value are the same contact, however it was typed.

const EMAIL_MAX: usize = 254;
const PHONE_DIGITS: std::ops::RangeInclusive<usize> = 7..=15;

/// Lower-cased, trimmed address, or `None` when it is not plausibly an address.
pub fn email(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase();
    let (local, domain) = text.split_once('@')?;
    let ok = !local.is_empty()
        && text.len() <= EMAIL_MAX
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@')
        && !text.chars().any(|c| c.is_whitespace() || c.is_control());
    ok.then_some(text)
}

/// The digits of a phone number, with a leading `00` read as `+`. Spaces, dashes,
/// dots and brackets are ignored; any other character makes the number invalid.
pub fn phone(text: &str) -> Option<String> {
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
    PHONE_DIGITS.contains(&digits.len()).then_some(digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_compare_regardless_of_case_and_padding() {
        assert_eq!(
            email("  Ann@Example.INVALID "),
            Some("ann@example.invalid".into())
        );
        for bad in ["", "ann", "@x.y", "ann@x", "ann@@x.y", "a nn@x.y", "ann@x."] {
            assert_eq!(email(bad), None, "{bad}");
        }
    }

    #[test]
    fn phones_compare_regardless_of_punctuation_and_international_prefix() {
        assert_eq!(phone("+44 (0)20 7946 0018"), phone("0044 020 7946 0018"));
        assert_eq!(phone("020-7946-0018"), Some("02079460018".into()));
        for bad in ["", "12345", "call me", "+1234567890123456", "12-ab-345678"] {
            assert_eq!(phone(bad), None, "{bad}");
        }
    }
}
