use super::*;
use crate::pdf::payslip_lines;
use crate::testing::*;
use sqlx::PgPool;

fn text(slip: &Payslip) -> String {
    payslip_lines(
        &slip.company,
        &slip.name,
        &slip.period,
        &slip.currency,
        &slip.workings,
    )
    .into_iter()
    .map(|l| l.text)
    .collect::<Vec<_>>()
    .join("\n")
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn an_all_scope_viewer_sees_every_payslip_with_its_workings_in_the_pdf(pool: PgPool) {
    fixture(&pool).await;
    let id = month_in(&pool, "review").await;
    let boss = ctx(&pool, &OWNER_HASH);
    let slip = payslip(&boss, id, MATE).await.unwrap();
    assert_eq!(slip.name, "Mia Mate");
    assert_eq!(
        (
            slip.workings.gross,
            slip.workings.deductions,
            slip.workings.net
        ),
        (271_733, 47_097, 224_636)
    );
    let words = text(&slip);
    for expected in [
        "Payslip preview for 2027-01",
        "Monthly salary: 2549.99",
        "Formula overtime: round(salary / 160 * overtime_hours * 1.5, 0)",
        "reads overtime_hours = 7, salary = 254999",
        "Income tax: 343.47",
        "Formula tax: round(max(base + overtime + bonus - 100000, 0) * 0.2, 0)",
        "Gross pay: 2717.33",
        "Total deductions: 470.97",
        "Net pay: 2246.36",
        "not a statutory document",
    ] {
        assert!(words.contains(expected), "missing {expected:?} in\n{words}");
    }
    let (period, pdf_with_period) = payslip_pdf_with_period(&boss, id, MATE).await.unwrap();
    assert_eq!(period, "2027-01");
    assert!(pdf_with_period.starts_with(b"%PDF-"));
    let home = home_access(&boss).await.unwrap();
    assert_eq!(home.actor, OWNER);
    assert!(home.view_scope == Scope::All);
    assert!(home.can_run && home.can_setup && !home.can_settings);
    grant(&pool, OWNER, "admin.settings", "team").await;
    assert!(!home_access(&boss).await.unwrap().can_settings);
    revoke(&pool, OWNER, "admin.settings").await;
    grant(&pool, OWNER, "admin.settings", "all").await;
    assert!(home_access(&boss).await.unwrap().can_settings);
    let pdf = payslip_pdf(&boss, id, MATE).await.unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    assert!(pdf.len() > 500);
    assert_eq!(list_runs(&boss).await.unwrap()[0].net, 653_038);
    assert_eq!(list_pay_items(&boss).await.unwrap().len(), 5);
    // The Debug output of a payslip never prints the workings.
    assert!(!format!("{slip:?}").contains("2549.99") && !format!("{slip:?}").contains("254999"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn staff_see_only_their_own_payslip_and_only_once_the_run_is_approved(pool: PgPool) {
    fixture(&pool).await;
    let id = month_in(&pool, "review").await;
    let staff = ctx(&pool, &OUTSIDER_HASH);
    assert_eq!(
        payslip(&staff, id, OUTSIDER).await.map(drop),
        Err(ActionError::NotFound)
    );
    assert_eq!(
        payslip_pdf(&staff, id, OUTSIDER).await.map(drop),
        Err(ActionError::NotFound)
    );
    assert!(list_runs(&staff).await.unwrap().is_empty());
    run_approve(&pool, id).await;

    let own = payslip(&staff, id, OUTSIDER).await.unwrap();
    assert_eq!(own.workings.net, 160_742);
    assert!(text(&own).contains("Net pay: 1607.42"));
    assert!(
        payslip_pdf(&staff, id, OUTSIDER)
            .await
            .unwrap()
            .starts_with(b"%PDF-")
    );
    // Colleagues' payslips look the same as a payslip that does not exist.
    for other in [OWNER, MATE, LEFT, Uuid::now_v7()] {
        assert_eq!(
            payslip(&staff, id, other).await.map(drop),
            Err(ActionError::NotFound)
        );
        assert_eq!(
            payslip_pdf(&staff, id, other).await.map(drop),
            Err(ActionError::NotFound)
        );
    }
    // They see the run, but no company totals, and no pay items.
    let runs = list_runs(&staff).await.unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        (
            runs[0].lines,
            runs[0].gross,
            runs[0].deductions,
            runs[0].net
        ),
        (0, 0, 0, 0)
    );
    assert_eq!(
        list_pay_items(&staff).await.map(drop),
        Err(ActionError::Denied)
    );
    // No capability at all.
    revoke(&pool, OUTSIDER, "payroll.view").await;
    assert_eq!(
        payslip(&staff, id, OUTSIDER).await.map(drop),
        Err(ActionError::Denied)
    );
    assert_eq!(list_runs(&staff).await.map(drop), Err(ActionError::Denied));
}

async fn run_approve(pool: &PgPool, id: Uuid) {
    use crate::actions::run::{Approve, RunRef};
    backbone_core::actions::run::<Approve>(&ctx(pool, &MATE_HASH), RunRef { run: id })
        .await
        .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_scope_covers_team_mates_only_and_other_companies_are_invisible(pool: PgPool) {
    fixture(&pool).await;
    let id = month_in(&pool, "locked").await;
    revoke(&pool, MATE, "payroll.view").await;
    grant(&pool, MATE, "payroll.view", "team").await;
    let mate = ctx(&pool, &MATE_HASH);
    assert!(payslip(&mate, id, OWNER).await.is_ok());
    assert!(payslip(&mate, id, MATE).await.is_ok());
    assert_eq!(
        payslip(&mate, id, OUTSIDER).await.map(drop),
        Err(ActionError::NotFound)
    );
    assert_eq!(
        list_pay_items(&mate).await.map(drop),
        Err(ActionError::Denied)
    );

    foreign_company(&pool).await;
    let foreign_run = Uuid::from_u128(0xf1);
    sqlx::query(
        "INSERT INTO payroll_run (id,created_by,company_id,period,preparers)
         VALUES ($1,$2,'00000000-0000-0000-0000-0000000000a2','2027-01',ARRAY[$2]::uuid[])",
    )
    .bind(foreign_run)
    .bind(FOREIGN)
    .execute(&pool)
    .await
    .unwrap();
    let boss = ctx(&pool, &OWNER_HASH);
    assert_eq!(
        payslip(&boss, foreign_run, FOREIGN).await.map(drop),
        Err(ActionError::NotFound)
    );
    assert_eq!(list_runs(&boss).await.unwrap().len(), 1);
}
