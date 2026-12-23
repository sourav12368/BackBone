use super::*;
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

fn kind(name: &str) -> LeaveTypeInput {
    LeaveTypeInput {
        id: None,
        name: name.into(),
        paid: true,
        default_days: 25,
    }
}

fn holiday(country: &str, on: &str) -> HolidayInput {
    HolidayInput {
        country: country.into(),
        on_date: on.into(),
        name: "Midweek Day".into(),
    }
}

async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn an_all_scope_admin_saves_a_leave_type_with_one_event_and_audit(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let id = run::<LeaveTypeSave>(&c, kind("Annual")).await.unwrap();
    assert_eq!(event_audit_counts(&pool).await, (1, 1));
    let event: (String, Uuid) = sqlx::query_as("SELECT kind,subject FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(event, ("leave_type.saved".to_owned(), id));
    let audit: (Uuid, String) = sqlx::query_as("SELECT actor,action FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit, (OWNER, "people.leave_type_save".to_owned()));
    // Editing keeps the id and changes the row.
    let mut edit = kind("Annual leave");
    edit.id = Some(id);
    edit.paid = false;
    edit.default_days = 5;
    assert_eq!(run::<LeaveTypeSave>(&c, edit).await.unwrap(), id);
    let row: (String, bool, i32) =
        sqlx::query_as("SELECT name,paid,default_days FROM people_leave_type WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, ("Annual leave".into(), false, 5));
    assert_eq!(count(&pool, "people_leave_type").await, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn leave_type_refusals_write_nothing(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let id = run::<LeaveTypeSave>(&c, kind("Annual")).await.unwrap();
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<LeaveTypeSave>(&c, kind("annual")).await,
        Err(ActionError::Conflict)
    );
    let mut unknown = kind("Study");
    unknown.id = Some(Uuid::from_u128(0x99));
    assert_eq!(
        run::<LeaveTypeSave>(&c, unknown).await,
        Err(ActionError::NotFound)
    );
    for bad in ["", "tab\there"] {
        assert_eq!(
            run::<LeaveTypeSave>(&c, kind(bad)).await,
            Err(ActionError::Invalid)
        );
    }
    let mut too_many = kind("Long");
    too_many.default_days = 367;
    assert_eq!(
        run::<LeaveTypeSave>(&c, too_many).await,
        Err(ActionError::Invalid)
    );
    // Team scope is not enough for a company setting.
    revoke(&pool, MATE, "people.configure").await;
    grant(&pool, MATE, "people.configure", "team").await;
    assert_eq!(
        run::<LeaveTypeSave>(&ctx(&pool, &MATE_HASH), kind("Study")).await,
        Err(ActionError::Denied)
    );
    let mut edit = kind("Renamed");
    edit.id = Some(id);
    assert_eq!(
        run::<LeaveTypeSave>(&ctx(&pool, &MATE_HASH), edit).await,
        Err(ActionError::Denied)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
    assert_eq!(count(&pool, "people_leave_type").await, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn holidays_are_added_per_country_and_removed(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let gb = run::<HolidayAdd>(&c, holiday("GB", "2027-01-06"))
        .await
        .unwrap();
    run::<HolidayAdd>(&c, holiday("IE", "2027-01-06"))
        .await
        .unwrap();
    assert_eq!(count(&pool, "people_holiday").await, 2);
    assert_eq!(event_audit_counts(&pool).await, (2, 2));
    let before = event_audit_counts(&pool).await;
    assert_eq!(
        run::<HolidayAdd>(&c, holiday("GB", "2027-01-06")).await,
        Err(ActionError::Conflict)
    );
    for bad in [
        holiday("gb", "2027-01-06"),
        holiday("GBR", "2027-01-06"),
        holiday("GB", "2027-02-30"),
    ] {
        assert_eq!(run::<HolidayAdd>(&c, bad).await, Err(ActionError::Invalid));
    }
    assert_eq!(
        run::<HolidayRemove>(
            &c,
            HolidayRemoveInput {
                id: Uuid::from_u128(5)
            }
        )
        .await,
        Err(ActionError::NotFound)
    );
    revoke(&pool, MATE, "people.configure").await;
    assert_eq!(
        run::<HolidayAdd>(&ctx(&pool, &MATE_HASH), holiday("GB", "2027-12-27")).await,
        Err(ActionError::Denied)
    );
    assert_eq!(event_audit_counts(&pool).await, before);
    run::<HolidayRemove>(&c, HolidayRemoveInput { id: gb })
        .await
        .unwrap();
    assert_eq!(count(&pool, "people_holiday").await, 1);
    assert_eq!(
        event_audit_counts(&pool).await,
        (before.0 + 1, before.1 + 1)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn another_companys_holiday_cannot_be_removed(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    sqlx::query(
        "INSERT INTO people_holiday (id,created_by,company_id,country,on_date,name)
         VALUES ('00000000-0000-0000-0000-0000000000f1',$1,'00000000-0000-0000-0000-0000000000a2','GB','2027-01-06','x')",
    )
    .bind(FOREIGN)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run::<HolidayRemove>(
            &ctx(&pool, &OWNER_HASH),
            HolidayRemoveInput {
                id: Uuid::from_u128(0xf1)
            }
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(count(&pool, "people_holiday").await, 1);
    assert_eq!(event_audit_counts(&pool).await, (0, 0));
}
