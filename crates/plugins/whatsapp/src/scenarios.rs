//! The M7 criteria end to end, against the stand-in: a message to a number without opt-in is
//! refused, an inbound message appears on the right lead, and a digest reaches an opted-in
//! owner. Nothing here reaches Meta.
use crate::contacts::{OptIn, OptInInput, OptOut, OptOutInput};
use crate::inbound::{receive, verify_challenge};
use crate::outbound::{Failure, StandIn, deliver_once};
use crate::phone::Number;
use crate::send::{Reply, ReplyInput, SendTemplate, TemplateInput};
use crate::settings::{self, SaveInput};
use crate::templates::{Save as TemplateSave, SaveInput as TemplateInputSave};
use crate::testing::*;
use backbone_core::actions::{ActionError, run};
use backbone_core::calls::{self, CallFuture, CallOutput};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::PgPool;
use uuid::Uuid;

const SECRET: &str = "meta-app-secret";
const LEAD: Uuid = Uuid::from_u128(0x1ead);
const NUMBER_ID: &str = "109876543210";

struct Setup {
    source: Uuid,
    template: Uuid,
}

async fn setup(pool: &PgPool) -> Setup {
    fixture(pool).await;
    let key = key();
    let source = settings::connect_webhook(&ctx(pool, &ADMIN_HASH), &key, "WhatsApp", SECRET)
        .await
        .unwrap();
    settings::save(
        &ctx(pool, &ADMIN_HASH),
        &key,
        COMPANY,
        SaveInput {
            phone_number_id: NUMBER_ID.into(),
            business_account_id: "200000000001".into(),
            token_sealed: None,
            verify_token_hash: None,
            intake_source: Some(source),
            mode: "stand_in".into(),
        },
        Some("EAAG-not-a-real-token"),
        Some("hello-meta"),
    )
    .await
    .unwrap();
    let template = run::<TemplateSave>(
        &ctx(pool, &ADMIN_HASH),
        TemplateInputSave {
            name: "welcome".into(),
            language: "en_GB".into(),
            category: "marketing".into(),
            body: "Hi {{1}}, thanks for getting in touch.".into(),
            status: "approved".into(),
        },
    )
    .await
    .unwrap();
    Setup { source, template }
}

fn opt_in_input(number: Number) -> OptInInput {
    OptInInput {
        number,
        display_name: Some("Ann Example".into()),
        person: None,
        entity_kind: "individual".into(),
        source: "in_person".into(),
        notice_version: "2026-12-v1".into(),
    }
}

fn sign(body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

fn inbound(from: &str, id: &str, text: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({"entry":[{"changes":[{"field":"messages","value":{
        "metadata":{"phone_number_id": NUMBER_ID},
        "contacts":[{"wa_id": from, "profile":{"name":"Ann Example"}}],
        "messages":[{"from": from, "id": id, "timestamp":"1700000000","type":"text","text":{"body": text}}]
    }}]}]}))
    .unwrap()
}

fn status_body(id: &str, status: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({"entry":[{"changes":[{"field":"messages","value":{
        "metadata":{"phone_number_id": NUMBER_ID},
        "statuses":[{"id": id, "status": status, "recipient_id":"447700900123"}]
    }}]}]}))
    .unwrap()
}

fn fake_lead<'a, 'b>(
    _: &'a backbone_core::actions::Access,
    input: Value,
    _: &'a mut backbone_core::actions::Tx<'b>,
) -> CallFuture<'a> {
    Box::pin(async move {
        let found = input["phone"] == "447700900123";
        Ok(CallOutput {
            value: json!({ "lead": found.then_some(LEAD) }),
            events: Vec::new(),
        })
    })
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_message_to_a_number_without_opt_in_is_refused(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    // The number exists as a contact only because someone wrote to us first.
    let body = inbound("447700900123", "wamid.1", "Hello");
    receive(&pool, &key, s.source, &body, &sign(&body))
        .await
        .unwrap();
    let contact: Uuid = sqlx::query_scalar("SELECT id FROM whatsapp_contact")
        .fetch_one(&pool)
        .await
        .unwrap();
    let result = run::<SendTemplate>(
        &ctx(&pool, &AGENT_HASH),
        TemplateInput {
            contact,
            template: s.template,
            params: vec!["Ann".into()],
        },
    )
    .await;
    assert_eq!(result, Err(ActionError::Denied));
    let queued: i64 =
        sqlx::query_scalar("SELECT count(*) FROM whatsapp_message WHERE direction='out'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(queued, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn an_opted_in_number_gets_the_template_through_the_stand_in(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let contact = run::<OptIn>(
        &ctx(&pool, &AGENT_HASH),
        opt_in_input(Number::new(&key, "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    let message = run::<SendTemplate>(
        &ctx(&pool, &AGENT_HASH),
        TemplateInput {
            contact,
            template: s.template,
            params: vec!["Ann".into()],
        },
    )
    .await
    .unwrap();
    let state: String = sqlx::query_scalar("SELECT status FROM whatsapp_message WHERE id=$1")
        .bind(message)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "queued");
    let sender = StandIn::new();
    assert!(deliver_once(&pool, &key, &sender).await.unwrap());
    assert!(!deliver_once(&pool, &key, &sender).await.unwrap());
    let sent = sender.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, "447700900123");
    assert_eq!(sent[0].body, "Hi Ann, thanks for getting in touch.");
    assert_eq!(sent[0].template.as_deref(), Some("welcome"));
    let row: (String, Option<String>) =
        sqlx::query_as("SELECT status, provider_id FROM whatsapp_message WHERE id=$1")
            .bind(message)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row.0, "sent");
    assert!(row.1.unwrap().starts_with("stand_in."));
    // The action wrote its audit entry and the worker's finish wrote one as the system.
    let audit: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM audit_entry WHERE action LIKE 'whatsapp.%' ORDER BY at, id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    for name in [
        "whatsapp.optin_record",
        "whatsapp.send_template",
        "whatsapp.outbound_claim",
        "whatsapp.outbound_finish",
    ] {
        assert!(audit.iter().any(|a| a == name), "{name} in {audit:?}");
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_template_must_be_approved_and_filled(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let contact = run::<OptIn>(
        &ctx(&pool, &AGENT_HASH),
        opt_in_input(Number::new(&key, "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    let wrong = |params: Vec<String>| TemplateInput {
        contact,
        template: s.template,
        params,
    };
    assert_eq!(
        run::<SendTemplate>(&ctx(&pool, &AGENT_HASH), wrong(vec![])).await,
        Err(ActionError::Invalid)
    );
    sqlx::query("UPDATE whatsapp_template SET status='rejected'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<SendTemplate>(&ctx(&pool, &AGENT_HASH), wrong(vec!["Ann".into()])).await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn opting_out_suppresses_the_number_for_good(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let number = || Number::new(&key, "+44 7700 900123").unwrap();
    let contact = run::<OptIn>(&ctx(&pool, &AGENT_HASH), opt_in_input(number()))
        .await
        .unwrap();
    run::<OptOut>(
        &ctx(&pool, &AGENT_HASH),
        OptOutInput {
            contact,
            source: "in_person".into(),
        },
    )
    .await
    .unwrap();
    let send = TemplateInput {
        contact,
        template: s.template,
        params: vec!["Ann".into()],
    };
    assert_eq!(
        run::<SendTemplate>(&ctx(&pool, &AGENT_HASH), send).await,
        Err(ActionError::Denied)
    );
    // Consenting again does not undo a suppression.
    assert_eq!(
        run::<OptIn>(&ctx(&pool, &AGENT_HASH), opt_in_input(number())).await,
        Err(ActionError::Conflict)
    );
    let reply = run::<Reply>(
        &ctx(&pool, &AGENT_HASH),
        ReplyInput {
            contact,
            text: "hi".into(),
        },
    )
    .await;
    assert_eq!(reply, Err(ActionError::Denied));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_reply_needs_the_contact_to_have_written_in_the_last_day(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let body = inbound("447700900123", "wamid.2", "Hello");
    receive(&pool, &key, s.source, &body, &sign(&body))
        .await
        .unwrap();
    let contact: Uuid = sqlx::query_scalar("SELECT id FROM whatsapp_contact")
        .fetch_one(&pool)
        .await
        .unwrap();
    let reply = || ReplyInput {
        contact,
        text: "Thanks, we will call you.".into(),
    };
    run::<Reply>(&ctx(&pool, &AGENT_HASH), reply())
        .await
        .unwrap();
    let sender = StandIn::new();
    deliver_once(&pool, &key, &sender).await.unwrap();
    assert_eq!(sender.sent()[0].body, "Thanks, we will call you.");
    assert_eq!(sender.sent()[0].template, None);
    sqlx::query("UPDATE whatsapp_contact SET last_inbound_at = now() - interval '25 hours'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Reply>(&ctx(&pool, &AGENT_HASH), reply()).await,
        Err(ActionError::Conflict)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn an_inbound_message_lands_on_the_right_lead_once(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    calls::register("leads.lead_find_by_phone", fake_lead).unwrap();
    let body = inbound("447700900123", "wamid.3", "Is the quote still open?");
    let first = receive(&pool, &key, s.source, &body, &sign(&body))
        .await
        .unwrap();
    assert_eq!((first.messages, first.repeated), (1, 0));
    let again = receive(&pool, &key, s.source, &body, &sign(&body))
        .await
        .unwrap();
    assert_eq!((again.messages, again.repeated), (0, 1));
    let row: (Option<Uuid>, i64) = sqlx::query_as(
        "SELECT c.lead_id, (SELECT count(*) FROM whatsapp_message WHERE direction='in') FROM whatsapp_contact c",
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(row, (Some(LEAD), 1));
    let shown = crate::queries::conversations(&ctx(&pool, &WATCHER_HASH))
        .await
        .unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].lead, Some(LEAD));
    assert!(shown[0].window_open);
    assert_eq!(shown[0].tail, "0123");
    let lines = crate::queries::thread(&ctx(&pool, &WATCHER_HASH), shown[0].contact)
        .await
        .unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "Is the quote still open?");
    assert!(lines[0].inbound);
    // A number Leads does not know stays unlinked.
    let other = inbound("447700900999", "wamid.4", "Hi");
    receive(&pool, &key, s.source, &other, &sign(&other))
        .await
        .unwrap();
    let unlinked: i64 =
        sqlx::query_scalar("SELECT count(*) FROM whatsapp_contact WHERE lead_id IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unlinked, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_forged_or_misdirected_delivery_stores_nothing(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let body = inbound("447700900123", "wamid.5", "Hello");
    assert_eq!(
        receive(&pool, &key, s.source, &body, "sha256=00").await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        receive(&pool, &key, s.source, &body, "").await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        receive(&pool, &key, Uuid::now_v7(), &body, &sign(&body)).await,
        Err(ActionError::Denied)
    );
    // A body signed for another number id than the saved one is refused as not ours.
    let other = serde_json::to_vec(&json!({"entry":[{"changes":[{"value":{
        "metadata":{"phone_number_id":"999999999999"},
        "messages":[{"from":"447700900123","id":"wamid.6","type":"text","text":{"body":"x"}}]}}]}]})).unwrap();
    let report = receive(&pool, &key, s.source, &other, &sign(&other))
        .await
        .unwrap();
    assert_eq!(report.rejected, 1);
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM whatsapp_message")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn stop_suppresses_and_statuses_only_move_forward(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let contact = run::<OptIn>(
        &ctx(&pool, &AGENT_HASH),
        opt_in_input(Number::new(&key, "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    let message = run::<SendTemplate>(
        &ctx(&pool, &AGENT_HASH),
        TemplateInput {
            contact,
            template: s.template,
            params: vec!["Ann".into()],
        },
    )
    .await
    .unwrap();
    deliver_once(&pool, &key, &StandIn::new()).await.unwrap();
    let provider: String =
        sqlx::query_scalar("SELECT provider_id FROM whatsapp_message WHERE id=$1")
            .bind(message)
            .fetch_one(&pool)
            .await
            .unwrap();
    for (state, expect) in [
        ("delivered", "delivered"),
        ("read", "read"),
        ("delivered", "read"),
    ] {
        let body = status_body(&provider, state);
        receive(&pool, &key, s.source, &body, &sign(&body))
            .await
            .unwrap();
        let now: String = sqlx::query_scalar("SELECT status FROM whatsapp_message WHERE id=$1")
            .bind(message)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(now, expect);
    }
    let stop = inbound("447700900123", "wamid.7", " Stop ");
    receive(&pool, &key, s.source, &stop, &sign(&stop))
        .await
        .unwrap();
    let again = run::<SendTemplate>(
        &ctx(&pool, &AGENT_HASH),
        TemplateInput {
            contact,
            template: s.template,
            params: vec!["Ann".into()],
        },
    )
    .await;
    assert_eq!(again, Err(ActionError::Denied));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_failed_send_is_tried_again_then_given_up(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let contact = run::<OptIn>(
        &ctx(&pool, &AGENT_HASH),
        opt_in_input(Number::new(&key, "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    let message = run::<SendTemplate>(
        &ctx(&pool, &AGENT_HASH),
        TemplateInput {
            contact,
            template: s.template,
            params: vec!["Ann".into()],
        },
    )
    .await
    .unwrap();
    let broken = StandIn::failing(Failure::Retry("provider_busy"));
    for _ in 0..3 {
        assert!(deliver_once(&pool, &key, &broken).await.unwrap());
        sqlx::query("UPDATE whatsapp_message SET next_attempt = now()")
            .execute(&pool)
            .await
            .unwrap();
    }
    let row: (String, Option<String>, i16) =
        sqlx::query_as("SELECT status, failure, attempts FROM whatsapp_message WHERE id=$1")
            .bind(message)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, ("failed".into(), Some("provider_busy".into()), 3));
    assert!(!deliver_once(&pool, &key, &broken).await.unwrap());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_company_switched_to_live_fails_plainly_without_a_real_sender(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let save = |mode: &str| SaveInput {
        phone_number_id: NUMBER_ID.into(),
        business_account_id: "200000000001".into(),
        token_sealed: None,
        verify_token_hash: None,
        intake_source: Some(s.source),
        mode: mode.into(),
    };
    run::<settings::Save>(&ctx(&pool, &ADMIN_HASH), save("live"))
        .await
        .unwrap();
    let contact = run::<OptIn>(
        &ctx(&pool, &AGENT_HASH),
        opt_in_input(Number::new(&key, "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    let message = run::<SendTemplate>(
        &ctx(&pool, &AGENT_HASH),
        TemplateInput {
            contact,
            template: s.template,
            params: vec!["Ann".into()],
        },
    )
    .await
    .unwrap();
    let sender = StandIn::new();
    deliver_once(&pool, &key, &sender).await.unwrap();
    assert!(sender.sent().is_empty());
    let failure: Option<String> =
        sqlx::query_scalar("SELECT failure FROM whatsapp_message WHERE id=$1")
            .bind(message)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(failure.as_deref(), Some("live_not_available"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn settings_need_manage_and_never_store_the_token_in_clear(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let input = SaveInput {
        phone_number_id: NUMBER_ID.into(),
        business_account_id: "200000000001".into(),
        token_sealed: None,
        verify_token_hash: None,
        intake_source: Some(s.source),
        mode: "stand_in".into(),
    };
    assert_eq!(
        run::<settings::Save>(&ctx(&pool, &AGENT_HASH), input.clone()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<TemplateSave>(
            &ctx(&pool, &AGENT_HASH),
            TemplateInputSave {
                name: "x".into(),
                language: "en".into(),
                category: "utility".into(),
                body: "b".into(),
                status: "approved".into(),
            }
        )
        .await,
        Err(ActionError::Denied)
    );
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT token_sealed FROM whatsapp_setting")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("EAAG"));
    let opened = key.open(settings::TOKEN_PURPOSE, COMPANY, &sealed).unwrap();
    assert_eq!(&opened[..], b"EAAG-not-a-real-token");
    let status = settings::status(&ctx(&pool, &WATCHER_HASH))
        .await
        .unwrap()
        .unwrap();
    assert!(status.has_token && status.webhook_connected);
    // Live with no token at all is refused.
    sqlx::query("DELETE FROM whatsapp_setting")
        .execute(&pool)
        .await
        .unwrap();
    let live = SaveInput {
        mode: "live".into(),
        ..input
    };
    assert_eq!(
        run::<settings::Save>(&ctx(&pool, &ADMIN_HASH), live).await,
        Err(ActionError::Conflict)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn meta_address_check_needs_the_saved_token(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let ok = verify_challenge(
        &pool,
        &key,
        s.source,
        "subscribe",
        "hello-meta",
        "1158201444",
    )
    .await;
    assert_eq!(ok.as_deref(), Ok("1158201444"));
    for (mode, token) in [("subscribe", "wrong"), ("other", "hello-meta")] {
        assert_eq!(
            verify_challenge(&pool, &key, s.source, mode, token, "1").await,
            Err(ActionError::Denied)
        );
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn nothing_crosses_companies_and_viewers_cannot_send(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    foreign_company(&pool).await;
    let contact = run::<OptIn>(
        &ctx(&pool, &AGENT_HASH),
        opt_in_input(Number::new(&key, "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    let send = TemplateInput {
        contact,
        template: s.template,
        params: vec!["Ann".into()],
    };
    // The other company has not connected WhatsApp, and cannot see this contact either way.
    assert_eq!(
        run::<SendTemplate>(&ctx(&pool, &FOREIGN_HASH), send.clone()).await,
        Err(ActionError::Conflict)
    );
    assert!(
        crate::queries::conversations(&ctx(&pool, &FOREIGN_HASH))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        crate::queries::thread(&ctx(&pool, &FOREIGN_HASH), contact).await,
        Err(ActionError::NotFound)
    );
    // A person who may only view cannot send or record consent.
    assert_eq!(
        run::<SendTemplate>(&ctx(&pool, &WATCHER_HASH), send).await,
        Err(ActionError::Denied)
    );
    let opt = opt_in_input(Number::new(&key, "+44 7700 900555").unwrap());
    assert_eq!(
        run::<OptIn>(&ctx(&pool, &WATCHER_HASH), opt).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_digest_goes_only_to_an_opted_in_staff_number(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    run::<TemplateSave>(
        &ctx(&pool, &ADMIN_HASH),
        TemplateInputSave {
            name: "owner_digest".into(),
            language: "en_GB".into(),
            category: "utility".into(),
            body: "Your summary: {{1}}".into(),
            status: "approved".into(),
        },
    )
    .await
    .unwrap();
    let _ = s;
    sqlx::query("INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES (gen_random_uuid(),$1,'reports',true)")
        .bind(ADMIN).execute(&pool).await.unwrap();
    crate::calls::register().unwrap();
    let call = |person: Uuid| {
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            let access = backbone_core::actions::authorize_read(
                &ctx(&pool, &ADMIN_HASH),
                "whatsapp",
                "whatsapp.view",
                &mut tx,
            )
            .await
            .unwrap();
            let out = calls::invoke("reports", "whatsapp.digest_send", &access, &mut tx,
                json!({"person": person, "company": COMPANY, "text": "Tasks created: 3\nLeads created: 1"})).await;
            tx.commit().await.unwrap();
            out.map(|o| o.value)
        }
    };
    // No number for this person yet.
    assert_eq!(call(AGENT).await.map(|_| ()), Err(ActionError::NotFound));
    let mut input = opt_in_input(Number::new(&key, "+44 7700 900321").unwrap());
    input.person = Some(AGENT);
    run::<OptIn>(&ctx(&pool, &ADMIN_HASH), input).await.unwrap();
    assert!(call(AGENT).await.is_ok());
    let sender = StandIn::new();
    deliver_once(&pool, &key, &sender).await.unwrap();
    assert_eq!(sender.sent()[0].to, "447700900321");
    assert_eq!(
        sender.sent()[0].body,
        "Your summary: Tasks created: 3 | Leads created: 1"
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_inbox_and_a_send_work_as_the_app_role(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let app = as_app(&pool).await;
    let body = inbound("447700900123", "wamid.8", "Hello");
    receive(&app, &key, s.source, &body, &sign(&body))
        .await
        .unwrap();
    let contact = run::<OptIn>(
        &ctx(&app, &AGENT_HASH),
        opt_in_input(Number::new(&key, "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    run::<SendTemplate>(
        &ctx(&app, &AGENT_HASH),
        TemplateInput {
            contact,
            template: s.template,
            params: vec!["Ann".into()],
        },
    )
    .await
    .unwrap();
    let sender = StandIn::new();
    assert!(deliver_once(&app, &key, &sender).await.unwrap());
    assert_eq!(sender.sent().len(), 1);
    assert_eq!(
        crate::queries::conversations(&ctx(&app, &WATCHER_HASH))
            .await
            .unwrap()
            .len(),
        1
    );
    let screen = crate::screens::screen(&ctx(&app, &WATCHER_HASH), "")
        .await
        .unwrap();
    assert_eq!(screen.title, "whatsapp-title");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_live_company_with_a_token_sends_through_the_graph_seam(pool: PgPool) {
    use crate::outbound::{GraphSender, live_target};
    use backbone_core::graph::{GraphError, StandIn as Meta};
    let s = setup(&pool).await;
    let key = key();
    // No token yet: nothing to send through.
    assert!(live_target(&pool, &key, COMPANY).await.unwrap().is_none());
    let company = settings::company(&ctx(&pool, &ADMIN_HASH)).await.unwrap();
    settings::save(
        &ctx(&pool, &ADMIN_HASH),
        &key,
        company,
        SaveInput {
            phone_number_id: NUMBER_ID.into(),
            business_account_id: "200000000001".into(),
            token_sealed: None,
            verify_token_hash: None,
            intake_source: Some(s.source),
            mode: "live".into(),
        },
        Some("page-token-123"),
        None,
    )
    .await
    .unwrap();
    let target = live_target(&pool, &key, COMPANY).await.unwrap().unwrap();
    assert_eq!(target.phone_number_id, NUMBER_ID);
    assert_eq!(&*target.token, "page-token-123");

    let contact = run::<OptIn>(
        &ctx(&pool, &AGENT_HASH),
        opt_in_input(Number::new(&key, "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    let send = || async {
        run::<SendTemplate>(
            &ctx(&pool, &AGENT_HASH),
            TemplateInput {
                contact,
                template: s.template,
                params: vec!["Ann".into()],
            },
        )
        .await
        .unwrap()
    };
    let first = send().await;
    let meta = Meta::new();
    meta.reply(Ok(json!({"messages": [{"id": "wamid.ABC"}]})));
    assert!(
        deliver_once(&pool, &key, &GraphSender::new(&meta))
            .await
            .unwrap()
    );
    let calls = meta.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "messages");
    let body = calls[0].body.clone().unwrap();
    assert_eq!(body["to"], "447700900123");
    assert_eq!(body["type"], "template");
    assert_eq!(
        body["template"]["components"][0]["parameters"][0]["text"],
        "Ann"
    );
    let (status, provider): (String, Option<String>) =
        sqlx::query_as("SELECT status, provider_id FROM whatsapp_message WHERE id=$1")
            .bind(first)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (status.as_str(), provider.as_deref()),
        ("sent", Some("wamid.ABC"))
    );

    // Meta refusing the message is final; an outage is retried.
    let second = send().await;
    meta.reply(Err(GraphError::Status(400)));
    deliver_once(&pool, &key, &GraphSender::new(&meta))
        .await
        .unwrap();
    let failure: Option<String> =
        sqlx::query_scalar("SELECT failure FROM whatsapp_message WHERE id=$1")
            .bind(second)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(failure.as_deref(), Some("rejected"));
    let third = send().await;
    meta.reply(Err(GraphError::Status(503)));
    deliver_once(&pool, &key, &GraphSender::new(&meta))
        .await
        .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM whatsapp_message WHERE id=$1")
        .bind(third)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "queued");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn secrets_on_the_setup_screen_are_password_fields_with_no_saved_value(pool: PgPool) {
    use backbone_core::screens::{Block, FieldKind};
    fixture(&pool).await;
    let ctx = ctx(&pool, &ADMIN_HASH);
    let screen = crate::screens::screen(&ctx, "setup").await.unwrap();
    let fields: Vec<_> = screen
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Form {
                action: "settings_save",
                fields,
                ..
            } => Some(fields),
            _ => None,
        })
        .flatten()
        .collect();
    for name in ["token", "verify_token", "app_secret"] {
        let field = fields.iter().find(|f| f.name == name).unwrap();
        assert_eq!(field.kind, FieldKind::Secret, "{name}");
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_stop_after_queueing_stops_the_message_before_it_is_sent(pool: PgPool) {
    let s = setup(&pool).await;
    let key = key();
    let contact = run::<OptIn>(
        &ctx(&pool, &AGENT_HASH),
        opt_in_input(Number::new(&key, "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    let message = run::<SendTemplate>(
        &ctx(&pool, &AGENT_HASH),
        TemplateInput {
            contact,
            template: s.template,
            params: vec!["Ann".into()],
        },
    )
    .await
    .unwrap();
    // The contact opts out while the message waits in the queue.
    run::<OptOut>(
        &ctx(&pool, &AGENT_HASH),
        OptOutInput {
            contact,
            source: "stop_word".into(),
        },
    )
    .await
    .unwrap();
    let sender = StandIn::new();
    assert!(!deliver_once(&pool, &key, &sender).await.unwrap());
    assert!(sender.sent().is_empty());
    let (status, failure): (String, Option<String>) =
        sqlx::query_as("SELECT status, failure FROM whatsapp_message WHERE id=$1")
            .bind(message)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (status.as_str(), failure.as_deref()),
        ("failed", Some("suppressed"))
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn each_company_sends_with_its_own_token_only(pool: PgPool) {
    use crate::outbound::live_target;
    let _ = setup(&pool).await;
    foreign_company(&pool).await;
    let key = key();
    let other = Uuid::from_u128(0xa2);
    let live = |token: &'static str, hash: &'static [u8; 32], company: Uuid, id: &'static str| {
        let pool = pool.clone();
        async move {
            let key = self::key();
            settings::save(
                &ctx(&pool, hash),
                &key,
                company,
                SaveInput {
                    phone_number_id: id.into(),
                    business_account_id: "200000000001".into(),
                    token_sealed: None,
                    verify_token_hash: None,
                    intake_source: None,
                    mode: "live".into(),
                },
                Some(token),
                None,
            )
            .await
            .unwrap();
        }
    };
    live("token-one", &ADMIN_HASH, COMPANY, "100000000001").await;
    // The second company has no live setting yet: it must not borrow the first one's token.
    assert!(live_target(&pool, &key, other).await.unwrap().is_none());
    live("token-two", &FOREIGN_HASH, other, "100000000002").await;
    let one = live_target(&pool, &key, COMPANY).await.unwrap().unwrap();
    let two = live_target(&pool, &key, other).await.unwrap().unwrap();
    assert_eq!(
        (one.token.to_string(), one.phone_number_id.as_str()),
        ("token-one".to_owned(), "100000000001")
    );
    assert_eq!(
        (two.token.to_string(), two.phone_number_id.as_str()),
        ("token-two".to_owned(), "100000000002")
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_stopped_number_shows_no_send_forms_and_a_refusal_with_its_own_reason(pool: PgPool) {
    use backbone_core::screens::Block;
    let s = setup(&pool).await;
    let key = key();
    let contact = run::<OptIn>(
        &ctx(&pool, &AGENT_HASH),
        opt_in_input(Number::new(&key, "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    let ask = ctx(&pool, &AGENT_HASH);
    let page = format!("c/{contact}");
    let forms = |screen: &backbone_core::screens::Screen| {
        screen
            .blocks
            .iter()
            .filter(|b| matches!(b, Block::Form { .. }))
            .count()
    };
    let before = crate::screens::screen(&ask, &page).await.unwrap();
    assert!(forms(&before) >= 2, "template send and opt-out are offered");
    run::<OptOut>(
        &ask,
        OptOutInput {
            contact,
            source: "in_person".into(),
        },
    )
    .await
    .unwrap();
    let after = crate::screens::screen(&ask, &page).await.unwrap();
    assert_eq!(forms(&after), 0, "nothing can be sent to a stopped number");
    assert!(
        after
            .blocks
            .iter()
            .any(|b| matches!(b, Block::Text("whatsapp-opted-out")))
    );
    let posted = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    };
    let id = contact.to_string();
    let template = s.template.to_string();
    assert_eq!(
        crate::screens::act(
            &ask,
            "send_template",
            &posted(&[("contact", &id), ("template", &template), ("values", "Ann"),])
        )
        .await,
        Err(ActionError::Refused("whatsapp-refuse-opted-out"))
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn inbox_shows_latest_local_messages_and_refuses_mismatched_contacts(pool: PgPool) {
    let s = setup(&pool).await;
    foreign_company(&pool).await;
    let body = inbound("447700900123", "wamid.301", "First");
    receive(&pool, &key(), s.source, &body, &sign(&body))
        .await
        .unwrap();
    let contact: Uuid = sqlx::query_scalar("SELECT id FROM whatsapp_contact")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO whatsapp_message(id,created_at,created_by,company_id,contact_id,direction,kind,body,status)
        SELECT gen_random_uuid(),now()+n*interval '1 second',$1,$2,$3,'in','text',n::text,'received'
        FROM generate_series(1,500) n")
        .bind(AGENT).bind(COMPANY).bind(contact).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO whatsapp_message(id,created_at,created_by,company_id,contact_id,direction,kind,body,status,next_attempt)
        VALUES (gen_random_uuid(),now()+interval '1 day',$1,$2,$3,'out','text','Other company','queued',now())")
        .bind(AGENT).bind(Uuid::from_u128(0xa2)).bind(contact).execute(&pool).await.unwrap();
    let app = as_app(&pool).await;
    let agent = ctx(&app, &AGENT_HASH);
    let list = crate::queries::conversations(&agent).await.unwrap();
    assert_eq!(list[0].last_text.as_deref(), Some("500"));
    let thread = crate::queries::thread(&agent, contact).await.unwrap();
    assert_eq!(thread.len(), 500);
    assert_eq!(thread[0].text, "1");
    assert_eq!(thread[499].text, "500");
    assert!(crate::outbound::claim_next(&app).await.unwrap().is_none());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn queued_replies_and_templates_need_current_window_or_approval(pool: PgPool) {
    let s = setup(&pool).await;
    let body = inbound("447700900123", "wamid.302", "First");
    receive(&pool, &key(), s.source, &body, &sign(&body))
        .await
        .unwrap();
    let agent = ctx(&pool, &AGENT_HASH);
    let contact = run::<OptIn>(
        &agent,
        opt_in_input(Number::new(&key(), "+44 7700 900123").unwrap()),
    )
    .await
    .unwrap();
    run::<Reply>(
        &agent,
        ReplyInput {
            contact,
            text: "Thank you".into(),
        },
    )
    .await
    .unwrap();
    run::<SendTemplate>(
        &agent,
        TemplateInput {
            contact,
            template: s.template,
            params: vec!["Ann".into()],
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE whatsapp_contact SET last_inbound_at=now()-interval '25 hours'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE whatsapp_template SET status='rejected'")
        .execute(&pool)
        .await
        .unwrap();
    let sender = StandIn::new();
    assert!(!deliver_once(&pool, &key(), &sender).await.unwrap());
    assert!(sender.sent().is_empty());
    let failed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM whatsapp_message WHERE status='failed' AND direction='out'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(failed, 2);
}
