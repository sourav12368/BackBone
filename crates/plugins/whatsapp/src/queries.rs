//! Reading the shared inbox. Every read checks `whatsapp.view` and binds to the caller's
//! company; the inbox is shared, so scope does not narrow it (decision 0046).
use backbone_core::actions::{ActionError, Ctx, authorize_read};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub contact: Uuid,
    pub name: Option<String>,
    /// The last four digits of the number.
    pub tail: String,
    pub lead: Option<Uuid>,
    /// The latest message's start, in the company's timezone.
    pub last_at: Option<String>,
    pub last_text: Option<String>,
    /// Whether a free-form reply is allowed right now.
    pub window_open: bool,
    /// Whether the number has asked to stop messages, so nothing may be sent to it.
    pub opted_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub at: String,
    pub inbound: bool,
    pub text: String,
    pub status: String,
}

pub async fn conversations(ctx: &Ctx<'_>) -> Result<Vec<Conversation>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "whatsapp", "whatsapp.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let rows = sqlx::query!(
        r#"SELECT c.id, c.display_name, c.phone_tail, c.lead_id,
                  COALESCE(c.last_inbound_at > clock_timestamp() - interval '24 hours', false) AS "open!",
                  EXISTS(SELECT 1 FROM marketing_suppression s
                         WHERE s.company_id=c.company_id AND s.channel='whatsapp'
                           AND s.identifier_hash=c.phone_hash) AS "stopped!",
                  to_char(m.created_at AT TIME ZONE co.timezone, 'YYYY-MM-DD HH24:MI') AS last_at,
                  m.body AS "last_text?"
           FROM whatsapp_contact c
           JOIN company co ON co.id = c.company_id
           LEFT JOIN LATERAL (SELECT created_at, body FROM whatsapp_message
                              WHERE contact_id = c.id AND company_id = c.company_id ORDER BY created_at DESC, id DESC LIMIT 1) m ON true
           WHERE c.company_id = $1
           ORDER BY m.created_at DESC NULLS LAST, c.id
           LIMIT 200"#,
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| Conversation {
            contact: r.id,
            name: r.display_name,
            tail: r.phone_tail,
            lead: r.lead_id,
            last_at: r.last_at,
            last_text: r.last_text,
            window_open: r.open,
            opted_out: r.stopped,
        })
        .collect())
}

pub async fn thread(ctx: &Ctx<'_>, contact: Uuid) -> Result<Vec<Line>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "whatsapp", "whatsapp.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let known = sqlx::query_scalar!(
        "SELECT id FROM whatsapp_contact WHERE id=$1 AND company_id=$2",
        contact,
        company
    )
    .fetch_optional(&mut *tx)
    .await?;
    if known.is_none() {
        return Err(ActionError::NotFound);
    }
    let rows = sqlx::query!(
        r#"SELECT to_char(m.created_at AT TIME ZONE co.timezone, 'YYYY-MM-DD HH24:MI') AS "at!",
                  m.direction, m.body, m.status
           FROM whatsapp_message m JOIN company co ON co.id = m.company_id
           WHERE m.contact_id = $1 AND m.company_id = $2
           ORDER BY m.created_at DESC, m.id DESC LIMIT 500"#,
        contact,
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .rev() // Display the newest 500 in chronological order.
        .map(|r| Line {
            at: r.at,
            inbound: r.direction == "in",
            text: r.body,
            status: r.status,
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateRow {
    pub id: Uuid,
    pub name: String,
    pub language: String,
    pub category: String,
    pub body: String,
    pub status: String,
    pub param_count: i16,
}

pub async fn templates(ctx: &Ctx<'_>) -> Result<Vec<TemplateRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "whatsapp", "whatsapp.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let rows = sqlx::query_as!(
        TemplateRow,
        "SELECT id, name, language, category, body, status, param_count FROM whatsapp_template
         WHERE company_id=$1 ORDER BY name, language",
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows)
}

/// Active staff of the caller's company, for saving a staff member's own number.
pub async fn staff(ctx: &Ctx<'_>) -> Result<Vec<(Uuid, String)>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "whatsapp", "whatsapp.send", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let rows = sqlx::query!(
        "SELECT id, name FROM person WHERE company_id=$1 AND status='active' AND anonymized_at IS NULL
         ORDER BY name, id LIMIT 200",
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}

/// One conversation's header: name, number tail, lead link and whether a free reply is allowed.
pub async fn contact(ctx: &Ctx<'_>, id: Uuid) -> Result<Conversation, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "whatsapp", "whatsapp.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let r = sqlx::query!(
        r#"SELECT c.id, c.display_name, c.phone_tail, c.lead_id,
                  COALESCE(c.last_inbound_at > clock_timestamp() - interval '24 hours', false) AS "open!",
                  EXISTS(SELECT 1 FROM marketing_suppression s
                         WHERE s.company_id=c.company_id AND s.channel='whatsapp'
                           AND s.identifier_hash=c.phone_hash) AS "stopped!"
           FROM whatsapp_contact c WHERE c.id=$1 AND c.company_id=$2"#,
        id,
        company
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    tx.commit().await?;
    Ok(Conversation {
        contact: r.id,
        name: r.display_name,
        tail: r.phone_tail,
        lead: r.lead_id,
        last_at: None,
        last_text: None,
        window_open: r.open,
        opted_out: r.stopped,
    })
}
