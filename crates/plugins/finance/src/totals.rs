//! Money arithmetic for estimates and invoices. Amounts are whole minor units (pence or
//! cents) in one ISO 4217 currency; VAT is worked out line by line and each line is
//! rounded half away from zero, so the totals are the sum of what is printed.

use std::fmt;

/// Currencies an install can invoice in. Both have two minor-unit digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Currency {
    Gbp,
    Eur,
}

impl Currency {
    pub fn code(self) -> &'static str {
        match self {
            Self::Gbp => "GBP",
            Self::Eur => "EUR",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        match code {
            "GBP" => Some(Self::Gbp),
            "EUR" => Some(Self::Eur),
            _ => None,
        }
    }
}

/// One line of an estimate or invoice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    /// Thousandths of a unit, so 2.5 hours is `2500`. Not negative.
    pub quantity_milli: i64,
    /// Price of one unit in minor units. Not negative.
    pub unit_price_minor: i64,
    /// VAT rate in hundredths of a percent, so 20% is `2000` and 5% is `500`.
    pub vat_bp: u32,
}

/// What one line comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineTotal {
    pub net_minor: i64,
    pub vat_minor: i64,
}

impl LineTotal {
    pub fn gross_minor(&self) -> i64 {
        self.net_minor + self.vat_minor
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Totals {
    pub currency: Currency,
    pub lines: Vec<LineTotal>,
    pub net_minor: i64,
    pub vat_minor: i64,
    pub gross_minor: i64,
    /// VAT is not charged: the customer accounts for it. The invoice must say so.
    pub reverse_charge: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TotalsError {
    NoLines,
    TooManyLines,
    /// A negative quantity or price, or a VAT rate above 100%.
    BadLine,
    Overflow,
}

impl fmt::Display for TotalsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoLines => "totals.no_lines",
            Self::TooManyLines => "totals.too_many_lines",
            Self::BadLine => "totals.bad_line",
            Self::Overflow => "totals.overflow",
        })
    }
}

const LINES_MAX: usize = 200;
const VAT_MAX_BP: u32 = 10_000;

/// `n / d` rounded half away from zero, for `n >= 0` and `d > 0`.
fn div_round(n: i128, d: i128) -> i128 {
    (n + d / 2) / d
}

fn to_i64(n: i128) -> Result<i64, TotalsError> {
    i64::try_from(n).map_err(|_| TotalsError::Overflow)
}

/// Total the lines. With `reverse_charge` no VAT is charged on any line.
pub fn totals(
    currency: Currency,
    lines: &[Line],
    reverse_charge: bool,
) -> Result<Totals, TotalsError> {
    if lines.is_empty() {
        return Err(TotalsError::NoLines);
    }
    if lines.len() > LINES_MAX {
        return Err(TotalsError::TooManyLines);
    }
    let mut out = Vec::with_capacity(lines.len());
    let (mut net, mut vat) = (0_i64, 0_i64);
    for line in lines {
        if line.quantity_milli < 0 || line.unit_price_minor < 0 || line.vat_bp > VAT_MAX_BP {
            return Err(TotalsError::BadLine);
        }
        let line_net = to_i64(div_round(
            i128::from(line.quantity_milli) * i128::from(line.unit_price_minor),
            1000,
        ))?;
        let line_vat = if reverse_charge {
            0
        } else {
            to_i64(div_round(
                i128::from(line_net) * i128::from(line.vat_bp),
                10_000,
            ))?
        };
        net = net.checked_add(line_net).ok_or(TotalsError::Overflow)?;
        vat = vat.checked_add(line_vat).ok_or(TotalsError::Overflow)?;
        out.push(LineTotal {
            net_minor: line_net,
            vat_minor: line_vat,
        });
    }
    Ok(Totals {
        currency,
        lines: out,
        net_minor: net,
        vat_minor: vat,
        gross_minor: net.checked_add(vat).ok_or(TotalsError::Overflow)?,
        reverse_charge,
    })
}

#[cfg(test)]
mod tests;
