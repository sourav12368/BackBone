use backbone_core::{
    actions::{
        ActionError,
        install::{Enrolment, Profile},
    },
    db::PgPool,
};
use fluent_bundle::{FluentBundle, FluentResource};
use std::io::{self, Write};
use zeroize::Zeroizing;

struct Screen;

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = io::stdout().write_all(b"\x1b[2J\x1b[?1049l");
        let _ = io::stdout().flush();
    }
}

fn prompt(label: &str) -> io::Result<String> {
    println!("{label}");
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(input.trim().to_owned())
}

fn hidden(label: &str) -> io::Result<Zeroizing<String>> {
    println!("{label}");
    rpassword::read_password().map(Zeroizing::new)
}

fn dictionary() -> io::Result<FluentBundle<FluentResource>> {
    let mut messages = FluentBundle::new(vec![
        "en-GB"
            .parse::<unic_langid::LanguageIdentifier>()
            .map_err(|_| io::Error::other("locale.invalid"))?,
    ]);
    let resource = FluentResource::try_new(include_str!("../locales/en-GB.ftl").into())
        .map_err(|_| io::Error::other("locale.invalid"))?;
    messages
        .add_resource(resource)
        .map_err(|_| io::Error::other("locale.invalid"))?;
    Ok(messages)
}

pub fn brand_check(kit: Result<backbone_core::brand::Kit, &str>) -> io::Result<()> {
    let messages = dictionary()?;
    let text = message(&messages, kit.as_ref().err().copied().unwrap_or("brand-ok"));
    if kit.is_err() {
        return Err(io::Error::other(text));
    }
    println!("{text}");
    Ok(())
}

fn message(messages: &FluentBundle<FluentResource>, key: &str) -> String {
    messages
        .get_message(key)
        .and_then(|m| m.value())
        .map(|pattern| {
            messages
                .format_pattern(pattern, None, &mut vec![])
                .into_owned()
        })
        .unwrap_or_else(|| key.to_owned())
}

pub async fn install(pool: &PgPool) -> io::Result<()> {
    let messages = dictionary()?;
    let label = |key: &str| message(&messages, key);
    let failed = |key: &str| io::Error::other(label(key));
    let setup = Enrolment::begin().map_err(|e| {
        failed(match e {
            ActionError::Invalid => "install-key",
            _ => "install-denied",
        })
    })?;
    let terminal = |_: io::Error| failed("install-terminal");
    io::stdout()
        .write_all(b"\x1b[?1049h\x1b[2J\x1b[H")
        .map_err(terminal)?;
    let screen = Screen;
    let profile = Profile {
        company: prompt(&label("install-company")).map_err(terminal)?,
        name: prompt(&label("install-name")).map_err(terminal)?,
        email: prompt(&label("install-email")).map_err(terminal)?,
    };
    let password = hidden(&label("install-password")).map_err(terminal)?;
    if password != hidden(&label("install-confirm")).map_err(terminal)? {
        return Err(failed("install-invalid"));
    }
    println!("{}", label("install-seed"));
    println!("{}", setup.secret().as_str());
    let code = hidden(&label("install-code")).map_err(terminal)?;
    drop(screen);
    setup
        .finish(pool, profile, password, code)
        .await
        .map_err(|e| {
            failed(match e {
                ActionError::Invalid => "install-invalid",
                ActionError::Denied => "install-denied",
                _ => "install-storage",
            })
        })?;
    println!("{}", label("install-success"));
    Ok(())
}
