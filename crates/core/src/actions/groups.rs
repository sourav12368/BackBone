//! Admin groups: a named set of people, used for exceptions on top of roles.
//! This module manages the name and the membership only. Group grants and any
//! inheritance between groups are not touched here.

use super::*;
use serde::Deserialize;

const NAME_MAX: usize = 60;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct GroupInput {
    /// `None` creates a group; `Some` renames that group.
    pub id: Option<Uuid>,
    pub name: String,
}

impl Validate for GroupInput {
    fn validate(&self) -> Result<(), ActionError> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > NAME_MAX || name.chars().any(char::is_control)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "core.group_save";
    const CAPABILITY: &'static str = "admin.roles";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = GroupInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        _: &GroupInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: GroupInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let name = input.name.trim();
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let clash = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM "group" WHERE lower(name)=lower($1) AND id<>$2) AS "e!""#,
            name,
            id
        )
        .fetch_one(&mut **tx)
        .await?;
        if clash {
            return Err(ActionError::Conflict);
        }
        if input.id.is_some() {
            let renamed = sqlx::query!(
                r#"UPDATE "group" SET name=$1, updated_at=now() WHERE id=$2"#,
                name,
                id
            )
            .execute(&mut **tx)
            .await?;
            if renamed.rows_affected() != 1 {
                return Err(ActionError::NotFound);
            }
        } else {
            sqlx::query!(
                r#"INSERT INTO "group" (id, created_by, name) VALUES ($1,$2,$3)"#,
                id,
                access.actor,
                name
            )
            .execute(&mut **tx)
            .await?;
        }
        Ok((
            id,
            vec![Event {
                kind: "group.changed",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct MemberInput {
    pub group: Uuid,
    pub person: Uuid,
    /// `true` adds the person, `false` removes them.
    pub member: bool,
}

impl Validate for MemberInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.group.is_nil() || self.person.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct SetMember;

impl Action for SetMember {
    const NAME: &'static str = "core.group_member_set";
    const CAPABILITY: &'static str = "admin.roles";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = MemberInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &MemberInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let actor_company = sqlx::query_scalar!(
            "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
            access.actor
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        let known = sqlx::query!(
            r#"SELECT EXISTS(SELECT 1 FROM "group" WHERE id=$1) AS "group!",
                      EXISTS(
                          SELECT 1 FROM person WHERE id=$2 AND company_id=$3 AND anonymized_at IS NULL
                      ) AS "person!""#,
            input.group,
            input.person,
            actor_company
        )
        .fetch_one(&mut **tx)
        .await?;
        if !known.group || !known.person {
            return Err(ActionError::NotFound);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: MemberInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let changed = if input.member {
            sqlx::query!(
                "INSERT INTO group_member (id, created_by, group_id, person_id)
                 VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
                Uuid::now_v7(),
                access.actor,
                input.group,
                input.person
            )
            .execute(&mut **tx)
            .await?
        } else {
            sqlx::query!(
                "DELETE FROM group_member WHERE group_id=$1 AND person_id=$2",
                input.group,
                input.person
            )
            .execute(&mut **tx)
            .await?
        };
        if changed.rows_affected() != 1 {
            return Err(ActionError::Conflict);
        }
        Ok((
            (),
            vec![Event {
                kind: "group.member_changed",
                subject: input.group,
            }],
        ))
    }
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: Uuid,
    pub name: String,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct GroupRow {
    pub id: Uuid,
    pub name: String,
    pub members: Vec<Member>,
}

/// All groups with their members, by name. Erased people are left out.
pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<GroupRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", Save::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let actor_company = sqlx::query_scalar!(
        "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
        access.actor
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::Denied)?;
    let groups = sqlx::query!(r#"SELECT id, name FROM "group" ORDER BY lower(name), id"#)
        .fetch_all(&mut *tx)
        .await?;
    let members = sqlx::query!(
        "SELECT m.group_id, p.id, p.name FROM group_member m
         JOIN person p ON p.id=m.person_id
         WHERE p.company_id=$1 AND p.anonymized_at IS NULL
         ORDER BY lower(p.name), p.id",
        actor_company
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(groups
        .into_iter()
        .map(|g| GroupRow {
            members: members
                .iter()
                .filter(|m| m.group_id == g.id)
                .map(|m| Member {
                    id: m.id,
                    name: m.name.clone(),
                })
                .collect(),
            id: g.id,
            name: g.name,
        })
        .collect())
}
