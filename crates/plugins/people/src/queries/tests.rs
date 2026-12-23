use super::*;
use crate::actions::employee::{EmployeeInput, IdentityInput, IdentitySet, Save};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

async fn staff(pool: &PgPool) {
    let c = ctx(pool, &OWNER_HASH);
    for person in [OWNER, MATE, OUTSIDER] {
        run::<Save>(
            &c,
            EmployeeInput {
                person,
                job_title: "Clerk".into(),
                manager: None,
                country: None,
                start_date: "2026-02-02".into(),
            },
        )
        .await
        .unwrap();
    }
    run::<IdentitySet>(
        &c,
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
fn masks_keep_only_the_last_two_characters() {
    assert_eq!(mask("AB123456C"), "*******6C");
    assert_eq!(mask("1234"), "****");
    assert_eq!(mask(""), "");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn each_scope_sees_only_its_own_people(pool: PgPool) {
    fixture(&pool, "all").await;
    staff(&pool).await;
    let names = |rows: Vec<EmployeeRow>| rows.into_iter().map(|r| r.name).collect::<Vec<_>>();
    assert_eq!(
        names(list_employees(&ctx(&pool, &OWNER_HASH)).await.unwrap()),
        ["Mate", "Outsider", "Owner"]
    );
    revoke(&pool, OWNER, "people.view").await;
    grant(&pool, OWNER, "people.view", "team").await;
    assert_eq!(
        names(list_employees(&ctx(&pool, &OWNER_HASH)).await.unwrap()),
        ["Mate", "Owner"]
    );
    revoke(&pool, OWNER, "people.view").await;
    grant(&pool, OWNER, "people.view", "own").await;
    let rows = list_employees(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    assert_eq!(names(rows), ["Owner"]);
    // Country falls back to the company's.
    let own = get_employee(&ctx(&pool, &OWNER_HASH), OWNER).await.unwrap();
    assert_eq!(own.country, "GB");
    assert_eq!(
        get_employee(&ctx(&pool, &OWNER_HASH), MATE).await,
        Err(ActionError::NotFound)
    );
    // No grant, no list.
    assert_eq!(
        list_employees(&ctx(&pool, &OUTSIDER_HASH)).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn identity_is_masked_and_only_for_holders_of_the_capability(pool: PgPool) {
    fixture(&pool, "all").await;
    staff(&pool).await;
    let shown = get_employee(&ctx(&pool, &OWNER_HASH), MATE).await.unwrap();
    assert_eq!(shown.id_number.as_deref(), Some("*******6C"));
    assert_eq!(shown.national_insurance, None);
    assert!(!serde_json::to_string(&shown).unwrap().contains("AB1234"));
    revoke(&pool, OWNER, "people.identity").await;
    let hidden = get_employee(&ctx(&pool, &OWNER_HASH), MATE).await.unwrap();
    assert_eq!((hidden.id_number, hidden.national_insurance), (None, None));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn another_companys_staff_are_never_listed(pool: PgPool) {
    fixture(&pool, "all").await;
    staff(&pool).await;
    foreign_company(&pool).await;
    sqlx::query(
        "INSERT INTO people_employee (id,created_by,company_id,person_id,job_title,start_date)
         VALUES (gen_random_uuid(),$1,'00000000-0000-0000-0000-0000000000a2',$1,'Spy','2020-01-01')",
    )
    .bind(FOREIGN)
    .execute(&pool)
    .await
    .unwrap();
    let rows = list_employees(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        get_employee(&ctx(&pool, &OWNER_HASH), FOREIGN).await,
        Err(ActionError::NotFound)
    );
}
