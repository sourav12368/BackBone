//! Deliver password reset messages without exposing SMTP errors to logs.
use backbone_core::{actions::reset, db::PgPool};
use fluent_bundle::{FluentBundle, FluentResource};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor, message::Mailbox};
use std::{io, time::Duration};
use zeroize::Zeroizing;

fn invalid() -> io::Error {
    io::Error::other("mail.config")
}

struct Template {
    from: Mailbox,
    subject: String,
    body: String,
}
impl Template {
    fn new(from: &str) -> io::Result<Self> {
        let mut bundle = FluentBundle::new(vec![
            "en-GB"
                .parse::<unic_langid::LanguageIdentifier>()
                .map_err(|_| invalid())?,
        ]);
        let resource = FluentResource::try_new(include_str!("../locales/en-GB.ftl").into())
            .map_err(|_| invalid())?;
        bundle.add_resource(resource).map_err(|_| invalid())?;
        let text = |id: &str| -> io::Result<String> {
            let value = bundle
                .get_message(id)
                .and_then(|m| m.value())
                .ok_or_else(invalid)?;
            let mut errors = vec![];
            let result = bundle.format_pattern(value, None, &mut errors).into_owned();
            if !errors.is_empty() {
                return Err(invalid());
            }
            Ok(result)
        };
        Ok(Self {
            from: from.parse().map_err(|_| invalid())?,
            subject: text("reset-subject")?,
            body: text("reset-body")?,
        })
    }
    fn message(&self, email: &str, code: &str) -> io::Result<Message> {
        Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, email.parse().map_err(|_| invalid())?))
            .subject(&self.subject)
            .body(format!("{}\r\n\r\n{}", self.body, code))
            .map_err(|_| invalid())
    }
}

pub fn start(pool: PgPool) -> io::Result<()> {
    let host = std::env::var("SMTP_RELAY").unwrap_or_default();
    let from = std::env::var("SMTP_FROM").unwrap_or_default();
    if host.is_empty() && from.is_empty() {
        eprintln!("mail.disabled");
        tokio::spawn(async move {
            loop {
                if reset::cleanup(&pool).await.is_err() {
                    eprintln!("mail.cleanup_failed");
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
        return Ok(());
    }
    if host.is_empty()
        || !host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return Err(invalid());
    }
    let template = Template::new(&from)?;
    let relay = AsyncSmtpTransport::<Tokio1Executor>::relay(&host)
        .map_err(|_| invalid())?
        .timeout(Some(Duration::from_secs(10)))
        .build();
    let mut key = Zeroizing::new([0u8; 32]);
    let encoded = Zeroizing::new(std::env::var("FIELD_KEY").map_err(|_| invalid())?);
    hex::decode_to_slice(encoded.as_bytes(), key.as_mut()).map_err(|_| invalid())?;
    tokio::spawn(async move {
        loop {
            if reset::cleanup(&pool).await.is_err() {
                eprintln!("mail.cleanup_failed");
            }
            match reset::claim(&pool, &key).await {
                Ok(Some(delivery)) => {
                    let sent = match template.message(&delivery.email, &delivery.code) {
                        Ok(message) => matches!(
                            tokio::time::timeout(Duration::from_secs(30), relay.send(message))
                                .await,
                            Ok(Ok(_))
                        ),
                        Err(_) => false,
                    };
                    if reset::finish(&pool, delivery, sent).await.is_err() {
                        eprintln!("mail.ack_failed")
                    }
                    if !sent {
                        eprintln!("mail.delivery_failed")
                    }
                    continue;
                }
                Err(_) => eprintln!("mail.claim_failed"),
                Ok(None) => {}
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn sink_receives_only_addressed_message() {
        let template = Template::new("sender@example.invalid").unwrap();
        let message = template
            .message("recipient@example.invalid", "0123456789abcdef")
            .unwrap();
        let sink = lettre::transport::stub::AsyncStubTransport::new_ok();
        sink.send(message).await.unwrap();
        let messages = sink.messages().await;
        assert_eq!(messages.len(), 1);
        assert!(messages[0].1.contains("0123456789abcdef"));
        assert!(
            template
                .message("bad\r\nBcc: other@example.invalid", "code")
                .is_err()
        );
    }
}
