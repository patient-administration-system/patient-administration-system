//! `pas-migrate` as an operator runs it, on a database of its own (FND-43, FND-69). Needs PostgreSQL:
//! `cargo test -p patient-administration-system-migrations -- --ignored`.

use std::process::Command;

/// Runs `pas-migrate`; whether it succeeded, and all it said.
fn migrate(url: Option<&str>, environment: &str, args: &[&str]) -> (bool, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_pas-migrate"));
    c.args(args).env("APP_ENV", environment);
    match url {
        Some(url) => c.env("DATABASE_URL", url),
        None => c
            .env_remove("DATABASE_URL")
            .current_dir(std::env::temp_dir()),
    };
    let out = c.output().expect("pas-migrate runs");
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

fn count(status: &str, word: &str) -> usize {
    status.lines().filter(|l| l.starts_with(word)).count()
}

#[test]
fn without_a_database_url_it_says_so() {
    let (ok, said) = migrate(None, "test", &["status"]);
    assert!(!ok);
    assert!(said.contains("DATABASE_URL is required"), "{said}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_command_goes_up_and_down_and_guards_what_loses_data() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is required");
    let name = format!("pas_migrate_{}", std::process::id());
    let (base, last) = url.rsplit_once('/').expect("a database name");
    let own = match last.split_once('?') {
        Some((_, query)) => format!("{base}/{name}?{query}"),
        None => format!("{base}/{name}"),
    };
    let admin = sqlx::PgPool::connect(&url).await.expect("connect");
    let drop = format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)");
    sqlx::raw_sql(sqlx::AssertSqlSafe(drop.clone()))
        .execute(&admin)
        .await
        .expect("drop");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .expect("create");
    let checked = std::panic::catch_unwind(|| up_and_down(&own, &name));
    let warning = check_legacy_rule(&own).await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(drop))
        .execute(&admin)
        .await
        .expect("drop");
    if let Err(why) = checked {
        std::panic::resume_unwind(why);
    }
    let (ok, said) = warning.expect("create an unvalidated rule");
    assert!(
        ok && said.contains("warning: older rows do not keep a rule: legacy: positive"),
        "{said}"
    );
}

async fn check_legacy_rule(url: &str) -> Result<(bool, String), sqlx::Error> {
    let db = sqlx::PgPool::connect(url).await?;
    sqlx::raw_sql(
        "CREATE TABLE legacy (value integer);
         INSERT INTO legacy VALUES (-1);
         ALTER TABLE legacy ADD CONSTRAINT positive CHECK (value > 0) NOT VALID",
    )
    .execute(&db)
    .await?;
    db.close().await;
    Ok(migrate(Some(url), "test", &["status"]))
}

fn up_and_down(url: &str, name: &str) {
    let run = |environment: &str, args: &[&str]| migrate(Some(url), environment, args);
    let status = || run("test", &["status"]).1;
    let all = count(&status(), "pending");
    assert!(all > 100, "{all}");
    let (ok, said) = run("production", &[]);
    assert!(ok, "{said}");
    assert_eq!(
        (count(&status(), "applied"), count(&status(), "pending")),
        (all, 0)
    );

    // In production nothing that loses data runs unless the database is named, and named rightly.
    for refused in [
        &["down"][..],
        &["fresh"],
        &["down", "--database", "another"],
        &["fresh", "--database", "another"],
    ] {
        let (ok, said) = run("production", refused);
        assert!(!ok && said.contains("refused"), "{refused:?}: {said}");
    }
    assert_eq!(count(&status(), "applied"), all);

    let (ok, said) = run("production", &["down", "2", "--database", name]);
    assert!(ok, "{said}");
    assert_eq!(
        (count(&status(), "applied"), count(&status(), "pending")),
        (all - 2, 2)
    );
    let (ok, said) = run("test", &["fresh"]);
    assert!(ok, "{said}");
    assert_eq!(
        (count(&status(), "applied"), count(&status(), "pending")),
        (all, 0)
    );
}
