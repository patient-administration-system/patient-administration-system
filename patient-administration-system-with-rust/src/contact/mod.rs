//! Reliable contact details and communication needs (CAP-4).
//!
//! Demographics live in `person-service`. What the PAS owns, keyed by `person_id`, is how to reach
//! a patient *well*: a validated mobile number and when it was last verified, an alternate or carer
//! contact, a preferred channel and language (the "active offer" of care in the patient's own
//! language), and accessibility needs. Other systems read it as JSON or as a FHIR `Patient`
//! fragment.
//!
//! Two rules matter more than the fields:
//!
//! - **A number is trusted only if it is verified and recent.** Changing the number clears the
//!   verification, so a new, unproven number is never mistaken for a checked one. Reminders use a
//!   profile number only when it passes this test, otherwise they fall back to what the upstream
//!   record holds.
//! - **"Validated" means well-formed, not owned.** Validation checks the international (E.164)
//!   shape and length; it cannot know the number exists, is a mobile, or belongs to the patient.
//!   Ownership is what `verify_mobile` records, and the PAS does not itself send the verification
//!   code (that needs a carrier, NOT-3).

pub(crate) mod merge;

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact};
use jiff::Timestamp;
use uuid::Uuid;

use crate::config::env;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::{Error, Result};

pub use patient_administration_system_domain::contact::*;

impl crate::db::sql::FromRow for ProfileRow {
    fn from_row(row: &crate::db::sql::Row) -> Result<Self> {
        Ok(Self {
            person_id: row.col("person_id")?,
            mobile_e164: row.col("mobile_e164")?,
            mobile_verified_at: row.col("mobile_verified_at")?,
            mobile_verification_method: row.col("mobile_verification_method")?,
            alternate_name: row.col("alternate_name")?,
            alternate_relationship: row.col("alternate_relationship")?,
            alternate_phone_e164: row.col("alternate_phone_e164")?,
            alternate_email: row.col("alternate_email")?,
            alternate_is_carer: row.col("alternate_is_carer")?,
            alternate_is_emergency: row.col("alternate_is_emergency")?,
            preferred_channel: row.col("preferred_channel")?,
            preferred_language: row.col("preferred_language")?,
            accessibility_needs: row.col("accessibility_needs")?,
            updated_at: row.col("updated_at")?,
            updated_by: row.col("updated_by")?,
        })
    }
}

const COLS: &str = "person_id, mobile_e164, mobile_verified_at, mobile_verification_method, alternate_name, \
    alternate_relationship, alternate_phone_e164, alternate_email, alternate_is_carer, alternate_is_emergency, \
    preferred_channel, preferred_language, accessibility_needs, updated_at, updated_by";

// --- the service ------------------------------------------------------------------------------

pub struct ContactService {
    db: Pool,
    default_country_code: Option<String>,
}

impl ContactService {
    pub fn new(db: Pool) -> Self {
        Self {
            db,
            default_country_code: env::text("PAS_DEFAULT_COUNTRY_CODE"),
        }
    }

    pub async fn get(&self, person_id: Uuid) -> Result<Option<Profile>> {
        let row = self
            .db
            .one_as::<ProfileRow>(Stmt::new(
                format!("SELECT {COLS} FROM patient_communication_profiles WHERE person_id = $1"),
                [person_id.into()],
            ))
            .await?;
        Ok(row.map(|r| Profile::of(r, Timestamp::now())))
    }

    /// Create or replace a patient's profile. Changing the mobile number clears its verification.
    pub async fn put(
        &self,
        person_id: Uuid,
        input: ProfileInput,
        ctx: &UserContext,
    ) -> Result<Profile> {
        let v = validate(&input, self.default_country_code.as_deref())?;
        let before = self.get(person_id).await?;
        let mobile_changed =
            before.as_ref().map(|p| p.row.mobile_e164.clone()) != Some(v.mobile.clone());
        let keep_verification = before.is_some() && !mobile_changed;
        let txn = self.db.begin_txn().await?;
        let row = txn.one_as::<ProfileRow>(Stmt::new(format!(
                "INSERT INTO patient_communication_profiles (person_id, mobile_e164, alternate_name, alternate_relationship, \
                   alternate_phone_e164, alternate_email, alternate_is_carer, alternate_is_emergency, preferred_channel, \
                   preferred_language, accessibility_needs, updated_by) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) \
                 ON CONFLICT (person_id) DO UPDATE SET \
                   mobile_e164 = EXCLUDED.mobile_e164, \
                   mobile_verified_at = CASE WHEN $13 THEN patient_communication_profiles.mobile_verified_at ELSE NULL END, \
                   mobile_verification_method = CASE WHEN $13 THEN patient_communication_profiles.mobile_verification_method ELSE NULL END, \
                   alternate_name = EXCLUDED.alternate_name, alternate_relationship = EXCLUDED.alternate_relationship, \
                   alternate_phone_e164 = EXCLUDED.alternate_phone_e164, alternate_email = EXCLUDED.alternate_email, \
                   alternate_is_carer = EXCLUDED.alternate_is_carer, alternate_is_emergency = EXCLUDED.alternate_is_emergency, \
                   preferred_channel = EXCLUDED.preferred_channel, preferred_language = EXCLUDED.preferred_language, \
                   language_since = CASE WHEN patient_communication_profiles.preferred_language IS DISTINCT FROM EXCLUDED.preferred_language \
                     THEN now() ELSE patient_communication_profiles.language_since END, \
                   accessibility_needs = EXCLUDED.accessibility_needs, updated_at = now(), updated_by = EXCLUDED.updated_by \
                 RETURNING {COLS}"
            ),
            [
                person_id.into(),
                v.mobile.into(),
                v.alternate_name.into(),
                v.alternate_relationship.into(),
                v.alternate_phone.into(),
                v.alternate_email.into(),
                input.alternate_is_carer.into(),
                input.alternate_is_emergency.into(),
                input.preferred_channel.clone().into(),
                input.preferred_language.clone().into(),
                v.needs.into(),
                ctx.user_id.clone().into(),
                keep_verification.into(),
            ],
        )).await?
        .ok_or_else(|| Error::internal("profile upsert returned no row"))?;
        AuditLogRepository::log(
            &txn,
            "communication_profile",
            person_id,
            if before.is_some() { "update" } else { "create" },
            None,
            Some(serde_json::json!({ "mobile_changed": mobile_changed, "preferred_channel": row.preferred_channel, "preferred_language": row.preferred_language })),
            ctx,
        )
        .await?;
        txn.commit().await?;
        Ok(Profile::of(row, Timestamp::now()))
    }

    /// Record that the mobile number has been checked (by staff, by the patient in the portal, or by
    /// a code sent to the number). The PAS does not send the code itself.
    pub async fn verify_mobile(
        &self,
        person_id: Uuid,
        method: &str,
        ctx: &UserContext,
    ) -> Result<Profile> {
        if !VERIFICATION_METHODS.contains(&method) {
            return Err(Error::validation(
                "method must be staff, portal or sms_code",
            ));
        }
        let txn = self.db.begin_txn().await?;
        let row = txn.one_as::<ProfileRow>(Stmt::new(format!(
                "UPDATE patient_communication_profiles SET mobile_verified_at = now(), mobile_verification_method = $2, \
                   updated_at = now(), updated_by = $3 WHERE person_id = $1 AND mobile_e164 IS NOT NULL RETURNING {COLS}"
            ),
            [person_id.into(), method.into(), ctx.user_id.clone().into()],
        )).await?
        .ok_or_else(|| Error::not_found("no mobile number on file for that patient"))?;
        AuditLogRepository::log(
            &txn,
            "communication_profile",
            person_id,
            "verify_mobile",
            None,
            Some(serde_json::json!({ "method": method })),
            ctx,
        )
        .await?;
        txn.commit().await?;
        Ok(Profile::of(row, Timestamp::now()))
    }

    /// Profiles whose mobile is missing, unverified or last verified more than `older_than_days`
    /// ago: the list a team works through to fix contact details, oldest first.
    pub async fn stale(
        &self,
        older_than_days: i64,
        rows: impl Into<crate::paging::Rows>,
    ) -> Result<Vec<Profile>> {
        let rows = rows.into();
        if !(1..=3650).contains(&older_than_days) {
            return Err(Error::validation("older_than_days must be 1 to 3650"));
        }
        let rows = self.db.all_as::<ProfileRow>(Stmt::new(format!(
                "SELECT {COLS} FROM patient_communication_profiles \
                 WHERE mobile_e164 IS NULL OR mobile_verified_at IS NULL OR mobile_verified_at < now() - ($1 || ' days')::interval \
                 ORDER BY mobile_verified_at ASC NULLS FIRST, person_id LIMIT $2 OFFSET $3"
            ),
            [older_than_days.to_string().into(), rows.fetch()?.into(), rows.offset()?.into()],
        )).await?;
        let now = Timestamp::now();
        Ok(rows.into_iter().map(|r| Profile::of(r, now)).collect())
    }
}

// --- used by messaging ------------------------------------------------------------------------

/// The profile mobile, but only when it is verified and recent. Anything less and the caller must
/// use what the upstream record holds: an unproven number must not receive a patient's messages.
pub async fn trusted_mobile<C: Conn>(conn: &C, person_id: Uuid) -> Result<Option<String>> {
    let row = conn
        .one(Stmt::new(
            "SELECT mobile_e164 FROM patient_communication_profiles \
             WHERE person_id = $1 AND mobile_e164 IS NOT NULL AND mobile_verified_at IS NOT NULL \
               AND mobile_verified_at >= now() - ($2 || ' days')::interval",
            [person_id.into(), DEFAULT_STALE_DAYS.to_string().into()],
        ))
        .await?;
    // The column is nullable: no number is `None`; an unreadable column is an error.
    row.map(|r| r.col::<Option<String>>("mobile_e164"))
        .transpose()
        .map(Option::flatten)
}

/// The patient's preferred channel, if they set one.
pub async fn preferred_channel<C: Conn>(conn: &C, person_id: Uuid) -> Result<Option<String>> {
    let row = conn
        .one(Stmt::new(
            "SELECT preferred_channel FROM patient_communication_profiles WHERE person_id = $1",
            [person_id.into()],
        ))
        .await?;
    Ok(row.and_then(|r| r.col::<Option<String>>("preferred_channel").ok().flatten()))
}

/// Has the patient said they can only be reached by letter (CAS-10)?
pub async fn letter_only<C: Conn>(conn: &C, person_id: Uuid) -> Result<bool> {
    let row = conn
        .one(Stmt::new(
            "SELECT 1 AS ok FROM patient_communication_profiles \
             WHERE person_id = $1 AND 'letter_only' = ANY(accessibility_needs)",
            [person_id.into()],
        ))
        .await?;
    Ok(row.is_some())
}

/// The patient's preferred language, if they set one.
pub async fn preferred_language<C: Conn>(conn: &C, person_id: Uuid) -> Result<Option<String>> {
    let row = conn
        .one(Stmt::new(
            "SELECT preferred_language FROM patient_communication_profiles WHERE person_id = $1",
            [person_id.into()],
        ))
        .await?;
    Ok(row.and_then(|r| r.col::<Option<String>>("preferred_language").ok().flatten()))
}
