//! SEC-6, NFR-46: the database refuses a change to an audit row. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use sqlx::PgPool;
use uuid::Uuid;

async fn refused(pool: &PgPool, statement: &'static str, id: Uuid) -> String {
    let mut query = sqlx::query(statement);
    if statement.contains("$1") {
        query = query.bind(id);
    }
    let error = query
        .execute(pool)
        .await
        .expect_err("the statement must be refused");
    let database = error.as_database_error().expect("a database error");
    // insufficient_privilege: not a constraint a retry could satisfy.
    assert_eq!(database.code().as_deref(), Some("42501"), "{statement}");
    database.message().to_string()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_audit_row_can_be_written_and_read_and_never_changed_or_removed() {
    let pool = PgPool::connect(&common::database_url().unwrap())
        .await
        .unwrap();
    let id = Uuid::new_v4();
    let entity = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO audit_log (id, entity_type, entity_id, action, user_id) \
         VALUES ($1, 'appointment', $2, 'book', 'nurse-7')",
    )
    .bind(id)
    .bind(entity)
    .execute(&pool)
    .await
    .expect("an audit row can be written");

    for (statement, operation) in [
        (
            "UPDATE audit_log SET user_id = 'somebody-else' WHERE id = $1",
            "UPDATE",
        ),
        (
            "UPDATE audit_log SET action = action WHERE id = $1",
            "UPDATE",
        ),
        ("DELETE FROM audit_log WHERE id = $1", "DELETE"),
        ("TRUNCATE audit_log", "TRUNCATE"),
    ] {
        let message = refused(&pool, statement, id).await;
        assert!(
            message.contains("append-only") && message.contains(operation),
            "{statement}: {message}"
        );
    }

    let (action, user): (String, Option<String>) =
        sqlx::query_as("SELECT action, user_id FROM audit_log WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("the row is still there");
    assert_eq!(
        (action.as_str(), user.as_deref()),
        ("book", Some("nurse-7"))
    );

    // A change that matches no row is not an error: nothing was asked of an audit row.
    sqlx::query("DELETE FROM audit_log WHERE id = $1")
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .expect("a delete that finds nothing is allowed");
}
