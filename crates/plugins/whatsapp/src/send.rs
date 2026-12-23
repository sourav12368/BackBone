//! Sending: a template to someone who opted in, or a reply inside the 24-hour window. An
//! action only checks and queues; the worker hands the message over (see [`crate::outbound`]).
use crate::templates::render;
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::marketing::{self, Channel};
use serde::Deserialize;
use uuid::Uuid;

const PARAM_MAX: usize = 1024;
const TEXT_MAX: usize = 4096;

/// A queued outbound message plus the contact it is for, after every rule has been checked.
pub(crate) struct Checked {
    pub company: Uuid,
    pub hash: [u8; 32],
}

/// The company has connected WhatsApp and the contact is one of its own.
async fn contact_of(
    access: &Access,
    contact: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Checked, ActionError> {
    let company = access.company_id(tx).await?;
    let connected = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM whatsapp_setting WHERE company_id=$1) AS "e!""#,
        company
    )
    .fetch_one(&mut **tx)
    .await?;
    if !connected {
        return Err(ActionError::Conflict);
    }
    let hash = sqlx::query_scalar!(
        "SELECT phone_hash FROM whatsapp_contact WHERE id=$1 AND company_id=$2 FOR SHARE",
        contact,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    Ok(Checked {
        company,
        hash: hash
            .as_slice()
            .try_into()
            .map_err(|_| ActionError::Storage)?,
    })
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct TemplateInput {
    pub contact: Uuid,
    pub template: Uuid,
    pub params: Vec<String>,
}

impl Validate for TemplateInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.contact.is_nil()
            || self.template.is_nil()
            || self.params.len() > 10
            || self.params.iter().any(|p| {
                p.is_empty() || p.chars().count() > PARAM_MAX || p.chars().any(char::is_control)
            })
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Queue an approved template for a number that has opted in. Without a live opt-in, or
/// with the number suppressed, nothing is queued (`Denied`).
pub struct SendTemplate;

impl Action for SendTemplate {
    const NAME: &'static str = "whatsapp.send_template";
    const CAPABILITY: &'static str = "whatsapp.send";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = TemplateInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &TemplateInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let checked = contact_of(access, input.contact, tx).await?;
        if !marketing::may_contact(tx, checked.company, Channel::Whatsapp, &checked.hash).await? {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: TemplateInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let template = sqlx::query!(
            "SELECT body, param_count FROM whatsapp_template
             WHERE id=$1 AND company_id=$2 AND status='approved'",
            input.template,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if input.params.len() != template.param_count as usize {
            return Err(ActionError::Invalid);
        }
        let id = Uuid::now_v7();
        queue(
            tx,
            id,
            access.actor,
            company,
            input.contact,
            Some(input.template),
            &render(&template.body, &input.params),
            &input.params,
        )
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "whatsapp.message_queued",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct ReplyInput {
    pub contact: Uuid,
    pub text: String,
}

impl Validate for ReplyInput {
    fn validate(&self) -> Result<(), ActionError> {
        let text = self.text.trim();
        if self.contact.is_nil()
            || text.is_empty()
            || text.chars().count() > TEXT_MAX
            || text.chars().any(|c| c.is_control() && c != '\n')
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// A free-form reply. Allowed only within 24 hours of the contact's last message to us, and
/// never to a suppressed number.
pub struct Reply;

impl Action for Reply {
    const NAME: &'static str = "whatsapp.reply";
    const CAPABILITY: &'static str = "whatsapp.send";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ReplyInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &ReplyInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let checked = contact_of(access, input.contact, tx).await?;
        if marketing::is_suppressed(tx, checked.company, Channel::Whatsapp, &checked.hash).await? {
            return Err(ActionError::Denied);
        }
        let open = sqlx::query_scalar!(
            r#"SELECT COALESCE(last_inbound_at > clock_timestamp() - interval '24 hours', false) AS "open!"
               FROM whatsapp_contact WHERE id=$1"#,
            input.contact
        )
        .fetch_one(&mut **tx)
        .await?;
        if !open {
            return Err(ActionError::Conflict);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: ReplyInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let id = Uuid::now_v7();
        queue(
            tx,
            id,
            access.actor,
            company,
            input.contact,
            None,
            input.text.trim(),
            &[],
        )
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "whatsapp.message_queued",
                subject: id,
            }],
        ))
    }
}

/// Write one outbound message in state `queued`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn queue(
    tx: &mut Tx<'_>,
    id: Uuid,
    actor: Uuid,
    company: Uuid,
    contact: Uuid,
    template: Option<Uuid>,
    body: &str,
    params: &[String],
) -> Result<(), ActionError> {
    sqlx::query!(
        "INSERT INTO whatsapp_message
            (id, created_by, company_id, contact_id, direction, kind, template_id, body,
             template_params, status, next_attempt)
         VALUES ($1,$2,$3,$4,'out',$5,$6,$7,$8,'queued',now())",
        id,
        actor,
        company,
        contact,
        if template.is_some() {
            "template"
        } else {
            "text"
        },
        template,
        body,
        serde_json::json!(params)
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}
