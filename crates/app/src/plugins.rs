//! The plugins compiled into this binary, in the order their migrations run.
use backbone_core::db;
use sqlx::PgPool;

type Migrate = for<'a> fn(
    &'a PgPool,
) -> std::pin::Pin<
    Box<dyn Future<Output = Result<(), sqlx::migrate::MigrateError>> + Send + 'a>,
>;

/// A plugin always comes after the plugins it requires.
const LINKED: &[(&str, Migrate)] = &[
    (backbone_plugin_my_work::ID, |p| {
        Box::pin(backbone_plugin_my_work::migrate(p))
    }),
    (backbone_plugin_projects::ID, |p| {
        Box::pin(backbone_plugin_projects::migrate(p))
    }),
    (backbone_plugin_leads::ID, |p| {
        Box::pin(backbone_plugin_leads::migrate(p))
    }),
    (backbone_plugin_people::ID, |p| {
        Box::pin(backbone_plugin_people::migrate(p))
    }),
    (backbone_plugin_payroll::ID, |p| {
        Box::pin(backbone_plugin_payroll::migrate(p))
    }),
    (backbone_plugin_finance::ID, |p| {
        Box::pin(backbone_plugin_finance::migrate(p))
    }),
    (backbone_plugin_automation::ID, |p| {
        Box::pin(backbone_plugin_automation::migrate(p))
    }),
    (backbone_plugin_reports::ID, |p| {
        Box::pin(backbone_plugin_reports::migrate(p))
    }),
    (backbone_plugin_whatsapp::ID, |p| {
        Box::pin(backbone_plugin_whatsapp::migrate(p))
    }),
];

/// Core first, then every linked plugin.
pub async fn migrate_all(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    db::migrate(pool).await?;
    for (_, migrate) in LINKED {
        migrate(pool).await?;
    }
    Ok(())
}

/// Hand each linked plugin's screens to the web layer (decision 0039). Call once at start-up.
pub fn register_screens() {
    backbone_core::screens::register(
        backbone_plugin_projects::ID,
        backbone_plugin_projects::screens::screen,
    );
    backbone_core::screens::register(
        backbone_plugin_my_work::ID,
        backbone::my_work::screen::screen,
    );
    backbone_core::screens::register(
        backbone_plugin_finance::ID,
        backbone_plugin_finance::screens::screen,
    );
    backbone_core::screens::register_actions(
        backbone_plugin_finance::ID,
        backbone_plugin_finance::screens::act,
    );
    backbone_core::screens::register_files(
        backbone_plugin_finance::ID,
        backbone_plugin_finance::screens::FILE_HOOKS,
    );
    if let Ok(kit) = backbone_web::load_kit() {
        backbone_plugin_finance::set_kit(kit);
    }
    backbone_core::screens::register(
        backbone_plugin_people::ID,
        backbone_plugin_people::screens::screen,
    );
    backbone_core::screens::register(
        backbone_plugin_payroll::ID,
        backbone_plugin_payroll::screens::screen,
    );
    backbone_core::screens::register_actions(
        backbone_plugin_payroll::ID,
        backbone_plugin_payroll::screens::act,
    );
    backbone_core::screens::register_files(
        backbone_plugin_payroll::ID,
        backbone_plugin_payroll::screens::FILE_HOOKS,
    );
    backbone_core::screens::register(
        backbone_plugin_leads::ID,
        backbone_plugin_leads::screens::screen,
    );
    backbone_core::screens::register(
        backbone_plugin_reports::ID,
        backbone_plugin_reports::screens::screen,
    );
    backbone_core::screens::register(
        backbone_plugin_whatsapp::ID,
        backbone_plugin_whatsapp::screens::screen,
    );
    backbone_core::screens::register_actions(
        backbone_plugin_leads::ID,
        backbone_plugin_leads::screens::act,
    );
    backbone_core::screens::register_actions(
        backbone_plugin_projects::ID,
        backbone_plugin_projects::screens::act,
    );
    backbone_core::screens::register_actions(
        backbone_plugin_whatsapp::ID,
        backbone_plugin_whatsapp::screens::act,
    );
    backbone_core::screens::register_actions(
        backbone_plugin_reports::ID,
        backbone_plugin_reports::screens::act,
    );
    backbone_core::screens::register_actions(
        backbone_plugin_people::ID,
        backbone_plugin_people::screens::act,
    );
    backbone_core::screens::register_actions(
        backbone_plugin_my_work::ID,
        backbone::my_work::duties::act,
    );
    backbone_core::screens::register(backbone_plugin_automation::ID, backbone::automation::screen);
    backbone_core::screens::register_actions(
        backbone_plugin_automation::ID,
        backbone::automation::act,
    );
    backbone_core::screens::register_files(
        backbone_plugin_projects::ID,
        backbone_plugin_projects::screens::FILE_HOOKS,
    );
    backbone_core::screens::register_files(
        backbone_plugin_people::ID,
        backbone_plugin_people::screens::FILE_HOOKS,
    );
}

/// Hand each linked plugin's cross-plugin calls to core (decision 0041). Call once at start-up.
pub fn register_calls() -> std::io::Result<()> {
    backbone_plugin_projects::calls::register()
        .map_err(|_| std::io::Error::other("calls.register"))?;
    backbone_plugin_finance::calls::register()
        .map_err(|_| std::io::Error::other("calls.register"))?;
    backbone_plugin_leads::calls::register()
        .map_err(|_| std::io::Error::other("calls.register"))?;
    backbone_plugin_whatsapp::calls::register().map_err(|_| std::io::Error::other("calls.register"))
}

/// Hand queued WhatsApp messages to the stand-in sender, every few seconds for as long as the
/// process runs. Nothing leaves the machine until a real sender exists (decision 0046). A
/// failed pass is reported by code only and tried again on the next tick.
pub fn start_whatsapp_outbound(pool: PgPool) -> std::io::Result<()> {
    let key = std::env::var("FIELD_KEY")
        .map_err(|_| std::io::Error::other("auth.config"))
        .and_then(|k| {
            backbone_core::actions::intake::FieldKey::from_hex(&k)
                .map_err(|_| std::io::Error::other("auth.config"))
        })?;
    tokio::spawn(async move {
        let stand_in = backbone_plugin_whatsapp::outbound::StandIn::new();
        loop {
            match whatsapp_pass(&pool, &key, &stand_in).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(_) => eprintln!("whatsapp.pass_failed"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    });
    Ok(())
}

/// One send. A company switched to `live` with a token is sent through Meta's Graph API
/// (`META_GRAPH_BASE` may point at a stand-in for Meta), each with its own token; every other
/// company is handed to the stand-in, which sends nothing.
async fn whatsapp_pass(
    pool: &PgPool,
    key: &backbone_core::actions::intake::FieldKey,
    stand_in: &backbone_plugin_whatsapp::outbound::StandIn,
) -> Result<bool, backbone_core::actions::ActionError> {
    use backbone_plugin_whatsapp::outbound::{claim_next, live_target, send_and_finish};
    let Some(claimed) = claim_next(pool).await? else {
        return Ok(false);
    };
    let client = match live_target(pool, key, claimed.company).await? {
        Some(target) => {
            let base = std::env::var("META_GRAPH_BASE")
                .unwrap_or_else(|_| crate::graph::DEFAULT_BASE.to_owned());
            let base = format!("{}/{}", base.trim_end_matches('/'), target.phone_number_id);
            crate::graph::GraphClient::new(&base, &target.token).ok()
        }
        None => None,
    };
    let graph = client
        .as_ref()
        .map(|c| c as &dyn backbone_core::graph::Graph);
    send_and_finish(pool, key, stand_in, graph, &claimed).await?;
    Ok(true)
}

/// Open the file stores named by `FILES_DIR` (uploads are off when it is unset) and, every ten
/// minutes, release reservations that never received their bytes after an hour.
pub fn start_files(pool: PgPool) -> Result<(), backbone_core::actions::ActionError> {
    let Some(stores) = backbone_core::actions::files::FileStores::from_env()? else {
        return Ok(());
    };
    let stores = std::sync::Arc::new(stores);
    stores.as_ref().clone().install();
    tokio::spawn(async move {
        loop {
            if backbone_core::actions::files::expire_all_reserved(&pool, 3600)
                .await
                .is_err()
            {
                eprintln!("files.expire_failed");
            }
            // Object files whose row is failed or missing, once they are an hour old.
            if backbone_core::actions::files::sweep_orphan_objects(&pool, &stores.objects, 3600)
                .await
                .is_err()
            {
                eprintln!("files.sweep_failed");
            }
            tokio::time::sleep(std::time::Duration::from_secs(600)).await;
        }
    });
    Ok(())
}

/// The event handlers the worker runs (decisions 0031 and 0032): My Work keeps its task
/// projection current from the three Projects task events it listens to.
pub fn event_registry() -> std::io::Result<backbone_worker::events::HandlerRegistry> {
    use backbone_core::actions::run_consumer;
    use backbone_plugin_automation::actions::consume::{ConsumeInput, RunForEvent};
    use backbone_plugin_my_work::actions::consume::{ConsumeTask, ConsumeTaskInput};
    use backbone_worker::events::{HandlerFn, HandlerRegistry};
    let handler: HandlerFn = std::sync::Arc::new(|pool, envelope| {
        let pool = pool.clone();
        Box::pin(async move {
            let snapshot = backbone::my_work::leased_task_snapshot(&pool, &envelope.lease).await?;
            run_consumer::<ConsumeTask>(
                &pool,
                &envelope.lease,
                ConsumeTaskInput::from_current(snapshot.current()),
            )
            .await?;
            Ok(())
        })
    });
    let mut registry = HandlerRegistry::new();
    for kind in ["task.created", "task.updated", "task.moved"] {
        registry
            .register(
                backbone_plugin_my_work::ID,
                backbone_plugin_my_work::ID,
                kind,
                handler.clone(),
            )
            .map_err(|_| std::io::Error::other("events.register"))?;
    }
    // Automation runs the company's rules for every kind a rule may start on (decision 0042).
    let rules: HandlerFn = std::sync::Arc::new(|pool, envelope| {
        let pool = pool.clone();
        Box::pin(async move {
            run_consumer::<RunForEvent>(&pool, &envelope.lease, ConsumeInput).await?;
            Ok(())
        })
    });
    for kind in backbone_plugin_automation::actions::listened_kinds() {
        registry
            .register(
                backbone_plugin_automation::ID,
                backbone_plugin_automation::ID,
                &kind,
                rules.clone(),
            )
            .map_err(|_| std::io::Error::other("events.register"))?;
    }
    Ok(registry)
}

/// Create due scheduled duty tasks once a minute, for as long as the process runs. A failed
/// pass is reported by code only and tried again on the next tick.
pub fn start_scheduler(pool: PgPool) {
    tokio::spawn(async move {
        loop {
            if backbone_plugin_my_work::scheduled::run_due(&pool)
                .await
                .is_err()
            {
                eprintln!("scheduler.pass_failed");
            }
            if backbone_plugin_automation::scheduled::run_due(&pool)
                .await
                .is_err()
            {
                eprintln!("automation.schedule_failed");
            }
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    });
}

/// Once a minute, build every due digest and deliver the queued ones, with no session: the
/// build and the outcome records are system actions (decision 0046). Email goes out through
/// the SMTP relay the worker uses for password resets, so it runs only when `SMTP_RELAY` and
/// `SMTP_FROM` are set; without them digests are still built and WhatsApp ones still go out.
/// A failed step is reported by code only and tried again on the next tick.
pub fn start_digest_delivery(pool: PgPool) -> std::io::Result<()> {
    use backbone_core::actions::{ActionError, run_system};
    use backbone_plugin_reports::{actions::DigestBuildDue, deliver};
    use lettre::{AsyncSmtpTransport, Tokio1Executor, message::Mailbox};
    let host = std::env::var("SMTP_RELAY").unwrap_or_default();
    let from = std::env::var("SMTP_FROM").unwrap_or_default();
    let bad = || std::io::Error::other("mail.config");
    let kit = backbone_web::load_kit().map_err(|_| bad())?;
    let mail = if host.is_empty() || from.is_empty() {
        None
    } else {
        let from: Mailbox = from.parse().map_err(|_| bad())?;
        let relay = AsyncSmtpTransport::<Tokio1Executor>::relay(&host)
            .map_err(|_| bad())?
            .timeout(Some(std::time::Duration::from_secs(10)))
            .build();
        Some((relay, from))
    };
    tokio::spawn(async move {
        loop {
            // A plugin that is off makes the build refuse; that is not a failure to report.
            match run_system::<DigestBuildDue>(&pool, Default::default()).await {
                Ok(_) | Err(ActionError::PluginDisabled) => {}
                Err(_) => eprintln!("digest.build_failed"),
            }
            if let Some((relay, from)) = &mail
                && deliver::deliver_emails(&pool, relay, from, &kit)
                    .await
                    .is_err()
            {
                eprintln!("digest.delivery_failed");
            }
            if deliver::deliver_whatsapp(&pool).await.is_err() {
                eprintln!("digest.whatsapp_failed");
            }
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    });
    Ok(())
}

/// Every ten minutes, make the recurring invoices that are due and announce the newly overdue
/// ones, for every company, with no session: both are system actions (decision 0046). A plugin
/// that is off makes the run refuse, which is not a failure to report. A failed run is reported
/// by code only and tried again on the next tick; both actions are safe to repeat.
pub fn start_finance_schedule(pool: PgPool) {
    use backbone_core::actions::{ActionError, run_system};
    use backbone_plugin_finance::actions::payment::OverdueMarkDue;
    use backbone_plugin_finance::actions::recurring::RunDue;
    tokio::spawn(async move {
        loop {
            match run_system::<RunDue>(&pool, Default::default()).await {
                Ok(_) | Err(ActionError::PluginDisabled) => {}
                Err(_) => eprintln!("finance.recurring_failed"),
            }
            match run_system::<OverdueMarkDue>(&pool, Default::default()).await {
                Ok(_) | Err(ActionError::PluginDisabled) => {}
                Err(_) => eprintln!("finance.overdue_failed"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(600)).await;
        }
    });
}

/// Send queued finance emails every 30 seconds, when `SMTP_RELAY` and `SMTP_FROM` are set
/// (the same settings as password-reset mail). Without them nothing is sent and queued rows
/// wait. A failed pass is reported by code only and tried again on the next tick.
pub fn start_finance_mail(pool: PgPool) {
    use lettre::{AsyncSmtpTransport, Tokio1Executor, message::Mailbox};
    let host = std::env::var("SMTP_RELAY").unwrap_or_default();
    let from = std::env::var("SMTP_FROM").unwrap_or_default();
    let (Ok(from), false, Ok(kit)) = (
        from.parse::<Mailbox>(),
        host.is_empty(),
        backbone_web::load_kit(),
    ) else {
        return;
    };
    let Ok(builder) = AsyncSmtpTransport::<Tokio1Executor>::relay(&host) else {
        eprintln!("finance.mail_config");
        return;
    };
    let relay = builder
        .timeout(Some(std::time::Duration::from_secs(10)))
        .build();
    tokio::spawn(async move {
        loop {
            if backbone_plugin_finance::mail::deliver_queued(&pool, &relay, from.clone(), &kit)
                .await
                .is_err()
            {
                eprintln!("finance.mail_pass_failed");
            }
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_plugins_are_registered_and_ordered_after_their_prerequisites() {
        let registry = backbone_core::plugin::registry().unwrap();
        let mut seen: Vec<&str> = Vec::new();
        for (id, _) in LINKED {
            let manifest = registry.get(*id).expect("linked plugin has a manifest");
            for need in manifest.prerequisites() {
                assert!(seen.contains(&need), "{id} must come after {need}");
            }
            seen.push(id);
        }
        assert_eq!(
            seen,
            [
                "my_work",
                "projects",
                "leads",
                "people",
                "payroll",
                "finance",
                "automation",
                "reports",
                "whatsapp"
            ]
        );
    }

    #[test]
    fn payroll_screens_actions_and_downloads_are_registered() {
        register_screens();
        let id = backbone_plugin_payroll::ID;
        assert!(backbone_core::screens::lookup(id).is_some());
        assert!(backbone_core::screens::lookup_actions(id).is_some());
        assert!(backbone_core::screens::lookup_files(id).is_some());
    }

    #[test]
    fn plugin_crates_depend_on_core_and_never_on_each_other() {
        for (id, _) in LINKED {
            let path = format!("{}/../plugins/{id}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
            let manifest = std::fs::read_to_string(path).unwrap();
            let own = format!("backbone-plugin-{}", id.replace('_', "-"));
            for line in manifest.lines() {
                if line.contains("backbone-plugin-") && !line.contains(&format!("name = \"{own}\""))
                {
                    panic!("{id} depends on another plugin: {line}");
                }
            }
            assert!(manifest.contains("backbone-core.workspace = true"));
        }
    }

    #[sqlx::test(migrations = false)]
    async fn migrate_all_runs_core_then_every_plugin_twice_without_error(pool: PgPool) {
        migrate_all(&pool).await.unwrap();
        migrate_all(&pool).await.unwrap();
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.tables
             WHERE table_schema = current_schema() AND table_name LIKE '\\_sqlx\\_migrations%' ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            tables,
            [
                "_sqlx_migrations",
                "_sqlx_migrations_automation",
                "_sqlx_migrations_finance",
                "_sqlx_migrations_leads",
                "_sqlx_migrations_my_work",
                "_sqlx_migrations_payroll",
                "_sqlx_migrations_people",
                "_sqlx_migrations_projects",
                "_sqlx_migrations_reports",
                "_sqlx_migrations_whatsapp",
            ]
        );
    }
}
