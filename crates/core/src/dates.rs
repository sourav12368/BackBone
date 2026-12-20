//! Calendar dates as `YYYY-MM-DD` text. Plugins validate user input with this
//! and let Postgres store it as a `date`.

/// Parses `YYYY-MM-DD` into `(year, month, day)` when that day exists in the calendar.
pub fn parse(text: &str) -> Option<(u16, u8, u8)> {
    let b = text.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let digits = |from: usize, to: usize| -> Option<u16> {
        let part = text.get(from..to)?;
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    };
    let (year, month, day) = (digits(0, 4)?, digits(5, 7)?, digits(8, 10)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let longest = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    (year != 0 && day != 0 && day <= longest).then_some((year, month as u8, day as u8))
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn accepts_real_days_and_rejects_everything_else() {
        assert_eq!(parse("2028-02-29"), Some((2028, 2, 29)));
        assert_eq!(parse("2027-12-31"), Some((2027, 12, 31)));
        for bad in [
            "2027-02-29",
            "2100-02-29",
            "2027-04-31",
            "2027-13-01",
            "2027-00-10",
            "2027-01-00",
            "0000-01-01",
            "2027-1-04",
            "2027/01/04",
            "20270104",
            "２０２７-01-04",
            "+027-01-04",
            "2027-01-04 ",
            "",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
        assert_eq!(parse("2000-02-29"), Some((2000, 2, 29)));
    }
}
