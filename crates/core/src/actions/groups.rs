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

async fn actor_company(actor: Uuid, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    sqlx::query_scalar!(
        "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
        actor
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)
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
        input: &GroupInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let company_id = actor_company(access.actor, tx).await?;
        if let Some(id) = input.id {
            sqlx::query_scalar!(
                r#"SELECT g.id
                   FROM "group" g
                   JOIN person creator ON creator.id = g.created_by
                   WHERE g.id = $1 AND creator.company_id = $2
                   FOR UPDATE OF g"#,
                id,
                company_id
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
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
        let actor_company = actor_company(access.actor, tx).await?;
        let known = sqlx::query!(
            r#"SELECT EXISTS(
                          SELECT 1 FROM "group" g
                          JOIN person creator ON creator.id = g.created_by
                          WHERE g.id=$1 AND creator.company_id=$3
                      ) AS "group!",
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

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: Uuid,
    pub name: String,
    pub status: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct GroupRow {
    pub id: Uuid,
    pub name: String,
    pub members: Vec<Member>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct GroupPerson {
    pub id: Uuid,
    pub name: String,
    pub status: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct GroupsBoard {
    pub groups: Vec<GroupRow>,
    pub people: Vec<GroupPerson>,
}

async fn load_groups(company_id: Uuid, tx: &mut Tx<'_>) -> Result<Vec<GroupRow>, ActionError> {
    let groups = sqlx::query!(
        r#"SELECT g.id, g.name
           FROM "group" g
           JOIN person creator ON creator.id=g.created_by
           WHERE creator.company_id=$1
           ORDER BY lower(g.name), g.id"#,
        company_id
    )
    .fetch_all(&mut **tx)
    .await?;
    let group_ids: Vec<Uuid> = groups.iter().map(|g| g.id).collect();
    let members = sqlx::query!(
        "SELECT m.group_id, p.id, p.name, p.status
         FROM group_member m
         JOIN person p ON p.id=m.person_id
         WHERE m.group_id=ANY($1) AND p.company_id=$2 AND p.anonymized_at IS NULL
         ORDER BY lower(p.name), p.id",
        &group_ids,
        company_id
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(groups
        .into_iter()
        .map(|g| GroupRow {
            members: members
                .iter()
                .filter(|m| m.group_id == g.id)
                .map(|m| Member {
                    id: m.id,
                    name: m.name.clone(),
                    status: m.status.clone(),
                })
                .collect(),
            id: g.id,
            name: g.name,
        })
        .collect())
}

async fn load_people(company_id: Uuid, tx: &mut Tx<'_>) -> Result<Vec<GroupPerson>, ActionError> {
    let rows = sqlx::query!(
        "SELECT id, name, status
         FROM person
         WHERE company_id=$1 AND anonymized_at IS NULL
         ORDER BY lower(name), id
         LIMIT 1000",
        company_id
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| GroupPerson {
            id: r.id,
            name: r.name,
            status: r.status,
        })
        .collect())
}

/// Same-company groups with their same-company non-erased members, by name.
pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<GroupRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", Save::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let company_id = actor_company(access.actor, &mut tx).await?;
    let rows = load_groups(company_id, &mut tx).await?;
    tx.commit().await?;
    Ok(rows)
}

/// Same-company groups and same-company non-erased staff choices for `/admin/groups`.
pub async fn board(ctx: &Ctx<'_>) -> Result<GroupsBoard, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", Save::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let company_id = actor_company(access.actor, &mut tx).await?;
    let groups = load_groups(company_id, &mut tx).await?;
    let people = load_people(company_id, &mut tx).await?;
    tx.commit().await?;
    Ok(GroupsBoard { groups, people })
}
