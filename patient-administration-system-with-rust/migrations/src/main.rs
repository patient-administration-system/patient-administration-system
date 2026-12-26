//! `pas-migrate` — applies the PAS migrations.
//!
//! Reads `DATABASE_URL` from the environment (or a `.env` file via `dotenvy`):
//!
//! - `up`     — apply all pending migrations (default)
//! - `down`   — revert the newest migration; `down 3` the newest three, `down all` every one that can be reverted
//!   (the first six are forward-only)
//! - `fresh`  — drop everything and re-apply; this destroys all data
//! - `status` — print each migration and whether it has run
//!
//! `down` and `fresh` lose data. Outside development and test (`APP_ENV`; a release build with none set is production)
//! they are refused unless `--database NAME` names the database they would run on (NFR-48, FND-43).
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::indexing_slicing,
        clippy::string_slice,
        clippy::panic_in_result_fn,
        clippy::unwrap_in_result,
        // RCA-ENF-3: an arithmetic operation that can overflow is checked, or carries a written proof (RCA-EXC-2).
        clippy::arithmetic_side_effects,
        // RCA-CONV-1, RCA-CONV-2: a numeric conversion is lossless (`From`), checked (`TryFrom`), or carries a written proof.
        clippy::as_conversions,
        clippy::cast_lossless,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        // RCA-DIV-3: a division that drops its remainder says so. RCA-ENF-1: a number's type is written, not guessed.
        clippy::integer_division,
        clippy::modulo_arithmetic,
        clippy::default_numeric_fallback,
        // RCA-FLT-1, RCA-FLT-2: floats are for statistics, each with its reason; money is never one.
        clippy::float_arithmetic,
        clippy::float_cmp,
        clippy::lossy_float_literal,
        // RCA-EXC-6: an exception is expected, with its reason, so it is reported when it is no longer needed.
        clippy::allow_attributes
    )
)]
#![cfg_attr(not(test), forbid(unsafe_code))]
use axa_environment::Environment;
use axa_postgres_sqlx::{PoolConfig, connect};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Command {
    Up,
    /// The newest so many migrations.
    Down(u32),
    Fresh,
    Status,
}

/// What was asked for: the command, and the database `--database` names.
#[derive(Debug, Eq, PartialEq)]
struct Asked {
    command: Command,
    database: Option<String>,
}

fn asked(args: &[String]) -> Result<Asked, String> {
    let mut words = Vec::new();
    let mut database = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--database" {
            database = Some(args.next().ok_or("--database needs a name")?.clone());
        } else {
            words.push(arg.as_str());
        }
    }
    let command = match words.as_slice() {
        [] | ["up"] => Command::Up,
        ["down"] => Command::Down(1),
        ["down", "all"] => Command::Down(u32::MAX),
        ["down", steps] => match steps.parse() {
            Ok(n) if n > 0 => Command::Down(n),
            _ => return Err(format!("down takes a number above 0, or all: {steps}")),
        },
        ["fresh"] => Command::Fresh,
        ["status"] => Command::Status,
        other => return Err(format!("unknown command: {}", other.join(" "))),
    };
    Ok(Asked { command, database })
}

/// Whether a command that loses data may run on the database called `connected` (FND-43).
fn may_run(asked: &Asked, environment: &Environment, connected: &str) -> Result<(), String> {
    let loses_data = matches!(asked.command, Command::Down(_) | Command::Fresh);
    if !loses_data {
        return Ok(());
    }
    match asked.database.as_deref() {
        Some(name) if name != connected => Err(format!(
            "refused: --database names {name}, but DATABASE_URL leads to {connected}"
        )),
        None if environment.is_production_like() => Err(format!(
            "refused: this loses data, and this is {environment} (set APP_ENV). To do it all the same, take a backup and add --database {connected}"
        )),
        _ => Ok(()),
    }
}

fn status_line(applied: bool, version: i64, description: &str) -> String {
    let state = if applied { "applied" } else { "pending" };
    format!("{state:8}{version} {description}")
}

fn database_url() -> Result<String, String> {
    if let Some(path) = std::env::var("DATABASE_URL_FILE")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        let raw = std::fs::read_to_string(&path)
            .map_err(|_| "DATABASE_URL_FILE could not be read".to_string())?;
        let value = raw.trim().to_string();
        if value.is_empty() {
            return Err("DATABASE_URL_FILE points to an empty file".to_string());
        }
        return Ok(value);
    }
    std::env::var("DATABASE_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| "DATABASE_URL is required".to_string())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    let url = database_url()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    run(&url, &args, &Environment::from_env()).await
}

/// Run one command against the database at `url`; no arguments is `up`.
async fn run(
    url: &str,
    args: &[String],
    environment: &Environment,
) -> Result<(), Box<dyn std::error::Error>> {
    let asked = asked(args)?;
    let pool = connect(&PoolConfig::new(url.to_string())).await?;
    let connected: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(&pool)
        .await?;
    may_run(&asked, environment, &connected)?;
    match asked.command {
        Command::Up => migration::up(&pool).await?,
        Command::Down(steps) => migration::down(&pool, steps).await?,
        Command::Fresh => migration::fresh(&pool).await?,
        Command::Status => {
            for m in migration::status(&pool).await? {
                println!("{}", status_line(m.applied, m.version, &m.description));
            }
        }
    }
    for rule in migration::unkept_rules(&pool).await? {
        println!("warning: older rows do not keep a rule: {rule} (see operations/runbook.md)");
    }
    println!("ok");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    fn command(line: &str) -> Result<Command, String> {
        asked(&args(line)).map(|a| a.command)
    }

    #[test]
    fn every_command_and_the_default_are_parsed() {
        assert_eq!(command(""), Ok(Command::Up));
        assert_eq!(command("up"), Ok(Command::Up));
        assert_eq!(command("down"), Ok(Command::Down(1)), "one, not every one");
        assert_eq!(command("down 3"), Ok(Command::Down(3)));
        assert_eq!(command("down all"), Ok(Command::Down(u32::MAX)));
        assert_eq!(command("fresh"), Ok(Command::Fresh));
        assert_eq!(command("status"), Ok(Command::Status));
        assert_eq!(command("undo"), Err("unknown command: undo".into()));
        for bad in [
            "down 0",
            "down -1",
            "down some",
            "fresh now",
            "fresh --database",
        ] {
            assert!(command(bad).is_err(), "{bad}");
        }
        assert_eq!(
            asked(&args("fresh --database pas")),
            Ok(Asked {
                command: Command::Fresh,
                database: Some("pas".into())
            })
        );
    }

    /// FND-43: a command that loses data needs the database's name outside development and test.
    #[test]
    fn a_command_that_loses_data_is_refused_in_production_without_the_right_name() {
        let may = |line: &str, environment: &Environment| {
            may_run(&asked(&args(line)).unwrap(), environment, "pas").is_ok()
        };
        let other = Environment::Other("staging".into());
        for loses in ["down", "down all", "fresh"] {
            assert!(may(loses, &Environment::Development), "{loses}");
            assert!(may(loses, &Environment::Test), "{loses}");
            for strict in [&Environment::Production, &other] {
                assert!(!may(loses, strict), "{loses} in {strict}");
                assert!(may(&format!("{loses} --database pas"), strict), "{loses}");
            }
            // The wrong name is refused everywhere: it is not the database that was meant.
            for environment in [&Environment::Development, &Environment::Production] {
                assert!(!may(&format!("{loses} --database other"), environment));
            }
        }
        for keeps in ["up", "status"] {
            assert!(may(keeps, &Environment::Production), "{keeps}");
        }
    }

    #[test]
    fn database_url_prefers_file_and_refuses_empty_or_missing_file() {
        let dir = std::env::temp_dir().join(format!("pas-mig-url-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("db_url");
        let empty = dir.join("empty");
        std::fs::write(&file, "postgres://u:p@db/pas\n").unwrap();
        std::fs::write(&empty, "  \n").unwrap();
        let old_url = std::env::var("DATABASE_URL").ok();
        let old_file = std::env::var("DATABASE_URL_FILE").ok();
        // SAFETY: isolated test checking env helper.
        unsafe {
            std::env::set_var("DATABASE_URL", "postgres://fallback/pas");
            std::env::set_var("DATABASE_URL_FILE", &file);
        }
        assert_eq!(database_url().unwrap(), "postgres://u:p@db/pas");
        unsafe {
            std::env::set_var("DATABASE_URL_FILE", &empty);
        }
        assert!(database_url().unwrap_err().contains("empty"));
        unsafe {
            std::env::set_var("DATABASE_URL_FILE", dir.join("missing"));
        }
        assert!(database_url().unwrap_err().contains("could not be read"));
        unsafe {
            std::env::remove_var("DATABASE_URL_FILE");
        }
        assert_eq!(database_url().unwrap(), "postgres://fallback/pas");
        unsafe {
            match old_url {
                Some(v) => std::env::set_var("DATABASE_URL", v),
                None => std::env::remove_var("DATABASE_URL"),
            }
            match old_file {
                Some(v) => std::env::set_var("DATABASE_URL_FILE", v),
                None => std::env::remove_var("DATABASE_URL_FILE"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_lines_align_both_states() {
        assert_eq!(status_line(true, 12, "add slots"), "applied 12 add slots");
        assert_eq!(status_line(false, 13, "add beds"), "pending 13 add beds");
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
    async fn up_and_status_run_against_the_database_and_a_bad_command_does_not_connect() {
        let url = std::env::var("DATABASE_URL").unwrap();
        for line in ["up", "", "status"] {
            run(&url, &args(line), &Environment::Production)
                .await
                .unwrap();
        }
        assert!(
            run(&url, &args("sideways"), &Environment::Test)
                .await
                .is_err()
        );
        // In production neither of these runs, and every migration is still applied after them (FND-43).
        for line in ["down", "fresh", "fresh --database some_other_database"] {
            let e = run(&url, &args(line), &Environment::Production)
                .await
                .unwrap_err();
            assert!(e.to_string().starts_with("refused"), "{line}: {e}");
        }
        let pool = connect(&PoolConfig::new(url)).await.unwrap();
        let after = migration::status(&pool).await.unwrap();
        assert!(after.iter().all(|m| m.applied));
    }
}
