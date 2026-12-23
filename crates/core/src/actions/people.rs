//! Admin people management: invite a person and list everyone in the company.
//! Deactivate and remove (erase) live in their own modules.

use super::*;
use serde::Deserialize;

const NAME_MAX: usize = 120;
const EMAIL_MAX: usize = 254;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct InviteInput {
    pub name: String,
    pub email: String,
}

fn plausible_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.len() <= 64
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
        && !email.contains(char::is_whitespace)
        && !email.chars().any(char::is_control)
        && !email.contains(['<', '>', ',', ';', '"'])
        && email.matches('@').count() == 1
}

impl Validate for InviteInput {
    fn validate(&self) -> Result<(), ActionError> {
        let name = self.name.trim();
        if name.is_empty()
            || name.chars().count() > NAME_MAX
            || name.chars().any(char::is_control)
            || self.email.len() > EMAIL_MAX
            || self.email.chars().any(char::is_control)
            || !plausible_email(self.email.trim())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Invite;

impl Action for Invite {
    const NAME: &'static str = "core.person_invite";
    const CAPABILITY: &'static str = "admin.people";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = InviteInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        _: &InviteInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: InviteInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let id = Uuid::now_v7();
        let created = sqlx::query!(
            "INSERT INTO person (id, created_by, company_id, name, email, status)
             SELECT $1, $2, p.company_id, $3, lower($4), 'invited'
             FROM person p
             WHERE p.id = $2
             ON CONFLICT DO NOTHING",
            id,
            access.actor,
            input.name.trim(),
            input.email.trim()
        )
        .execute(&mut **tx)
        .await?;
        if created.rows_affected() != 1 {
            return Err(ActionError::Conflict);
        }
        invitation::queue(tx, access.actor, id).await?;
        Ok((
            id,
            vec![Event {
                kind: "person.invited",
                subject: id,
            }],
        ))
    }
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct PersonRow {
    pub id: Uuid,
    pub name: String,
    pub email: String,
    pub status: String,
    pub roles: Vec<String>,
    pub is_owner: bool,
    pub held: bool,
}

/// Everyone in the caller's company who has not been erased, newest first, along with the caller's id.
pub async fn list_for_admin(ctx: &Ctx<'_>) -> Result<(Uuid, Vec<PersonRow>), ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", Invite::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let rows = sqlx::query!(
        r#"SELECT p.id, p.name, p.email, p.status,
            EXISTS (
                SELECT 1 FROM person_role pr
                JOIN role r ON r.id = pr.role_id
                WHERE pr.person_id = p.id AND r.superadmin
            ) AS "is_owner!",
            COALESCE(
                (SELECT h.held FROM person_hold h
                 WHERE h.person_id = p.id
                 ORDER BY h.created_at DESC, h.id DESC
                 LIMIT 1),
                false
            ) AS "held!",
            COALESCE((SELECT array_agg(r.name ORDER BY r.name) FROM person_role pr
                      JOIN role r ON r.id = pr.role_id WHERE pr.person_id = p.id),
                     '{}') AS "roles!"
           FROM person p
           WHERE p.anonymized_at IS NULL
             AND p.company_id = (SELECT company_id FROM person WHERE id = $1)
           ORDER BY p.created_at DESC, p.id DESC LIMIT 1000"#,
        access.actor
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let list = rows
        .into_iter()
        .map(|r| PersonRow {
            id: r.id,
            name: r.name,
            email: r.email,
            status: r.status,
            roles: r.roles,
            is_owner: r.is_owner,
            held: r.held,
        })
        .collect();
    Ok((access.actor, list))
}

/// Everyone in the company who has not been erased, newest first.
pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<PersonRow>, ActionError> {
    list_for_admin(ctx).await.map(|(_, rows)| rows)
}
