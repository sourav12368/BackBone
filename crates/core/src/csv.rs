//! CSV escaping shared by every export.
//!
//! A spreadsheet treats a cell that starts with `=`, `+`, `-`, `@`, a tab or a
//! carriage return as a formula, even when the cell is quoted. Exported values
//! are user data, so those cells get a leading single quote inside the usual
//! quoting, and the spreadsheet shows the text instead of running it.
//!
//! Plain numbers keep their sign. A phone number (`+44 7700 900123`) and a
//! negative amount (`-12.50`) are data, not formulas, so they are exported as
//! typed. JSON exports are not escaped at all: JSON has no formula problem and
//! values must round-trip exactly.

/// Characters that make spreadsheet software evaluate a cell.
const FORMULA_START: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// A leading `+` or `-` followed only by digits and number/phone separators.
fn numeric_like(value: &str) -> bool {
    let Some(rest) = value.strip_prefix(['+', '-']) else {
        return false;
    };
    !rest.is_empty()
        && rest.chars().any(|c| c.is_ascii_digit())
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '(' | ')' | '.' | '-'))
}

/// Escape one CSV cell: prefix formula-looking values, quote, double quotes.
pub fn field(value: &str) -> String {
    let escaped = value.replace('"', "\"\"");
    // The apostrophe goes inside the quotes so the cell is still one valid CSV
    // field; outside them a parser would see a stray quote in an unquoted field.
    if value.starts_with(FORMULA_START) && !numeric_like(value) {
        format!("\"'{escaped}\"")
    } else {
        format!("\"{escaped}\"")
    }
}

/// Escape one row of cells and end it with CRLF, as the export format expects.
pub fn row<I, S>(fields: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut row = fields
        .into_iter()
        .map(|value| field(value.as_ref()))
        .collect::<Vec<_>>()
        .join(",");
    row.push_str("\r\n");
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formula_prefixes_are_neutralised() {
        for value in [
            "=1+1",
            "+1+1",
            "-1+cmd",
            "@SUM(A1)",
            "\tvalue",
            "\rvalue",
            "=HYPERLINK(\"http://example.invalid\")",
        ] {
            assert!(
                field(value).starts_with("\"'"),
                "{value:?} was not neutralised"
            );
        }
    }

    #[test]
    fn phone_numbers_and_negative_amounts_keep_their_sign() {
        for value in [
            "+44 7700 900123",
            "+447700900123",
            "+1 (555) 010-0199",
            "-12.50",
            "-3",
        ] {
            assert_eq!(field(value), format!("\"{value}\""), "{value:?}");
        }
    }

    #[test]
    fn quotes_commas_and_plain_values_are_escaped_without_a_prefix() {
        assert_eq!(field("a=b"), "\"a=b\"");
        assert_eq!(field("A, \"B\""), "\"A, \"\"B\"\"\"");
        assert_eq!(field(""), "\"\"");
        assert_eq!(field("= quoted, \"safe\""), "\"'= quoted, \"\"safe\"\"\"");
    }

    #[test]
    fn rows_end_with_crlf_and_escape_every_cell() {
        assert_eq!(
            row(["name", "=x", "+44 7700 900123"]),
            "\"name\",\"'=x\",\"+44 7700 900123\"\r\n"
        );
    }
}
