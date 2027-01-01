//! Interpreting needs and interpreter requests (NEW-5).
//!
//! A patient's communication profile can say what interpreting they need: a spoken language, a named sign
//! language (`sign` with a language code, or `bsl` for existing British Sign Language records), or deafblind
//! interpreting. Booking that patient raises one interpreter request for the appointment, in the same
//! transaction as the booking, wherever the booking comes from (staff, a reply link, standby, an offer, a
//! rebook); cancelling the appointment cancels the request. A need recorded or changed later makes, changes
//! or cancels the requests for the appointments still to come. A person books the interpreter with the
//! interpreting service and confirms the request here. Staff work from the list of appointments starting soon
//! whose interpreter is not yet confirmed.

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact, Txn};
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use crate::db::repositories::appointment::AppointmentRepository;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::models::appointment::Appointment;
use crate::validation::named_person;
use crate::{Error, Result};

crate::string_enum! {
    /// The kinds of interpreting a profile can record.
    pub enum InterpreterKind {
        Spoken = "spoken",
        Sign = "sign",
        Bsl = "bsl",
        Deafblind = "deafblind",
    }
}

crate::string_enum! {
    /// Where an interpreter request is, as `interpreter_requests.status` stores it (QUAL-28). A booking
    /// raises it `requested`; a named person confirms it; cancelling the appointment cancels it.
    pub enum InterpreterStatus {
        Requested = "requested",
        Confirmed = "confirmed",
        Cancelled = "cancelled",
    }
}

/// What a request was before a statement changed it, for [`TO_CANCEL`].
const WAS: &str = "i.id AS request_id, i.appointment_id, i.person_id, old.status AS was, old.kind, old.language, \
                   old.booking_ref, old.confirmed_by";

/// The interpreters among the requests `changed` that a person had booked, for a time still to come: each has to be
/// cancelled with the interpreting service, or changed, by a person (FND-109).
const TO_CANCEL: &str = "noted AS (INSERT INTO interpreter_cancellations \
    (id, appointment_id, person_id, kind, language, booking_ref, booked_by, starts_at) \
    SELECT gen_random_uuid(), appointment_id, person_id, kind, language, booking_ref, confirmed_by, starts_at \
    FROM changed WHERE was = 'confirmed' AND starts_at > now())";

/// The interpreter a patient needs, if any: the kind, and for a spoken language which.
async fn need_of(txn: &Txn, person_id: Uuid) -> Result<Option<(String, Option<String>)>> {
    txn.one(Stmt::new(
        "SELECT interpreter_kind, interpreter_language FROM patient_communication_profiles \
         WHERE person_id = $1 AND interpreter_kind IS NOT NULL",
        [person_id.into()],
    ))
    .await?
    .map(|r| Ok((r.col("interpreter_kind")?, r.col("interpreter_language")?)))
    .transpose()
}

/// Raise the interpreter request for a just-booked appointment, if the patient needs one. Called from the
/// one place every booking passes through, inside its transaction.
pub async fn on_booked(txn: &Txn, appt: &Appointment) -> Result<()> {
    let Some((kind, language)) = need_of(txn, appt.person_id).await? else {
        return Ok(());
    };
    txn.run(Stmt::new(
        "INSERT INTO interpreter_requests (id, appointment_id, person_id, kind, language) \
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (appointment_id) DO NOTHING",
        [
            Uuid::new_v4().into(),
            appt.id.into(),
            appt.person_id.into(),
            kind.into(),
            language.into(),
        ],
    ))
    .await?;
    Ok(())
}

/// The need was recorded or changed after the appointments were booked: every one still to come asks for this
/// interpreter (FR-182). One already confirmed for another need is asked for again. Returns how many requests changed.
async fn ask_for_booked(
    txn: &Txn,
    person_id: Uuid,
    kind: &str,
    language: Option<&str>,
) -> Result<u64> {
    let sql = format!(
        "WITH changed AS (INSERT INTO interpreter_requests AS i (id, appointment_id, person_id, kind, language) \
         SELECT gen_random_uuid(), a.id, a.person_id, $2, $3 FROM appointments a \
         WHERE a.person_id = $1 AND a.status IN ('proposed', 'booked') AND a.deleted_at IS NULL \
           AND a.start_datetime > now() \
         ON CONFLICT (appointment_id) DO UPDATE SET kind = EXCLUDED.kind, language = EXCLUDED.language, \
           status = 'requested', confirmed_by = NULL, confirmed_at = NULL, updated_at = now() \
         WHERE i.status = 'cancelled' \
           OR (i.kind, i.language) IS DISTINCT FROM (EXCLUDED.kind, EXCLUDED.language) \
         RETURNING {WAS}, (SELECT a.start_datetime FROM appointments a WHERE a.id = i.appointment_id) AS starts_at), \
         {TO_CANCEL} SELECT count(*) AS n FROM changed"
    );
    let params = [
        person_id.into(),
        kind.into(),
        language.map(String::from).into(),
    ];
    txn.count(Stmt::new(sql, params)).await
}

/// Two records became one: the appointments still to come ask for the interpreter the merged profile names.
pub(crate) async fn follow_need(txn: &Txn, person_id: Uuid) -> Result<()> {
    if let Some((kind, language)) = need_of(txn, person_id).await? {
        ask_for_booked(txn, person_id, &kind, language.as_deref()).await?;
    }
    Ok(())
}

/// The patient needs no interpreter any more: the requests for appointments still to come are cancelled.
async fn cancel_booked(txn: &Txn, person_id: Uuid) -> Result<u64> {
    txn.count(Stmt::new(
        format!(
            "WITH changed AS (UPDATE interpreter_requests i SET status = 'cancelled', updated_at = now() \
             FROM appointments a WHERE a.id = i.appointment_id AND a.person_id = $1 AND a.start_datetime > now() \
               AND a.status IN ('proposed', 'booked') AND i.status <> 'cancelled' \
             RETURNING {WAS}, a.start_datetime AS starts_at), {TO_CANCEL} SELECT count(*) AS n FROM changed"
        ),
        [person_id.into()],
    ))
    .await
}

/// The appointment has a new time, so a confirmed interpreter is not confirmed for it: back on the list for a person
/// to book again (FR-42). The booking reference is kept, so that the old booking can be found and changed.
/// `was_at` is the time the interpreter was booked for.
pub async fn on_moved(
    txn: &Txn,
    appointment_id: Uuid,
    was_at: Timestamp,
    ctx: &UserContext,
) -> Result<()> {
    let reopened = txn
        .one(Stmt::new(
            format!(
                "WITH changed AS (UPDATE interpreter_requests i SET status = 'requested', confirmed_by = NULL, \
                   confirmed_at = NULL, updated_at = now() \
                 WHERE appointment_id = $1 AND status = 'confirmed' \
                 RETURNING {WAS}, $2::timestamptz AS starts_at), {TO_CANCEL} \
                 SELECT request_id AS id, booking_ref FROM changed"
            ),
            [appointment_id.into(), was_at.into()],
        ))
        .await?;
    let Some(row) = reopened else {
        return Ok(());
    };
    AuditLogRepository::log(
        txn,
        "interpreter_request",
        row.col("id")?,
        "reopened_appointment_moved",
        None,
        Some(serde_json::json!({ "booking_ref": row.col::<Option<String>>("booking_ref")? })),
        ctx,
    )
    .await
}

/// Cancel the interpreter request of a cancelled appointment, inside the cancellation's transaction.
pub async fn on_cancelled(txn: &Txn, appointment_id: Uuid) -> Result<()> {
    txn.one(Stmt::new(
        format!(
            "WITH changed AS (UPDATE interpreter_requests i SET status = 'cancelled', updated_at = now() \
             FROM appointments a WHERE i.appointment_id = $1 AND a.id = $1 AND i.status <> 'cancelled' \
             RETURNING {WAS}, a.start_datetime AS starts_at), {TO_CANCEL} SELECT count(*) AS n FROM changed"
        ),
        [appointment_id.into()],
    ))
    .await?;
    Ok(())
}

#[derive(Debug, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct UnconfirmedRequest {
    pub request_id: Uuid,
    pub appointment_id: Uuid,
    pub person_id: Uuid,
    pub kind: InterpreterKind,
    #[schema(required = true)]
    pub language: Option<String>,
    pub starts_at: Timestamp,
}

/// An interpreter a person booked who is not needed any more: the appointment was cancelled or moved, or the need changed.
#[derive(Debug, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ToCancel {
    pub id: Uuid,
    pub appointment_id: Uuid,
    pub person_id: Uuid,
    pub kind: InterpreterKind,
    #[schema(required = true)]
    pub language: Option<String>,
    /// The interpreting service's reference, if it gave one.
    #[schema(required = true)]
    pub booking_ref: Option<String>,
    /// Who said the interpreter was booked.
    pub booked_by: String,
    /// The time the interpreter was booked for.
    pub starts_at: Timestamp,
}

pub struct InterpreterService {
    db: Pool,
}

impl InterpreterService {
    pub fn new(db: Pool) -> Self {
        Self { db }
    }

    /// Record (or clear, with `kind` `None`) what interpreting a patient needs. A named person; audited.
    /// Returns the stored `(kind, language)` after trimming.
    pub async fn set_need(
        &self,
        person_id: Uuid,
        kind: Option<&str>,
        language: Option<&str>,
        recorded_by: &str,
        ctx: &UserContext,
    ) -> Result<(Option<InterpreterKind>, Option<String>)> {
        let by = named_person(
            recorded_by,
            "recorded_by: the person recording the need is required",
        )?;
        let language = language.map(str::trim).filter(|l| !l.is_empty());
        if let Some(l) = language
            && (!(2..=35).contains(&l.chars().count()) || l.chars().any(char::is_control))
        {
            return Err(Error::validation(
                "language must be 2 to 35 characters with no control characters",
            ));
        }
        let kind: Option<InterpreterKind> = kind
            .map(|k| {
                k.parse().map_err(|_| {
                    Error::validation(format!(
                        "interpreter kind must be one of {}",
                        InterpreterKind::NAMES.join(", ")
                    ))
                })
            })
            .transpose()?;
        match (kind, language) {
            (None, None) | (Some(InterpreterKind::Spoken | InterpreterKind::Sign), Some(_)) => {}
            (Some(InterpreterKind::Spoken), None) => {
                return Err(Error::validation(
                    "a spoken-language interpreter needs a language",
                ));
            }
            (Some(InterpreterKind::Sign), None) => {
                return Err(Error::validation(
                    "a sign-language interpreter needs a language",
                ));
            }
            (Some(InterpreterKind::Bsl | InterpreterKind::Deafblind), None) => {}
            (Some(InterpreterKind::Bsl | InterpreterKind::Deafblind), Some(_)) => {
                return Err(Error::validation(
                    "that interpreter kind takes no separate language; use sign with a language code for a named sign language",
                ));
            }
            (None, Some(_)) => {
                return Err(Error::validation("a language needs an interpreter kind"));
            }
        }
        let kind_str = kind.map(InterpreterKind::as_str);
        let txn = self.db.begin_txn().await?;
        // As a booking does, so that one made at this moment sees the need, or is seen here.
        AppointmentRepository::lock_patient(&txn, person_id).await?;
        txn.run(Stmt::new("INSERT INTO patient_communication_profiles (person_id, interpreter_kind, interpreter_language, updated_by) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (person_id) DO UPDATE SET interpreter_kind = $2, interpreter_language = $3, \
               updated_by = $4, updated_at = now()",
            [person_id.into(), kind_str.into(), language.into(), by.into()],
        ))
.await?;
        let changed = match kind_str {
            Some(kind) => ask_for_booked(&txn, person_id, kind, language).await?,
            None => cancel_booked(&txn, person_id).await?,
        };
        AuditLogRepository::log(
            &txn,
            "communication_profile",
            person_id,
            "set_interpreter_need",
            None,
            Some(serde_json::json!({
                "interpreter_kind": kind_str,
                "interpreter_language": language,
                "requests_changed": changed,
            })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok((kind, language.map(str::to_string)))
    }

    /// A named person confirms that the interpreter is booked, with the interpreting service's reference.
    pub async fn confirm(
        &self,
        request_id: Uuid,
        confirmed_by: &str,
        booking_ref: Option<&str>,
        at: Timestamp,
        ctx: &UserContext,
    ) -> Result<()> {
        let by = named_person(
            confirmed_by,
            "confirmed_by: the person confirming the interpreter is required",
        )?;
        let txn = self.db.begin_txn().await?;
        let done = txn
            .run(Stmt::new("UPDATE interpreter_requests SET status = 'confirmed', confirmed_by = $2, confirmed_at = $3, \
                   booking_ref = $4, updated_at = now() WHERE id = $1 AND status = 'requested'",
                [request_id.into(), by.into(), at.into(), booking_ref.map(str::trim).into()],
            ))
.await?;
        if done.rows_affected() != 1 {
            return Err(Error::not_found(format!(
                "open interpreter request {request_id}"
            )));
        }
        AuditLogRepository::log(
            &txn,
            "interpreter_request",
            request_id,
            "confirm",
            None,
            Some(serde_json::json!({ "confirmed_by": by, "booking_ref": booking_ref })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)
    }

    /// Booked appointments starting between `now` and `now + within` whose interpreter is not confirmed,
    /// soonest first. At most `fetch` rows (see `crate::paging`).
    pub async fn unconfirmed(
        &self,
        now: Timestamp,
        within: SignedDuration,
        rows: impl Into<crate::paging::Rows>,
    ) -> Result<Vec<UnconfirmedRequest>> {
        let rows = rows.into();
        let rows = self
            .db
            .all(Stmt::new(
                "SELECT r.id, r.appointment_id, r.person_id, r.kind, r.language, a.start_datetime \
                 FROM interpreter_requests r JOIN appointments a ON a.id = r.appointment_id \
                 WHERE r.status = 'requested' AND a.status = 'booked' \
                   AND a.start_datetime >= $1 AND a.start_datetime < $2 \
                 ORDER BY a.start_datetime, r.id LIMIT $3 OFFSET $4",
                [
                    now.into(),
                    crate::time::plus(now, within)?.into(),
                    rows.fetch()?.into(),
                    rows.offset()?.into(),
                ],
            ))
            .await?;
        rows.iter()
            .map(|r| {
                Ok(UnconfirmedRequest {
                    request_id: r.col("id")?,
                    appointment_id: r.col("appointment_id")?,
                    person_id: r.col("person_id")?,
                    kind: r.col::<String>("kind")?.parse()?,
                    language: r.col("language")?,
                    starts_at: r.col("start_datetime")?,
                })
            })
            .collect()
    }

    /// Interpreters to cancel with the interpreting service, soonest first (FND-109). One whose time has passed is not
    /// listed.
    pub async fn to_cancel(
        &self,
        now: Timestamp,
        rows: crate::paging::Rows,
    ) -> Result<Vec<ToCancel>> {
        self.db
            .all(Stmt::new(
                "SELECT id, appointment_id, person_id, kind, language, booking_ref, booked_by, starts_at \
                 FROM interpreter_cancellations WHERE done_at IS NULL AND starts_at > $1 \
                 ORDER BY starts_at, id LIMIT $2 OFFSET $3",
                [now.into(), rows.fetch()?.into(), rows.offset()?.into()],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(ToCancel {
                    id: r.col("id")?,
                    appointment_id: r.col("appointment_id")?,
                    person_id: r.col("person_id")?,
                    kind: r.col::<String>("kind")?.parse()?,
                    language: r.col("language")?,
                    booking_ref: r.col("booking_ref")?,
                    booked_by: r.col("booked_by")?,
                    starts_at: r.col("starts_at")?,
                })
            })
            .collect()
    }

    /// A named person has cancelled the interpreter, or changed the booking. Once; audited.
    pub async fn cancelled_with_service(
        &self,
        id: Uuid,
        done_by: &str,
        at: Timestamp,
        ctx: &UserContext,
    ) -> Result<()> {
        let by = named_person(
            done_by,
            "done_by: the person who cancelled the interpreter is required",
        )?;
        let txn = self.db.begin_txn().await?;
        let done = txn
            .run(Stmt::new(
                "UPDATE interpreter_cancellations SET done_by = $2, done_at = $3, updated_at = now() \
                 WHERE id = $1 AND done_at IS NULL",
                [id.into(), by.into(), at.into()],
            ))
            .await?;
        if done.rows_affected() != 1 {
            return Err(Error::not_found(format!("interpreter to cancel {id}")));
        }
        AuditLogRepository::log(
            &txn,
            "interpreter_cancellation",
            id,
            "done",
            None,
            Some(serde_json::json!({ "done_by": by })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The refusal names the kinds there are, and not what was sent (NFR-33).
    #[tokio::test]
    async fn an_unknown_kind_of_interpreter_is_refused_before_the_database_is_asked() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let why = InterpreterService::new(pool)
            .set_need(
                Uuid::new_v4(),
                Some("MarkerOlwen"),
                None,
                "Clerk A",
                &UserContext::system(),
            )
            .await
            .unwrap_err();
        assert!(matches!(why, Error::Validation(_)), "{why}");
        assert!(why.to_string().contains("spoken"), "{why}");
        assert!(!why.to_string().contains("MarkerOlwen"), "{why}");
    }
}
