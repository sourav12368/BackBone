//! What the Leads screens read. Every query goes through `authorize_read` and the caller's
//! scope, so a person sees only the leads they may already work.
use backbone_core::actions::{Access, ActionError, Ctx, Tx, authorize_read};
use serde::Serialize;
use uuid::Uuid;

const LIMIT: i64 = 200;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct LeadRow {
    pub id: Uuid,
    pub pipeline_id: Uuid,
    pub stage_id: Uuid,
    pub stage: String,
    pub owner_id: Uuid,
    pub owner: String,
    pub source: Option<String>,
    pub name: String,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub status: String,
    /// `YYYY-MM-DD`
    pub next_follow_up_on: Option<String>,
    pub merged_into: Option<Uuid>,
}

fn scope_name(access: &Access) -> &'static str {
    match access.scope {
        backbone_core::actions::Scope::Own => "own",
        backbone_core::actions::Scope::Team => "team",
        backbone_core::actions::Scope::All => "all",
    }
}

async fn read(ctx: &Ctx<'_>) -> Result<(Tx<'static>, Access, Uuid), ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "leads", "leads.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    Ok((tx, access, company))
}

/// Whether a stage of the caller's company closes a lead (won or lost); `None` for a stage
/// that is not there. Used to say plainly why a move was refused.
pub async fn stage_is_closed(ctx: &Ctx<'_>, stage: Uuid) -> Result<Option<bool>, ActionError> {
    let (mut tx, _, company) = read(ctx).await?;
    let kind = sqlx::query_scalar!(
        "SELECT s.kind FROM leads_stage s JOIN leads_pipeline p ON p.id=s.pipeline_id
         WHERE s.id=$1 AND p.company_id=$2",
        stage,
        company
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(kind.map(|k| k != "open"))
}

/// Open leads the caller may see, soonest follow-up first.
pub async fn open_leads(ctx: &Ctx<'_>) -> Result<Vec<LeadRow>, ActionError> {
    let (mut tx, access, company) = read(ctx).await?;
    let rows = sqlx::query!(
        r#"SELECT l.id, l.pipeline_id, l.stage_id, s.name AS stage, l.owner_id, p.name AS owner,
                  src.name AS "source?", l.name, l.email, l.phone, l.status,
                  to_char(l.next_follow_up_on,'YYYY-MM-DD') AS next_follow_up_on, l.merged_into
           FROM leads_lead l
           JOIN leads_stage s ON s.id=l.stage_id
           JOIN person p ON p.id=l.owner_id
           LEFT JOIN leads_source src ON src.id=l.source_id
           WHERE l.company_id=$2 AND l.status='open'
             AND ($3='all' OR l.owner_id=$1
                  OR ($3='team' AND EXISTS (
                      SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                      WHERE a.person_id=$1 AND b.person_id=l.owner_id)))
           ORDER BY l.next_follow_up_on, l.id
           LIMIT $4"#,
        access.actor,
        company,
        scope_name(&access),
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| LeadRow {
            id: r.id,
            pipeline_id: r.pipeline_id,
            stage_id: r.stage_id,
            stage: r.stage,
            owner_id: r.owner_id,
            owner: r.owner,
            source: r.source,
            name: r.name,
            email: r.email,
            phone: r.phone,
            status: r.status,
            next_follow_up_on: r.next_follow_up_on,
            merged_into: r.merged_into,
        })
        .collect())
}

/// One lead the caller may see. A lead outside their scope is reported as not found.
pub async fn lead(ctx: &Ctx<'_>, id: Uuid) -> Result<LeadRow, ActionError> {
    let (mut tx, access, company) = read(ctx).await?;
    let r = sqlx::query!(
        r#"SELECT l.id, l.pipeline_id, l.stage_id, s.name AS stage, l.owner_id, p.name AS owner,
                  src.name AS "source?", l.name, l.email, l.phone, l.status,
                  to_char(l.next_follow_up_on,'YYYY-MM-DD') AS next_follow_up_on, l.merged_into
           FROM leads_lead l
           JOIN leads_stage s ON s.id=l.stage_id
           JOIN person p ON p.id=l.owner_id
           LEFT JOIN leads_source src ON src.id=l.source_id
           WHERE l.id=$1 AND l.company_id=$2"#,
        id,
        company
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if !access.covers(r.owner_id, &mut tx).await? {
        return Err(ActionError::NotFound);
    }
    tx.commit().await?;
    Ok(LeadRow {
        id: r.id,
        pipeline_id: r.pipeline_id,
        stage_id: r.stage_id,
        stage: r.stage,
        owner_id: r.owner_id,
        owner: r.owner,
        source: r.source,
        name: r.name,
        email: r.email,
        phone: r.phone,
        status: r.status,
        next_follow_up_on: r.next_follow_up_on,
        merged_into: r.merged_into,
    })
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct StageRow {
    pub id: Uuid,
    pub name: String,
    /// `open`, `won` or `lost`
    pub kind: String,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct PipelineRow {
    pub id: Uuid,
    pub name: String,
    pub stages: Vec<StageRow>,
}

/// The company's pipelines with their stages in order.
pub async fn pipelines(ctx: &Ctx<'_>) -> Result<Vec<PipelineRow>, ActionError> {
    let (mut tx, _, company) = read(ctx).await?;
    let rows = sqlx::query!(
        r#"SELECT p.id AS pipeline_id, p.name AS pipeline, s.id AS stage_id, s.name AS stage, s.kind
           FROM leads_pipeline p JOIN leads_stage s ON s.pipeline_id=p.id
           WHERE p.company_id=$1
           ORDER BY p.created_at, p.id, s.position"#,
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut out: Vec<PipelineRow> = Vec::new();
    for r in rows {
        if out.last().is_none_or(|p| p.id != r.pipeline_id) {
            out.push(PipelineRow {
                id: r.pipeline_id,
                name: r.pipeline,
                stages: Vec::new(),
            });
        }
        if let Some(p) = out.last_mut() {
            p.stages.push(StageRow {
                id: r.stage_id,
                name: r.stage,
                kind: r.kind,
            });
        }
    }
    Ok(out)
}

/// The company's lead sources, by name.
pub async fn sources(ctx: &Ctx<'_>) -> Result<Vec<(Uuid, String)>, ActionError> {
    let (mut tx, _, company) = read(ctx).await?;
    let rows = sqlx::query!(
        "SELECT id, name FROM leads_source WHERE company_id=$1 ORDER BY lower(name), id",
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}

/// Active people the caller's scope covers (themselves, their teams, or the company), for
/// choosing an owner. The action still decides whether the hand-over is allowed.
pub async fn people(ctx: &Ctx<'_>) -> Result<Vec<(Uuid, String)>, ActionError> {
    let (mut tx, access, company) = read(ctx).await?;
    let rows = sqlx::query!(
        "SELECT p.id, p.name FROM person p
         WHERE p.company_id=$2 AND p.status='active' AND p.anonymized_at IS NULL
           AND ($3='all' OR p.id=$1
                OR ($3='team' AND EXISTS (
                    SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                    WHERE a.person_id=$1 AND b.person_id=p.id)))
         ORDER BY lower(p.name), p.id",
        access.actor,
        company,
        scope_name(&access)
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}

/// A date `days` from today in the company's time zone, `YYYY-MM-DD`.
pub async fn day(ctx: &Ctx<'_>, days: i32) -> Result<String, ActionError> {
    let (mut tx, _, company) = read(ctx).await?;
    let day = sqlx::query_scalar!(
        r#"SELECT to_char((now() AT TIME ZONE timezone)::date + $2::int,'YYYY-MM-DD') AS "d!"
           FROM company WHERE id=$1"#,
        company,
        days
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(day)
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct FormRow {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub revoked: bool,
}

/// Connected intake sources (web forms and Meta) of the company.
pub async fn intake_sources(ctx: &Ctx<'_>) -> Result<Vec<FormRow>, ActionError> {
    let (mut tx, _, company) = read(ctx).await?;
    let rows = sqlx::query!(
        r#"SELECT id, name, kind, revoked_at IS NOT NULL AS "revoked!"
           FROM intake_source WHERE company_id=$1 AND plugin='leads' ORDER BY created_at, id"#,
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| FormRow {
            id: r.id,
            name: r.name,
            kind: r.kind,
            revoked: r.revoked,
        })
        .collect())
}
