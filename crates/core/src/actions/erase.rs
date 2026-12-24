use super::*;

/// Erasing a person needs the target, the target's current email typed again,
/// and a reason. The email is compared and discarded; the reason is recorded in
/// the append-only `person_erasure` table.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EraseInput {
    pub target: Uuid,
    pub confirm_email: String,
    pub reason: String,
    /// The TOTP step the caller proved with a fresh code. Only [`erase`] sets it,
    /// after checking the code, so a client can never send it.
    #[serde(skip)]
    step: Option<i64>,
}

impl EraseInput {
    pub fn new(target: Uuid, confirm_email: String, reason: String) -> Self {
        Self {
            target,
            confirm_email,
            reason,
            step: None,
        }
    }
}

impl Validate for EraseInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.target.validate()?;
        let email = self.confirm_email.trim();
        if email.is_empty() || email.chars().count() > 254 || !email.contains('@') {
            return Err(ActionError::Confirmation);
        }
        if !valid_reason(&self.reason) {
            return Err(ActionError::Reason);
        }
        Ok(())
    }
}

/// A hold needs a target, the direction, and a reason that is kept on record.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoldInput {
    pub target: Uuid,
    pub hold: bool,
    pub reason: String,
}

impl Validate for HoldInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.target.validate()?;
        if !valid_reason(&self.reason) {
            return Err(ActionError::Reason);
        }
        Ok(())
    }
}

/// A reason is human text, bounded so it cannot become a document.
fn valid_reason(value: &str) -> bool {
    let length = value.trim().chars().count();
    (3..=500).contains(&length)
}

/// The reason someone gave for an erasure or a hold, trimmed.
fn reason(value: String) -> String {
    value.trim().to_owned()
}

pub struct Erase;

/// Whether a person is under a legal hold right now.
async fn held(target: Uuid, tx: &mut Tx<'_>) -> Result<bool, ActionError> {
    let held = sqlx::query_scalar::<_, bool>(
        "SELECT COALESCE(
            (SELECT held FROM person_hold WHERE person_id=$1
             ORDER BY created_at DESC, id DESC LIMIT 1), false)",
    )
    .bind(target)
    .fetch_one(&mut **tx)
    .await?;
    Ok(held)
}

/// The first in-force retention rule that records a legal obligation.
///
/// Until retention data types are typed (issue #52) the erasure cannot know
/// which rule covers the rows it destroys, so any such rule is a stop sign.
async fn legally_retained(tx: &mut Tx<'_>) -> Result<Option<String>, ActionError> {
    Ok(sqlx::query_scalar::<_, String>(
        "SELECT data_type FROM retention_rule
         WHERE enabled AND legal_obligation
         ORDER BY data_type LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await?)
}

impl Action for Erase {
    const NAME: &'static str = "core.person_erase";
    const CAPABILITY: &'static str = "admin.people";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = EraseInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &EraseInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All || input.target == access.actor {
            return Err(ActionError::Denied);
        }
        let actor_company = sqlx::query_scalar::<_, Uuid>(
            "SELECT company_id FROM person
             WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
        )
        .bind(access.actor)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        let (exists, protected) = sqlx::query_as::<_, (bool, bool)>(
            "SELECT EXISTS (SELECT 1 FROM person
                            WHERE id=$1 AND company_id=$2 AND anonymized_at IS NULL),
                    EXISTS (SELECT 1 FROM person_role pr JOIN role r ON r.id=pr.role_id
                            WHERE pr.person_id=$1 AND r.superadmin)",
        )
        .bind(input.target)
        .bind(actor_company)
        .fetch_one(&mut **tx)
        .await?;
        if !exists || protected {
            return Err(ActionError::Denied);
        }
        if held(input.target, tx).await? {
            return Err(ActionError::Held);
        }
        if let Some(data_type) = legally_retained(tx).await? {
            return Err(ActionError::Retention(data_type));
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: EraseInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let target = input.target;
        // A code is good for one use: a replayed or stale step is refused, and a
        // later failure in this transaction gives the code back.
        let step = input.step.ok_or(ActionError::StepUp)?;
        sessions::consume_step(tx, access.actor, step)
            .await
            .map_err(|_| ActionError::StepUp)?;
        let email = sqlx::query_scalar::<_, String>(
            "SELECT email FROM person
             WHERE id=$1 AND anonymized_at IS NULL
               AND company_id=(SELECT company_id FROM person WHERE id=$2)
             FOR UPDATE",
        )
        .bind(target)
        .bind(access.actor)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        // The typed email is compared with the stored one and never kept.
        if !email.eq_ignore_ascii_case(input.confirm_email.trim()) {
            return Err(ActionError::Confirmation);
        }

        let erasure = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO person_erasure (id,created_by,person_id,actor,reason)
             VALUES ($1,$2,$3,$2,$4)",
        )
        .bind(erasure)
        .bind(access.actor)
        .bind(target)
        .bind(reason(input.reason))
        .execute(&mut **tx)
        .await?;

        // Article 19: record who has to be told, so no processor is forgotten.
        sqlx::query(
            "INSERT INTO person_erasure_notification (id,created_by,erasure_id,processor,status)
             SELECT gen_random_uuid(),$1,$2,registered.processor,'pending'
             FROM (SELECT DISTINCT btrim(entry) AS processor
                   FROM processing_activity, unnest(subprocessors) AS entries(entry)
                   WHERE company_id=(SELECT company_id FROM person WHERE id=$3)) registered
             WHERE registered.processor <> ''",
        )
        .bind(access.actor)
        .bind(erasure)
        .bind(target)
        .execute(&mut **tx)
        .await?;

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

        invitation::cancel(tx, target).await?;
        sqlx::query("DELETE FROM password_reset WHERE person_id=$1")
            .bind(target)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM sign_in_lock WHERE person_id=$1")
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
        // `event` is append-only and the app role can no longer rewrite it, so
        // history keeps the person's UUID as an opaque reference and nothing
        // more. See decision 0025.

        Ok((
            (),
            vec![Event {
                kind: "person.erased",
                subject: target,
            }],
        ))
    }
}

pub struct SetHold;

impl Action for SetHold {
    const NAME: &'static str = "core.person_hold_set";
    const CAPABILITY: &'static str = "admin.people";
    // A hold decides whether an erasure may run, so it serialises with it.
    const CHANGES_ACCESS: bool = true;
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    type Input = HoldInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &HoldInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All || input.target == access.actor {
            return Err(ActionError::Denied);
        }
        let actor_company = sqlx::query_scalar::<_, Uuid>(
            "SELECT company_id FROM person
             WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
        )
        .bind(access.actor)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                SELECT 1 FROM person
                WHERE id=$1 AND company_id=$2 AND anonymized_at IS NULL
            )",
        )
        .bind(input.target)
        .bind(actor_company)
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: HoldInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        sqlx::query(
            "INSERT INTO person_hold (id,created_by,person_id,held,reason)
             VALUES ($1,$2,$3,$4,$5)",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(input.target)
        .bind(input.hold)
        .bind(reason(input.reason))
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "person.hold_changed",
                subject: input.target,
            }],
        ))
    }
}

/// Erase a person after the signed-in admin proves who they are again with a
/// fresh authenticator code. Retyping the email confirms the target; the code
/// is the step-up that confirms the caller.
pub async fn erase(
    ctx: &Ctx<'_>,
    key: &[u8; 32],
    mut input: EraseInput,
    code: &str,
) -> Result<(), ActionError> {
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ActionError::StepUp);
    }
    let (actor, seed) = sqlx::query_as::<_, (Uuid, Vec<u8>)>(
        "SELECT p.id,t.seed_enc FROM session s
         JOIN person p ON p.id=s.person_id JOIN totp t ON t.person_id=p.id
         WHERE s.token_hash=$1 AND s.expires_at>clock_timestamp() AND p.status='active'",
    )
    .bind(&ctx.session_hash[..])
    .fetch_optional(ctx.pool)
    .await?
    .ok_or(ActionError::Denied)?;
    input.step =
        Some(sessions::verify_step(key, actor, &seed, code).map_err(|_| ActionError::StepUp)?);
    run::<Erase>(ctx, input).await
}

pub async fn set_hold(ctx: &Ctx<'_>, input: HoldInput) -> Result<(), ActionError> {
    run::<SetHold>(ctx, input).await
}
