//! Integration tests, folded into one test binary.

#[path = "main/dashboard_smoke.rs"]
mod dashboard_smoke;
#[path = "main/forms.rs"]
mod forms;
#[path = "main/program.rs"]
mod program;
#[path = "main/reads.rs"]
mod reads;
#[path = "main/request_id.rs"]
mod request_id;

/// List fixtures use the real migrations in a private search path. They must still
/// exercise the first page when the shared schema holds more than 500 rows.
struct IsolatedApp;

impl axa_test::prelude::TestApp for IsolatedApp {
    async fn boot_test() -> axa::Result<axa_test::prelude::BootResult> {
        use patient_administration_system_frontend::app::App;
        let env = axa::Environment::Test;
        let mut config = App::config(&env)?;
        let schema = format!("fixture_{}", uuid::Uuid::new_v4().simple());
        let pool = sqlx::PgPool::connect(&config.database.uri).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
        let separator = if config.database.uri.contains('?') {
            '&'
        } else {
            '?'
        };
        config
            .database
            .uri
            .push_str(&format!("{separator}options=-csearch_path%3D{schema}"));
        let ctx = App::context(env, config).await?;
        let current: String = sqlx::query_scalar("SELECT current_schema()")
            .fetch_one(&ctx.db)
            .await
            .unwrap();
        assert_eq!(current, schema);
        migration::up(&ctx.db).await.unwrap();
        let router = App::router(&ctx)?;
        Ok(axa_test::prelude::BootResult {
            app_context: ctx,
            router: Some(router),
        })
    }
}

async fn drop_fixture(db: &sqlx::PgPool) {
    let schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(db)
        .await
        .unwrap();
    let suffix = schema.strip_prefix("fixture_").unwrap();
    let id = uuid::Uuid::parse_str(suffix).unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA fixture_{} CASCADE",
        id.simple()
    )))
    .execute(db)
    .await
    .unwrap();
}
