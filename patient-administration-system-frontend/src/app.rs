//! The application: its configuration, its routes and its command line, as plain functions.
//!
//! This service shares the PAS database and never owns it, so it does not migrate on boot, and
//! `db reset`, `db down` and `db truncate` refuse. Migrations are applied by `pas-migrate`.

use axa::{
    AppContext, Environment, Error, Result,
    cli::{self, Cli, Command, DbCommand},
    config::{Config, Defaults, MB},
    routes::AppRoutes,
    server,
    task::Tasks,
};
use axum::{Extension, Router, middleware::from_fn};
use tower_http::services::ServeDir;

use crate::{clinic_time, controllers, services::acting, views::Views};

/// Served at `/static`. Files may be absent: a service with no static files still boots.
const STATIC_FOLDER: &str = "assets/static";

/// What the pages load, all from this service: `/static/css/app.css`, HTMX from `/static/js` (pinned
/// by its integrity hash), and HTMX's panel refreshes. No inline style or script and no other origin
/// (AXA-2): HTMX is told not to add its own `<style>` and not to evaluate text. axa's default
/// policy suits a JSON API and would block all of these. `HTTP_CONTENT_SECURITY_POLICY` replaces it.
const PAGE_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                        img-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

/// Set to `true` when something in front of these pages signs operators in, or only a private network
/// reaches them (DASH-1).
pub const BEHIND_SIGN_IN: &str = "PAS_DASHBOARD_BEHIND_SIGN_IN";

/// Whether an address is this machine only.
fn is_loopback(binding: &str) -> bool {
    let host = binding.trim().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// DASH-1: these pages have no sign-in of their own, and their forms admit, book and write letters through
/// the PAS API. In production they listen beyond this machine only when the deployment says that a sign-in
/// proxy or a private network stands in front ([`BEHIND_SIGN_IN`]). The reason to refuse, or `None`.
fn exposure_refusal(
    environment: &Environment,
    binding: &str,
    lookup: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    if !environment.is_production_like() || is_loopback(binding) {
        return None;
    }
    let vouched = lookup(BEHIND_SIGN_IN)
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    if vouched {
        return None;
    }
    Some(format!(
        "the operator pages have no sign-in of their own and would listen on {binding}: bind to 127.0.0.1 \
         (BINDING) and reach them through an authenticating proxy, or set {BEHIND_SIGN_IN}=true once one, or a \
         private network only operators reach, stands in front (operations/deployment.md, DASH-1)"
    ))
}

pub struct App;

fn defaults() -> Defaults {
    Defaults {
        database: "pas",
        port: 1241,
        production_port: None,
        body_limit: 2 * MB,
        max_connections: 10,
        // The PAS database is not this service's: `pas-migrate` applies its migrations.
        auto_migrate: false,
        ..Defaults::default()
    }
}

/// The value of a setting for this service when the environment does not give one, where it
/// differs from axa's. Production has no `DB_URL` here, so it refuses to boot without one.
fn setting(environment: &Environment, name: &str) -> Option<&'static str> {
    let production = environment.is_production_like();
    let test = *environment == Environment::Test;
    match name {
        "DB_URL" if test => Some("postgres://pas:pas_dev_password@localhost:5432/pas_test"),
        "DB_URL" if !production => Some("postgres://pas:pas_dev_password@localhost:5432/pas"),
        "DB_CONNECT_TIMEOUT" => Some(if production { "10000" } else { "5000" }),
        "DB_IDLE_TIMEOUT" => Some(if production { "30000" } else { "5000" }),
        "DB_MAX_CONNECTIONS" if test => Some("2"),
        "HTTP_CONTENT_SECURITY_POLICY" => Some(PAGE_CSP),
        "HTTP_COMPRESSION" if !test => Some("true"),
        _ => None,
    }
}

/// A setting from the process environment, or else this service's own value for it.
fn lookup(environment: &Environment, name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .or_else(|| setting(environment, name).map(String::from))
}

impl App {
    /// This service's configuration for `environment`, from its process environment.
    ///
    /// # Errors
    ///
    /// Fails when production has no `DB_URL`, or lists `*` as a CORS origin.
    pub fn config(environment: &Environment) -> Result<Config> {
        Config::from_lookup(environment, &defaults(), |name| lookup(environment, name))
    }

    /// Connects to the database.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be reached.
    pub async fn context(environment: Environment, config: Config) -> Result<AppContext> {
        let db = axa::db::connect(&config.database).await?;
        Ok(AppContext::new(environment, db, config))
    }

    fn routes() -> AppRoutes {
        // `probe_routes` is axa's `/_health/live`, `/_health/ready` and `/_health/startup`; `controllers::health`
        // adds `/_health`, which reports the service and its version.
        AppRoutes::empty()
            .add_route(controllers::dashboard::routes())
            .add_route(controllers::patients::routes())
            .add_route(controllers::wards::routes())
            .add_route(controllers::rtt::routes())
            .add_route(controllers::admissions::routes())
            .add_route(controllers::appointments::routes())
            .add_route(controllers::letters::routes())
            .add_route(controllers::health::routes())
            .add_route(controllers::health::probe_routes())
    }

    /// The whole service. The static files are inside the middleware, so they get its headers.
    ///
    /// # Errors
    ///
    /// Fails when a template does not load, a CORS origin is invalid, `PAS_TIMEZONE` is not a time zone, or
    /// `PAS_DASHBOARD_USER_HEADER` is not the name of a header.
    pub fn router(ctx: &AppContext) -> Result<Router> {
        let zone = std::env::var(clinic_time::SETTING).ok();
        clinic_time::Clock::named(zone.as_deref()).map_err(|e| Error::string(&e))?;
        let named = std::env::var(acting::USER_HEADER).ok();
        let user_header = acting::user_header(named.as_deref()).map_err(|e| Error::string(&e))?;
        // `into_app_with` puts these layers inside axa's middleware, which has already cleaned the request id or made
        // one (AXA-6), and gives the static files its headers.
        Self::routes().into_app_with(ctx.clone(), |router| {
            Ok(router
                .nest_service("/static", ServeDir::new(STATIC_FOLDER).precompressed_gzip())
                .layer(Extension(Views::load()?))
                .layer(from_fn(move |request, next| {
                    acting::track(user_header.clone(), request, next)
                }))
                .layer(from_fn(axa::tracing::track)))
        })
    }

    async fn db(ctx: &AppContext, command: DbCommand) -> Result<()> {
        match command {
            DbCommand::Migrate => migration::up(&ctx.db).await.map_err(Error::wrap),
            DbCommand::Status => {
                let migrations = migration::status(&ctx.db).await.map_err(Error::wrap)?;
                for m in migrations {
                    let state = if m.applied { "applied" } else { "pending" };
                    println!("{state:8}{} {}", m.version, m.description);
                }
                Ok(())
            }
            DbCommand::Down { .. } | DbCommand::Reset | DbCommand::Truncate => Err(Error::string(
                "this service shares the PAS database and will not revert or empty it",
            )),
        }
    }

    /// Runs the command line.
    ///
    /// # Errors
    ///
    /// Fails when the service cannot boot, or the command fails.
    pub async fn run(cli: Cli) -> Result<()> {
        let environment = cli.environment();
        let lookup = |name: &str| lookup(&environment, name);
        // `check` and `health` open nothing, so settings can be checked anywhere they are going to run and a
        // container's probe works with the database down (axa 0.24).
        if let Some(answered) = cli::answer_from(&cli, &environment, &defaults(), lookup).await {
            return answered;
        }
        // `start` reads every setting, with `--binding` and `--port` applied, and `task` the task settings (axa's
        // own rule). `db` does not listen either, so it reads the task settings too, and a bad CORS origin does
        // not stop an operator checking a restored database.
        let config = if matches!(cli.command, Command::Db { .. }) {
            Config::for_task_from_lookup(&environment, &defaults(), lookup)?
        } else {
            cli.config_from_lookup(&environment, &defaults(), lookup)?
        };
        if matches!(cli.command, Command::Start { .. })
            && let Some(refusal) = exposure_refusal(&environment, &config.server.binding, lookup)
        {
            return Err(Error::string(&refusal));
        }
        let ctx = Self::context(environment, config).await?;
        axa::logger::init(env!("CARGO_CRATE_NAME"), &ctx.config.logger);
        match cli.command {
            Command::Start { .. } => server::serve(Self::router(&ctx)?, &ctx.config.server).await,
            Command::Db { command } => Self::db(&ctx, command).await,
            // There are no tasks and no background jobs: the PAS binary owns the outbox dispatcher. With no name
            // this lists none; a name is an unknown task.
            Command::Task { name, params } => {
                Tasks::default()
                    .run_or_list(name.as_deref(), &ctx, &params)
                    .await
            }
            // Answered above.
            Command::Check | Command::Health { .. } => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn production_refuses_to_expose_the_operator_pages_unless_told_a_sign_in_stands_in_front() {
        use super::{BEHIND_SIGN_IN, exposure_refusal};
        use axa::Environment;
        let none = |_: &str| None;
        let vouched = |n: &str| (n == BEHIND_SIGN_IN).then(|| "true".to_string());
        let refusal = exposure_refusal(&Environment::Production, "0.0.0.0", none).expect("refused");
        assert!(refusal.contains(BEHIND_SIGN_IN), "{refusal}");
        assert!(exposure_refusal(&Environment::Production, "0.0.0.0", vouched).is_none());
        assert!(
            exposure_refusal(&Environment::Production, "10.0.0.4", |_: &str| Some(
                "no".into()
            ))
            .is_some()
        );
        for local in ["127.0.0.1", "localhost", "::1", "[::1]"] {
            assert!(
                exposure_refusal(&Environment::Production, local, none).is_none(),
                "{local}"
            );
        }
        assert!(exposure_refusal(&Environment::Development, "0.0.0.0", none).is_none());
    }

    use super::*;

    fn with_no_environment(environment: &Environment) -> Result<Config> {
        Config::from_lookup(environment, &defaults(), |name| {
            setting(environment, name).map(String::from)
        })
    }

    #[test]
    fn production_refuses_to_boot_without_a_database_url() {
        assert!(with_no_environment(&Environment::Production).is_err());
    }

    #[test]
    fn development_and_test_reach_the_pas_database() {
        let development = with_no_environment(&Environment::Development).unwrap();
        assert!(development.database.uri.ends_with("@localhost:5432/pas"));
        let test = with_no_environment(&Environment::Test).unwrap();
        assert!(test.database.uri.ends_with("@localhost:5432/pas_test"));
        assert_eq!(test.database.max_connections, 2);
    }

    #[test]
    fn production_keeps_the_pool_it_had() {
        let settings = |name: &str| match name {
            "DB_URL" => Some("postgres://example/pas?sslmode=require".to_string()),
            other => setting(&Environment::Production, other).map(String::from),
        };
        let config = Config::from_lookup(&Environment::Production, &defaults(), settings).unwrap();
        assert_eq!(config.database.min_connections, 2);
        assert_eq!(config.database.max_connections, 20);
        assert_eq!(config.database.connect_timeout, 10_000);
        assert_eq!(config.database.idle_timeout, 30_000);
        assert_eq!(config.server.port, 1241);
        assert!(config.http.cors_origins.is_empty(), "no CORS in production");
    }

    #[test]
    fn production_refuses_a_database_url_that_does_not_ask_for_tls() {
        let settings = |name: &str| match name {
            "DB_URL" => Some("postgres://example/pas".to_string()),
            other => setting(&Environment::Production, other).map(String::from),
        };
        assert!(Config::from_lookup(&Environment::Production, &defaults(), settings).is_err());
    }

    /// A command that does not listen is not refused for a setting only the server reads (axa 0.23, `for_task`).
    #[test]
    fn a_task_is_not_refused_for_a_bad_cors_origin_but_a_start_is() {
        let settings = |name: &str| match name {
            "DB_URL" => Some("postgres://example/pas?sslmode=require".to_string()),
            "CORS_ALLOWED_ORIGINS" => Some("*".to_string()),
            other => setting(&Environment::Production, other).map(String::from),
        };
        assert!(Config::from_lookup(&Environment::Production, &defaults(), settings).is_err());
        assert!(
            Config::for_task_from_lookup(&Environment::Production, &defaults(), settings).is_ok()
        );
    }

    #[test]
    fn this_service_does_not_migrate_the_database_it_shares() {
        let development = with_no_environment(&Environment::Development).unwrap();
        assert!(!development.database.auto_migrate);
    }

    #[test]
    fn every_environment_sends_the_page_policy() {
        for environment in [Environment::Development, Environment::Test] {
            let config = with_no_environment(&environment).unwrap();
            assert_eq!(config.http.csp.as_deref(), Some(PAGE_CSP));
        }
    }

    /// AXA-2: the policy allows nothing inline and no other origin, and no template needs either.
    /// What a template loads is a file this service serves.
    #[test]
    fn the_page_policy_is_strict_and_the_templates_fit_it() {
        assert!(!PAGE_CSP.contains("unsafe-"), "{PAGE_CSP}");
        assert!(!PAGE_CSP.contains("http"), "{PAGE_CSP}");
        let mut templates = vec![];
        let mut folders = vec![std::path::PathBuf::from("assets/views")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    templates.push(path);
                }
            }
        }
        assert!(templates.len() > 10, "{templates:?}");
        for path in templates {
            let text = std::fs::read_to_string(&path).unwrap();
            for inline in ["<style", "style=\"", "<script>", " on"] {
                let found = if inline == " on" {
                    text.contains(" onclick=")
                        || text.contains(" onload=")
                        || text.contains("hx-on")
                } else {
                    text.contains(inline)
                };
                assert!(!found, "{} has {inline}", path.display());
            }
            for attribute in ["src=\"", "href=\""] {
                for rest in text.split(attribute).skip(1) {
                    let target = rest.split('"').next().unwrap();
                    assert!(!target.contains("//"), "{} loads {target}", path.display());
                    if let Some(file) = target.strip_prefix("/static/") {
                        let on_disk = format!("{STATIC_FOLDER}/{file}");
                        assert!(std::path::Path::new(&on_disk).is_file(), "{on_disk}");
                    }
                }
            }
        }
    }

    /// The operator's way to see these settings, and it must work without a database.
    #[test]
    fn check_reports_the_page_policy() {
        let report = cli::check_report(&Environment::Development, &defaults(), |name| {
            setting(&Environment::Development, name).map(String::from)
        })
        .unwrap();
        assert!(report.contains("HTTP_CONTENT_SECURITY_POLICY"), "{report}");
    }

    #[tokio::test]
    async fn run_handles_check_health_and_start_flag_overrides() {
        let check = Cli {
            environment: Some("development".into()),
            command: Command::Check,
        };
        App::run(check)
            .await
            .expect("check runs without a database");

        let start = Cli {
            environment: Some("test".into()),
            command: Command::Start {
                binding: Some("256.256.256.256".into()),
                port: Some(19_999),
                worker: false,
                all: false,
            },
        };
        let _ = tokio::time::timeout(std::time::Duration::from_millis(200), App::run(start)).await;
    }
}
