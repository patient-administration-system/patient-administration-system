//! A merge that person-service made and we did not finish (FND-117).
//!
//! Person-service merges first, and then its retired number is found nowhere. So the two people are written down before it
//! is asked; the row goes when our own rows have moved, in the same transaction.

use uuid::Uuid;

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt};
use crate::hl7v2::person_match::MessageId;
use crate::upstream::{PersonClient, UserContext};
use crate::{Error, Result};

/// The same for every message that merges `retired` into `target`.
fn key(retired: &MessageId, target: Uuid) -> Uuid {
    let name = format!(
        "{:?}|{:?}|{:?}|{target}",
        retired.value, retired.issuer, retired.issuer_oid
    );
    Uuid::new_v5(&Uuid::NAMESPACE_OID, name.as_bytes())
}

/// Write down that `source`, found by `retired`, is about to be merged into `target`.
pub(super) async fn begin(
    db: &Pool,
    retired: &MessageId,
    source: Uuid,
    target: Uuid,
) -> Result<()> {
    db.run(Stmt::new(
        "INSERT INTO person_merges_under_way (source_id, target_id, merge_key) VALUES ($1, $2, $3) \
         ON CONFLICT (source_id) DO UPDATE \
         SET target_id = EXCLUDED.target_id, merge_key = EXCLUDED.merge_key, begun_at = now()",
        [source.into(), target.into(), key(retired, target).into()],
    ))
    .await?;
    Ok(())
}

/// The person whom person-service has already merged into `target` under the number `retired`, and whose rows here have
/// not moved. `None` when no such merge was begun, or person-service did not make it.
pub(super) async fn find(
    db: &Pool,
    client: &dyn PersonClient,
    retired: &MessageId,
    target: Uuid,
    ctx: &UserContext,
) -> Result<Option<Uuid>> {
    let row = db
        .one(Stmt::new(
            "SELECT source_id FROM person_merges_under_way WHERE merge_key = $1 ORDER BY begun_at DESC LIMIT 1",
            [key(retired, target).into()],
        ))
        .await?;
    let Some(row) = row else { return Ok(None) };
    let source: Uuid = row.col("source_id")?;
    let merged = match client.get(source, ctx).await {
        Err(Error::NotFound(_)) => true,
        Err(e) => return Err(e),
        Ok(person) => match person.data.get("replaced_by").and_then(|v| v.as_str()) {
            Some(by) => by.parse() == Ok(target),
            None => person.data.get("active") == Some(&false.into()),
        },
    };
    Ok(merged.then_some(source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upstream::{Person, StubPersonClient};

    /// Person-service may keep the retired record: it says who replaced it, or only that it is not in use. Neither a
    /// record still in use nor one that went to somebody else is this merge.
    #[tokio::test]
    #[ignore = "needs PostgreSQL"]
    async fn a_merge_person_service_made_is_found_by_what_it_says_of_the_retired_record() {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
        let db = sqlx::PgPool::connect(&url).await.unwrap();
        let ctx = UserContext::default();
        let target = Uuid::new_v4();
        for (says, made) in [
            (serde_json::json!({ "replaced_by": target }), true),
            (serde_json::json!({ "replaced_by": Uuid::new_v4() }), false),
            (serde_json::json!({ "active": false }), true),
            (serde_json::json!({ "active": true }), false),
        ] {
            let source = Uuid::new_v4();
            let retired = MessageId::read(&format!("{}^^^NORTH^MR", source.simple())).unwrap();
            let client = StubPersonClient::new();
            client.insert(Person {
                id: source,
                data: says.as_object().unwrap().clone(),
            });
            let look = async || find(&db, &client, &retired, target, &ctx).await.unwrap();
            assert_eq!(look().await, None, "no merge was begun");
            begin(&db, &retired, source, target).await.unwrap();
            assert_eq!(look().await, made.then_some(source), "{says}");
            client.delete(source, &ctx).await.unwrap();
            assert_eq!(look().await, Some(source), "found nowhere: merged");
            db.run(Stmt::new(
                "DELETE FROM person_merges_under_way WHERE source_id = $1",
                [source.into()],
            ))
            .await
            .unwrap();
        }
    }

    #[test]
    fn the_key_is_for_one_number_one_issuer_and_one_person_kept() {
        let id = |raw: &str| MessageId::read(raw).unwrap();
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let one = key(&id("7^^^NORTH^MR"), a);
        assert_eq!(one, key(&id("7^^^NORTH^MR"), a));
        for other in [
            key(&id("8^^^NORTH^MR"), a),
            key(&id("7^^^SOUTH^MR"), a),
            key(&id("7"), a),
            key(&id("7^^^NORTH^MR"), b),
        ] {
            assert_ne!(one, other);
        }
    }
}
