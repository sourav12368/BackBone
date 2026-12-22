use super::*;

fn brand() -> Brand {
    Brand {
        name: "Example Co".into(),
        palette: PrintPalette {
            ink: [10, 10, 10],
            muted_ink: [90, 90, 90],
            rule_dark: [0, 91, 80],
            rule_light: [220, 220, 220],
        },
        labels: Labels::default(),
    }
}

fn doc(lines: usize, reverse_charge: bool) -> InvoiceDoc {
    let lines: Vec<DocLine> = (0..lines)
        .map(|i| DocLine {
            description: format!("Consulting item {i}"),
            quantity_milli: 2500,
            unit_price_minor: 1000,
            vat_bp: 2000,
            net_minor: 2500,
        })
        .collect();
    let net: i64 = lines.iter().map(|l| l.net_minor).sum();
    let vat = if reverse_charge { 0 } else { net / 5 };
    InvoiceDoc {
        credit: false,
        number: "INV-000001".into(),
        issued_on: "2026-12-22".into(),
        due_on: "2027-01-21".into(),
        currency: Currency::Gbp,
        reverse_charge,
        bill_to: "Acme Ltd\n1 Test Street\nTestville\nVAT GB123456789".into(),
        note: "Thank you.".into(),
        lines,
        net_minor: net,
        vat_minor: vat,
        gross_minor: net + vat,
    }
}

fn flat(pages: &[Vec<String>]) -> String {
    pages
        .iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn money_quantity_and_percent_are_plain() {
    assert_eq!(money(123_456_789, Currency::Gbp), "£1,234,567.89");
    assert_eq!(money(5, Currency::Eur), "€0.05");
    assert_eq!(money(-1050, Currency::Gbp), "-£10.50");
    assert_eq!(money(100_000, Currency::Eur), "€1,000.00");
    assert_eq!(quantity(2500), "2.5");
    assert_eq!(quantity(1000), "1");
    assert_eq!(quantity(1), "0.001");
    assert_eq!(percent(2000), "20%");
    assert_eq!(percent(550), "5.5%");
    assert_eq!(percent(0), "0%");
}

#[test]
fn an_invoice_renders_a_branded_pdf_with_its_details() {
    let inv = doc(2, false);
    let pdf = render_invoice(&inv, &brand()).unwrap();
    assert!(pdf.starts_with(b"%PDF"));
    assert!(pdf.len() > 2_000);
    let text = flat(&drawn_text(&inv, &brand()));
    for want in [
        "Example Co",
        "Invoice",
        "INV-000001",
        "2026-12-22",
        "2027-01-21",
        "Acme Ltd",
        "Consulting item 1",
        "2.5",
        "£10.00",
        "20%",
        "£50.00",
        "£10.00",
        "£60.00",
    ] {
        assert!(text.contains(want), "missing {want}");
    }
    assert!(!text.contains("Reverse charge"));
}

#[test]
fn reverse_charge_invoices_carry_the_note_and_a_longer_document() {
    let plain = doc(3, false);
    let rc = doc(3, true);
    let note = Labels::default().reverse_charge;
    assert_eq!(note, "Reverse charge: the customer accounts for VAT.");
    assert!(flat(&drawn_text(&rc, &brand())).contains(&note));
    assert!(!flat(&drawn_text(&plain, &brand())).contains(&note));
    let a = render_invoice(&plain, &brand()).unwrap();
    let b = render_invoice(&rc, &brand()).unwrap();
    assert!(a.starts_with(b"%PDF") && b.starts_with(b"%PDF"));
    assert_ne!(a, b);
    assert!(b.len() > a.len());
}

#[test]
fn credit_records_are_titled_credit_note_with_negative_amounts() {
    let mut inv = doc(1, false);
    inv.credit = true;
    inv.net_minor = -2500;
    inv.vat_minor = -500;
    inv.gross_minor = -3000;
    let text = flat(&drawn_text(&inv, &brand()));
    assert!(text.contains("Credit note"));
    assert!(text.contains("-£30.00"));
    assert!(render_invoice(&inv, &brand()).unwrap().starts_with(b"%PDF"));
}

#[test]
fn the_accent_colour_changes_the_document() {
    let inv = doc(1, false);
    let mut other = brand();
    other.palette.rule_dark = [180, 20, 20];
    assert_ne!(
        render_invoice(&inv, &brand()).unwrap(),
        render_invoice(&inv, &other).unwrap()
    );
}

#[test]
fn long_invoices_run_over_several_pages_and_are_capped() {
    let inv = doc(120, false);
    let pages = drawn_text(&inv, &brand());
    assert!(pages.len() >= 3, "{} pages", pages.len());
    let all = flat(&pages);
    assert!(all.contains("Consulting item 119"));
    // Column headings and a continuation heading repeat on later pages.
    assert!(pages[1].iter().any(|t| t == "Description"));
    assert!(pages[1].iter().any(|t| t.contains("continued")));
    // Totals are printed once, at the end.
    assert_eq!(all.matches("Net total").count(), 1);
    let pdf = render_invoice(&inv, &brand()).unwrap();
    assert!(pdf.starts_with(b"%PDF"));
    assert!(pdf.len() > render_invoice(&doc(1, false), &brand()).unwrap().len());
    assert_eq!(
        render_with(&inv, &brand(), &Labels::default(), 1, MAX_BYTES),
        Err(ActionError::TooLarge)
    );
    assert_eq!(
        render_with(&inv, &brand(), &Labels::default(), MAX_PAGES, 100),
        Err(ActionError::TooLarge)
    );
}

#[test]
fn hostile_text_cannot_break_the_document() {
    let mut inv = doc(1, false);
    inv.lines[0].description = format!("A\u{0}B\u{feff}C\u{e000}{}", "x".repeat(400));
    inv.bill_to = "Name\r\n\t\u{7}Street".into();
    assert!(render_invoice(&inv, &brand()).unwrap().starts_with(b"%PDF"));
}
