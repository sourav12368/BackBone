use super::*;
use crate::actions::run::{Approve, RunRef};
use crate::testing::*;
use sqlx::PgPool;
use std::io::Read;

fn posted(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

async fn post(
    pool: &PgPool,
    hash: &'static [u8; 32],
    name: &str,
    pairs: &[(&str, &str)],
) -> Result<String, ActionError> {
    act(&ctx(pool, hash), name, &posted(pairs)).await
}

async fn show(pool: &PgPool, hash: &'static [u8; 32], path: &str) -> Result<Screen, ActionError> {
    screen(&ctx(pool, hash), path).await
}

fn tables(screen: &Screen) -> Vec<&Vec<Vec<Cell>>> {
    screen
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Table { rows, .. } => Some(rows),
            _ => None,
        })
        .collect()
}

fn forms<'a>(screen: &'a Screen, wanted: &str) -> Vec<&'a Vec<FormField>> {
    screen
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Form { action, fields, .. } if *action == wanted => Some(fields),
            _ => None,
        })
        .collect()
}

fn has_link(screen: &Screen, wanted: &str) -> bool {
    screen
        .blocks
        .iter()
        .any(|b| matches!(b, Block::Link { to, .. } if to == wanted))
}

fn all_text(screen: &Screen) -> String {
    format!("{screen:?}")
}

/// Rows, events and audit entries that a refused request must leave exactly as they were.
async fn state(pool: &PgPool) -> String {
    let (events, audits) = event_audit_counts(pool).await;
    let rows: (i64, i64, i64, i64, i64, i64, String) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM payroll_pay_item), (SELECT count(*) FROM payroll_salary),
                (SELECT count(*) FROM payroll_run), (SELECT count(*) FROM payroll_run_input),
                (SELECT count(*) FROM payroll_run_line), (SELECT count(*) FROM payroll_export),
                COALESCE((SELECT string_agg(status || revision::text || stale::text || preparers::text
                          || COALESCE(approved_by::text, '') , ',' ORDER BY period)
                          FROM payroll_run), '')",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    format!("{events} {audits} {rows:?}")
}

fn field_names(form: &[FormField]) -> Vec<&'static str> {
    form.iter().map(|f| f.name).collect()
}

fn body(file: &mut std::fs::File) -> Vec<u8> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    bytes
}

#[test]
fn every_label_the_screens_use_is_a_key_in_the_dictionary() {
    let source = include_str!("../screens.rs");
    let dictionary = include_str!("../../../../web/locales/en-GB.ftl");
    let mut used = 0;
    for part in source.split("\"payroll-").skip(1) {
        let key = format!("payroll-{}", part.split('"').next().unwrap());
        assert!(
            dictionary
                .lines()
                .any(|l| l.starts_with(&format!("{key} = "))),
            "{key} is missing from the dictionary"
        );
        used += 1;
    }
    assert!(used > 100);
    // Words on screen carry no vendor or company name.
    for line in dictionary.lines().filter(|l| l.starts_with("payroll-")) {
        assert!(!line.to_lowercase().contains("backbone"), "{line}");
    }
    // The capability labels stay as they were.
    for key in ["view", "setup", "run", "approve"] {
        assert!(dictionary.contains(&format!("cap-payroll-{key} = ")));
    }
}

#[test]
fn salary_text_becomes_whole_minor_units_or_is_refused() {
    assert_eq!(minor_units("2549.99"), Ok(254_999));
    assert_eq!(minor_units(" 2549 "), Ok(254_900));
    assert_eq!(minor_units("12.5"), Ok(1250));
    for bad in [
        "",
        ".5",
        "-1",
        "1.234",
        "1,000",
        "1e3",
        "abc",
        "1.2.3",
        "9999999999999",
    ] {
        assert_eq!(minor_units(bad), Err(ActionError::Invalid), "{bad}");
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_home_page_lists_runs_with_totals_for_viewers_and_only_own_approved_slips_for_staff(
    pool: PgPool,
) {
    fixture(&pool).await;
    let id = month_in(&pool, "review").await;
    let all = show(&pool, &OWNER_HASH, "").await.unwrap();
    for to in ["runs/new", "items", "pay"] {
        assert!(has_link(&all, to), "{to}");
    }
    let rows = tables(&all)[0];
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0][0],
        Cell::Link {
            text: "2027-01".into(),
            to: format!("run/{id}")
        }
    );
    assert_eq!(rows[0][3], Cell::Text("7877.08".into()));
    // Staff see nothing until the run is approved, and then only their own link, no totals.
    let staff = show(&pool, &OUTSIDER_HASH, "").await.unwrap();
    assert!(tables(&staff)[0].is_empty());
    assert!(!has_link(&staff, "runs/new") && !has_link(&staff, "items"));
    let mate = ctx(&pool, &MATE_HASH);
    run::<Approve>(&mate, RunRef { run: id }).await.unwrap();
    let staff = show(&pool, &OUTSIDER_HASH, "").await.unwrap();
    let rows = tables(&staff)[0];
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].len(), 2);
    assert_eq!(
        rows[0][0],
        Cell::Link {
            text: "2027-01".into(),
            to: format!("run/{id}/slip/{OUTSIDER}")
        }
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_home_list_is_paged(pool: PgPool) {
    fixture(&pool).await;
    for n in 1..=25 {
        let period = format!("20{:02}-01", 10 + n);
        post(&pool, &OWNER_HASH, "run_create", &[("period", &period)])
            .await
            .unwrap();
    }
    let first = show(&pool, &OWNER_HASH, "").await.unwrap();
    assert_eq!(tables(&first)[0].len(), 20);
    assert!(has_link(&first, "page/1") && !has_link(&first, "page/0"));
    let second = show(&pool, &OWNER_HASH, "page/1").await.unwrap();
    assert_eq!(tables(&second)[0].len(), 5);
    assert!(has_link(&second, ""));
    assert_eq!(
        show(&pool, &OWNER_HASH, "page/x").await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn pay_items_are_listed_added_and_changed_by_setup_holders_only(pool: PgPool) {
    fixture(&pool).await;
    let empty = show(&pool, &OWNER_HASH, "items").await.unwrap();
    assert!(tables(&empty)[0].is_empty() && has_link(&empty, "items/new"));
    let form = show(&pool, &OWNER_HASH, "items/new").await.unwrap();
    assert_eq!(
        field_names(forms(&form, "pay_item_save")[0]),
        ["name", "label", "kind", "formula", "active"]
    );
    post(
        &pool,
        &OWNER_HASH,
        "pay_item_save",
        &[
            ("name", "base"),
            ("label", "Basic pay"),
            ("kind", "earning"),
            ("formula", "salary"),
            ("active", "on"),
        ],
    )
    .await
    .unwrap();
    let list = show(&pool, &OWNER_HASH, "items").await.unwrap();
    let rows = tables(&list)[0];
    assert_eq!(rows.len(), 1);
    let Cell::Link { to, .. } = rows[0][0].clone() else {
        panic!()
    };
    // Change it: the name is fixed, the label and the in-use box change.
    let edit = show(&pool, &OWNER_HASH, &to).await.unwrap();
    assert_eq!(
        field_names(forms(&edit, "pay_item_save")[0]),
        ["id", "name", "label", "kind", "formula", "active"]
    );
    let id = to.strip_prefix("items/").unwrap();
    post(
        &pool,
        &OWNER_HASH,
        "pay_item_save",
        &[
            ("id", id),
            ("name", "base"),
            ("label", "Basic salary"),
            ("kind", "earning"),
            ("formula", "salary"),
        ],
    )
    .await
    .unwrap();
    let list = show(&pool, &OWNER_HASH, "items").await.unwrap();
    assert_eq!(tables(&list)[0][0][4], Cell::Label("payroll-no"));
    assert!(all_text(&list).contains("Basic salary"));
    // The mate holds view at all scope but not setup: they read the list but get no form.
    let read = show(&pool, &MATE_HASH, "items").await.unwrap();
    assert!(!has_link(&read, "items/new"));
    assert_eq!(
        show(&pool, &MATE_HASH, "items/new").await,
        Err(ActionError::Denied)
    );
    assert_eq!(show(&pool, &MATE_HASH, &to).await, Err(ActionError::Denied));
    // Own-scope staff may not read the list at all.
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, "items").await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        show(&pool, &OWNER_HASH, "items/not-an-id").await,
        Err(ActionError::Invalid)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_pay_item_the_parser_refuses_says_why_in_plain_words_and_writes_nothing(pool: PgPool) {
    fixture(&pool).await;
    let before = state(&pool).await;
    fn item(formula: &str) -> [(&str, &str); 5] {
        [
            ("name", "extra"),
            ("label", "Extra"),
            ("kind", "earning"),
            ("formula", formula),
            ("active", "on"),
        ]
    }

    for (formula, expected) in [
        ("salary $ 2", "to:items/problem/char/8"),
        ("salary +", "to:items/problem/incomplete/0"),
        ("1.2.3", "to:items/problem/number/1"),
        ("sqrt(4)", "to:items/problem/function/0"),
        ("round(1)", "to:items/problem/arguments/0"),
        ("salary + extra", "to:items/problem/order/0"),
    ] {
        let sent = post(&pool, &OWNER_HASH, "pay_item_save", &item(formula)).await;
        assert_eq!(sent.as_deref(), Ok(expected), "{formula}");
        assert_eq!(state(&pool).await, before, "{formula}");
    }
    let long = "1+".repeat(300);
    let sent = post(&pool, &OWNER_HASH, "pay_item_save", &item(&long)).await;
    assert_eq!(sent.as_deref(), Ok("to:items/problem/long/0"));
    // Bad names and labels are explained too.
    for (name, label, expected) in [
        ("Bad Name", "Extra", "to:items/problem/name/0"),
        ("salary", "Extra", "to:items/problem/name/0"),
        ("extra", "", "to:items/problem/label/0"),
    ] {
        let sent = post(
            &pool,
            &OWNER_HASH,
            "pay_item_save",
            &[
                ("name", name),
                ("label", label),
                ("kind", "earning"),
                ("formula", "salary"),
            ],
        )
        .await;
        assert_eq!(sent.as_deref(), Ok(expected));
    }
    assert_eq!(state(&pool).await, before);
    // The explaining pages exist, say where, and are for setup holders only.
    let page = show(&pool, &OWNER_HASH, "items/problem/char/8")
        .await
        .unwrap();
    assert_eq!(page.blocks[0], Block::Text("payroll-problem-char"));
    assert_eq!(
        tables(&page)[0][0][0],
        Cell::Text("8".into()),
        "the position is shown"
    );
    assert_eq!(
        show(&pool, &OWNER_HASH, "items/problem/nope/0").await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        show(&pool, &MATE_HASH, "items/problem/char/8").await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn saving_a_pay_item_is_refused_without_setup_and_leaves_no_trace(pool: PgPool) {
    fixture(&pool).await;
    let before = state(&pool).await;
    for (hash, formula) in [
        (&MATE_HASH, "salary"),
        (&OUTSIDER_HASH, "salary"),
        (&MATE_HASH, "salary $"),
    ] {
        let refused = post(
            &pool,
            hash,
            "pay_item_save",
            &[
                ("name", "base"),
                ("label", "Basic pay"),
                ("kind", "earning"),
                ("formula", formula),
            ],
        )
        .await;
        assert_eq!(refused, Err(ActionError::Denied), "{formula}");
    }
    // Setup at a narrower scope than all is refused too.
    revoke(&pool, OWNER, "payroll.setup").await;
    grant(&pool, OWNER, "payroll.setup", "team").await;
    let refused = post(
        &pool,
        &OWNER_HASH,
        "pay_item_save",
        &[
            ("name", "base"),
            ("label", "Basic pay"),
            ("kind", "earning"),
            ("formula", "salary"),
        ],
    )
    .await;
    assert!(refused.is_err());
    assert_eq!(state(&pool).await, before);
    // A stray field is refused before anything runs.
    let stray = post(
        &pool,
        &OWNER_HASH,
        "pay_item_save",
        &[("name", "base"), ("position", "1")],
    )
    .await;
    assert_eq!(stray, Err(ActionError::Invalid));
    assert_eq!(
        post(&pool, &OWNER_HASH, "nope", &[]).await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn salary_and_bank_details_are_entered_masked_and_never_shown_back(pool: PgPool) {
    fixture(&pool).await;
    let list = show(&pool, &OWNER_HASH, "pay").await.unwrap();
    assert_eq!(tables(&list)[0].len(), 3);
    assert_eq!(tables(&list)[0][0][1], Cell::Label("payroll-no"));
    let page = show(&pool, &OWNER_HASH, &format!("pay/{MATE}"))
        .await
        .unwrap();
    let form = forms(&page, "salary_set")[0];
    assert_eq!(
        field_names(form),
        ["person", "salary", "bank_account", "bank_sort_code"]
    );
    for f in &form[1..] {
        assert_eq!(f.kind, FieldKind::Secret);
    }
    post(
        &pool,
        &OWNER_HASH,
        "salary_set",
        &[
            ("person", &MATE.to_string()),
            ("salary", "2549.99"),
            ("bank_account", "98765432"),
            ("bank_sort_code", "65-43-21"),
        ],
    )
    .await
    .unwrap();
    let page = show(&pool, &OWNER_HASH, &format!("pay/{MATE}"))
        .await
        .unwrap();
    let text = all_text(&page);
    for secret in ["2549.99", "254999", "98765432", "65-43-21"] {
        assert!(!text.contains(secret), "{secret} must not be on the page");
    }
    assert_eq!(tables(&page)[0][0], vec![Cell::Label("payroll-yes"); 3]);
    // The money is stored in whole minor units, and an empty bank box keeps what was saved.
    post(
        &pool,
        &OWNER_HASH,
        "salary_set",
        &[
            ("person", &MATE.to_string()),
            ("salary", "2600"),
            ("bank_account", ""),
            ("bank_sort_code", ""),
        ],
    )
    .await
    .unwrap();
    let shown = run::<crate::actions::salary::Reveal>(
        &ctx(&pool, &OWNER_HASH),
        crate::actions::salary::RevealInput {
            person: MATE,
            field: crate::actions::salary::Field::Salary,
        },
    )
    .await
    .unwrap();
    assert_eq!(shown.value, "260000");
    let page = show(&pool, &OWNER_HASH, &format!("pay/{MATE}"))
        .await
        .unwrap();
    assert_eq!(tables(&page)[0][0], vec![Cell::Label("payroll-yes"); 3]);
    let ciphertext: Vec<u8> = sqlx::query_scalar("SELECT salary_enc FROM payroll_salary")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&ciphertext).contains("260000"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn salary_entry_is_refused_for_the_wrong_person_scope_or_amount_and_writes_nothing(
    pool: PgPool,
) {
    fixture(&pool).await;
    foreign_company(&pool).await;
    let before = state(&pool).await;
    let mate = MATE.to_string();
    let good = [
        ("person", mate.as_str()),
        ("salary", "1000"),
        ("bank_account", "1"),
    ];
    for hash in [&MATE_HASH, &OUTSIDER_HASH] {
        assert_eq!(
            post(&pool, hash, "salary_set", &good).await,
            Err(ActionError::Denied)
        );
        assert_eq!(show(&pool, hash, "pay").await, Err(ActionError::Denied));
        assert_eq!(
            show(&pool, hash, &format!("pay/{MATE}")).await,
            Err(ActionError::Denied)
        );
    }
    let foreign = FOREIGN.to_string();
    assert_eq!(
        post(
            &pool,
            &OWNER_HASH,
            "salary_set",
            &[("person", foreign.as_str()), ("salary", "1000")]
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        show(&pool, &OWNER_HASH, &format!("pay/{FOREIGN}")).await,
        Err(ActionError::NotFound)
    );
    for amount in ["", "-5", "1.234", "0", "abc"] {
        assert_eq!(
            post(
                &pool,
                &OWNER_HASH,
                "salary_set",
                &[("person", mate.as_str()), ("salary", amount)]
            )
            .await,
            Err(ActionError::Invalid),
            "{amount}"
        );
    }
    assert_eq!(state(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_run_is_started_for_a_month_once_and_only_by_a_preparer(pool: PgPool) {
    fixture(&pool).await;
    let form = show(&pool, &OWNER_HASH, "runs/new").await.unwrap();
    let fields = forms(&form, "run_create")[0];
    let FieldKind::Text(month) = &fields[0].kind else {
        panic!()
    };
    assert_eq!(month.len(), 7);
    let sent = post(&pool, &OWNER_HASH, "run_create", &[("period", "2027-01")])
        .await
        .unwrap();
    let id = sent.strip_prefix("to:run/").unwrap();
    assert!(show(&pool, &OWNER_HASH, &format!("run/{id}")).await.is_ok());
    let before = state(&pool).await;
    assert_eq!(
        post(&pool, &OWNER_HASH, "run_create", &[("period", "2027-01")]).await,
        Err(ActionError::Conflict)
    );
    for bad in ["2027-13", "January", "", "2027-1"] {
        assert_eq!(
            post(&pool, &OWNER_HASH, "run_create", &[("period", bad)]).await,
            Err(ActionError::Invalid),
            "{bad}"
        );
    }
    for hash in [&MATE_HASH, &OUTSIDER_HASH] {
        assert_eq!(
            post(&pool, hash, "run_create", &[("period", "2027-02")]).await,
            Err(ActionError::Denied)
        );
        assert_eq!(
            show(&pool, hash, "runs/new").await,
            Err(ActionError::Denied)
        );
    }
    assert_eq!(state(&pool).await, before);
}

fn button_actions(screen: &Screen) -> Vec<&'static str> {
    screen
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Form { action, fields, .. }
                if fields.len() == 1 && field_names(fields) == ["run"] =>
            {
                Some(*action)
            }
            _ => None,
        })
        .collect()
}

fn run_field(id: Uuid) -> String {
    id.to_string()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_run_page_offers_only_the_next_steps_for_its_state_and_the_callers_rights(
    pool: PgPool,
) {
    fixture(&pool).await;
    pay_setup(&pool).await;
    let id = draft_run(&pool).await;
    let path = format!("run/{id}");
    // A fresh draft: calculate only. The preparer sees no approve buttons whatever the state.
    let page = show(&pool, &OWNER_HASH, &path).await.unwrap();
    assert_eq!(button_actions(&page), ["run_calculate"]);
    assert_eq!(forms(&page, "run_input_set").len(), 1);
    assert_eq!(tables(&page)[1][0][0], Cell::Text("0".into()));
    // The approver holds no run right, so a draft shows them nothing to press.
    let page = show(&pool, &MATE_HASH, &path).await.unwrap();
    assert!(button_actions(&page).is_empty() && forms(&page, "run_input_set").is_empty());

    post(
        &pool,
        &OWNER_HASH,
        "run_calculate",
        &[("run", &run_field(id))],
    )
    .await
    .unwrap();
    let page = show(&pool, &OWNER_HASH, &path).await.unwrap();
    assert_eq!(button_actions(&page), ["run_calculate", "run_submit"]);
    assert_eq!(tables(&page)[1][0][0], Cell::Text("3".into()));
    assert_eq!(tables(&page)[1][0][1], Cell::Text("7877.08".into()));
    // Changing an input makes the calculation stale, so submitting is no longer offered.
    post(
        &pool,
        &OWNER_HASH,
        "run_input_set",
        &[
            ("run", &run_field(id)),
            ("person", &OWNER.to_string()),
            ("name", "sales"),
            ("value", "1"),
        ],
    )
    .await
    .unwrap();
    let page = show(&pool, &OWNER_HASH, &path).await.unwrap();
    assert_eq!(button_actions(&page), ["run_calculate"]);
    assert_eq!(tables(&page)[0][0][4], Cell::Label("payroll-no"));

    post(
        &pool,
        &OWNER_HASH,
        "run_calculate",
        &[("run", &run_field(id))],
    )
    .await
    .unwrap();
    post(&pool, &OWNER_HASH, "run_submit", &[("run", &run_field(id))])
        .await
        .unwrap();
    let page = show(&pool, &MATE_HASH, &path).await.unwrap();
    assert_eq!(tables(&page)[0][0][0], Cell::Label("payroll-status-review"));
    assert_eq!(button_actions(&page), ["run_approve", "run_reopen"]);
    assert!(button_actions(&show(&pool, &OWNER_HASH, &path).await.unwrap()).is_empty());
    // A preparer who also holds the approval right is not offered "Approve" for their own run,
    // only the way back to draft, and is told why.
    crate::testing::grant(&pool, OWNER, "payroll.approve", "all").await;
    let page = show(&pool, &OWNER_HASH, &path).await.unwrap();
    assert_eq!(button_actions(&page), ["run_reopen"]);
    assert!(
        page.blocks
            .contains(&Block::Text("payroll-step-review-own"))
    );
    crate::testing::revoke(&pool, OWNER, "payroll.approve").await;
    post(&pool, &MATE_HASH, "run_approve", &[("run", &run_field(id))])
        .await
        .unwrap();
    let page = show(&pool, &MATE_HASH, &path).await.unwrap();
    assert_eq!(button_actions(&page), ["run_lock"]);
    assert_eq!(tables(&page)[0][0][2], Cell::Text("Mia Mate".into()));
    post(&pool, &MATE_HASH, "run_lock", &[("run", &run_field(id))])
        .await
        .unwrap();
    let page = show(&pool, &OWNER_HASH, &path).await.unwrap();
    assert!(button_actions(&page).is_empty());
    assert!(has_link(&page, &format!("download/csv_{id}")));
    assert_eq!(tables(&page)[0][0][3], Cell::Text("Mia Mate".into()));
    assert_eq!(tables(&page)[0][0][1], Cell::Text("Owen Owner".into()));
    // The people lines link to payslips.
    let lines = tables(&page)[2];
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0][3], Cell::Text("2246.36".into()));
    // Staff at own scope cannot open the run page at all.
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, &path).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        show(&pool, &OWNER_HASH, &format!("run/{}", Uuid::now_v7())).await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_run_action_the_state_or_the_caller_does_not_allow_is_refused_and_writes_nothing(
    pool: PgPool,
) {
    fixture(&pool).await;
    foreign_company(&pool).await;
    let id = month_in(&pool, "draft").await;
    let r = run_field(id);
    let go = |hash: &'static [u8; 32], name: &'static str, run: String| {
        let pool = pool.clone();
        async move { post(&pool, hash, name, &[("run", &run)]).await }
    };
    // Draft: approve, lock and send-back are the wrong state or the wrong person.
    let before = state(&pool).await;
    assert_eq!(
        go(&MATE_HASH, "run_approve", r.clone()).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        go(&MATE_HASH, "run_lock", r.clone()).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        go(&MATE_HASH, "run_reopen", r.clone()).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        go(&OWNER_HASH, "run_approve", r.clone()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        go(&MATE_HASH, "run_calculate", r.clone()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        go(&OUTSIDER_HASH, "run_calculate", r.clone()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        go(&OWNER_HASH, "run_lock", r.clone()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(state(&pool).await, before);

    // A draft that was calculated but then edited cannot be submitted.
    post(
        &pool,
        &OWNER_HASH,
        "run_input_set",
        &[
            ("run", &r),
            ("person", &OWNER.to_string()),
            ("name", "sales"),
            ("value", "5"),
        ],
    )
    .await
    .unwrap();
    let before = state(&pool).await;
    assert_eq!(
        go(&OWNER_HASH, "run_submit", r.clone()).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(state(&pool).await, before);

    go(&OWNER_HASH, "run_calculate", r.clone()).await.unwrap();
    go(&OWNER_HASH, "run_submit", r.clone()).await.unwrap();
    // In review: no calculating, no inputs, and the preparer cannot approve their own run.
    let before = state(&pool).await;
    assert_eq!(
        go(&OWNER_HASH, "run_calculate", r.clone()).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        post(
            &pool,
            &OWNER_HASH,
            "run_input_set",
            &[
                ("run", &r),
                ("person", &OWNER.to_string()),
                ("name", "sales"),
                ("value", "9")
            ],
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        go(&OWNER_HASH, "run_approve", r.clone()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        go(&MATE_HASH, "run_lock", r.clone()).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        go(&OUTSIDER_HASH, "run_approve", r.clone()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(state(&pool).await, before);

    // Send back, then approve and lock; after that nothing moves any more.
    go(&MATE_HASH, "run_reopen", r.clone()).await.unwrap();
    go(&OWNER_HASH, "run_submit", r.clone()).await.unwrap();
    go(&MATE_HASH, "run_approve", r.clone()).await.unwrap();
    go(&MATE_HASH, "run_lock", r.clone()).await.unwrap();
    let before = state(&pool).await;
    for (hash, name) in [
        (&MATE_HASH, "run_approve"),
        (&MATE_HASH, "run_reopen"),
        (&MATE_HASH, "run_lock"),
        (&OWNER_HASH, "run_calculate"),
        (&OWNER_HASH, "run_submit"),
    ] {
        assert_eq!(
            go(hash, name, r.clone()).await,
            Err(ActionError::Conflict),
            "{name}"
        );
    }
    assert_eq!(state(&pool).await, before);

    // A run of another company is not found, whoever asks.
    sqlx::query(
        "INSERT INTO payroll_run (id, created_by, company_id, period, preparers)
         VALUES ('00000000-0000-0000-0000-0000000000f1', '00000000-0000-0000-0000-000000000021',
                 '00000000-0000-0000-0000-0000000000a2', '2027-01', ARRAY['00000000-0000-0000-0000-000000000021']::uuid[])",
    )
    .execute(&pool)
    .await
    .unwrap();
    let foreign = "00000000-0000-0000-0000-0000000000f1";
    let before = state(&pool).await;
    for name in ["run_calculate", "run_submit"] {
        assert_eq!(
            go(&OWNER_HASH, name, foreign.to_owned()).await,
            Err(ActionError::NotFound),
            "{name}"
        );
    }
    for name in ["run_approve", "run_reopen", "run_lock"] {
        assert_eq!(
            go(&MATE_HASH, name, foreign.to_owned()).await,
            Err(ActionError::NotFound),
            "{name}"
        );
    }
    assert_eq!(
        show(&pool, &OWNER_HASH, &format!("run/{foreign}")).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(state(&pool).await, before);
    // Malformed or stray fields never reach the action.
    assert_eq!(
        go(&OWNER_HASH, "run_submit", "nope".into()).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        post(
            &pool,
            &OWNER_HASH,
            "run_submit",
            &[("run", &r), ("status", "locked")]
        )
        .await,
        Err(ActionError::Invalid)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_calculation_that_cannot_be_worked_out_explains_itself_and_writes_nothing(pool: PgPool) {
    fixture(&pool).await;
    pay_setup(&pool).await;
    let boss = ctx(&pool, &OWNER_HASH);
    let id = run::<crate::actions::run::Create>(
        &boss,
        crate::actions::run::CreateInput {
            period: "2027-01".into(),
        },
    )
    .await
    .unwrap();
    // No inputs were given, so the overtime formula has nothing to read.
    let before = state(&pool).await;
    let sent = post(
        &pool,
        &OWNER_HASH,
        "run_calculate",
        &[("run", &run_field(id))],
    )
    .await;
    assert_eq!(sent, Ok(format!("to:run/{id}/problem")));
    assert_eq!(state(&pool).await, before);
    let page = show(&pool, &OWNER_HASH, &format!("run/{id}/problem"))
        .await
        .unwrap();
    assert_eq!(page.blocks[0], Block::Text("payroll-calc-problem"));
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, &format!("run/{id}/problem")).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn run_inputs_are_whole_numbers_for_paid_people_in_a_draft(pool: PgPool) {
    fixture(&pool).await;
    pay_setup(&pool).await;
    let id = draft_run(&pool).await;
    let page = show(&pool, &OWNER_HASH, &format!("run/{id}"))
        .await
        .unwrap();
    let form = forms(&page, "run_input_set")[0];
    let FieldKind::Choice { options, .. } = &form[1].kind else {
        panic!()
    };
    assert_eq!(options.len(), 3);
    assert_eq!(tables(&page)[3].len(), 6);
    let before = state(&pool).await;
    let r = run_field(id);
    let mate = MATE.to_string();
    for (person, name, value, expected) in [
        (mate.as_str(), "overtime_hours", "1.5", ActionError::Invalid),
        (mate.as_str(), "Bad Name", "1", ActionError::Invalid),
        (mate.as_str(), "salary", "1", ActionError::Invalid),
        (mate.as_str(), "base", "1", ActionError::Invalid),
        (
            "00000000-0000-0000-0000-000000000014",
            "sales",
            "1",
            ActionError::NotFound,
        ),
    ] {
        assert_eq!(
            post(
                &pool,
                &OWNER_HASH,
                "run_input_set",
                &[
                    ("run", &r),
                    ("person", person),
                    ("name", name),
                    ("value", value)
                ]
            )
            .await,
            Err(expected),
            "{name} {value}"
        );
    }
    assert_eq!(
        post(
            &pool,
            &MATE_HASH,
            "run_input_set",
            &[
                ("run", &r),
                ("person", &mate),
                ("name", "sales"),
                ("value", "1")
            ]
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(state(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_payslip_shows_its_workings_and_staff_see_only_their_own_once_approved(pool: PgPool) {
    fixture(&pool).await;
    let id = month_in(&pool, "review").await;
    let path = |person: Uuid| format!("run/{id}/slip/{person}");
    // Viewers see everyone's slip with the workings.
    let slip = show(&pool, &OWNER_HASH, &path(MATE)).await.unwrap();
    let summary = &tables(&slip)[0][0];
    assert_eq!(summary[0], Cell::Text("GBP".into()));
    assert_eq!(summary[1], Cell::Text("2549.99".into()));
    assert_eq!(summary[4], Cell::Text("2246.36".into()));
    let steps = tables(&slip)[1];
    assert_eq!(steps.len(), 5);
    assert_eq!(steps[0][0], Cell::Text("Basic pay".into()));
    assert_eq!(
        steps[1][2],
        Cell::Text("round(salary / 160 * overtime_hours * 1.5, 0)".into())
    );
    assert!(has_link(&slip, &format!("download/slip_{id}_{MATE}")));
    assert!(has_link(&slip, &format!("run/{id}")));
    // Staff see nothing before approval, and never another person's slip.
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, &path(OUTSIDER)).await,
        Err(ActionError::NotFound)
    );
    post(&pool, &MATE_HASH, "run_approve", &[("run", &run_field(id))])
        .await
        .unwrap();
    let own = show(&pool, &OUTSIDER_HASH, &path(OUTSIDER)).await.unwrap();
    assert_eq!(tables(&own)[0][0][4], Cell::Text("1607.42".into()));
    assert!(has_link(&own, "") && !has_link(&own, &format!("run/{id}")));
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, &path(MATE)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, &path(OWNER)).await,
        Err(ActionError::NotFound)
    );
    // Someone with no payroll right at all gets nothing.
    revoke(&pool, OUTSIDER, "payroll.view").await;
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, &path(OUTSIDER)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        show(&pool, &OWNER_HASH, &path(LEFT)).await,
        Err(ActionError::NotFound)
    );
}

fn open(
    pool: &PgPool,
    hash: &'static [u8; 32],
    id: String,
) -> impl Future<Output = Result<DownloadFile, ActionError>> {
    let pool = pool.clone();
    async move { download(&ctx(&pool, hash), &id).await }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_payslip_pdf_and_the_provider_csv_download_under_the_same_rules_as_the_pages(
    pool: PgPool,
) {
    fixture(&pool).await;
    let id = month_in(&pool, "review").await;
    let slip = |person: Uuid| format!("slip_{id}_{person}");
    let mut pdf = open(&pool, &OWNER_HASH, slip(MATE)).await.unwrap();
    assert_eq!(
        (pdf.content_type, pdf.name.as_str()),
        ("application/pdf", "payslip-2027-01.pdf")
    );
    let bytes = body(&mut pdf.file);
    assert!(bytes.starts_with(b"%PDF-") && bytes.len() as u64 == pdf.size_bytes);
    // Not approved yet: staff cannot fetch their own.
    assert!(open(&pool, &OUTSIDER_HASH, slip(OUTSIDER)).await.is_err());
    post(&pool, &MATE_HASH, "run_approve", &[("run", &run_field(id))])
        .await
        .unwrap();
    assert!(open(&pool, &OUTSIDER_HASH, slip(OUTSIDER)).await.is_ok());
    assert!(open(&pool, &OUTSIDER_HASH, slip(MATE)).await.is_err());
    assert!(open(&pool, &MATE_HASH, slip(MATE)).await.is_ok());

    // The CSV needs a locked run and the right to run payroll, and records every export.
    let before = state(&pool).await;
    assert!(matches!(
        open(&pool, &OWNER_HASH, format!("csv_{id}")).await,
        Err(ActionError::Conflict)
    ));
    assert_eq!(state(&pool).await, before);
    post(&pool, &MATE_HASH, "run_lock", &[("run", &run_field(id))])
        .await
        .unwrap();
    let before = state(&pool).await;
    for hash in [&MATE_HASH, &OUTSIDER_HASH] {
        assert!(matches!(
            open(&pool, hash, format!("csv_{id}")).await,
            Err(ActionError::Denied)
        ));
    }
    assert_eq!(state(&pool).await, before);
    let mut csv = open(&pool, &OWNER_HASH, format!("csv_{id}")).await.unwrap();
    assert_eq!(
        (csv.content_type, csv.name.as_str()),
        ("text/csv", "payroll-2027-01.csv")
    );
    let text = String::from_utf8(body(&mut csv.file)).unwrap();
    assert!(text.starts_with("\"employee_reference\",\"employee_name\""));
    assert!(text.contains("2717.33") && text.lines().count() == 4);
    let exports: i64 = sqlx::query_scalar("SELECT count(*) FROM payroll_export")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(exports, 1);
    // Nothing is left behind in the temporary folder by name.
    let left = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .is_ok_and(|e| e.file_name().to_string_lossy().starts_with("bb-payroll-"))
        })
        .count();
    assert_eq!(left, 0);
    // Anything else is not a download.
    for bad in [
        "",
        "slip",
        "slip_x",
        "slip_x_y",
        "csv_nope",
        "zip_1",
        &format!("slip_{id}"),
    ] {
        assert!(
            open(&pool, &OWNER_HASH, bad.to_owned()).await.is_err(),
            "{bad}"
        );
    }
    let upload = (FILE_HOOKS.upload)(
        &ctx(&pool, &OWNER_HASH),
        &[],
        backbone_core::screens::PendingUpload {
            name: "x.png".into(),
            staging_key: backbone_core::upload::StagingKey::generate(),
            size_bytes: 1,
        },
    )
    .await;
    assert_eq!(upload, Err(ActionError::Denied));
}

#[test]
fn security_private_download_unlinks_before_writing() {
    use std::os::unix::fs::OpenOptionsExt;
    let path = std::env::temp_dir().join(format!("bb-payroll-test-{}", uuid::Uuid::now_v7()));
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
