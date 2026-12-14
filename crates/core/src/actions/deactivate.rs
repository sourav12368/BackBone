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
        let protected = sqlx::query_scalar!(
            r#"SELECT EXISTS (
            SELECT 1 FROM person_role pr JOIN role r ON r.id = pr.role_id
            WHERE pr.person_id = $1 AND r.superadmin
        ) AS "protected!""#,
            target
        )
        .fetch_one(&mut **tx)
        .await?;
        if protected {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        _: &Access,
        target: Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let changed = sqlx::query!("UPDATE person SET status = 'inactive', updated_at = now() WHERE id = $1 AND status <> 'inactive'", target)
            .execute(&mut **tx).await?;
        if changed.rows_affected() != 1 {
            return Err(ActionError::Denied);
        }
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
