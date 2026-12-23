use super::*;
use crate::actions::tests::{draft_invoice, new_customer};
use crate::testing::*;
use sqlx::PgPool;

fn cells(screen: &Screen) -> Vec<Vec<Cell>> {
    screen
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Table { rows, .. } => Some(rows.clone()),
            _ => None,
        })
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn invoices_and_customers_list_what_the_caller_may_see(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    draft_invoice(&pool, &OWNER_HASH, c).await;
    let own = invoices(&ctx(&pool, &OWNER_HASH), "").await.unwrap();
    let rows = cells(&own);
    assert_eq!(rows.len(), 1);
    assert!(matches!(&rows[0][0], Cell::Link { to, .. } if to.starts_with("invoice/")));
    assert_eq!(rows[0][2], Cell::Text("£12.00".into()));
    assert_eq!(
        cells(&invoices(&ctx(&pool, &OWNER_HASH), "paid").await.unwrap()).len(),
        0
    );
    let named = customers(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    assert!(matches!(&cells(&named)[0][0], Cell::Link { text, .. } if text == "Acme Ltd"));
    // A team mate on own scope sees none of it.
    assert!(cells(&invoices(&ctx(&pool, &MATE_HASH), "").await.unwrap()).is_empty());
    assert!(cells(&customers(&ctx(&pool, &MATE_HASH)).await.unwrap()).is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn unknown_pages_and_filters_are_refused_and_no_grant_is_denied(pool: PgPool) {
    fixture(&pool, "own").await;
    assert_eq!(filter_for("nonsense").err(), Some(ActionError::Invalid));
    assert!(matches!(
        screen(&ctx(&pool, &OWNER_HASH), "nope").await,
        Err(ActionError::NotFound)
    ));
    assert!(matches!(
        screen(&ctx(&pool, &OUTSIDER_HASH), "").await,
        Err(ActionError::Denied)
    ));
}

#[test]
fn typed_amounts_become_exact_minor_units() {
    assert_eq!(decimal("12.50", 2), Ok(1250));
    assert_eq!(decimal("12", 2), Ok(1200));
    assert_eq!(decimal("0.5", 3), Ok(500));
    assert_eq!(decimal(" 2.125 ", 3), Ok(2125));
    for bad in [
        "",
        "-1",
        "1.234",
        "1,5",
        "abc",
        ".5",
        "1e3",
        "99999999999999999999",
    ] {
        assert_eq!(decimal(bad, 2), Err(ActionError::Invalid), "{bad}");
    }
    assert_eq!(decimal_text(1500, 3), "1.5");
    assert_eq!(decimal_text(2000, 2), "20");
    assert_eq!(decimal_text(1050, 2), "10.5");
}

fn form(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_forms_run_the_whole_flow_through_the_actions(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let customer = act(
        &c,
        "customer_save",
        &form(&[
            ("name", "Acme Ltd"),
            ("email", "bills@example.invalid"),
            ("address", "1 Test Street"),
            ("country", "gb"),
            ("vat_number", ""),
        ]),
    )
    .await
    .unwrap();
    let est = act(
        &c,
        "estimate_save",
        &form(&[
            ("customer", &customer),
            ("currency", "GBP"),
            ("line1_description", "Work"),
            ("line1_quantity", "2.5"),
            ("line1_unit_price", "10.00"),
            ("line1_vat", "20"),
            ("line2_description", "Parts"),
            ("line2_quantity", "1"),
            ("line2_unit_price", "5.00"),
            ("line2_vat", "0"),
        ]),
    )
    .await
    .unwrap();
    let invoice = act(&c, "estimate_convert", &form(&[("estimate", &est)]))
        .await
        .unwrap();
    let page = invoice_page(&c, &invoice).await.unwrap();
    assert!(page.blocks.iter().any(|b| matches!(
        b,
        Block::Form {
            action: "invoice_issue",
            ..
        }
    )));
    let number = act(
        &c,
        "invoice_issue",
        &form(&[("invoice", &invoice), ("due_on", "2099-01-31")]),
    )
    .await
    .unwrap();
    assert_eq!(number, "INV-000001");
    let paid = act(
        &c,
        "payment_record",
        &form(&[
            ("invoice", &invoice),
            ("paid_on", "2020-01-01"),
            ("amount", "10.00"),
            ("method", "Bank"),
            ("reference", ""),
        ]),
    )
    .await;
    assert!(paid.is_ok(), "{paid:?}");
    let page = invoice_page(&c, &invoice).await.unwrap();
    assert!(page.blocks.iter().any(|b| matches!(
        b,
        Block::Form {
            action: "payment_record",
            ..
        }
    )));
    assert!(page.blocks.iter().any(|b| matches!(
        b,
        Block::Form {
            action: "invoice_credit",
            ..
        }
    )));
    assert_eq!(act(&c, "overdue_mark", &[]).await.unwrap(), "0");
    assert_eq!(act(&c, "recurring_run", &[]).await.unwrap(), "0");
    let screen = estimates(&c).await.unwrap();
    assert!(
        !screen
            .blocks
            .iter()
            .any(|b| matches!(b, Block::Form { .. }))
    );
    assert!(matches!(
        estimate_form(&c, None).await.unwrap().blocks[2],
        Block::Form { .. }
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn forms_refuse_bad_input_unknown_actions_and_missing_grants(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = ctx(&pool, &OWNER_HASH);
    assert_eq!(act(&c, "nope", &[]).await, Err(ActionError::NotFound));
    assert_eq!(
        act(&c, "invoice_issue", &form(&[("invoice", "not-an-id")])).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        act(
            &c,
            "invoice_issue",
            &form(&[("invoice", "x"), ("invoice", "y")])
        )
        .await,
        Err(ActionError::Invalid)
    );
    let denied = ctx(&pool, &OUTSIDER_HASH);
    assert_eq!(
        act(
            &denied,
            "customer_save",
            &form(&[("name", "X"), ("country", "GB")])
        )
        .await,
        Err(ActionError::Denied)
    );
    assert!(matches!(
        invoice_page(&c, "zzz").await,
        Err(ActionError::NotFound)
    ));
}

fn kit() -> backbone_core::brand::Kit {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../brand");
    backbone_core::brand::Kit::load(
        &root,
        "default",
        include_str!("../../../../web/locales/en-GB.ftl"),
    )
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn customers_estimates_and_drafts_can_be_edited_and_issued_ones_cannot(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let customer = new_customer(&pool, &OWNER_HASH, "Acme Ltd")
        .await
        .to_string();
    // Customer: the edit page is prefilled, and saving with the id edits it.
    let page = customer_form(Some(
        customer_detail(&c, customer.parse().unwrap())
            .await
            .unwrap(),
    ));
    let Block::Form { fields, .. } = &page.blocks[1] else {
        panic!()
    };
    assert!(
        fields
            .iter()
            .any(|f| f.name == "name" && f.kind == FieldKind::Text("Acme Ltd".into()))
    );
    act(
        &c,
        "customer_save",
        &form(&[
            ("id", &customer),
            ("name", "Acme Limited"),
            ("country", "GB"),
        ]),
    )
    .await
    .unwrap();
    let name: String = sqlx::query_scalar("SELECT name FROM finance_customer")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(name, "Acme Limited");

    // Estimate with three lines, then edit it down to two.
    let est = act(
        &c,
        "estimate_save",
        &form(&[
            ("customer", &customer),
            ("currency", "EUR"),
            ("valid_until", "2027-02-01"),
            ("note", "Thanks"),
            ("line1_description", "A"),
            ("line1_quantity", "1"),
            ("line1_unit_price", "10"),
            ("line1_vat", "20"),
            ("line3_description", "C"),
            ("line3_quantity", "2"),
            ("line3_unit_price", "5.50"),
            ("line3_vat", "0"),
            ("line5_description", "E"),
            ("line5_quantity", "1"),
            ("line5_unit_price", "1"),
            ("line5_vat", "0"),
        ]),
    )
    .await
    .unwrap();
    let detail = estimate_detail(&c, est.parse().unwrap()).await.unwrap();
    assert_eq!(detail.lines.len(), 3);
    assert_eq!(detail.note, "Thanks");
    let again = act(
        &c,
        "estimate_save",
        &form(&[
            ("id", &est),
            ("customer", &customer),
            ("currency", "EUR"),
            ("line1_description", "A"),
            ("line1_quantity", "1"),
            ("line1_unit_price", "10"),
            ("line1_vat", "20"),
        ]),
    )
    .await
    .unwrap();
    assert_eq!(again, est);
    assert_eq!(
        estimate_detail(&c, est.parse().unwrap())
            .await
            .unwrap()
            .lines
            .len(),
        1
    );
    // A half-filled slot is refused, not guessed.
    let half = act(
        &c,
        "estimate_save",
        &form(&[
            ("customer", &customer),
            ("currency", "EUR"),
            ("line2_description", "Only words"),
        ]),
    )
    .await;
    assert_eq!(half, Err(ActionError::Invalid));

    // Draft invoice: edit works, then issuing freezes it.
    let invoice = act(&c, "estimate_convert", &form(&[("estimate", &est)]))
        .await
        .unwrap();
    assert!(invoice_edit_form(&c, &invoice).await.is_ok());
    act(
        &c,
        "invoice_save",
        &form(&[
            ("invoice", &invoice),
            ("note", "Updated"),
            ("line1_description", "Z"),
            ("line1_quantity", "3"),
            ("line1_unit_price", "2"),
            ("line1_vat", "0"),
        ]),
    )
    .await
    .unwrap();
    assert_eq!(
        invoice_detail(&c, invoice.parse().unwrap())
            .await
            .unwrap()
            .row
            .gross_minor,
        600
    );
    act(
        &c,
        "invoice_issue",
        &form(&[("invoice", &invoice), ("due_on", "2099-01-31")]),
    )
    .await
    .unwrap();
    assert!(matches!(
        invoice_edit_form(&c, &invoice).await,
        Err(ActionError::Conflict)
    ));
    assert_eq!(
        act(
            &c,
            "invoice_save",
            &form(&[
                ("invoice", &invoice),
                ("line1_description", "Q"),
                ("line1_quantity", "1"),
                ("line1_unit_price", "1"),
                ("line1_vat", "0")
            ])
        )
        .await,
        Err(ActionError::Conflict)
    );
    // The page now offers a PDF link, and the download hook returns a real PDF.
    let page = invoice_page(&c, &invoice).await.unwrap();
    assert!(page.blocks.iter().any(|b| matches!(
        b,
        Block::Link {
            label: "finance-download-pdf",
            ..
        }
    )));
    crate::set_kit(kit());
    let got = download(&c, &invoice).await.unwrap();
    assert_eq!(got.content_type, "application/pdf");
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut &got.file, &mut bytes).unwrap();
    assert!(bytes.starts_with(b"%PDF"));
    assert_eq!(bytes.len() as u64, got.size_bytes);
    // A draft has no PDF, another person's invoice is not found, a bad id is refused.
    let draft_c = new_customer(&pool, &OWNER_HASH, "Draft Co").await;
    let draft = draft_invoice(&pool, &OWNER_HASH, draft_c).await.to_string();
    assert!(download(&c, &draft).await.is_err());
    assert!(download(&c, "nope").await.is_err());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn recurring_templates_can_be_created_listed_and_edited_from_forms(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let customer = new_customer(&pool, &OWNER_HASH, "Acme Ltd")
        .await
        .to_string();
    let new = form(&[
        ("customer", &customer),
        ("currency", "GBP"),
        ("frequency", "monthly"),
        ("next_run_on", "2012-01-31"),
        ("ends_on", ""),
        ("due_in_days", "14"),
        ("active", "on"),
        ("line1_description", "Retainer"),
        ("line1_quantity", "1"),
        ("line1_unit_price", "100.00"),
        ("line1_vat", "20"),
    ]);
    let id = act(&c, "recurring_save", &new).await.unwrap();
    let list = recurring(&c).await.unwrap();
    assert_eq!(cells(&list).len(), 1);
    let detail = recurring_detail(&c, id.parse().unwrap()).await.unwrap();
    assert_eq!(
        (detail.due_in_days, detail.lines.len(), detail.active),
        (14, 1, true)
    );

    // Editing: pause it, change the frequency and add a second line.
    let edit = form(&[
        ("id", &id),
        ("customer", &customer),
        ("currency", "GBP"),
        ("frequency", "quarterly"),
        ("next_run_on", "2012-01-31"),
        ("due_in_days", "30"),
        ("line1_description", "Retainer"),
        ("line1_quantity", "1"),
        ("line1_unit_price", "100.00"),
        ("line1_vat", "20"),
        ("line2_description", "Hosting"),
        ("line2_quantity", "1"),
        ("line2_unit_price", "12.50"),
        ("line2_vat", "0"),
    ]);
    act(&c, "recurring_save", &edit).await.unwrap();
    let detail = recurring_detail(&c, id.parse().unwrap()).await.unwrap();
    assert_eq!(detail.frequency, "quarterly");
    assert_eq!((detail.active, detail.lines.len()), (false, 2));
    let page = recurring_form(&c, Some(detail)).await.unwrap();
    assert_eq!(page.title, "finance-recurring-edit");

    // Bad input and half-filled lines are refused.
    let mut bad = new.clone();
    bad.push(("line2_description".into(), "Half".into()));
    assert!(matches!(
        act(&c, "recurring_save", &bad).await,
        Err(ActionError::Invalid)
    ));
    assert!(matches!(
        screen(&c, "recurring/edit/not-an-id").await,
        Err(ActionError::NotFound)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_customer_page_offers_erasure_and_an_erased_one_cannot_be_edited(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let customer = new_customer(&pool, &OWNER_HASH, "Acme Ltd")
        .await
        .to_string();
    let page = screen(&c, &format!("customers/edit/{customer}"))
        .await
        .unwrap();
    assert!(page.blocks.iter().any(|b| matches!(
        b,
        Block::Form {
            action: "customer_erase",
            ..
        }
    )));
    // A wrong confirmation changes nothing; the right one erases.
    assert!(matches!(
        act(
            &c,
            "customer_erase",
            &form(&[("customer", &customer), ("confirm_name", "Nope")])
        )
        .await,
        Err(ActionError::Confirmation)
    ));
    act(
        &c,
        "customer_erase",
        &form(&[("customer", &customer), ("confirm_name", "Acme Ltd")]),
    )
    .await
    .unwrap();
    assert!(matches!(
        screen(&c, &format!("customers/edit/{customer}")).await,
        Err(ActionError::Conflict)
    ));
}

#[test]
fn security_private_download_unlinks_before_writing() {
    use std::os::unix::fs::OpenOptionsExt;
    let path = std::env::temp_dir().join(format!("bb-finance-test-{}", uuid::Uuid::now_v7()));
    let file = std::fs::OpenOptions::new()
        .create_new(true)
        .mode(0o600)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let bytes = b"synthetic private download";
    // Simulate unlink failure while the actual file is still reachable by name.
    let missing = path.with_extension("missing");
    let result = super::write_private(file.try_clone().unwrap(), &missing, bytes);
    let size_after_failure = std::fs::metadata(&path).unwrap().len();
    // The successful path must unlink the name and rewind the open handle for streaming.
    let mut download = super::write_private(file, &path, bytes).unwrap();
    assert!(matches!(result, Err(ActionError::Storage)));
    assert_eq!(size_after_failure, 0);
    assert!(!path.try_exists().unwrap());
    let mut actual = Vec::new();
    std::io::Read::read_to_end(&mut download, &mut actual).unwrap();
    assert_eq!(actual, bytes);
}
