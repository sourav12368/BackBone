use backbone_core::db;
#[cfg(test)]
mod audit_per_action_tests;
#[cfg(test)]
mod automation_tests;
mod graph;
mod intake;
#[cfg(test)]
mod lead_follow_up_tests;
#[cfg(test)]
mod log_labels_tests;
mod meta_leads;
#[cfg(test)]
mod overdue_flow_tests;
mod plugins;
#[cfg(test)]
mod scheduled_duties_tests;
#[cfg(test)]
mod whatsapp_lead_tests;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match start().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn start() -> std::io::Result<()> {
    backbone_core::plugin::registry().map_err(std::io::Error::other)?;
    if std::env::args_os()
        .skip(1)
        .eq(["brand", "check"].map(std::ffi::OsString::from))
    {
        return backbone_cli::brand_check(backbone_web::load_kit());
    }
    let url = std::env::var("DATABASE_URL").map_err(|_| std::io::Error::other("db.config"))?;
    let pool = db::connect(&url)
        .await
        .map_err(|_| std::io::Error::other("db.connect"))?;
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("migrate")) {
        return plugins::migrate_all(&pool)
            .await
            .map_err(|_| std::io::Error::other("db.migrate"));
    }
    if let Some(command) = std::env::args_os().nth(1) {
        if command == "install" {
            return backbone_cli::install(&pool).await;
        }
        return Err(std::io::Error::other("cli.unknown"));
    }
    let addr = std::env::var("LISTEN_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let listener = TcpListener::bind(addr).await?;
    plugins::register_screens();
    plugins::register_calls()?;
    let field_key = std::env::var("FIELD_KEY")
        .map_err(|_| std::io::Error::other("auth.config"))
        .and_then(|k| {
            backbone_core::actions::intake::FieldKey::from_hex(&k)
                .map_err(|_| std::io::Error::other("auth.config"))
        })?;
    let field_key_hex = std::env::var("FIELD_KEY").unwrap_or_default();
    if let Ok(copy) = backbone_core::actions::intake::FieldKey::from_hex(&field_key_hex) {
        backbone_core::actions::intake::install_field_key(copy);
    }
    let meta_key = backbone_core::actions::intake::FieldKey::from_hex(&field_key_hex)
        .map_err(|_| std::io::Error::other("auth.config"))?;
    let meta = meta_leads::routes_from_env(pool.clone(), meta_key)?;
    let mut routes =
        backbone_web::router(pool.clone())?.merge(intake::routes(pool.clone(), field_key));
    if let Some(meta) = meta {
        routes = routes.merge(meta);
    }
    // Intake and Meta routes are merged here, so the baseline headers go on the whole router.
    let routes = backbone_web::harden(routes);
    backbone_worker::start_with_handlers(pool.clone(), plugins::event_registry()?)?;
    plugins::start_finance_mail(pool.clone());
    plugins::start_finance_schedule(pool.clone());
    plugins::start_files(pool.clone()).map_err(|_| std::io::Error::other("files.stores"))?;
    plugins::start_digest_delivery(pool.clone())?;
    plugins::start_whatsapp_outbound(pool.clone())?;
    plugins::start_scheduler(pool);
    axum::serve(
        listener,
        routes.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
}
