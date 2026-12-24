//! Manual removal. The screen and action share the same eligibility predicates.
use super::{actor_company, plain};
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Ctx, Event, Scope, Tx, Validate, authorize_read,
    retention::{self, DataType},
};
use uuid::Uuid;

pub const TYPES: [DataType; 4] = [
    DataType::FinanceInvoices,
    DataType::FinanceEmailAddresses,
    DataType::FinanceUnusedCustomers,
    DataType::FinanceDrafts,
];

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub data_type: DataType,
    pub confirm_count: Option<i64>,
    pub reason: String,
}

impl Validate for Input {
    fn validate(&self) -> Result<(), ActionError> {
        if !TYPES.contains(&self.data_type)
            || !self.confirm_count.is_some_and(|n| n >= 0)
            || !plain(&self.reason, 500)
            || self.reason.trim().chars().count() < 3
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(serde::Serialize)]
pub struct Preview {
    pub days: i32,
    pub cutoff: String,
    pub count: i64,
}

async fn eligible(
    tx: &mut Tx<'_>,
    company: Uuid,
    kind: DataType,
    remove: bool,
) -> Result<Preview, ActionError> {
    if !TYPES.contains(&kind) {
        return Err(ActionError::Invalid);
    }
    let days = retention::in_force_days(tx, kind).await?;
    let cutoff: String = sqlx::query_scalar(
        "SELECT ((now() AT TIME ZONE timezone)::date - $2::int)::text FROM company WHERE id=$1",
    )
    .bind(company)
    .bind(days)
    .fetch_one(&mut **tx)
    .await?;
    let queries:&[&str]=match kind {
        DataType::FinanceInvoices=> &["SELECT i.id FROM finance_invoice i
            WHERE i.company_id=$1 AND i.status='issued' AND i.issued_on < $2::date
            AND NOT EXISTS (SELECT 1 FROM finance_invoice cr WHERE cr.credits_invoice_id=i.id
                AND (cr.company_id<>$1 OR cr.issued_on IS NULL OR cr.issued_on >= $2::date))
            AND (i.credits_invoice_id IS NULL OR EXISTS (SELECT 1 FROM finance_invoice original
                WHERE original.id=i.credits_invoice_id AND original.company_id=$1 AND original.issued_on < $2::date))"],
        DataType::FinanceEmailAddresses=> &["SELECT e.id FROM finance_invoice_email e JOIN finance_invoice i ON i.id=e.invoice_id
            JOIN company c ON c.id=i.company_id WHERE i.company_id=$1 AND e.status<>'queued'
            AND e.to_address<>'erased@erased.invalid' AND (e.created_at AT TIME ZONE c.timezone)::date < $2::date"],
        DataType::FinanceUnusedCustomers=> &["SELECT x.id FROM finance_customer x JOIN company c ON c.id=x.company_id
            WHERE x.company_id=$1 AND (x.updated_at AT TIME ZONE c.timezone)::date < $2::date
            AND NOT EXISTS (SELECT FROM finance_invoice WHERE customer_id=x.id)
            AND NOT EXISTS (SELECT FROM finance_estimate WHERE customer_id=x.id)
            AND NOT EXISTS (SELECT FROM finance_recurring WHERE customer_id=x.id)"],
        DataType::FinanceDrafts=> &["SELECT i.id FROM finance_invoice i JOIN company c ON c.id=i.company_id
            WHERE i.company_id=$1 AND i.status='draft' AND (i.updated_at AT TIME ZONE c.timezone)::date < $2::date",
            "SELECT e.id FROM finance_estimate e JOIN company c ON c.id=e.company_id
            WHERE e.company_id=$1 AND e.status='draft' AND (e.updated_at AT TIME ZONE c.timezone)::date < $2::date"],
        _=>return Err(ActionError::Invalid),
    };
    let mut count = 0i64;
    for (index, query) in queries.iter().enumerate() {
        if !remove {
            let sql = format!("SELECT count(*) FROM ({query}) AS eligible");
            count += sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql))
                .bind(company)
                .bind(&cutoff)
                .fetch_one(&mut **tx)
                .await?;
            continue;
        }
        let statement = match kind {
            DataType::FinanceInvoices => {
                // Lock parents before removing any dependent records.
                // Keep the selected invoice set fixed while removing dependants.
                let ids = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
                    "{query} ORDER BY i.id FOR UPDATE OF i"
                )))
                .bind(company)
                .bind(&cutoff)
                .fetch_all(&mut **tx)
                .await?;
                for sql in [
                    "DELETE FROM finance_reminder WHERE invoice_id=ANY($1)",
                    "DELETE FROM finance_payment WHERE invoice_id=ANY($1)",
                    "DELETE FROM finance_invoice_overdue WHERE invoice_id=ANY($1)",
                    "DELETE FROM finance_invoice_email WHERE invoice_id=ANY($1)",
                ] {
                    sqlx::query(sql).bind(&ids).execute(&mut **tx).await?;
                }
                let deleted=sqlx::query("DELETE FROM finance_invoice WHERE company_id=$1 AND id=ANY($2) AND status='issued' AND issued_on<$3::date")
                    .bind(company).bind(&ids).bind(&cutoff).execute(&mut **tx).await?;
                count +=
                    i64::try_from(deleted.rows_affected()).map_err(|_| ActionError::TooLarge)?;
                continue;
            }
            DataType::FinanceEmailAddresses => {
                "UPDATE finance_invoice_email SET to_address='erased@erased.invalid' WHERE status<>'queued' AND to_address<>'erased@erased.invalid' AND id"
            }
            DataType::FinanceUnusedCustomers => "DELETE FROM finance_customer WHERE id",
            DataType::FinanceDrafts if index == 0 => {
                "DELETE FROM finance_invoice WHERE status='draft' AND id"
            }
            DataType::FinanceDrafts => "DELETE FROM finance_estimate WHERE status='draft' AND id",
            _ => return Err(ActionError::Invalid),
        };
        let result = sqlx::query(sqlx::AssertSqlSafe(format!("{statement} IN ({query})")))
            .bind(company)
            .bind(&cutoff)
            .execute(&mut **tx)
            .await?;
        count += i64::try_from(result.rows_affected()).map_err(|_| ActionError::TooLarge)?;
    }
    Ok(Preview {
        days,
        cutoff,
        count,
    })
}

pub async fn preview(ctx: &Ctx<'_>, kind: DataType) -> Result<Preview, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.edit", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let company = actor_company(access.actor, &mut tx).await?;
    let preview = eligible(&mut tx, company, kind, false).await?;
    tx.commit().await?;
    Ok(preview)
}

pub enum Outcome {
    Preview(Preview),
    Removed(Uuid),
}

pub async fn purge(ctx: &Ctx<'_>, input: Input) -> Result<Outcome, ActionError> {
    if input.confirm_count.is_none() {
        return preview(ctx, input.data_type).await.map(Outcome::Preview);
    }
    backbone_core::actions::run::<Purge>(ctx, input)
        .await
        .map(Outcome::Removed)
}

struct Purge;
impl Action for Purge {
    const NAME: &'static str = "finance.retention_purge";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Input;
    type Output = Uuid;
    async fn authorize(access: &Access, _: &Input, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }
    async fn execute(
        access: &Access,
        input: Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let before = eligible(tx, company, input.data_type, false).await?;
        if Some(before.count) != input.confirm_count {
            return Err(ActionError::Confirmation);
        }
        sqlx::query("SELECT set_config('app.finance_purge',$1,true)")
            .bind(company.to_string())
            .execute(&mut **tx)
            .await?;
        let result = eligible(tx, company, input.data_type, true).await?;
        if result.count != before.count || result.cutoff != before.cutoff {
            return Err(ActionError::Conflict);
        }
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO finance_retention_run (id,created_by,company_id,data_type,cut_off,record_count,reason) VALUES ($1,$2,$3,$4,$5::date,$6,$7)")
            .bind(id).bind(access.actor).bind(company).bind(input.data_type.as_str()).bind(result.cutoff).bind(result.count).bind(input.reason.trim()).execute(&mut **tx).await?;
        Ok((
            id,
            vec![Event {
                kind: "finance.retention_purged",
                subject: id,
            }],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::tests::{draft_invoice, new_customer};
    use crate::testing::*;
    use backbone_core::actions::run;

    #[sqlx::test(migrations = "../../../migrations/core")]
    async fn invoices_and_credits_age_together_under_app_grants(pool: sqlx::PgPool) {
        use crate::actions::tests::counts;
        fixture(&pool, "all").await;
        let customer = new_customer(&pool, &OWNER_HASH, "Sample").await;
        let invoice = draft_invoice(&pool, &OWNER_HASH, customer).await;
        sqlx::query("UPDATE finance_invoice SET status='issued',number='TEST1',issued_on=current_date-500 WHERE id=$1").bind(invoice).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO finance_invoice(id,created_by,company_id,owner_id,customer_id,kind,status,credits_invoice_id,number,currency,reverse_charge,issued_on,net_minor,vat_minor,gross_minor)
          SELECT gen_random_uuid(),created_by,company_id,owner_id,customer_id,'credit','issued',id,'TEST2',currency,reverse_charge,current_date-200,0,0,0 FROM finance_invoice WHERE id=$1").bind(invoice).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO retention_rule(id,created_by,data_type,retention_days,in_force,enabled) VALUES(gen_random_uuid(),$1,'finance_invoices',365,true,true) ON CONFLICT(data_type) DO UPDATE SET in_force=true,enabled=true,retention_days=365").bind(OWNER).execute(&pool).await.unwrap();
        let app = as_app(&pool).await;
        let owner = ctx(&app, &OWNER_HASH);
        let kind = DataType::FinanceInvoices;
        assert_eq!(preview(&owner, kind).await.unwrap().count, 0);
        sqlx::query(
            "UPDATE retention_rule SET retention_days=100 WHERE data_type='finance_invoices'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let before = counts(&pool).await;
        assert_eq!(preview(&owner, kind).await.unwrap().count, 2);
        assert_eq!(counts(&pool).await, before);
        assert!(
            sqlx::query("DELETE FROM finance_invoice WHERE id=$1")
                .bind(invoice)
                .execute(&app)
                .await
                .is_err()
        );
        run::<Purge>(
            &owner,
            Input {
                data_type: kind,
                confirm_count: Some(2),
                reason: "Confirmed test period".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            counts(&pool).await,
            (before.0 - 2, before.1 + 1, before.2 + 1)
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM finance_invoice_line")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
    }

    #[sqlx::test(migrations = "../../../migrations/core")]
    async fn db_guards_block_run_tampering_and_invoices_with_newer_credits(pool: sqlx::PgPool) {
        fixture(&pool, "all").await;
        let customer = new_customer(&pool, &OWNER_HASH, "Guarded").await;
        let invoice = draft_invoice(&pool, &OWNER_HASH, customer).await;
        sqlx::query(
            "UPDATE finance_invoice SET status='issued',number='G-1',issued_on=current_date-500 WHERE id=$1",
        )
        .bind(invoice)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO finance_invoice(id,created_by,company_id,owner_id,customer_id,kind,status,credits_invoice_id,number,currency,reverse_charge,issued_on,net_minor,vat_minor,gross_minor)
             SELECT gen_random_uuid(),created_by,company_id,owner_id,customer_id,'credit','issued',id,'G-C1',currency,reverse_charge,current_date-30,0,0,0
             FROM finance_invoice WHERE id=$1",
        )
        .bind(invoice)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO finance_payment(id,created_by,invoice_id,paid_on,amount_minor,method,reference)
             VALUES (gen_random_uuid(),$1,$2,current_date-490,100,'bank','ref')",
        )
        .bind(OWNER)
        .bind(invoice)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO retention_rule(id,created_by,data_type,retention_days,in_force,enabled)
             VALUES(gen_random_uuid(),$1,'finance_invoices',365,true,true),
                   (gen_random_uuid(),$1,'finance_drafts',365,false,false),
                   (gen_random_uuid(),$1,'sessions',365,false,false)
             ON CONFLICT(data_type) DO UPDATE SET in_force=EXCLUDED.in_force,enabled=EXCLUDED.enabled,retention_days=EXCLUDED.retention_days",
        )
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('app.finance_purge',$1,true)")
            .bind(COMPANY.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(
            sqlx::query("DELETE FROM finance_payment WHERE invoice_id=$1")
                .bind(invoice)
                .execute(&mut *tx)
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('app.finance_purge',$1,true)")
            .bind(COMPANY.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(
            sqlx::query("DELETE FROM finance_invoice WHERE id=$1")
                .bind(invoice)
                .execute(&mut *tx)
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
        let bad_type = sqlx::query(
            "INSERT INTO finance_retention_run(id,created_by,company_id,data_type,cut_off,record_count,reason)
             VALUES (gen_random_uuid(),$1,$2,'sessions',current_date-365,0,'Wrong category')",
        )
        .bind(OWNER)
        .bind(COMPANY)
        .execute(&pool)
        .await
        .unwrap_err();
        assert!(
            bad_type
                .to_string()
                .contains("finance_retention_run_data_type_check"),
            "{bad_type}"
        );
        let run_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO finance_retention_run(id,created_by,company_id,data_type,cut_off,record_count,reason)
             VALUES ($1,$2,$3,'finance_drafts',current_date-365,0,'Recorded cleanup')",
        )
        .bind(run_id)
        .bind(OWNER)
        .bind(COMPANY)
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            sqlx::query("UPDATE finance_retention_run SET reason='Tampered' WHERE id=$1")
                .bind(run_id)
                .execute(&pool)
                .await
                .is_err()
        );
        assert!(
            sqlx::query("DELETE FROM finance_retention_run WHERE id=$1")
                .bind(run_id)
                .execute(&pool)
                .await
                .is_err()
        );
    }

    #[sqlx::test(migrations = "../../../migrations/core")]
    async fn clear_only_old_settled_addresses_and_unreferenced_customers(pool: sqlx::PgPool) {
        fixture(&pool, "all").await;
        let used = new_customer(&pool, &OWNER_HASH, "Current").await;
        let unused = new_customer(&pool, &OWNER_HASH, "Former").await;
        let invoice = draft_invoice(&pool, &OWNER_HASH, used).await;
        sqlx::query("UPDATE finance_customer SET updated_at=now()-interval '3 years'")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO finance_invoice_email(id,created_by,invoice_id,to_address,status,created_at)
          SELECT gen_random_uuid(),$1,$2,'sample@example.invalid',s,now()-interval '3 years' FROM unnest(ARRAY['failed','queued']) AS s").bind(OWNER).bind(invoice).execute(&pool).await.unwrap();
        let app = as_app(&pool).await;
        let owner = ctx(&app, &OWNER_HASH);
        for kind in [
            DataType::FinanceEmailAddresses,
            DataType::FinanceUnusedCustomers,
        ] {
            sqlx::query("INSERT INTO retention_rule(id,created_by,data_type,retention_days,in_force,enabled) VALUES(gen_random_uuid(),$1,$2,365,true,true) ON CONFLICT(data_type) DO UPDATE SET in_force=true,enabled=true,retention_days=365").bind(OWNER).bind(kind.as_str()).execute(&pool).await.unwrap();
            assert_eq!(preview(&owner, kind).await.unwrap().count, 1);
            let form = vec![
                ("data_type".into(), kind.as_str().into()),
                ("reason".into(), "Test confirmation".into()),
                ("confirm_count".into(), " 1 ".into()),
            ];
            let mut extra = form.clone();
            extra.push(("unexpected".into(), "nope".into()));
            assert_eq!(
                crate::screens::act(&owner, "retention_purge", &extra).await,
                Err(ActionError::Invalid)
            );
            crate::screens::act(&owner, "retention_purge", &form)
                .await
                .unwrap();
            assert_eq!(preview(&owner, kind).await.unwrap().count, 0);
        }
        assert_ne!(unused, used);
        assert_eq!(
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM finance_customer")
                .fetch_all(&pool)
                .await
                .unwrap(),
            vec![used]
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT to_address FROM finance_invoice_email ORDER BY status"
            )
            .fetch_all(&pool)
            .await
            .unwrap(),
            vec!["erased@erased.invalid", "sample@example.invalid"]
        );
    }

    #[sqlx::test(migrations = "../../../migrations/core")]
    async fn manual_cleanup_recounts_and_keeps_recent_drafts(pool: sqlx::PgPool) {
        fixture(&pool, "all").await;
        let customer = new_customer(&pool, &OWNER_HASH, "Sample").await;
        let old = draft_invoice(&pool, &OWNER_HASH, customer).await;
        let recent = draft_invoice(&pool, &OWNER_HASH, customer).await;
        sqlx::query("UPDATE finance_invoice SET updated_at=now()-interval '3 years' WHERE id=$1")
            .bind(old)
            .execute(&pool)
            .await
            .unwrap();
        let kind = DataType::FinanceDrafts;
        let owner = ctx(&pool, &OWNER_HASH);
        assert!(matches!(
            preview(&owner, kind).await,
            Err(ActionError::Conflict)
        ));
        sqlx::query("INSERT INTO retention_rule(id,created_by,data_type,retention_days,in_force,enabled)
            VALUES(gen_random_uuid(),$1,'finance_drafts',365,true,true) ON CONFLICT(data_type) DO UPDATE SET in_force=true,enabled=true,retention_days=365").bind(OWNER).execute(&pool).await.unwrap();
        let input = |confirm_count| Input {
            data_type: kind,
            confirm_count: Some(confirm_count),
            reason: "Approved test cleanup".into(),
        };
        assert_eq!(
            run::<Purge>(&ctx(&pool, &OUTSIDER_HASH), input(1)).await,
            Err(ActionError::Denied)
        );
        assert_eq!(preview(&owner, kind).await.unwrap().count, 1);
        assert_eq!(
            run::<Purge>(&owner, input(2)).await,
            Err(ActionError::Confirmation)
        );
        assert_eq!(preview(&owner, kind).await.unwrap().count, 1);
        let request = Input {
            confirm_count: None,
            ..input(1)
        };
        assert!(matches!(
            purge(&owner, request).await,
            Ok(Outcome::Preview(Preview { count: 1, .. }))
        ));
        let screen = crate::screens::screen(&owner, "retention").await.unwrap();
        assert!(screen.blocks.iter().any(|b| matches!(
            b,
            backbone_core::screens::Block::Form {
                action: "retention_purge",
                ..
            }
        )));
        run::<Purge>(&owner, input(1)).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM finance_invoice")
                .fetch_all(&pool)
                .await
                .unwrap(),
            vec![recent]
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM finance_retention_run")
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
    }
}
