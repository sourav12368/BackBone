use super::*;
use crate::testing::*;
use sqlx::PgPool;

fn blocks_text(screen: &Screen) -> String {
    format!("{:?}", screen.blocks)
}

fn post(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

async fn lead_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM leads_lead")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn home_shows_radar_and_open_leads_to_those_allowed_and_refuses_others(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", MATE, 1).await;
    sqlx::query("UPDATE leads_lead SET next_follow_up_on=next_follow_up_on-5 WHERE id=$1")
        .bind(lead)
        .execute(&pool)
        .await
        .unwrap();
    let shown = screen(&ctx(&pool, &MATE_HASH), "").await.unwrap();
    assert_eq!(shown.title, "leads-title");
    let text = blocks_text(&shown);
    assert!(text.contains("leads-state-overdue"));
    assert!(text.contains(&format!("lead/{lead}")));
    assert!(screen(&ctx(&pool, &OUTSIDER_HASH), "").await.is_err());
    assert!(matches!(
        screen(&ctx(&pool, &MATE_HASH), "nowhere").await,
        Err(ActionError::NotFound)
    ));
    assert!(matches!(
        screen(&ctx(&pool, &MATE_HASH), "lead/not-an-id").await,
        Err(ActionError::NotFound)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn every_page_renders_for_a_person_who_may_use_it(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", MATE, 1).await;
    let c = ctx(&pool, &OWNER_HASH);
    for path in [
        "".to_owned(),
        "new".into(),
        "import".into(),
        "setup".into(),
        format!("lead/{lead}"),
    ] {
        screen(&c, &path).await.unwrap_or_else(|_| panic!("{path}"));
    }
    let detail = screen(&c, &format!("lead/{lead}")).await.unwrap();
    assert!(blocks_text(&detail).contains("Ann Example"));
    // A lead outside the caller's scope is not found.
    sqlx::query("UPDATE person_grant SET scope='own' WHERE capability='leads.view'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        screen(&ctx(&pool, &OWNER_HASH), &format!("lead/{lead}")).await,
        Err(ActionError::NotFound)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_person_can_add_move_log_reassign_and_merge_from_the_screens(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    // Set up a pipeline the way the setup page does.
    act(
        &c,
        "pipeline_new",
        &post(&[
            ("name", "Weddings"),
            ("open_stages", "New, Quote sent"),
            ("won_stage", "Booked"),
            ("lost_stage", "Not now"),
        ]),
    )
    .await
    .unwrap();
    let pipelines = queries::pipelines(&c).await.unwrap();
    let pipeline = pipelines[0].id.to_string();
    assert_eq!(pipelines[0].stages.len(), 4);
    act(&c, "source_new", &post(&[("name", "Open day")]))
        .await
        .unwrap();
    let tomorrow = queries::day(&c, 1).await.unwrap();
    let made = |name: &str, email: &str| {
        post(&[
            ("pipeline", pipeline.as_str()),
            ("source", ""),
            ("name", name),
            ("email", email),
            ("phone", ""),
            ("next_follow_up_on", tomorrow.as_str()),
            ("owner", ""),
        ])
    };
    let a = act(&c, "lead_new", &made("Ann Example", "ann@example.invalid"))
        .await
        .unwrap();
    let b = act(&c, "lead_new", &made("Ann E", "ann@example.invalid"))
        .await
        .unwrap();
    assert_eq!(lead_count(&pool).await, 2);
    // The same email on two leads is flagged on the page.
    let page = screen(&c, &format!("lead/{a}")).await.unwrap();
    assert!(blocks_text(&page).contains(&b));

    // A lead that stays open needs a follow-up date: refused, nothing changes.
    let won = pipelines[0].stages[2].id.to_string();
    let open = pipelines[0].stages[1].id.to_string();
    let refused = act(
        &c,
        "stage_move",
        &post(&[("lead", &a), ("stage", &open), ("next_follow_up_on", "")]),
    )
    .await;
    assert!(matches!(
        refused,
        Err(ActionError::Refused("leads-refuse-follow-up-required"))
    ));
    act(
        &c,
        "stage_move",
        &post(&[
            ("lead", &a),
            ("stage", &open),
            ("next_follow_up_on", &tomorrow),
        ]),
    )
    .await
    .unwrap();
    act(
        &c,
        "log_contact",
        &post(&[("lead", &a), ("kind", "call"), ("note", "Rang about June")]),
    )
    .await
    .unwrap();
    act(
        &c,
        "followup_set",
        &post(&[
            ("lead", &a),
            ("next_follow_up_on", &queries::day(&c, 3).await.unwrap()),
        ]),
    )
    .await
    .unwrap();
    act(
        &c,
        "reassign",
        &post(&[("lead", &a), ("owner", &MATE.to_string())]),
    )
    .await
    .unwrap();
    let shown = screen(&c, &format!("lead/{a}")).await.unwrap();
    assert!(blocks_text(&shown).contains("Rang about June"));

    // Merge the second into the first; the merged one now shows as a record only.
    act(&c, "merge", &post(&[("keep", &a), ("merge", &b)]))
        .await
        .unwrap();
    let merged = screen(&c, &format!("lead/{b}")).await.unwrap();
    assert!(blocks_text(&merged).contains("leads-merged-note"));
    let again = act(&c, "merge", &post(&[("keep", &a), ("merge", &b)])).await;
    assert!(again.is_err());
    // Won closes it, and a date must then be left out.
    let with_date = act(
        &c,
        "stage_move",
        &post(&[
            ("lead", &a),
            ("stage", &won),
            ("next_follow_up_on", &tomorrow),
        ]),
    )
    .await;
    assert!(matches!(
        with_date,
        Err(ActionError::Refused("leads-refuse-follow-up-on-closed"))
    ));
    act(
        &c,
        "stage_move",
        &post(&[("lead", &a), ("stage", &won), ("next_follow_up_on", "")]),
    )
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn csv_import_and_erase_work_from_the_screens_and_refuse_bad_input(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let lead = open_lead(&pool, "Ann Example", MATE, 1).await;
    let pipeline: Uuid = sqlx::query_scalar("SELECT id FROM leads_pipeline")
        .fetch_one(&pool)
        .await
        .unwrap();
    let pipeline = pipeline.to_string();
    let tomorrow = queries::day(&c, 1).await.unwrap();
    let import = |csv: &str| {
        post(&[
            ("pipeline", pipeline.as_str()),
            ("source", ""),
            ("csv", csv),
            ("name_column", "Name"),
            ("email_column", "Email"),
            ("phone_column", ""),
            ("next_follow_up_on", tomorrow.as_str()),
        ])
    };
    let made = act(
        &c,
        "import_csv",
        &import("Name,Email\nBob One,bob@example.invalid\nCat Two,cat@example.invalid\n"),
    )
    .await
    .unwrap();
    assert_eq!(made, "2");
    assert_eq!(lead_count(&pool).await, 3);
    // Some rows bad: the good ones are filed and the result page lists the skipped lines.
    let partly = act(
        &c,
        "import_csv",
        &import("Name,Email\nDan Three,dan@example.invalid\n,nobody\nEve Four,not-an-email\n"),
    )
    .await
    .unwrap();
    assert_eq!(partly, "to:import/done/1/3n-4e");
    let page = screen(&c, partly.strip_prefix("to:").unwrap())
        .await
        .unwrap();
    let text = blocks_text(&page);
    assert!(text.contains("leads-import-reason-missing_name"), "{text}");
    assert!(text.contains("leads-import-reason-bad_email"), "{text}");
    assert!(screen(&c, "import/done/1/3x").await.is_err());
    assert!(screen(&c, "import/done/x/3n").await.is_err());
    assert_eq!(lead_count(&pool).await, 4);
    // Every row bad: refused, nothing is filed.
    assert!(
        act(&c, "import_csv", &import("Name,Email\n,nobody\n"))
            .await
            .is_err()
    );
    assert_eq!(lead_count(&pool).await, 4);
    // Erase needs the box ticked.
    let id = lead.to_string();
    assert!(matches!(
        act(&c, "erase", &post(&[("lead", &id)])).await,
        Err(ActionError::Invalid)
    ));
    assert!(matches!(
        act(&c, "erase", &post(&[("lead", &id), ("confirm", "")])).await,
        Err(ActionError::Invalid)
    ));
    act(&c, "erase", &post(&[("lead", &id), ("confirm", "on")]))
        .await
        .unwrap();
    let name: String = sqlx::query_scalar("SELECT name FROM leads_lead WHERE id=$1")
        .bind(lead)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(name, crate::erase::ERASED_NAME);
    assert!(matches!(
        act(&c, "nonsense", &post(&[])).await,
        Err(ActionError::NotFound)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_web_form_is_connected_once_and_its_secret_is_sealed(pool: PgPool) {
    fixture(&pool, "all").await;
    intake::install_field_key(intake::FieldKey::from_hex(&"07".repeat(32)).unwrap());
    let c = ctx(&pool, &OWNER_HASH);
    open_lead(&pool, "Ann Example", MATE, 1).await;
    let pipeline: Uuid = sqlx::query_scalar("SELECT id FROM leads_pipeline")
        .fetch_one(&pool)
        .await
        .unwrap();
    let shown = screen(&c, "connect").await.unwrap();
    let text = blocks_text(&shown);
    assert!(text.contains("/intake/leads/"));
    // Take the id and secret the page offered and post them back.
    let (id, secret, tag) = {
        let Some(Block::Form { fields, .. }) = shown.blocks.last() else {
            panic!("no form");
        };
        let value = |name: &str| match fields.iter().find(|f| f.name == name).map(|f| &f.kind) {
            Some(FieldKind::Hidden(v)) => v.clone(),
            _ => panic!("no {name}"),
        };
        (value("id"), value("secret"), value("tag"))
    };
    let pipeline = pipeline.to_string();
    act(
        &c,
        "connect_form",
        &post(&[
            ("id", &id),
            ("secret", &secret),
            ("tag", &tag),
            ("name", "Website"),
            ("pipeline", &pipeline),
            ("source", ""),
        ]),
    )
    .await
    .unwrap();
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret_sealed FROM intake_source")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!sealed.windows(secret.len()).any(|w| w == secret.as_bytes()));
    assert!(blocks_text(&screen(&c, "setup").await.unwrap()).contains("Website"));
    act(&c, "intake_revoke", &post(&[("id", &id)]))
        .await
        .unwrap();
    // A secret the person chose, even with a real tag, is refused: only server-made ones count.
    let guessable = "00".repeat(32);
    let forged = act(
        &c,
        "connect_form",
        &post(&[
            ("id", &id),
            ("secret", &guessable),
            ("tag", &tag),
            ("name", "Forged"),
            ("pipeline", &pipeline),
            ("source", ""),
        ]),
    )
    .await;
    assert!(matches!(forged, Err(ActionError::Invalid)));
    // A bad secret is refused and nothing is connected.
    let refused = act(
        &c,
        "connect_form",
        &post(&[
            ("id", &Uuid::now_v7().to_string()),
            ("secret", "zz"),
            ("name", "Other"),
            ("pipeline", &pipeline),
            ("source", ""),
        ]),
    )
    .await;
    assert!(matches!(refused, Err(ActionError::Invalid)));
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM intake_source")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_pipelines_stages_can_be_renamed_added_and_removed_from_the_setup_page(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    open_lead(&pool, "Ann Example", MATE, 3).await;
    let before = queries::pipelines(&c).await.unwrap();
    let p = &before[0];
    assert_eq!(p.stages.len(), 3);
    let page = blocks_text(&screen(&c, "setup").await.unwrap());
    assert!(page.contains("stage_0_name") && page.contains("pipeline_edit"));
    let ids: Vec<String> = p.stages.iter().map(|s| s.id.to_string()).collect();
    let pid = p.id.to_string();
    // Rename the first stage, keep the others, add one open stage.
    act(
        &c,
        "pipeline_edit",
        &post(&[
            ("id", &pid),
            ("name", "Weddings"),
            ("stage_0_id", &ids[0]),
            ("stage_0_name", "Enquiry"),
            ("stage_1_id", &ids[1]),
            ("stage_1_name", "Booked"),
            ("stage_2_id", &ids[2]),
            ("stage_2_name", "Not now"),
            ("new_open_stage", "Quote sent"),
        ]),
    )
    .await
    .unwrap();
    let after = queries::pipelines(&c).await.unwrap();
    let names: Vec<&str> = after[0].stages.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Enquiry", "Quote sent", "Booked", "Not now"]);
    assert_eq!(after[0].stages[0].id, p.stages[0].id);
    // Emptying the stage that holds a lead is refused and nothing changes.
    let ids: Vec<String> = after[0].stages.iter().map(|s| s.id.to_string()).collect();
    let refused = act(
        &c,
        "pipeline_edit",
        &post(&[
            ("id", &pid),
            ("name", "Weddings"),
            ("stage_0_id", &ids[0]),
            ("stage_0_name", ""),
            ("stage_1_id", &ids[1]),
            ("stage_1_name", "Quote sent"),
            ("stage_2_id", &ids[2]),
            ("stage_2_name", "Booked"),
            ("stage_3_id", &ids[3]),
            ("stage_3_name", "Not now"),
        ]),
    )
    .await;
    assert!(refused.is_err());
    assert_eq!(queries::pipelines(&c).await.unwrap()[0].stages.len(), 4);
    // A stage id in the wrong place, or a person without company-wide scope, is refused.
    let swapped = act(
        &c,
        "pipeline_edit",
        &post(&[
            ("id", &pid),
            ("name", "Weddings"),
            ("stage_0_id", &ids[1]),
            ("stage_0_name", "x"),
        ]),
    )
    .await;
    assert!(matches!(swapped, Err(ActionError::Invalid)));
    sqlx::query("UPDATE person_grant SET scope='own' WHERE capability='leads.edit'")
        .execute(&pool)
        .await
        .unwrap();
    let c = ctx(&pool, &MATE_HASH);
    let denied = act(&c, "pipeline_edit", &post(&[("id", &pid), ("name", "X")])).await;
    assert!(denied.is_err());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_people_offered_are_only_those_the_callers_scope_covers(pool: PgPool) {
    fixture(&pool, "all").await;
    let all = queries::people(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    assert!(all.iter().any(|(id, _)| *id == MATE));
    sqlx::query("UPDATE person_grant SET scope='own' WHERE capability='leads.view'")
        .execute(&pool)
        .await
        .unwrap();
    let own = queries::people(&ctx(&pool, &MATE_HASH)).await.unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].0, MATE);
    sqlx::query("UPDATE person_grant SET scope='team' WHERE capability='leads.view'")
        .execute(&pool)
        .await
        .unwrap();
    let team = queries::people(&ctx(&pool, &MATE_HASH)).await.unwrap();
    let ids: Vec<Uuid> = team.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&MATE) && ids.contains(&OWNER) && !ids.contains(&OUTSIDER));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_meta_source_is_connected_with_the_app_secret_and_shows_its_address(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    open_lead(&pool, "Ann Example", MATE, 1).await;
    let pipeline: Uuid = sqlx::query_scalar("SELECT id FROM leads_pipeline")
        .fetch_one(&pool)
        .await
        .unwrap();
    let pipeline = pipeline.to_string();
    let meta = screen(&c, "connect-meta").await.unwrap();
    assert!(meta.blocks.iter().any(|b| matches!(b, Block::Form { fields, .. } if fields.iter().any(|f| f.name=="app_secret" && f.kind==FieldKind::Secret))));
    intake::install_field_key(intake::FieldKey::from_hex(&"07".repeat(32)).unwrap());
    let done = act(
        &c,
        "connect_meta_form",
        &post(&[
            ("name", "Facebook ads"),
            ("app_secret", "0123456789abcdef0123456789abcdef"),
            ("pipeline", &pipeline),
            ("source", ""),
        ]),
    )
    .await
    .unwrap();
    let setup = screen(&c, "setup").await.unwrap();
    assert!(blocks_text(&setup).contains(&format!("/intake/meta/{done}")));
    // A short secret is refused.
    let short = act(
        &c,
        "connect_meta_form",
        &post(&[
            ("name", "Bad"),
            ("app_secret", "short"),
            ("pipeline", &pipeline),
            ("source", ""),
        ]),
    )
    .await;
    assert!(matches!(short, Err(ActionError::Invalid)));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn old_delivery_records_are_removed_by_hand_for_the_days_chosen(pool: PgPool) {
    fixture(&pool, "all").await;
    intake::install_field_key(intake::FieldKey::from_hex(&"07".repeat(32)).unwrap());
    let c = ctx(&pool, &OWNER_HASH);
    let source = intake::connect_given(
        &c,
        intake::installed_field_key().unwrap(),
        "leads",
        "meta_lead_ads",
        "Ads",
        "0123456789abcdef0123456789abcdef",
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO intake_delivery (source_id, delivery_id, created_at) VALUES
         ($1,'old',now()-interval '100 days'), ($1,'new',now()-interval '1 day')",
    )
    .bind(source)
    .execute(&pool)
    .await
    .unwrap();
    let count = |pool: PgPool| async move {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM intake_delivery")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert_eq!(count(pool.clone()).await, 2);
    // Fewer than a week, or not a number, is refused and nothing is removed.
    for bad in ["3", "0", "-5", "abc", ""] {
        assert!(
            act(&c, "intake_purge", &post(&[("older_than_days", bad)]))
                .await
                .is_err(),
            "{bad}"
        );
    }
    // Someone without company-wide settings access cannot do it.
    sqlx::query("UPDATE person_grant SET scope='own' WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        act(
            &ctx(&pool, &MATE_HASH),
            "intake_purge",
            &post(&[("older_than_days", "30")])
        )
        .await
        .is_err()
    );
    assert_eq!(count(pool.clone()).await, 2);
    // By hand, for 30 days: the 100-day-old record goes and the recent one stays. No
    // retention rule is needed or consulted.
    act(&c, "intake_purge", &post(&[("older_than_days", "30")]))
        .await
        .unwrap();
    assert_eq!(count(pool.clone()).await, 1);
    let left: String = sqlx::query_scalar("SELECT delivery_id FROM intake_delivery")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, "new");
}
