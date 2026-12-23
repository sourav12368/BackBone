//! Signed intake sources (decision 0043).
//!
//! A web form or a lead-ads connection files records without a person at the keyboard. It
//! proves who it is by signing the request body with a shared secret. A verified request
//! runs one named action as the person who connected the source, with that person's grants
//! and scope as they are when it runs, in the same way as scheduled work (decision 0037).
//! No session exists on this path, and only the actions in [`SIGNED_ACTIONS`] may use it.

use super::*;
use chacha20poly1305::{
    XChaCha20Poly1305,
    aead::{Aead, AeadCore, KeyInit, OsRng, Payload},
};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;
use zeroize::Zeroizing;

/// The only actions that may declare [`AuthorityKind::SignedSource`].
pub const SIGNED_ACTIONS: [&str; 2] = ["leads.intake", "whatsapp.webhook_receive"];

const SECRET_BYTES: usize = 32;
const NAME_MAX: usize = 60;

/// The install's field key. Held by the server, never stored in the database.
pub struct FieldKey(Zeroizing<[u8; 32]>);

impl FieldKey {
    /// From the 64 hex digits of `FIELD_KEY`.
    pub fn from_hex(text: &str) -> Result<Self, ActionError> {
        let mut key = Zeroizing::new([0u8; 32]);
        hex::decode_to_slice(text.trim().as_bytes(), key.as_mut())
            .map_err(|_| ActionError::Invalid)?;
        Ok(Self(key))
    }

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Self(Zeroizing::new([7u8; 32]))
    }

    /// Seal `bytes` for one use. `purpose` and `id` are bound in as associated data, so a value
    /// sealed for one purpose or row cannot be opened as another.
    pub fn seal(&self, purpose: &str, id: Uuid, secret: &[u8]) -> Result<Vec<u8>, ActionError> {
        let cipher = XChaCha20Poly1305::new((&*self.0).into());
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let aad = format!("{purpose}:{id}");
        let sealed = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: secret,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| ActionError::Storage)?;
        Ok([nonce.as_slice(), &sealed].concat())
    }

    /// Open a value sealed by [`FieldKey::seal`] with the same purpose and id.
    pub fn open(
        &self,
        purpose: &str,
        id: Uuid,
        sealed: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, ActionError> {
        let (nonce, body) = sealed.split_at_checked(24).ok_or(ActionError::Denied)?;
        let cipher = XChaCha20Poly1305::new((&*self.0).into());
        let aad = format!("{purpose}:{id}");
        cipher
            .decrypt(
                nonce.into(),
                Payload {
                    msg: body,
                    aad: aad.as_bytes(),
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| ActionError::Denied)
    }

    /// Whether `tag` is [`FieldKey::hmac`] of `purpose` and `bytes`, compared in constant time.
    pub fn hmac_matches(&self, purpose: &str, bytes: &[u8], tag: &[u8]) -> bool {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&*self.0).expect("any key length");
        mac.update(purpose.as_bytes());
        mac.update(&[0]);
        mac.update(bytes);
        mac.verify_slice(tag).is_ok()
    }

    /// A keyed hash of `bytes` for one purpose (for example matching an identifier without
    /// storing it). The same purpose and bytes always give the same digest; another purpose
    /// gives an unrelated one.
    pub fn hmac(&self, purpose: &str, bytes: &[u8]) -> [u8; 32] {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&*self.0).expect("any key length");
        mac.update(purpose.as_bytes());
        mac.update(&[0]);
        mac.update(bytes);
        mac.finalize().into_bytes().into()
    }
}

/// A request whose signature checked out against a live source. Only [`verify`] builds one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    source: Uuid,
    company_id: Uuid,
    plugin: String,
    kind: String,
    configured_by: Uuid,
}

impl Verified {
    pub fn source(&self) -> Uuid {
        self.source
    }
    pub fn kind(&self) -> &str {
        &self.kind
    }
}

fn decode_signature(signature: &str) -> Option<Vec<u8>> {
    hex::decode(
        signature
            .trim()
            .strip_prefix("sha256=")
            .unwrap_or(signature.trim()),
    )
    .ok()
}

/// Check `signature` (hex HMAC-SHA256 of `body`, optionally prefixed `sha256=`) against the
/// stored secret of `source`. Every failure is `Denied`, so a caller learns nothing about
/// which sources exist.
pub async fn verify(
    pool: &PgPool,
    key: &FieldKey,
    source: Uuid,
    body: &[u8],
    signature: &str,
) -> Result<Verified, ActionError> {
    // A signature that cannot be a SHA-256 digest is refused before the database is touched.
    let given = decode_signature(signature)
        .filter(|bytes| bytes.len() == 32)
        .ok_or(ActionError::Denied)?;
    let row = sqlx::query!(
        "SELECT company_id, plugin, kind, created_by, secret_sealed
         FROM intake_source WHERE id=$1 AND revoked_at IS NULL",
        source
    )
    .fetch_optional(pool)
    .await?;
    // An unknown or revoked source does the same work as a known one, so the time taken does
    // not say which sources exist.
    let (secret, row) = match row {
        Some(row) => (
            key.open("intake.secret", source, &row.secret_sealed)?,
            Some(row),
        ),
        None => (Zeroizing::new(vec![0u8; SECRET_BYTES]), None),
    };
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(&secret).map_err(|_| ActionError::Denied)?;
    mac.update(body);
    mac.verify_slice(&given).map_err(|_| ActionError::Denied)?;
    let row = row.ok_or(ActionError::Denied)?;
    Ok(Verified {
        source,
        company_id: row.company_id,
        plugin: row.plugin,
        kind: row.kind,
        configured_by: row.created_by,
    })
}

/// Run a signed-source action. The request must have been checked with [`verify`].
pub async fn run_signed<A: Action>(
    pool: &PgPool,
    verified: &Verified,
    input: A::Input,
) -> Result<A::Output, ActionError>
where
    A::Input: serde::de::DeserializeOwned,
{
    dispatch::<A>(pool, Authority::SignedSource(verified), input).await
}

pub(super) async fn authorize_dispatch(
    action_name: &str,
    capability: &str,
    verified: &Verified,
    tx: &mut Tx<'_>,
) -> Result<Access, ActionError> {
    if !SIGNED_ACTIONS.contains(&action_name) {
        return Err(ActionError::Denied);
    }
    let (action_plugin, _) = action_name.split_once('.').ok_or(ActionError::Invalid)?;
    // The source must still be live and be exactly what was verified; revoking it stops
    // requests that were verified a moment ago.
    let row = sqlx::query!(
        "SELECT company_id, plugin, created_by FROM intake_source
         WHERE id=$1 AND revoked_at IS NULL FOR SHARE",
        verified.source
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)?;
    if row.company_id != verified.company_id
        || row.plugin != verified.plugin
        || row.created_by != verified.configured_by
        || row.plugin != action_plugin
    {
        return Err(ActionError::Denied);
    }
    require_plugin_enabled(action_plugin, tx).await?;
    let found = sqlx::query!(
        r#"
        SELECT p.id,
            CASE WHEN EXISTS (
                SELECT 1 FROM person_role pr JOIN role r ON r.id=pr.role_id
                WHERE pr.person_id=p.id AND r.superadmin
            ) THEN 'all'
            WHEN EXISTS (
                SELECT 1 FROM person_capability c WHERE c.person_id=p.id AND c.scope='off'
                AND (c.capability=$2 OR ($3 <> 'core' AND c.capability=$3 || '.view'))
            ) THEN 'off'
            ELSE COALESCE((
                SELECT c.scope FROM person_capability c
                WHERE c.person_id=p.id AND c.capability=$2 AND $2 <> 'superadmin'
                ORDER BY CASE c.scope WHEN 'all' THEN 1 WHEN 'team' THEN 2 ELSE 3 END LIMIT 1
            ),'off') END AS "scope!"
        FROM person p
        WHERE p.id=$1 AND p.company_id=$4 AND p.status='active' AND p.anonymized_at IS NULL
        FOR SHARE OF p"#,
        row.created_by,
        capability,
        action_plugin,
        row.company_id
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)?;
    Ok(Access {
        actor: found.id,
        scope: parse_scope(found.scope.as_str())?,
        session_id: None,
        consumer: None,
        signed_source: Some(verified.source),
    })
}

impl Access {
    /// The verified source this call arrived through, for actions on the signed path.
    pub fn signed_source(&self) -> Option<Uuid> {
        self.signed_source
    }
}

/// Record that `delivery_id` from the signed source of this call was handled. Returns
/// `false` when it was handled before, in which case the caller must change nothing.
pub async fn claim_delivery(
    access: &Access,
    delivery_id: &str,
    tx: &mut Tx<'_>,
) -> Result<bool, ActionError> {
    let source = access.signed_source.ok_or(ActionError::Denied)?;
    Ok(sqlx::query!(
        "INSERT INTO intake_delivery (source_id, delivery_id) VALUES ($1,$2)
         ON CONFLICT DO NOTHING",
        source,
        delivery_id
    )
    .execute(&mut **tx)
    .await?
    .rows_affected()
        == 1)
}

/// The company a signed call files into, from the verified source.
pub async fn source_company(access: &Access, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    let source = access.signed_source.ok_or(ActionError::Denied)?;
    sqlx::query_scalar!("SELECT company_id FROM intake_source WHERE id=$1", source)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct ConnectInput {
    /// Chosen by [`connect`], because the sealed secret is bound to it.
    pub id: Uuid,
    pub plugin: String,
    pub kind: String,
    pub name: String,
    pub sealed: Vec<u8>,
}

impl Validate for ConnectInput {
    fn validate(&self) -> Result<(), ActionError> {
        let name = self.name.trim();
        if self.id.is_nil()
            || name.is_empty()
            || name.chars().count() > NAME_MAX
            || name.chars().any(char::is_control)
            || !matches!(
                (self.plugin.as_str(), self.kind.as_str()),
                ("leads", "web_form" | "meta_lead_ads") | ("whatsapp", "whatsapp")
            )
            || self.sealed.is_empty()
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Connect;

impl Action for Connect {
    const NAME: &'static str = "core.intake_connect";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ConnectInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &ConnectInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        // The plugin the source files into must be switched on.
        require_plugin_enabled(&input.plugin, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: ConnectInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let clash = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM intake_source
               WHERE company_id=$1 AND lower(name)=lower($2)) AS "e!""#,
            company,
            input.name.trim()
        )
        .fetch_one(&mut **tx)
        .await?;
        if clash {
            return Err(ActionError::Conflict);
        }
        sqlx::query!(
            "INSERT INTO intake_source (id, created_by, company_id, plugin, kind, name, secret_sealed)
             VALUES ($1,$2,$3,$4,$5,$6,$7)",
            input.id,
            access.actor,
            company,
            input.plugin,
            input.kind,
            input.name.trim(),
            input.sealed
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            input.id,
            vec![Event {
                kind: "intake_source.connected",
                subject: input.id,
            }],
        ))
    }
}

static INSTALLED: std::sync::OnceLock<FieldKey> = std::sync::OnceLock::new();

/// Keep the install's field key for screens, which have no way to be handed it. Call once at
/// start-up; a second call is ignored.
pub fn install_field_key(key: FieldKey) {
    let _ = INSTALLED.set(key);
}

/// The key given to [`install_field_key`], if it has been.
pub fn installed_field_key() -> Option<&'static FieldKey> {
    INSTALLED.get()
}

/// What a connect form offers back: a fresh source id, a secret (as hex), and a tag that
/// proves the server made them. The secret is not stored anywhere until [`connect_with`].
pub struct Offer {
    pub id: Uuid,
    pub secret: Zeroizing<String>,
    pub tag: String,
}

fn offer_bytes(id: Uuid, secret_hex: &str) -> Vec<u8> {
    [id.as_bytes().as_slice(), secret_hex.as_bytes()].concat()
}

/// Make an [`Offer`] for a form that shows the secret before it is saved. Only a secret the
/// server made can be saved, so a person cannot choose a guessable one.
pub fn new_secret(key: &FieldKey) -> Result<Offer, ActionError> {
    let mut secret = Zeroizing::new([0u8; SECRET_BYTES]);
    getrandom::fill(secret.as_mut()).map_err(|_| ActionError::Storage)?;
    let id = Uuid::now_v7();
    let secret = Zeroizing::new(hex::encode(secret.as_ref()));
    let tag = hex::encode(key.hmac("intake.offer", &offer_bytes(id, &secret)));
    Ok(Offer { id, secret, tag })
}

/// An [`Offer`] as it came back from the form.
pub struct Posted<'a> {
    pub id: Uuid,
    pub secret_hex: &'a str,
    pub tag: &'a str,
}

/// Connect a source with an id and secret made by [`new_secret`]; the tag must be the one
/// that came with them.
pub async fn connect_with(
    ctx: &Ctx<'_>,
    key: &FieldKey,
    plugin: &str,
    kind: &str,
    name: &str,
    posted: Posted<'_>,
) -> Result<(), ActionError> {
    let Posted {
        id,
        secret_hex,
        tag,
    } = posted;
    let given = hex::decode(tag.trim()).map_err(|_| ActionError::Invalid)?;
    if !key.hmac_matches("intake.offer", &offer_bytes(id, secret_hex.trim()), &given) {
        return Err(ActionError::Invalid);
    }
    let mut secret = Zeroizing::new(vec![0u8; SECRET_BYTES]);
    hex::decode_to_slice(secret_hex.trim().as_bytes(), secret.as_mut())
        .map_err(|_| ActionError::Invalid)?;
    let sealed = key.seal("intake.secret", id, secret.as_ref())?;
    run::<Connect>(
        ctx,
        ConnectInput {
            id,
            plugin: plugin.into(),
            kind: kind.into(),
            name: name.into(),
            sealed,
        },
    )
    .await?;
    Ok(())
}

/// Connect a source whose secret someone else made, such as the app secret Meta shows for a
/// Meta app. The secret is sealed under the field key and never shown again.
pub async fn connect_given(
    ctx: &Ctx<'_>,
    key: &FieldKey,
    plugin: &str,
    kind: &str,
    name: &str,
    secret: &str,
) -> Result<Uuid, ActionError> {
    let secret = Zeroizing::new(secret.trim().to_owned());
    if !(16..=200).contains(&secret.len()) || secret.chars().any(char::is_control) {
        return Err(ActionError::Invalid);
    }
    let id = Uuid::now_v7();
    let sealed = key.seal("intake.secret", id, secret.as_bytes())?;
    run::<Connect>(
        ctx,
        ConnectInput {
            id,
            plugin: plugin.into(),
            kind: kind.into(),
            name: name.into(),
            sealed,
        },
    )
    .await
}

/// Connect a new source. Returns its id and its secret as hex, shown once to the person
/// connecting it; only the sealed form is stored.
pub async fn connect(
    ctx: &Ctx<'_>,
    key: &FieldKey,
    plugin: &str,
    kind: &str,
    name: &str,
) -> Result<(Uuid, Zeroizing<String>), ActionError> {
    let id = Uuid::now_v7();
    let mut secret = Zeroizing::new([0u8; SECRET_BYTES]);
    getrandom::fill(secret.as_mut()).map_err(|_| ActionError::Storage)?;
    let sealed = key.seal("intake.secret", id, secret.as_ref())?;
    run::<Connect>(
        ctx,
        ConnectInput {
            id,
            plugin: plugin.into(),
            kind: kind.into(),
            name: name.into(),
            sealed,
        },
    )
    .await?;
    Ok((id, Zeroizing::new(hex::encode(secret.as_ref()))))
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct RevokeInput {
    pub id: Uuid,
}

impl Validate for RevokeInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.id.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Revoke;

impl Action for Revoke {
    const NAME: &'static str = "core.intake_revoke";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RevokeInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &RevokeInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let company = access.company_id(tx).await?;
        sqlx::query_scalar!(
            "SELECT id FROM intake_source WHERE id=$1 AND company_id=$2 FOR UPDATE",
            input.id,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        Ok(access.scope)
    }

    async fn execute(
        _access: &Access,
        input: RevokeInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        sqlx::query!(
            "UPDATE intake_source SET revoked_at=COALESCE(revoked_at, now()), updated_at=now()
             WHERE id=$1",
            input.id
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "intake_source.revoked",
                subject: input.id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct PurgeInput {}

impl Validate for PurgeInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// Remove the records of deliveries older than the retention period (decision 0043,
/// amendment). Nothing is removed until the owner has set a period for `intake_deliveries`
/// and put the rule in force; until then this refuses. A delivery repeated after its record
/// is gone would be filed again, so the period should be longer than any sender retries.
pub struct Purge;

impl Action for Purge {
    const NAME: &'static str = "core.intake_delivery_purge";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = PurgeInput;
    type Output = u64;

    async fn authorize(
        access: &Access,
        _: &PurgeInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        _: PurgeInput,
        tx: &mut Tx<'_>,
    ) -> Result<(u64, Vec<Event>), ActionError> {
        let rule = sqlx::query!(
            "SELECT id, retention_days, in_force FROM retention_rule
             WHERE data_type='intake_deliveries'"
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if !rule.in_force {
            return Err(ActionError::Conflict);
        }
        let company = access.company_id(tx).await?;
        let removed = sqlx::query!(
            "DELETE FROM intake_delivery d USING intake_source s
             WHERE d.source_id=s.id AND s.company_id=$1
               AND d.created_at < now() - make_interval(days => $2)",
            company,
            rule.retention_days
        )
        .execute(&mut **tx)
        .await?
        .rows_affected();
        Ok((
            removed,
            vec![Event {
                kind: "intake_delivery.purged",
                subject: rule.id,
            }],
        ))
    }
}

/// Run [`Purge`]; returns how many delivery records were removed.
pub async fn purge_deliveries(ctx: &Ctx<'_>) -> Result<u64, ActionError> {
    run::<Purge>(ctx, PurgeInput {}).await
}

#[cfg(test)]
mod tests;
