//! Message templates. WhatsApp only lets a business start a conversation with a template
//! that Meta has approved, so the owner records each one here with its approval state.
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::Deserialize;
use uuid::Uuid;

const BODY_MAX: usize = 1024;

/// The number of `{{n}}` placeholders, which must run 1, 2, 3... with no gaps. `None` when
/// they do not.
pub fn placeholders(body: &str) -> Option<usize> {
    let mut seen = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let end = after.find("}}")?;
        let n: usize = after[..end].parse().ok()?;
        seen.push(n);
        rest = &after[end + 2..];
    }
    let count = seen.iter().copied().max().unwrap_or(0);
    (1..=count).all(|n| seen.contains(&n)).then_some(count)
}

/// The template text with each placeholder replaced by its value.
pub fn render(body: &str, params: &[String]) -> String {
    let mut out = body.to_owned();
    for (i, value) in params.iter().enumerate() {
        out = out.replace(&format!("{{{{{}}}}}", i + 1), value);
    }
    out
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct SaveInput {
    pub name: String,
    pub language: String,
    /// `marketing`, `utility` or `authentication`.
    pub category: String,
    pub body: String,
    /// `pending`, `approved` or `rejected`, as Meta last said.
    pub status: String,
}

impl Validate for SaveInput {
    fn validate(&self) -> Result<(), ActionError> {
        let name_ok = (1..=100).contains(&self.name.len())
            && self
                .name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        let language_ok = self.language.len() >= 2
            && self.language.len() <= 5
            && self.language[..2].bytes().all(|b| b.is_ascii_lowercase())
            && (self.language.len() == 2
                || (self.language.as_bytes()[2] == b'_'
                    && self.language.len() == 5
                    && self.language[3..].bytes().all(|b| b.is_ascii_uppercase())));
        let body = self.body.trim();
        if !name_ok
            || !language_ok
            || !matches!(
                self.category.as_str(),
                "marketing" | "utility" | "authentication"
            )
            || !matches!(self.status.as_str(), "pending" | "approved" | "rejected")
            || body.is_empty()
            || body.chars().count() > BODY_MAX
            || placeholders(body).is_none_or(|n| n > 10)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "whatsapp.template_save";
    const CAPABILITY: &'static str = "whatsapp.manage";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = SaveInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        _: &SaveInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: SaveInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let count = placeholders(input.body.trim()).ok_or(ActionError::Invalid)? as i16;
        let id = sqlx::query_scalar!(
            "INSERT INTO whatsapp_template
                (id, created_by, company_id, name, language, category, body, param_count, status)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)
             ON CONFLICT (company_id, name, language) DO UPDATE SET
                category=EXCLUDED.category, body=EXCLUDED.body, param_count=EXCLUDED.param_count,
                status=EXCLUDED.status, updated_at=now()
             RETURNING id",
            Uuid::now_v7(),
            access.actor,
            company,
            input.name,
            input.language,
            input.category,
            input.body.trim(),
            count,
            input.status
        )
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "whatsapp.template_saved",
                subject: id,
            }],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_must_be_numbered_without_gaps() {
        assert_eq!(placeholders("Hello"), Some(0));
        assert_eq!(placeholders("Hi {{1}}, your {{2}} is ready {{1}}"), Some(2));
        assert_eq!(placeholders("Hi {{2}}"), None);
        assert_eq!(placeholders("Hi {{x}}"), None);
        assert_eq!(placeholders("Hi {{1"), None);
    }

    #[test]
    fn render_fills_each_placeholder() {
        let params = ["Ann".to_owned(), "quote".to_owned()];
        assert_eq!(
            render("Hi {{1}}, your {{2}}. {{1}}!", &params),
            "Hi Ann, your quote. Ann!"
        );
    }
}
