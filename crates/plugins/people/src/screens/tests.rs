use super::*;
use crate::testing::*;
use backbone_core::upload::StagingKey;
use sqlx::PgPool;

async fn setup(pool: &PgPool, scope: &str) {
    fixture(pool, scope).await;
    for person in [OWNER, MATE, OUTSIDER] {
        employee(pool, person).await;
    }
}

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

fn files(screen: &Screen) -> Vec<FileRow> {
    screen
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Files { items, .. } => Some(items.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

async fn year(pool: &PgPool) -> i32 {
    sqlx::query_scalar("SELECT extract(year FROM now())::int")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn set_identity(pool: &PgPool) {
    use crate::actions::employee::{IdentityInput, IdentitySet};
    backbone_core::actions::run::<IdentitySet>(
        &ctx(pool, &OWNER_HASH),
        IdentityInput {
            person: MATE,
            id_number: Some("AB123456C".into()),
            national_insurance: None,
        },
    )
    .await
    .unwrap();
}

#[test]
fn every_label_the_screens_use_is_a_key_in_the_dictionary() {
    let source = include_str!("../screens.rs");
    let dictionary = include_str!("../../../../web/locales/en-GB.ftl");
    let mut used = 0;
    for part in source.split("\"people-").skip(1) {
        let key = format!("people-{}", part.split('"').next().unwrap());
        assert!(
            dictionary
                .lines()
                .any(|l| l.starts_with(&format!("{key} = "))),
            "{key} is missing from the dictionary"
        );
        used += 1;
    }
    assert!(used > 50);
    // Words on screen carry no vendor or company name.
    for line in dictionary.lines().filter(|l| l.starts_with("people-")) {
        assert!(!line.to_lowercase().contains("backbone"), "{line}");
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_home_page_offers_only_what_the_caller_holds(pool: PgPool) {
    setup(&pool, "all").await;
    let all = show(&pool, &OWNER_HASH, "").await.unwrap();
    for to in [
        "staff",
        "attendance",
        "leave",
        "leave/approvals",
        "leave/settings",
    ] {
        assert!(has_link(&all, to), "{to}");
    }
    let none = show(&pool, &OUTSIDER_HASH, "").await.unwrap();
    assert_eq!(none.blocks, vec![Block::Text("people-home-intro")]);
    grant(&pool, OUTSIDER, "people.leave", "own").await;
    let some = show(&pool, &OUTSIDER_HASH, "").await.unwrap();
    assert!(has_link(&some, "leave") && !has_link(&some, "staff"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn staff_pages_mask_numbers_and_reveal_is_for_holders_and_audited(pool: PgPool) {
    setup(&pool, "all").await;
    set_identity(&pool).await;
    let list = show(&pool, &OWNER_HASH, "staff").await.unwrap();
    let names: Vec<_> = tables(&list)[0]
        .iter()
        .map(|r| r[0].clone())
        .map(|c| match c {
            Cell::Link { text, to } => (text, to),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        names,
        [
            ("Mate".to_owned(), format!("staff/{MATE}")),
            ("Outsider".to_owned(), format!("staff/{OUTSIDER}")),
            ("Owner".to_owned(), format!("staff/{OWNER}")),
        ]
    );
    assert!(has_link(&list, "staff/new"));

    // A holder sees the masked number and the control; the full number is nowhere on the page.
    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}"))
        .await
        .unwrap();
    assert!(format!("{page:?}").contains("*******6C"));
    assert!(!format!("{page:?}").contains("AB123456C"));
    assert!(has_link(&page, &format!("staff/{MATE}/reveal/id_number")));
    assert!(!has_link(
        &page,
        &format!("staff/{MATE}/reveal/national_insurance")
    ));

    // Revealing records one event and one audit entry, and shows the number.
    let before = event_audit_counts(&pool).await;
    let shown = show(
        &pool,
        &OWNER_HASH,
        &format!("staff/{MATE}/reveal/id_number"),
    )
    .await
    .unwrap();
    assert!(shown.blocks.contains(&Block::Section(text("AB123456C"))));
    let after = event_audit_counts(&pool).await;
    assert_eq!((after.0 - before.0, after.1 - before.1), (1, 1));

    // Without people.identity there is no number, no control and no reveal.
    revoke(&pool, OWNER, "people.identity").await;
    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}"))
        .await
        .unwrap();
    assert!(!format!("{page:?}").contains("*6C"));
    assert!(!has_link(&page, &format!("staff/{MATE}/reveal/id_number")));
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        show(
            &pool,
            &OWNER_HASH,
            &format!("staff/{MATE}/reveal/id_number")
        )
        .await,
        Err(ActionError::Denied)
    );
    // Identity held for the team only: someone outside it is refused, and nothing is written.
    grant(&pool, OWNER, "people.identity", "team").await;
    assert_eq!(
        show(
            &pool,
            &OWNER_HASH,
            &format!("staff/{OUTSIDER}/reveal/id_number")
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        show(&pool, &OWNER_HASH, &format!("staff/{MATE}/reveal/other")).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        show(&pool, &OWNER_HASH, "staff/not-an-id/reveal/id_number").await,
        Err(ActionError::Invalid)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn staff_pages_respect_scope_and_company(pool: PgPool) {
    setup(&pool, "all").await;
    foreign_company(&pool).await;
    revoke(&pool, OWNER, "people.view").await;
    grant(&pool, OWNER, "people.view", "team").await;
    let list = show(&pool, &OWNER_HASH, "staff").await.unwrap();
    assert_eq!(tables(&list)[0].len(), 2);
    assert_eq!(
        show(&pool, &OWNER_HASH, &format!("staff/{OUTSIDER}")).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        show(&pool, &OWNER_HASH, &format!("staff/{FOREIGN}")).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, "staff").await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        show(&pool, &OWNER_HASH, "nowhere").await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn profile_forms_create_change_and_end_a_profile_through_the_action(pool: PgPool) {
    fixture(&pool, "all").await;
    let form = show(&pool, &OWNER_HASH, "staff/new").await.unwrap();
    let fields = forms(&form, "employee_save")[0];
    let FieldKind::Choice { options, .. } = &fields[0].kind else {
        panic!("a person choice comes first");
    };
    assert_eq!(options.len(), 3);
    let fill = |person: &str| {
        vec![
            ("person", person.to_owned()),
            ("job_title", "Clerk".to_owned()),
            ("manager", String::new()),
            ("country", "gb".to_owned()),
            ("start_date", "2026-02-02".to_owned()),
        ]
    };
    let send = |fields: Vec<(&'static str, String)>| {
        let pool = pool.clone();
        async move {
            let owned: Vec<(String, String)> =
                fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
            act(&ctx(&pool, &OWNER_HASH), "employee_save", &owned).await
        }
    };
    send(fill(&MATE.to_string())).await.unwrap();
    let country: String = sqlx::query_scalar("SELECT country::text FROM people_employee")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(country, "GB");
    let form = show(&pool, &OWNER_HASH, "staff/new").await.unwrap();
    let FieldKind::Choice { options, .. } = &forms(&form, "employee_save")[0][0].kind else {
        panic!();
    };
    assert_eq!(
        options.len(),
        2,
        "someone with a profile is not offered again"
    );
    let edit = show(&pool, &OWNER_HASH, &format!("staff/{MATE}/edit"))
        .await
        .unwrap();
    assert_eq!(
        forms(&edit, "employee_save")[0][1].kind,
        FieldKind::Text("Clerk".into())
    );

    // Refusals leave nothing behind.
    let before = event_audit_counts(&pool).await;
    let mut extra = fill(&OWNER.to_string());
    extra.push(("extra", "x".into()));
    assert_eq!(send(extra).await, Err(ActionError::Invalid));
    let mut twice = fill(&OWNER.to_string());
    twice.push(("person", MATE.to_string()));
    assert_eq!(send(twice).await, Err(ActionError::Invalid));
    let mut bad_day = fill(&OWNER.to_string());
    bad_day[4].1 = "2026-02-30".into();
    assert_eq!(send(bad_day).await, Err(ActionError::Invalid));
    let mut bad_id = fill("nobody");
    bad_id[1].1 = "Clerk".into();
    assert_eq!(send(bad_id).await, Err(ActionError::Invalid));
    assert_eq!(
        post(&pool, &OUTSIDER_HASH, "employee_save", &[]).await,
        Err(ActionError::Invalid)
    );
    let outsider: Vec<(String, String)> = fill(&OWNER.to_string())
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    assert_eq!(
        act(&ctx(&pool, &OUTSIDER_HASH), "employee_save", &outsider).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        post(&pool, &OWNER_HASH, "nothing_like_it", &[]).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(event_audit_counts(&pool).await, before);

    // Ending a profile removes the end form from the page.
    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}"))
        .await
        .unwrap();
    assert_eq!(forms(&page, "employee_end").len(), 1);
    post(
        &pool,
        &OWNER_HASH,
        "employee_end",
        &[("person", &MATE.to_string()), ("end_date", "2026-12-01")],
    )
    .await
    .unwrap();
    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}"))
        .await
        .unwrap();
    assert!(forms(&page, "employee_end").is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn identity_form_is_for_holders_and_stores_a_sealed_number(pool: PgPool) {
    setup(&pool, "all").await;
    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}/edit"))
        .await
        .unwrap();
    assert_eq!(forms(&page, "identity_set").len(), 1);
    post(
        &pool,
        &OWNER_HASH,
        "identity_set",
        &[
            ("person", &MATE.to_string()),
            ("id_number", "ZZ998877Y"),
            ("national_insurance", ""),
        ],
    )
    .await
    .unwrap();
    let raw: Vec<u8> =
        sqlx::query_scalar("SELECT id_number_enc FROM people_employee WHERE person_id=$1")
            .bind(MATE)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("ZZ998877Y"));
    revoke(&pool, OWNER, "people.identity").await;
    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}/edit"))
        .await
        .unwrap();
    assert!(forms(&page, "identity_set").is_empty());
    assert_eq!(
        post(
            &pool,
            &OWNER_HASH,
            "identity_set",
            &[("person", &MATE.to_string()), ("id_number", "X1234567")]
        )
        .await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn attendance_buttons_follow_the_state_and_lists_are_scoped(pool: PgPool) {
    setup(&pool, "all").await;
    let page = show(&pool, &MATE_HASH, "attendance").await.unwrap();
    assert_eq!(forms(&page, "check_in").len(), 1);
    assert!(forms(&page, "check_out").is_empty());
    post(&pool, &MATE_HASH, "check_in", &[]).await.unwrap();
    let page = show(&pool, &MATE_HASH, "attendance").await.unwrap();
    assert_eq!(forms(&page, "check_out").len(), 1);
    assert_eq!(tables(&page)[0].len(), 1);
    assert_eq!(tables(&page)[0][0][2], Cell::Label("people-still-in"));
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        post(&pool, &MATE_HASH, "check_in", &[]).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        post(&pool, &MATE_HASH, "check_in", &[("x", "1")]).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
    post(&pool, &MATE_HASH, "check_out", &[]).await.unwrap();
    let page = show(&pool, &MATE_HASH, "attendance").await.unwrap();
    assert!(matches!(tables(&page)[0][0][2], Cell::Text(_)));
    assert_eq!(forms(&page, "check_in").len(), 1);

    // A manager sees another person's list; without people.view over them it is NotFound.
    let theirs = show(&pool, &OWNER_HASH, &format!("staff/{MATE}/attendance"))
        .await
        .unwrap();
    assert_eq!(tables(&theirs)[0].len(), 1);
    assert!(forms(&theirs, "check_in").is_empty());
    revoke(&pool, OWNER, "people.view").await;
    grant(&pool, OWNER, "people.view", "own").await;
    assert_eq!(
        show(&pool, &OWNER_HASH, &format!("staff/{MATE}/attendance")).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, "attendance").await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        show(&pool, &MATE_HASH, "attendance/x").await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn attendance_and_leave_lists_are_paged(pool: PgPool) {
    setup(&pool, "all").await;
    sqlx::query(
        "INSERT INTO people_attendance (id,created_by,company_id,person_id,work_date,checked_in_at,checked_out_at)
         SELECT gen_random_uuid(),$1,$2,$1,(date '2026-01-01'+n),
                timestamptz '2026-01-01 08:00+00'+n*interval '1 day',
                timestamptz '2026-01-01 16:00+00'+n*interval '1 day'
         FROM generate_series(0,24) n",
    )
    .bind(MATE)
    .bind(COMPANY)
    .execute(&pool)
    .await
    .unwrap();
    let c = ctx(&pool, &MATE_HASH);
    let first = crate::queries::recent_attendance(&c, MATE, 0)
        .await
        .unwrap();
    assert_eq!((first.rows.len(), first.more), (20, true));
    assert_eq!(first.rows[0].work_date, "2026-01-25", "newest first");
    let second = crate::queries::recent_attendance(&c, MATE, 1)
        .await
        .unwrap();
    assert_eq!((second.rows.len(), second.more), (5, false));
    assert_eq!(
        crate::queries::recent_attendance(&c, MATE, -1).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        crate::queries::recent_attendance(&c, MATE, 10_001).await,
        Err(ActionError::Invalid)
    );
    let page = show(&pool, &MATE_HASH, "attendance").await.unwrap();
    assert!(has_link(&page, "attendance/1"));
    let page = show(&pool, &MATE_HASH, "attendance/1").await.unwrap();
    assert!(has_link(&page, "attendance") && !has_link(&page, "attendance/2"));

    // Leave requests page the same way, for the person and for the approver.
    let kind = leave_type(&pool, "Annual").await;
    let y = year(&pool).await;
    balance(&pool, MATE, kind, y, 366).await;
    sqlx::query(
        "INSERT INTO people_leave_request (id,created_by,company_id,person_id,leave_type_id,starts_on,ends_on,days)
         SELECT gen_random_uuid(),$1,$2,$1,$3,make_date($4,1,1)+n,make_date($4,1,1)+n,1
         FROM generate_series(0,24) n",
    )
    .bind(MATE)
    .bind(COMPANY)
    .bind(kind)
    .bind(y)
    .execute(&pool)
    .await
    .unwrap();
    let mine = crate::queries::my_requests(&c, 0).await.unwrap();
    assert_eq!((mine.rows.len(), mine.more), (20, true));
    assert_eq!(
        crate::queries::my_requests(&c, 1).await.unwrap().rows.len(),
        5
    );
    let o = ctx(&pool, &OWNER_HASH);
    let theirs = crate::queries::pending_decisions(&o, 0).await.unwrap();
    assert_eq!((theirs.rows.len(), theirs.more), (20, true));
    assert_eq!(
        crate::queries::pending_decisions(&o, 1)
            .await
            .unwrap()
            .rows
            .len(),
        5
    );
    // The first page asks for forms for each row, and a link on to the next.
    let page = show(&pool, &OWNER_HASH, "leave/approvals").await.unwrap();
    assert_eq!(forms(&page, "leave_decide").len(), 40);
    assert!(has_link(&page, "leave/approvals/1"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn attendance_of_another_company_is_not_found(pool: PgPool) {
    setup(&pool, "all").await;
    foreign_company(&pool).await;
    let o = ctx(&pool, &OWNER_HASH);
    assert_eq!(
        crate::queries::recent_attendance(&o, FOREIGN, 0).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        crate::queries::balances(&o, FOREIGN, None).await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn leave_request_balance_and_decision_flow(pool: PgPool) {
    setup(&pool, "all").await;
    let kind = leave_type(&pool, "Annual").await;
    let y = year(&pool).await;
    balance(&pool, MATE, kind, y, 10).await;
    balance(&pool, OWNER, kind, y, 10).await;
    let page = show(&pool, &MATE_HASH, "leave").await.unwrap();
    assert_eq!(forms(&page, "leave_request").len(), 1);
    assert_eq!(tables(&page)[0][0][..2], [text("Annual"), text("10")]);

    let (from, to) = (format!("{y}-03-01"), format!("{y}-03-07"));
    let ask = |hash| {
        let pool = pool.clone();
        let (from, to) = (from.clone(), to.clone());
        async move {
            post(
                &pool,
                hash,
                "leave_request",
                &[
                    ("leave_type", &kind.to_string()),
                    ("starts_on", &from),
                    ("ends_on", &to),
                ],
            )
            .await
        }
    };
    let request = ask(&MATE_HASH).await.unwrap();
    ask(&OWNER_HASH).await.unwrap();
    let page = show(&pool, &MATE_HASH, "leave").await.unwrap();
    let mine = tables(&page)[1];
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0][5], Cell::Label("people-status-pending"));
    assert_eq!(tables(&page)[0][0][3], text("5"), "five working days wait");

    // The approver sees the other person's request, never their own.
    let page = show(&pool, &OWNER_HASH, "leave/approvals").await.unwrap();
    assert_eq!(forms(&page, "leave_decide").len(), 2);
    assert_eq!(tables(&page).len(), 1);
    assert_eq!(tables(&page)[0][0][0], text("Mate"));
    // Nobody decides their own leave, and someone without people.approve decides nothing.
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        post(
            &pool,
            &OWNER_HASH,
            "leave_decide",
            &[("request", &request), ("approve", "true")]
        )
        .await
        .map(|_| ()),
        Ok(()),
        "an approver decides someone else's request"
    );
    assert_ne!(event_audit_counts(&pool).await, before);
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        post(
            &pool,
            &OWNER_HASH,
            "leave_decide",
            &[("request", &request), ("approve", "false")]
        )
        .await,
        Err(ActionError::Conflict),
        "a decision is final"
    );
    assert_eq!(
        post(
            &pool,
            &OUTSIDER_HASH,
            "leave_decide",
            &[("request", &request), ("approve", "true")]
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        post(
            &pool,
            &OWNER_HASH,
            "leave_decide",
            &[("request", &request), ("approve", "maybe")]
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
    let page = show(&pool, &MATE_HASH, "leave").await.unwrap();
    assert_eq!(
        tables(&page)[1][0][5],
        Cell::Label("people-status-approved")
    );
    assert_eq!(tables(&page)[0][0][2], text("5"), "five days taken");
    let page = show(&pool, &OWNER_HASH, "leave/approvals").await.unwrap();
    assert!(forms(&page, "leave_decide").is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn approvals_follow_the_approve_scope_and_own_requests_are_never_offered(pool: PgPool) {
    setup(&pool, "all").await;
    let kind = leave_type(&pool, "Annual").await;
    let y = year(&pool).await;
    for person in [OWNER, MATE, OUTSIDER] {
        balance(&pool, person, kind, y, 10).await;
        sqlx::query(
            "INSERT INTO people_leave_request (id,created_by,company_id,person_id,leave_type_id,starts_on,ends_on,days)
             VALUES (gen_random_uuid(),$1,$2,$1,$3,make_date($4,5,3),make_date($4,5,3),1)",
        )
        .bind(person)
        .bind(COMPANY)
        .bind(kind)
        .bind(y)
        .execute(&pool)
        .await
        .unwrap();
    }
    let names =
        |page: &Screen| -> Vec<Cell> { tables(page).iter().map(|t| t[0][0].clone()).collect() };
    let page = show(&pool, &OWNER_HASH, "leave/approvals").await.unwrap();
    let mut both = names(&page);
    both.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(both, [text("Mate"), text("Outsider")]);
    revoke(&pool, OWNER, "people.approve").await;
    grant(&pool, OWNER, "people.approve", "team").await;
    let page = show(&pool, &OWNER_HASH, "leave/approvals").await.unwrap();
    assert_eq!(names(&page), [text("Mate")]);
    revoke(&pool, OWNER, "people.approve").await;
    grant(&pool, OWNER, "people.approve", "own").await;
    let page = show(&pool, &OWNER_HASH, "leave/approvals").await.unwrap();
    assert!(names(&page).is_empty());
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, "leave/approvals").await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn balances_are_set_from_the_profile_and_read_with_scope(pool: PgPool) {
    setup(&pool, "all").await;
    let kind = leave_type(&pool, "Annual").await;
    let y = year(&pool).await;
    post(
        &pool,
        &OWNER_HASH,
        "balance_set",
        &[
            ("person", &MATE.to_string()),
            ("leave_type", &kind.to_string()),
            ("year", &y.to_string()),
            ("allowance_days", "12"),
        ],
    )
    .await
    .unwrap();
    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}"))
        .await
        .unwrap();
    assert_eq!(tables(&page)[1][0][..2], [text("Annual"), text("12")]);
    assert_eq!(forms(&page, "balance_set").len(), 1);
    let year_field = forms(&page, "balance_set")[0]
        .iter()
        .find(|f| f.name == "year")
        .unwrap();
    assert_eq!(year_field.kind, FieldKind::Text(y.to_string()));
    assert_eq!(
        post(
            &pool,
            &OWNER_HASH,
            "balance_set",
            &[
                ("person", &MATE.to_string()),
                ("leave_type", &kind.to_string()),
                ("year", "soon"),
                ("allowance_days", "12"),
            ],
        )
        .await,
        Err(ActionError::Invalid)
    );
    // Someone who may only view their own profile reads their own balance and not a colleague's.
    revoke(&pool, MATE, "people.view").await;
    grant(&pool, MATE, "people.view", "own").await;
    assert_eq!(
        crate::queries::balances(&ctx(&pool, &MATE_HASH), OWNER, None).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        crate::queries::balances(&ctx(&pool, &MATE_HASH), MATE, None)
            .await
            .unwrap()
            .rows
            .len(),
        1
    );
    assert_eq!(
        crate::queries::balances(&ctx(&pool, &MATE_HASH), MATE, Some(1999)).await,
        Err(ActionError::Invalid)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn settings_pages_manage_leave_types_and_holidays_for_configurers_only(pool: PgPool) {
    setup(&pool, "all").await;
    post(
        &pool,
        &OWNER_HASH,
        "leave_type_save",
        &[("name", "Annual"), ("paid", "on"), ("default_days", "25")],
    )
    .await
    .unwrap();
    post(
        &pool,
        &OWNER_HASH,
        "leave_type_save",
        &[("name", "Unpaid"), ("default_days", "0")],
    )
    .await
    .unwrap();
    post(
        &pool,
        &OWNER_HASH,
        "holiday_add",
        &[
            ("country", "gb"),
            ("on_date", "2027-01-06"),
            ("name", "Midweek Day"),
        ],
    )
    .await
    .unwrap();
    let page = show(&pool, &OWNER_HASH, "leave/settings").await.unwrap();
    assert_eq!(tables(&page)[0].len(), 2);
    assert_eq!(tables(&page)[0][0][1], Cell::Label("people-yes"));
    assert_eq!(tables(&page)[0][1][1], Cell::Label("people-no"));
    assert_eq!(tables(&page)[1][0][..2], [text("GB"), text("2027-01-06")]);
    let kinds = crate::queries::leave_types(&ctx(&pool, &OWNER_HASH))
        .await
        .unwrap();
    let edit = show(
        &pool,
        &OWNER_HASH,
        &format!("leave/settings/type/{}", kinds[0].id),
    )
    .await
    .unwrap();
    assert_eq!(forms(&edit, "leave_type_save")[0][0].name, "id");
    let new = show(&pool, &OWNER_HASH, "leave/settings/type/new")
        .await
        .unwrap();
    assert_eq!(forms(&new, "leave_type_save")[0][0].name, "name");
    let holiday: Uuid = sqlx::query_scalar("SELECT id FROM people_holiday")
        .fetch_one(&pool)
        .await
        .unwrap();
    let removal = show(
        &pool,
        &OWNER_HASH,
        &format!("leave/settings/holiday/{holiday}"),
    )
    .await
    .unwrap();
    assert_eq!(forms(&removal, "holiday_remove").len(), 1);

    // A holder of people.leave alone may see the types to ask for, but not the settings.
    revoke(&pool, MATE, "people.configure").await;
    let before = event_audit_counts(&pool).await;
    for path in [
        "leave/settings".to_owned(),
        "leave/settings/type/new".to_owned(),
        format!("leave/settings/type/{}", kinds[0].id),
        format!("leave/settings/holiday/{holiday}"),
    ] {
        assert_eq!(
            show(&pool, &MATE_HASH, &path).await,
            Err(ActionError::Denied),
            "{path}"
        );
    }
    assert_eq!(
        post(
            &pool,
            &MATE_HASH,
            "holiday_remove",
            &[("id", &holiday.to_string())]
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        post(
            &pool,
            &MATE_HASH,
            "leave_type_save",
            &[("name", "Sick"), ("default_days", "5")]
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
    let leave = show(&pool, &MATE_HASH, "leave").await;
    assert!(leave.is_ok() || leave == Err(ActionError::NotFound));
    post(
        &pool,
        &OWNER_HASH,
        "holiday_remove",
        &[("id", &holiday.to_string())],
    )
    .await
    .unwrap();
    let page = show(&pool, &OWNER_HASH, "leave/settings").await.unwrap();
    assert!(tables(&page)[1].is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn holidays_are_paged(pool: PgPool) {
    setup(&pool, "all").await;
    sqlx::query(
        "INSERT INTO people_holiday (id,created_by,company_id,country,on_date,name)
         SELECT gen_random_uuid(),$1,$2,'GB',date '2027-01-01'+n,'Day' FROM generate_series(0,24) n",
    )
    .bind(OWNER)
    .bind(COMPANY)
    .execute(&pool)
    .await
    .unwrap();
    let c = ctx(&pool, &OWNER_HASH);
    let first = crate::queries::holidays(&c, 0).await.unwrap();
    assert_eq!((first.rows.len(), first.more), (20, true));
    assert_eq!(first.rows[0].on_date, "2027-01-25");
    assert_eq!(crate::queries::holidays(&c, 1).await.unwrap().rows.len(), 5);
    assert_eq!(
        crate::queries::holidays(&ctx(&pool, &OUTSIDER_HASH), 0).await,
        Err(ActionError::Denied)
    );
    let page = show(&pool, &OWNER_HASH, "leave/settings/1").await.unwrap();
    assert_eq!(tables(&page)[1].len(), 5);
}

fn png(len: usize) -> Vec<u8> {
    let mut bytes = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.resize(len, 0xAA);
    bytes
}

fn pending(size: i64) -> PendingUpload {
    PendingUpload {
        name: "contract.pdf".into(),
        staging_key: StagingKey::generate(),
        size_bytes: size,
    }
}

async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM people_document),(SELECT count(*) FROM file_object),
         (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn every_refused_upload_writes_nothing_and_a_failed_one_gives_back_its_quota(pool: PgPool) {
    setup(&pool, "team").await;
    foreign_company(&pool).await;
    let up = |hash: &'static [u8; 32], fields: Vec<(&'static str, String)>| {
        let pool = pool.clone();
        async move {
            let owned: Vec<(String, String)> =
                fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
            store_upload(&ctx(&pool, hash), &owned, pending(300)).await
        }
    };
    let before = counts(&pool).await;
    // The person field is required, single and an id.
    assert_eq!(up(&OWNER_HASH, vec![]).await, Err(ActionError::Invalid));
    assert_eq!(
        up(&OWNER_HASH, vec![("person", "x".into())]).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        up(
            &OWNER_HASH,
            vec![("person", MATE.to_string()), ("person", OWNER.to_string())]
        )
        .await,
        Err(ActionError::Invalid)
    );
    // Someone outside the editor's team, another company's person and a person with no
    // profile do not exist for them.
    assert_eq!(
        up(&OWNER_HASH, vec![("person", OUTSIDER.to_string())]).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        up(&OWNER_HASH, vec![("person", FOREIGN.to_string())]).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        up(&OWNER_HASH, vec![("person", LEFT.to_string())]).await,
        Err(ActionError::NotFound)
    );
    // No people.edit: refused. A switched-off plugin: refused.
    assert_eq!(
        up(&OUTSIDER_HASH, vec![("person", OUTSIDER.to_string())]).await,
        Err(ActionError::Denied)
    );
    revoke(&pool, MATE, "people.edit").await;
    assert_eq!(
        up(&MATE_HASH, vec![("person", MATE.to_string())]).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='people'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        up(&OWNER_HASH, vec![("person", MATE.to_string())]).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(counts(&pool).await, before);
    sqlx::query("UPDATE plugin_state SET enabled=true WHERE plugin='people'")
        .execute(&pool)
        .await
        .unwrap();

    // Bytes that never arrive in staging: the reservation is made, then taken back.
    assert!(
        up(&OWNER_HASH, vec![("person", MATE.to_string())])
            .await
            .is_err()
    );
    let (state, unlinked): (String, bool) = sqlx::query_as(
        "SELECT f.state, d.unlinked_at IS NOT NULL FROM file_object f
         JOIN people_document d ON d.file_id=f.id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((state.as_str(), unlinked), ("failed", true));
    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}"))
        .await
        .unwrap();
    assert!(files(&page).is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn every_refused_download_is_refused_and_a_ready_file_opens_for_those_in_scope(pool: PgPool) {
    use backbone_core::actions::files::{FileStores, ScanResult, promote_bytes};
    setup(&pool, "team").await;
    foreign_company(&pool).await;
    let root = std::env::temp_dir().join(format!("bb-people-docs-{}", Uuid::now_v7()));
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
    }
    FileStores::open(&root).unwrap().install();
    let stores = FileStores::current().unwrap();
    let owner = ctx(&pool, &OWNER_HASH);
    let reserved = run::<Reserve>(
        &owner,
        ReserveInput {
            person: MATE,
            kind: Kind::Contract,
            name: "contract.png".into(),
            size_bytes: 300,
        },
    )
    .await
    .unwrap();
    let id = reserved.document.to_string();
    let fetch = |hash: &'static [u8; 32], id: String| {
        let pool = pool.clone();
        async move {
            let c = ctx(&pool, hash);
            download(&c, &id).await.map(|f| f.size_bytes)
        }
    };
    // Not scanned yet: nobody can open it, and the profile does not list it.
    assert_eq!(
        fetch(&MATE_HASH, id.clone()).await,
        Err(ActionError::NotFound)
    );
    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}"))
        .await
        .unwrap();
    assert!(files(&page).is_empty());

    let staged = stores
        .staging
        .stage_stream(
            std::io::Cursor::new(png(300)),
            backbone_core::upload::MAX_UPLOAD_BYTES,
            Default::default(),
        )
        .unwrap();
    let out = run::<Stage>(
        &owner,
        StageInput {
            document: reserved.document,
            staging_key: staged.key.as_str().into(),
        },
    )
    .await
    .unwrap();
    let key = backbone_core::upload::ObjectKey::parse(&out.object_key).unwrap();
    promote_bytes(
        &stores.staging,
        &stores.objects,
        &staged,
        &key,
        ScanResult::Clean,
    )
    .unwrap();
    run::<Publish>(
        &owner,
        DocumentInput {
            document: reserved.document,
        },
    )
    .await
    .unwrap();

    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}"))
        .await
        .unwrap();
    assert_eq!(
        files(&page),
        vec![FileRow {
            name: "contract.png".into(),
            size: "300 B".into(),
            to: format!("download/{id}"),
        }]
    );
    assert_eq!(forms(&page, "document_unlink").len(), 1);
    let before = counts(&pool).await;
    assert_eq!(fetch(&OWNER_HASH, id.clone()).await, Ok(300));
    assert_eq!(
        counts(&pool).await,
        (before.0, before.1, before.2 + 1, before.3 + 1),
        "each download is recorded"
    );

    // Refusals: bad id, unknown id, no capability, outside scope, switched off.
    assert_eq!(
        fetch(&OWNER_HASH, "x".into()).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        fetch(&OWNER_HASH, Uuid::now_v7().to_string()).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        fetch(&OUTSIDER_HASH, id.clone()).await,
        Err(ActionError::Denied)
    );
    revoke(&pool, MATE, "people.view").await;
    grant(&pool, MATE, "people.view", "own").await;
    assert_eq!(
        fetch(&MATE_HASH, id.clone()).await,
        Ok(300),
        "their own document"
    );
    let other = run::<Reserve>(
        &owner,
        ReserveInput {
            person: OWNER,
            kind: Kind::Other,
            name: "mine.png".into(),
            size_bytes: 10,
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE file_object SET state='ready', detected_type='png',
         storage_key=$2, ready_at=now() WHERE id=$1",
    )
    .bind(other.file)
    .bind(backbone_core::upload::ObjectKey::generate().as_str())
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        fetch(&MATE_HASH, other.document.to_string()).await,
        Err(ActionError::NotFound),
        "someone else's document is outside their scope"
    );
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='people'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        fetch(&OWNER_HASH, id.clone()).await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::query("UPDATE plugin_state SET enabled=true WHERE plugin='people'")
        .execute(&pool)
        .await
        .unwrap();

    // Taken off the profile: gone from the list and from download.
    post(&pool, &OWNER_HASH, "document_unlink", &[("document", &id)])
        .await
        .unwrap();
    assert_eq!(fetch(&OWNER_HASH, id).await, Err(ActionError::NotFound));
    let page = show(&pool, &OWNER_HASH, &format!("staff/{MATE}"))
        .await
        .unwrap();
    assert!(files(&page).is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// MATE asks for leave; OWNER may decide it. Returns the request id.
async fn mate_asks(pool: &PgPool) -> String {
    let kind = leave_type(pool, "Annual").await;
    let y = year(pool).await;
    balance(pool, MATE, kind, y + 1, 10).await;
    post(
        pool,
        &MATE_HASH,
        "leave_request",
        &[
            ("leave_type", &kind.to_string()),
            ("starts_on", &format!("{}-05-03", y + 1)),
            ("ends_on", &format!("{}-05-07", y + 1)),
        ],
    )
    .await
    .unwrap()
}

/// OWNER asks OUTSIDER (given people.approve) by email; returns the request id and the link's token, read straight from
/// the database only because the screens never show it.
async fn owner_asks_mate(pool: &PgPool) -> (String, String) {
    let request = mate_asks(pool).await;
    grant(pool, OUTSIDER, "people.approve", "all").await;
    let issued = backbone_core::actions::run::<Issue>(
        &ctx(pool, &OWNER_HASH),
        IssueInput {
            request: request.parse().unwrap(),
            approver: OUTSIDER,
            valid_hours: 24,
        },
    )
    .await
    .unwrap();
    (request, issued.token)
}

async fn queued_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM outbox_message")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn asking_a_named_approver_by_email_queues_one_message_and_shows_no_token(pool: PgPool) {
    setup(&pool, "all").await;
    let request = mate_asks(&pool).await;
    // The control offers only people who may decide it, with an address, other than the caller.
    let page = show(&pool, &OWNER_HASH, "leave/approvals").await.unwrap();
    assert!(
        forms(&page, "approval_link_issue").is_empty(),
        "OUTSIDER lacks people.approve and OWNER is the caller"
    );
    grant(&pool, OUTSIDER, "people.approve", "all").await;
    let page = show(&pool, &OWNER_HASH, "leave/approvals").await.unwrap();
    let form = &forms(&page, "approval_link_issue")[0];
    let FieldKind::Choice { options, .. } = &form[1].kind else {
        panic!("the approver is a choice");
    };
    assert_eq!(options.len(), 1);
    assert_eq!(options[0].1, text("Outsider"));
    assert_eq!(options[0].0, OUTSIDER.to_string());

    let sent = post(
        &pool,
        &OWNER_HASH,
        "approval_link_issue",
        &[
            ("request", &request),
            ("approver", &OUTSIDER.to_string()),
            ("valid_hours", "48"),
        ],
    )
    .await
    .unwrap();
    assert_eq!(sent, "to:leave/approvals/sent");
    assert_eq!(queued_count(&pool).await, 1);
    let page = show(&pool, &OWNER_HASH, "leave/approvals/sent")
        .await
        .unwrap();
    assert_eq!(page.title, "people-ask-sent-title");
    assert!(!format!("{page:?}").contains("approve/"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_refused_ask_by_email_writes_and_queues_nothing(pool: PgPool) {
    setup(&pool, "all").await;
    let request = mate_asks(&pool).await;
    let base = event_audit_counts(&pool).await;
    let ask = |hash: &'static [u8; 32], approver: Uuid, hours: &str, request: String| {
        let pool = pool.clone();
        let hours = hours.to_owned();
        async move {
            post(
                &pool,
                hash,
                "approval_link_issue",
                &[
                    ("request", &request),
                    ("approver", &approver.to_string()),
                    ("valid_hours", &hours),
                ],
            )
            .await
        }
    };
    // No capability.
    assert_eq!(
        ask(&OUTSIDER_HASH, OWNER, "24", request.clone()).await,
        Err(ActionError::Denied)
    );
    // Asking oneself about one's own request, a bad number of hours, an unknown request.
    assert_eq!(
        ask(&MATE_HASH, OWNER, "24", request.clone()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        ask(&OWNER_HASH, MATE, "24", request.clone()).await,
        Err(ActionError::Invalid),
        "the requester cannot be the approver"
    );
    assert_eq!(
        ask(&OWNER_HASH, OUTSIDER, "0", request.clone()).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        ask(&OWNER_HASH, OUTSIDER, "soon", request.clone()).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        ask(&OWNER_HASH, OUTSIDER, "24", Uuid::from_u128(9).to_string()).await,
        Err(ActionError::NotFound)
    );
    // An approver with no address on file.
    sqlx::query("UPDATE person SET email='' WHERE id=$1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        ask(&OWNER_HASH, OUTSIDER, "24", request.clone()).await,
        Err(ActionError::Invalid)
    );
    // Unknown fields are refused.
    assert_eq!(
        post(
            &pool,
            &OWNER_HASH,
            "approval_link_issue",
            &[
                ("request", &request),
                ("approver", &MATE.to_string()),
                ("valid_hours", "24"),
                ("x", "1")
            ]
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(queued_count(&pool).await, 0);
    assert_eq!(event_audit_counts(&pool).await, base);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_emailed_link_page_shows_the_request_without_spending_the_link(pool: PgPool) {
    setup(&pool, "all").await;
    let (_, token) = owner_asks_mate(&pool).await;
    let path = format!("approve/{token}");
    let base = event_audit_counts(&pool).await;
    for _ in 0..2 {
        let page = show(&pool, &OUTSIDER_HASH, &path).await.unwrap();
        assert_eq!(page.title, "people-link-title");
        assert_eq!(tables(&page)[0][0][0], text("Mate"));
        assert_eq!(tables(&page)[0][0][1], text("Annual"));
        assert_eq!(tables(&page)[0][0][4], text("5"));
        assert_eq!(forms(&page, "approval_link_use").len(), 2);
    }
    assert_eq!(event_audit_counts(&pool).await, base);
    let unused: i64 =
        sqlx::query_scalar("SELECT count(*) FROM people_approval_link WHERE used_at IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unused, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_link_page_is_not_found_for_anyone_but_the_named_approver_and_for_dead_links(
    pool: PgPool,
) {
    setup(&pool, "all").await;
    let (request, token) = owner_asks_mate(&pool).await;
    let path = format!("approve/{token}");
    // Not the named approver, no capability, unknown and malformed tokens.
    assert_eq!(
        show(&pool, &OWNER_HASH, &path).await.err(),
        Some(ActionError::NotFound)
    );
    assert_eq!(
        show(&pool, &MATE_HASH, &path).await.err(),
        Some(ActionError::NotFound)
    );
    for bad in [
        "approve/zz".to_owned(),
        format!("approve/{}", "ab".repeat(32)),
    ] {
        assert_eq!(
            show(&pool, &OUTSIDER_HASH, &bad).await.err(),
            Some(ActionError::NotFound)
        );
    }
    // Expired.
    sqlx::query(
        "UPDATE people_approval_link SET expires_at = clock_timestamp() - interval '1 second'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, &path).await.err(),
        Some(ActionError::NotFound)
    );
    sqlx::query(
        "UPDATE people_approval_link SET expires_at = clock_timestamp() + interval '1 hour'",
    )
    .execute(&pool)
    .await
    .unwrap();
    show(&pool, &OUTSIDER_HASH, &path).await.unwrap();
    // Authority withdrawn.
    revoke(&pool, OUTSIDER, "people.approve").await;
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, &path).await.err(),
        Some(ActionError::NotFound)
    );
    grant(&pool, OUTSIDER, "people.approve", "all").await;
    // Used.
    post(
        &pool,
        &OUTSIDER_HASH,
        "approval_link_use",
        &[("token", &token), ("approve", "true")],
    )
    .await
    .unwrap();
    assert_eq!(
        show(&pool, &OUTSIDER_HASH, &path).await.err(),
        Some(ActionError::NotFound)
    );
    let _ = request;
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn using_the_link_decides_once_and_a_refusal_writes_nothing(pool: PgPool) {
    setup(&pool, "all").await;
    let (request, token) = owner_asks_mate(&pool).await;
    let before = event_audit_counts(&pool).await;
    let use_link = |hash: &'static [u8; 32], token: String, approve: &'static str| {
        let pool = pool.clone();
        async move {
            post(
                &pool,
                hash,
                "approval_link_use",
                &[("token", &token), ("approve", approve)],
            )
            .await
        }
    };
    // Wrong person, no capability, unknown token, malformed token, bad choice.
    assert_eq!(
        use_link(&OWNER_HASH, token.clone(), "true").await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        use_link(&MATE_HASH, token.clone(), "true").await,
        Err(ActionError::NotFound)
    );
    revoke(&pool, OUTSIDER, "people.approve").await;
    assert_eq!(
        use_link(&OUTSIDER_HASH, token.clone(), "true").await,
        Err(ActionError::Denied)
    );
    grant(&pool, OUTSIDER, "people.approve", "all").await;
    assert_eq!(
        use_link(&OUTSIDER_HASH, "ab".repeat(32), "true").await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        use_link(&OUTSIDER_HASH, "zz".into(), "true").await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        use_link(&OUTSIDER_HASH, token.clone(), "maybe").await,
        Err(ActionError::Invalid)
    );
    // Expired.
    sqlx::query(
        "UPDATE people_approval_link SET expires_at = clock_timestamp() - interval '1 second'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        use_link(&OUTSIDER_HASH, token.clone(), "true").await,
        Err(ActionError::NotFound)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
    let status: String =
        sqlx::query_scalar("SELECT status FROM people_leave_request WHERE id=$1::uuid")
            .bind(&request)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "pending");
    sqlx::query(
        "UPDATE people_approval_link SET expires_at = clock_timestamp() + interval '1 hour'",
    )
    .execute(&pool)
    .await
    .unwrap();
    // The named approver declines; the link is spent.
    assert_eq!(
        use_link(&OUTSIDER_HASH, token.clone(), "false").await,
        Ok(String::new())
    );
    let status: String =
        sqlx::query_scalar("SELECT status FROM people_leave_request WHERE id=$1::uuid")
            .bind(&request)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "declined");
    let after = event_audit_counts(&pool).await;
    assert_ne!(after, before);
    assert_eq!(
        use_link(&OUTSIDER_HASH, token, "true").await,
        Err(ActionError::NotFound)
    );
    assert_eq!(event_audit_counts(&pool).await, after);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_refused_leave_request_says_which_rule_stopped_it(pool: PgPool) {
    setup(&pool, "all").await;
    let kind = leave_type(&pool, "Annual").await;
    let y = year(&pool).await;
    balance(&pool, MATE, kind, y, 3).await;
    let ask = |from: String, to: String| {
        let pool = pool.clone();
        async move {
            post(
                &pool,
                &MATE_HASH,
                "leave_request",
                &[
                    ("leave_type", &kind.to_string()),
                    ("starts_on", &from),
                    ("ends_on", &to),
                ],
            )
            .await
        }
    };
    // A year with no allowance set.
    assert_eq!(
        ask(format!("{}-03-02", y + 1), format!("{}-03-02", y + 1)).await,
        Err(ActionError::Refused("people-refuse-no-balance"))
    );
    // More working days than are left (seven working days against three).
    assert_eq!(
        ask(format!("{y}-03-02"), format!("{y}-03-10")).await,
        Err(ActionError::Refused("people-refuse-over-allowance"))
    );
    // Dates that overlap a request already made.
    ask(format!("{y}-03-02"), format!("{y}-03-02"))
        .await
        .unwrap();
    assert_eq!(
        ask(format!("{y}-03-02"), format!("{y}-03-03")).await,
        Err(ActionError::Refused("people-refuse-overlap"))
    );
}
