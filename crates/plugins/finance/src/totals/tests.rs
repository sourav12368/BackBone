use super::*;

fn line(quantity_milli: i64, unit_price_minor: i64, vat_bp: u32) -> Line {
    Line {
        quantity_milli,
        unit_price_minor,
        vat_bp,
    }
}

#[test]
fn a_gbp_estimate_with_mixed_rates_totals_to_the_penny() {
    // 3 x £19.99 at 20%, 1.5 h x £47.50 at 5%, 1 x £0.99 at 0%.
    let got = totals(
        Currency::Gbp,
        &[
            line(3000, 1999, 2000),
            line(1500, 4750, 500),
            line(1000, 99, 0),
        ],
        false,
    )
    .unwrap();
    assert_eq!(
        got.lines[0],
        LineTotal {
            net_minor: 5997,
            vat_minor: 1199
        }
    ); // 1199.4
    assert_eq!(
        got.lines[1],
        LineTotal {
            net_minor: 7125,
            vat_minor: 356
        }
    ); // 356.25
    assert_eq!(
        got.lines[2],
        LineTotal {
            net_minor: 99,
            vat_minor: 0
        }
    );
    assert_eq!(
        (got.net_minor, got.vat_minor, got.gross_minor),
        (13221, 1555, 14776)
    );
    assert_eq!(got.currency.code(), "GBP");
}

#[test]
fn vat_is_rounded_per_line_not_on_the_total() {
    // Three lines of £0.10 at 5% are 0.5p VAT each: each rounds up to 1p, so 3p, where
    // rounding the £0.30 total would give 2p (1.5p rounds up to 2p).
    let three = [line(1000, 10, 500); 3];
    let got = totals(Currency::Eur, &three, false).unwrap();
    assert_eq!(got.vat_minor, 3);
    assert_eq!(got.net_minor, 30);
    let (n, v): (i64, i64) = got
        .lines
        .iter()
        .fold((0, 0), |a, l| (a.0 + l.net_minor, a.1 + l.vat_minor));
    assert_eq!((n, v), (got.net_minor, got.vat_minor));
}

#[test]
fn a_eur_invoice_rounds_half_up_at_exactly_half_a_cent() {
    let got = totals(Currency::Eur, &[line(1000, 1010, 2500)], false).unwrap();
    assert_eq!(
        got.lines[0],
        LineTotal {
            net_minor: 1010,
            vat_minor: 253
        }
    ); // 252.5
    assert_eq!(got.gross_minor, 1263);
    assert_eq!(Currency::parse("EUR"), Some(Currency::Eur));
    assert_eq!(Currency::parse("USD"), None);
}

#[test]
fn reverse_charge_charges_no_vat_and_says_so() {
    let got = totals(Currency::Gbp, &[line(2000, 5000, 2000)], true).unwrap();
    assert_eq!(
        (got.net_minor, got.vat_minor, got.gross_minor),
        (10000, 0, 10000)
    );
    assert!(got.reverse_charge);
}

#[test]
fn fractional_quantities_round_to_the_minor_unit() {
    // 0.333 x £1.00 = 33.3p, and 0.335 x £1.00 = 33.5p which rounds up.
    assert_eq!(
        totals(Currency::Gbp, &[line(333, 100, 0)], false)
            .unwrap()
            .net_minor,
        33
    );
    assert_eq!(
        totals(Currency::Gbp, &[line(335, 100, 0)], false)
            .unwrap()
            .net_minor,
        34
    );
    assert_eq!(
        totals(Currency::Gbp, &[line(0, 100, 2000)], false)
            .unwrap()
            .gross_minor,
        0
    );
}

#[test]
fn bad_input_is_refused() {
    assert_eq!(totals(Currency::Gbp, &[], false), Err(TotalsError::NoLines));
    assert_eq!(
        totals(Currency::Gbp, &[line(-1, 100, 0)], false),
        Err(TotalsError::BadLine)
    );
    assert_eq!(
        totals(Currency::Gbp, &[line(1000, -1, 0)], false),
        Err(TotalsError::BadLine)
    );
    assert_eq!(
        totals(Currency::Gbp, &[line(1000, 1, 10_001)], false),
        Err(TotalsError::BadLine)
    );
    assert_eq!(
        totals(Currency::Gbp, &[line(1000, 1, 0); 201], false),
        Err(TotalsError::TooManyLines)
    );
    assert_eq!(
        totals(Currency::Gbp, &[line(i64::MAX, i64::MAX, 0)], false),
        Err(TotalsError::Overflow)
    );
    assert_eq!(
        totals(
            Currency::Gbp,
            &[line(1000, i64::MAX, 0), line(1000, i64::MAX, 0)],
            false
        ),
        Err(TotalsError::Overflow)
    );
}
