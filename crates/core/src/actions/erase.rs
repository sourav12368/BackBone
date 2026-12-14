use super::*;

pub struct Erase;

impl Action for Erase {
    const NAME: &'static str = "core.person_erase";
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
        let protected = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                SELECT 1 FROM person_role pr JOIN role r ON r.id=pr.role_id
                WHERE pr.person_id=$1 AND r.superadmin
            )",
        )
        .bind(target)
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
        let erased_email = format!("erased+{}@example.invalid", Uuid::now_v7());
        let changed = sqlx::query(
            "UPDATE person
             SET name='Erased person',email=$2,status='inactive',locale=NULL,
                 created_by=$3,updated_at=clock_timestamp(),anonymized_at=clock_timestamp()
             WHERE id=$1 AND anonymized_at IS NULL",
        )
        .bind(target)
        .bind(erased_email)
        .bind(reset::SYSTEM)
        .execute(&mut **tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(ActionError::Denied);
        }

        sqlx::query("DELETE FROM password_reset WHERE person_id=$1")
            .bind(target)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM session WHERE person_id=$1")
            .bind(target)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM credential WHERE person_id=$1")
            .bind(target)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM totp WHERE person_id=$1")
            .bind(target)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM person_role WHERE person_id=$1")
            .bind(target)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM team_member WHERE person_id=$1")
            .bind(target)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM group_member WHERE person_id=$1")
            .bind(target)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM person_grant WHERE person_id=$1")
            .bind(target)
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "UPDATE team SET manager_id=NULL,updated_at=clock_timestamp() WHERE manager_id=$1",
        )
        .bind(target)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE consent
             SET person_id=NULL,withdrawn_at=COALESCE(withdrawn_at,clock_timestamp()),
                 anonymized_at=clock_timestamp(),updated_at=clock_timestamp()
             WHERE person_id=$1",
        )
        .bind(target)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE event
             SET created_by=$2,subject=$2,payload='{}'::jsonb,error=NULL,updated_at=clock_timestamp()
             WHERE created_by=$1 OR subject=$1",
        )
        .bind(target)
        .bind(reset::SYSTEM)
        .execute(&mut **tx)
        .await?;

        Ok((
            (),
            vec![Event {
                kind: "person.erased",
                subject: target,
            }],
        ))
    }
}

pub async fn erase(ctx: &Ctx<'_>, target: Uuid) -> Result<(), ActionError> {
    run::<Erase>(ctx, target).await
}
