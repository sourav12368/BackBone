use super::*;

pub struct Deactivate;

impl Validate for Uuid {
    fn validate(&self) -> Result<(), ActionError> {
        if self.is_nil() {
            Err(ActionError::Invalid)
        } else {
            Ok(())
        }
    }
}

impl Action for Deactivate {
    const NAME: &'static str = "core.person_deactivate";
    const CAPABILITY: &'static str = "admin.people";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = Uuid;
    type Output = ();

    async fn authorize(
        access: &Access,
        target: &Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All || *target == access.actor {
            return Err(ActionError::Denied);
        }
        let actor_company =
            sqlx::query_scalar!("SELECT company_id FROM person WHERE id = $1", access.actor)
                .fetch_one(&mut **tx)
                .await?;
        let person = sqlx::query!(
            r#"SELECT status, anonymized_at IS NOT NULL AS "erased!"
               FROM person
               WHERE id = $1 AND company_id = $2
               FOR UPDATE"#,
            target,
            actor_company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        if person.erased || person.status == "inactive" {
            return Err(ActionError::Denied);
        }
        let is_owner = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                SELECT 1 FROM person_role pr JOIN role r ON r.id = pr.role_id
                WHERE pr.person_id = $1 AND r.superadmin
            ) AS "owner!""#,
            target
        )
        .fetch_one(&mut **tx)
        .await?;
        if is_owner {
            let other_active_owner = sqlx::query_scalar!(
                r#"SELECT EXISTS (
                    SELECT 1
                    FROM person p
                    JOIN person_role pr ON pr.person_id = p.id
                    JOIN role r ON r.id = pr.role_id
                    WHERE p.company_id = $1
                      AND p.id <> $2
                      AND p.status = 'active'
                      AND p.anonymized_at IS NULL
                      AND r.superadmin
                ) AS "other!""#,
                actor_company,
                target
            )
            .fetch_one(&mut **tx)
            .await?;
            if !other_active_owner {
                return Err(ActionError::Denied);
            }
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        target: Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let changed = sqlx::query!(
            "UPDATE person SET status = 'inactive', updated_at = now()
             WHERE id = $1
               AND company_id = (SELECT company_id FROM person WHERE id = $2)
               AND anonymized_at IS NULL
               AND status <> 'inactive'",
            target,
            access.actor
        )
        .execute(&mut **tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(ActionError::Denied);
        }
        invitation::cancel(tx, target).await?;
        sqlx::query!("DELETE FROM password_reset WHERE person_id=$1", target)
            .execute(&mut **tx)
            .await?;
        sqlx::query!("DELETE FROM session WHERE person_id = $1", target)
            .execute(&mut **tx)
            .await?;
        Ok((
            (),
            vec![Event {
                kind: "person.deactivated",
                subject: target,
            }],
        ))
    }
}
