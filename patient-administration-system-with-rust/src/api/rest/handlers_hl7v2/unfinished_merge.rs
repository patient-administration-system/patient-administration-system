//! A merge that person-service made and we did not finish (FND-117).
//!
//! Person-service merges first, and then its retired number is found nowhere. So the two people are written down before it
//! is asked; the row goes when our own rows have moved, in the same transaction, or when person-service refuses. One
//! that stays is counted by `pas_person_merges_unfinished`.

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

/// Person-service refused the merge, so there is nothing to finish.
pub(super) async fn forget(db: &Pool, source: Uuid) -> Result<()> {
    db.run(Stmt::new(
        "DELETE FROM person_merges_under_way WHERE source_id = $1",
        [source.into()],
    ))
    .await?;
    Ok(())
}

/// The person whom person-service has already merged into `target` under the number `retired`, and whose rows here have
/// not moved. `None` when no such merge was begun, or person-service does not say that it made it.
///
/// It answers 404 for a retired person, which it also does for one that was deleted. What proves the merge is the
/// survivor: its `links` name each person it `replaces` (FND-221).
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
    match client.get(target, ctx).await {
        Err(Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
        Ok(survivor) => Ok(replaces(&survivor.data, source).then_some(source)),
    }
}

/// Whether the record of a person says that they replace `other`.
fn replaces(person: &serde_json::Map<String, serde_json::Value>, other: Uuid) -> bool {
    let links = person.get("links").and_then(|v| v.as_array());
    links.into_iter().flatten().any(|link| {
        let text = |name: &str| link.get(name).and_then(|v| v.as_str());
        text("link_type") == Some("replaces")
            && text("other_person_id").is_some_and(|id| id.parse() == Ok(other))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upstream::{Person, StubPersonClient};

    /// Only a survivor that says it replaces this very person proves the intended merge.
    #[tokio::test]
    #[ignore = "needs PostgreSQL"]
    async fn a_merge_person_service_made_is_found_by_what_it_says_of_the_survivor() {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
        let db = sqlx::PgPool::connect(&url).await.unwrap();
        let ctx = UserContext::default();
        let source = Uuid::new_v4();
        let link = |kind: &str, other: Uuid| serde_json::json!({ "link_type": kind, "other_person_id": other });
        for (says, made) in [
            (serde_json::json!([link("replaces", source)]), true),
            (
                serde_json::json!([link("refer", Uuid::new_v4()), link("replaces", source)]),
                true,
            ),
            (serde_json::json!([link("replaces", Uuid::new_v4())]), false),
            (serde_json::json!([link("replaced_by", source)]), false),
            (serde_json::json!([link("refer", source)]), false),
            (serde_json::json!([]), false),
            (serde_json::Value::Null, false),
        ] {
            let target = Uuid::new_v4();
            let retired = MessageId::read(&format!("{}^^^NORTH^MR", source.simple())).unwrap();
            let client = StubPersonClient::new();
            client.insert(Person {
                id: target,
                data: serde_json::Map::from_iter([("links".to_string(), says.clone())]),
            });
            let look = async || find(&db, &client, &retired, target, &ctx).await.unwrap();
            assert_eq!(look().await, None, "no merge was begun");
            begin(&db, &retired, source, target).await.unwrap();
            assert_eq!(look().await, made.then_some(source), "{says}");
            client.delete(target, &ctx).await.unwrap();
            assert_eq!(look().await, None, "nobody is there to say so");
            forget(&db, source).await.unwrap();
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
