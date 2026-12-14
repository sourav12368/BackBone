use super::*;
use sqlx::FromRow;

#[derive(Debug, Serialize)]
pub struct PersonExport {
    pub exported_at: String,
    pub person: Person,
    pub company: Company,
    pub credential: Option<CredentialMetadata>,
    pub authenticator: Option<AuthenticatorMetadata>,
    pub roles: Vec<RoleMembership>,
    pub teams: Vec<TeamMembership>,
    pub groups: Vec<GroupMembership>,
    pub permissions: Vec<Permission>,
    pub sessions: Vec<SessionMetadata>,
    pub events: Vec<EventMetadata>,
    pub activity: Vec<ActivityMetadata>,
    pub consents: Vec<Consent>,
    pub password_resets: Vec<PasswordResetMetadata>,
    pub password_reset_history: Vec<PasswordResetStatus>,
}

#[derive(Debug, Serialize, FromRow)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub email: String,
    pub status: String,
    pub locale: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct Company {
    pub id: String,
    pub name: String,
    pub country: String,
    pub locale: String,
    pub timezone: String,
    pub currency: String,
    pub week_start: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct CredentialMetadata {
    pub created_at: String,
    pub password_updated_at: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct AuthenticatorMetadata {
    pub enrolled_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct RoleMembership {
    pub role_id: String,
    pub role_name: String,
    pub superadmin: String,
    pub joined_at: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct TeamMembership {
    pub team_id: String,
    pub team_name: String,
    pub relationship: String,
    pub archived: String,
    pub joined_at: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct GroupMembership {
    pub group_id: String,
    pub group_name: String,
    pub joined_at: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct Permission {
    pub source_kind: String,
    pub source_name: String,
    pub capability: String,
    pub scope: String,
    pub granted_at: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct SessionMetadata {
    pub created_at: String,
    pub expires_at: String,
    pub active: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct EventMetadata {
    pub id: String,
    pub kind: String,
    pub occurred_at: String,
    pub processed_at: Option<String>,
    pub relationship: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct ActivityMetadata {
    pub id: String,
    pub action: String,
    pub occurred_at: String,
    pub relationship: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct Consent {
    pub id: String,
    pub purpose: String,
    pub source: String,
    pub notice_version: String,
    pub given_at: String,
    pub withdrawn_at: Option<String>,
    pub anonymized_at: Option<String>,
}

/// Safe lifecycle metadata for the caller's current reset request.
/// Cryptographic material, leases and worker scheduling state are deliberately absent.
#[derive(Debug, Serialize, FromRow)]
pub struct PasswordResetMetadata {
    pub requested_at: String,
    pub updated_at: String,
    pub expires_at: String,
    pub request_status: String,
    pub delivery_status: String,
}

/// Allowlisted reset lifecycle events for the caller only; event payloads are never read.
#[derive(Debug, Serialize, FromRow)]
pub struct PasswordResetStatus {
    pub occurred_at: String,
    pub status: String,
}

#[derive(serde::Deserialize)]
struct ExportInput;
impl Validate for ExportInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

struct Export;
impl Action for Export {
    const NAME: &'static str = "core.person_export";
    const CAPABILITY: &'static str = "self";
    const AUTHORITY: AuthorityKind = AuthorityKind::SelfSession;
    const CHANGES_ACCESS: bool = false;
    type Input = ExportInput;
    type Output = PersonExport;

    async fn authorize(
        access: &Access,
        _: &ExportInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::Own {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        _: ExportInput,
        tx: &mut Tx<'_>,
    ) -> Result<(PersonExport, Vec<Event>), ActionError> {
        Ok((build(access.actor, access.actor, tx).await?, Vec::new()))
    }
}

/// Export one person of the caller's company. Shared by the self and admin
/// exports so the two can never drift; the caller decides who may run it.
/// The most rows one section of a personal-data export may hold. A larger result
/// is refused, never silently cut: a partial export would look complete.
pub const EXPORT_ROW_CAP: usize = 10_000;

/// One more than the cap, so an over-size section is noticed without reading it all.
const FETCH_LIMIT: i64 = EXPORT_ROW_CAP as i64 + 1;

fn capped<T>(rows: Vec<T>) -> Result<Vec<T>, ActionError> {
    if rows.len() > EXPORT_ROW_CAP {
        return Err(ActionError::TooLarge);
    }
    Ok(rows)
}

async fn build(actor: Uuid, id: Uuid, tx: &mut Tx<'_>) -> Result<PersonExport, ActionError> {
    let company_id = sqlx::query_scalar::<_, Uuid>("SELECT company_id FROM person WHERE id=$1")
        .bind(actor)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
    let person = sqlx::query_as::<_, Person>(
        "SELECT id::text AS id,name,email,status,locale,
                created_at::text AS created_at,updated_at::text AS updated_at
         FROM person WHERE id=$1 AND company_id=$2",
    )
    .bind(id)
    .bind(company_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)?;
    let company = sqlx::query_as::<_, Company>(
        "SELECT c.id::text AS id,c.name,c.country::text AS country,c.locale,
                c.timezone,c.currency::text AS currency,c.week_start::text AS week_start
         FROM company c JOIN person p ON p.company_id=c.id WHERE p.id=$1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    let credential = sqlx::query_as::<_, CredentialMetadata>(
        "SELECT created_at::text AS created_at,updated_at::text AS password_updated_at
         FROM credential WHERE person_id=$1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let authenticator = sqlx::query_as::<_, AuthenticatorMetadata>(
        "SELECT created_at::text AS enrolled_at,updated_at::text AS updated_at
         FROM totp WHERE person_id=$1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let roles = sqlx::query_as::<_, RoleMembership>(
        "SELECT r.id::text AS role_id,r.name AS role_name,r.superadmin::text AS superadmin,
                pr.created_at::text AS joined_at
         FROM person_role pr JOIN role r ON r.id=pr.role_id
         WHERE pr.person_id=$1 ORDER BY r.name
         LIMIT $2",
    )
    .bind(id)
    .bind(FETCH_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    let roles = capped(roles)?;
    let teams = sqlx::query_as::<_, TeamMembership>(
        "SELECT t.id::text AS team_id,t.name AS team_name,
                CASE WHEN t.manager_id=$1 THEN 'manager' ELSE 'member' END AS relationship,
                t.archived::text AS archived,
                COALESCE(tm.created_at,t.created_at)::text AS joined_at
         FROM team t LEFT JOIN team_member tm
            ON tm.team_id=t.id AND tm.person_id=$1
         WHERE t.manager_id=$1 OR tm.person_id=$1
         ORDER BY t.name
         LIMIT $2",
    )
    .bind(id)
    .bind(FETCH_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    let teams = capped(teams)?;
    let groups = sqlx::query_as::<_, GroupMembership>(
        "SELECT g.id::text AS group_id,g.name AS group_name,
                gm.created_at::text AS joined_at
         FROM group_member gm JOIN \"group\" g ON g.id=gm.group_id
         WHERE gm.person_id=$1 ORDER BY g.name
         LIMIT $2",
    )
    .bind(id)
    .bind(FETCH_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    let groups = capped(groups)?;
    let permissions = sqlx::query_as::<_, Permission>(
        "SELECT source_kind,source_name,capability,scope,granted_at FROM (
            SELECT 'role'::text AS source_kind,r.name AS source_name,
                   rg.capability,rg.scope,rg.created_at::text AS granted_at
            FROM person_role pr JOIN role r ON r.id=pr.role_id
            JOIN role_grant rg ON rg.role_id=r.id WHERE pr.person_id=$1
            UNION ALL
            SELECT 'role_denial'::text,r.name,rd.capability,'off'::text,rd.created_at::text
            FROM person_role pr JOIN role r ON r.id=pr.role_id
            JOIN role_deny rd ON rd.role_id=r.id WHERE pr.person_id=$1
            UNION ALL
            SELECT 'group'::text,g.name,gg.capability,gg.scope,gg.created_at::text
            FROM group_member gm JOIN \"group\" g ON g.id=gm.group_id
            JOIN group_grant gg ON gg.group_id=g.id WHERE gm.person_id=$1
            UNION ALL
            SELECT 'person'::text,''::text,pg.capability,pg.scope,pg.created_at::text
            FROM person_grant pg WHERE pg.person_id=$1
         ) grants ORDER BY source_kind,source_name,capability
         LIMIT $2",
    )
    .bind(id)
    .bind(FETCH_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    let permissions = capped(permissions)?;
    let sessions = sqlx::query_as::<_, SessionMetadata>(
        "SELECT created_at::text AS created_at,expires_at::text AS expires_at,
                (expires_at>clock_timestamp())::text AS active
         FROM session WHERE person_id=$1 ORDER BY created_at
         LIMIT $2",
    )
    .bind(id)
    .bind(FETCH_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    let sessions = capped(sessions)?;
    let events = sqlx::query_as::<_, EventMetadata>(
        "SELECT id::text AS id,kind,created_at::text AS occurred_at,
                processed_at::text AS processed_at,
                CASE WHEN subject=$1 AND created_by=$1 THEN 'created_and_about_person'
                     WHEN subject=$1 THEN 'about_person'
                     ELSE 'created_by_person' END AS relationship
         FROM event WHERE subject=$1 OR created_by=$1 ORDER BY created_at
         LIMIT $2",
    )
    .bind(id)
    .bind(FETCH_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    let events = capped(events)?;
    let activity = sqlx::query_as::<_, ActivityMetadata>(
        "SELECT id::text AS id,action,at::text AS occurred_at,
                CASE WHEN actor=$1 AND subject=$1 AND created_by=$1 THEN 'created_performed_and_about_person'
                     WHEN actor=$1 AND subject=$1 THEN 'performed_and_about_person'
                     WHEN subject=$1 THEN 'about_person'
                     WHEN actor=$1 THEN 'performed_by_person'
                     ELSE 'created_by_person' END AS relationship
         FROM audit_entry
         WHERE actor=$1 OR subject=$1 OR created_by=$1
         ORDER BY at
         LIMIT $2",
    )
    .bind(id)
    .bind(FETCH_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    let activity = capped(activity)?;
    let consents = sqlx::query_as::<_, Consent>(
        "SELECT id::text AS id,purpose,source,notice_version,given_at::text AS given_at,
                withdrawn_at::text AS withdrawn_at,anonymized_at::text AS anonymized_at
         FROM consent WHERE person_id=$1 ORDER BY given_at
         LIMIT $2",
    )
    .bind(id)
    .bind(FETCH_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    // Only safe timestamps and derived statuses are selected. In particular, do not
    // project code_digest, outbox_enc, lease, attempts or next_attempt into the export.
    let password_resets = sqlx::query_as::<_, PasswordResetMetadata>(
        "SELECT r.created_at::text AS requested_at,
                r.updated_at::text AS updated_at,
                r.expires_at::text AS expires_at,
                CASE WHEN r.expires_at <= clock_timestamp() THEN 'expired'
                     ELSE 'active' END AS request_status,
                CASE
                    WHEN r.outbox_enc IS NOT NULL THEN 'pending'
                    WHEN EXISTS (
                        SELECT 1 FROM event e
                        WHERE e.subject=r.person_id AND e.kind='reset.delivered'
                          AND e.created_at >= r.created_at
                    ) THEN 'delivered'
                    WHEN EXISTS (
                        SELECT 1 FROM event e
                        WHERE e.subject=r.person_id AND e.kind='reset.failed'
                          AND e.created_at >= r.created_at
                    ) THEN 'failed'
                    ELSE 'unknown'
                END AS delivery_status
         FROM password_reset r
         WHERE r.person_id=$1
         ORDER BY r.created_at
         LIMIT $2",
    )
    .bind(id)
    .bind(FETCH_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    let password_reset_history = sqlx::query_as::<_, PasswordResetStatus>(
        "SELECT e.created_at::text AS occurred_at,
                CASE e.kind
                    WHEN 'password.requested' THEN 'requested'
                    WHEN 'reset.claimed' THEN 'delivery_claimed'
                    WHEN 'reset.delivered' THEN 'delivered'
                    WHEN 'reset.failed' THEN 'delivery_failed'
                    WHEN 'reset.expired' THEN 'expired'
                    WHEN 'reset.cleaned' THEN 'cleaned'
                    WHEN 'password.changed' THEN 'password_changed'
                END AS status
         FROM event e
         WHERE e.subject=$1
           AND e.kind IN (
               'password.requested','reset.claimed','reset.delivered',
               'reset.failed','reset.expired','reset.cleaned','password.changed'
           )
         ORDER BY e.created_at,e.id
         LIMIT $2",
    )
    .bind(id)
    .bind(FETCH_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    let consents = capped(consents)?;
    let password_resets = capped(password_resets)?;
    let password_reset_history = capped(password_reset_history)?;
    let exported_at: String = sqlx::query_scalar("SELECT clock_timestamp()::text")
        .fetch_one(&mut **tx)
        .await?;

    Ok(PersonExport {
        exported_at,
        person,
        company,
        credential,
        authenticator,
        roles,
        teams,
        groups,
        permissions,
        sessions,
        events,
        activity,
        consents,
        password_resets,
        password_reset_history,
    })
}

/// An administrator exports a person who cannot use the app themselves. The
/// audit row names the administrator as actor and the person as subject, and
/// the person is told through the `person.exported` event.
struct ExportAdmin;
impl Action for ExportAdmin {
    const NAME: &'static str = "core.person_export_admin";
    const CAPABILITY: &'static str = "admin.people";
    const CHANGES_ACCESS: bool = false;
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    type Input = Uuid;
    type Output = PersonExport;

    async fn authorize(access: &Access, _: &Uuid, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        target: Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<(PersonExport, Vec<Event>), ActionError> {
        let company_id = sqlx::query_scalar::<_, Uuid>("SELECT company_id FROM person WHERE id=$1")
            .bind(access.actor)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::Denied)?;
        // Another company's person is reported as not found, not forbidden, so
        // the route reveals nothing about records outside this install.
        let exportable = sqlx::query_scalar::<_, bool>(
            "SELECT anonymized_at IS NULL FROM person WHERE id=$1 AND company_id=$2",
        )
        .bind(target)
        .bind(company_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if !exportable {
            return Err(ActionError::NotFound);
        }
        let data = build(access.actor, target, tx).await?;
        Ok((
            data,
            vec![Event {
                kind: "person.exported",
                subject: target,
            }],
        ))
    }
}

pub async fn export_admin(ctx: &Ctx<'_>, target: Uuid) -> Result<PersonExport, ActionError> {
    run::<ExportAdmin>(ctx, target).await
}

pub async fn export(ctx: &Ctx<'_>) -> Result<PersonExport, ActionError> {
    run::<Export>(ctx, ExportInput).await
}
