//! HL7 v2 inbound handlers: the PID-bearing core below, then the other ADT variants, DFT, SIU and MFN
//! (see the route table).
//!
//! The first five endpoints are:
//! - `POST /api/hl7/v2/parse` — passive parse → JSON echo (no
//!   side-effects, helpful for client debugging).
//! - `POST /api/hl7/v2/patient` — ADT^A28 add-person. PID is parsed,
//!   then [`PersonClient::search`] looks for the MRN, and the
//!   handler either reuses the matched person id or creates a new one
//!   via [`PersonClient::create`].
//! - `POST /api/hl7/v2/admit` — ADT^A01. Same PID resolve, then look
//!   up the bed by PV1-3.3 code, then call [`AdtService::admit`](crate::adt::AdtService::admit).
//! - `POST /api/hl7/v2/transfer` — ADT^A02. Resolve PID to person id,
//!   find the open admission for that person, look up the destination
//!   bed by PV1-3.3, call [`AdtService::transfer`](crate::adt::AdtService::transfer).
//! - `POST /api/hl7/v2/discharge` — ADT^A03. Resolve PID → person, find
//!   open admission, call [`AdtService::discharge`](crate::adt::AdtService::discharge).
//!
//! Every handler returns a v2 ACK envelope (HTTP 200 + `text/plain`)
//! using the existing [`crate::hl7v2::ack::ack`] builder. AA/AE/AR
//! semantics:
//! - **AA** on success.
//! - **AE** on application-level errors (no PID, unknown bed, etc.).
//! - **AR** on parser failure or malformed wire payload.
//!
//! The other ADT variants, DFT^P03, SIU^S12 to S15 and MFN^M02/M05 follow the same
//! parse → resolve-person-upstream → call-PAS-service → ACK shape.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::IntoResponse,
};

use crate::api::rest::AppState;
use crate::api::rest::handlers::request_audit_ctx;
use crate::db::repositories::admission::AdmissionRepository;
use crate::db::repositories::audit::{AuditLogRepository, UserContext as RepoUserContext};
use crate::db::repositories::bed::BedRepository;
use crate::db::repositories::encounter::EncounterRepository;
use crate::db::repositories::outbox::OutboxRepository;
use crate::error::client_text;
use crate::hl7v2::SegmentRead;
use crate::hl7v2::ack::{AckCode, Inbound, ack_to};
use crate::hl7v2::batch::{encode_batch_ack, parse_batch};
use crate::hl7v2::encoder::encode_message;
use crate::hl7v2::parser::parse_message;
use crate::hl7v2::person_match::{self, MessageId};
use crate::hl7v2::person_update;
use crate::hl7v2::pid_translation::{
    birth_date_of, event_time, extract_bed_location_from_pv1, parse_mfe_loc, parse_mfe_stf,
    parse_sch, pid_to_person_create, pv1_class_or_outpatient,
};
use crate::models::appointment::{Appointment, AppointmentStatus, CancellationReason};
use crate::models::billing::{Account, Charge};
use crate::models::encounter::{Encounter, EncounterClass, EncounterStatus};
use crate::models::facility::{Bed, BedStatus};
use crate::models::{Iso4217, Money};
use crate::upstream::{
    PersonClient, UserContext as UpstreamUserContext, WorkerClient, WorkerCreate,
};

mod adt;
mod adt_changes;
mod batches;
mod billing;
mod master;
mod scheduling;
mod unfinished_merge;
pub use adt::*;
pub use adt_changes::*;
pub use batches::*;
pub use billing::*;
pub use master::*;
pub use scheduling::*;

const TEXT_PLAIN: [(axum::http::HeaderName, &str); 1] = [(CONTENT_TYPE, "text/plain")];

/// Response shape every handler returns. The string is the v2 ACK
/// frame; the HTTP status code is 200 unless the wire-level parser
/// failed (in which case we still want to return the AR ACK so the
/// caller learns the diagnostics).
type Hl7Response = (
    StatusCode,
    [(axum::http::HeaderName, &'static str); 1],
    String,
);

fn ar(inbound: &Inbound, message: &str) -> Hl7Response {
    (
        StatusCode::OK,
        TEXT_PLAIN,
        ack_to(inbound, AckCode::Reject, Some(message)),
    )
}

fn ae(inbound: &Inbound, message: &str) -> Hl7Response {
    (
        StatusCode::OK,
        TEXT_PLAIN,
        ack_to(inbound, AckCode::AppError, Some(message)),
    )
}

fn aa(inbound: &Inbound, diag: Option<&str>) -> Hl7Response {
    (
        StatusCode::OK,
        TEXT_PLAIN,
        ack_to(inbound, AckCode::Accept, diag),
    )
}

/// The inbound MSH, so every ACK answers the message it acknowledges (NFR-31).
struct MshHeader {
    inbound: Inbound,
}

fn msh_header(msg: &crate::hl7v2::Message) -> MshHeader {
    MshHeader {
        inbound: Inbound::of(msg),
    }
}

fn upstream_ctx(uc: &RepoUserContext) -> UpstreamUserContext {
    UpstreamUserContext {
        user_id: uc.user_id.clone(),
        user_ip: uc.user_ip.clone(),
        user_agent: uc.user_agent.clone(),
    }
}

/// The bed PV1-3 names, matched on every part it gives (FR-263), or the AE to answer: no bed named, none that fits, or
/// more than one.
async fn bed_from_pv1(
    state: &AppState,
    inbound: &Inbound,
    pv1: Option<&crate::hl7v2::Segment>,
) -> std::result::Result<Bed, Hl7Response> {
    let Some(at) = pv1.and_then(extract_bed_location_from_pv1) else {
        return Err(ae(inbound, "PV1-3.3 (bed code) is required"));
    };
    match BedRepository::find_by_location(&state.db, &at).await {
        Ok(Some(bed)) => Ok(bed),
        Ok(None) => Err(ae(inbound, "bed in PV1-3.3 not found")),
        Err(e) => Err(ae(inbound, &client_text(&e))),
    }
}

fn need_person_client(state: &AppState) -> Option<&dyn PersonClient> {
    state.person_client.as_deref()
}

/// The upstream person a message's identifier means, found by number, issuer and date of birth (FR-257). The
/// upstream's search is full-text over name and identifier values, so it only supplies candidates.
async fn find_person(
    client: &dyn PersonClient,
    id: &MessageId,
    birth_date: Option<&str>,
    upstream_ctx: &UpstreamUserContext,
) -> Result<Option<uuid::Uuid>, crate::Error> {
    // With no OID the assigning authority becomes the system on a new record.
    if id.issuer_oid.is_none()
        && let Some(scheme) = id.issuer.as_deref().and_then(crate::identifiers::by_system)
    {
        (scheme.check)(&id.value)?;
    }
    // As one phrase: the search has a syntax of its own, in which a dash or a colon in a number means something.
    let phrase = format!("\"{}\"", id.value.replace(['"', '\\'], " "));
    let candidates = client.search(&phrase, CANDIDATES, upstream_ctx).await?;
    let found = person_match::find(id, birth_date, &candidates)?;
    if found.is_none() && u32::try_from(candidates.len()).is_ok_and(|n| n >= CANDIDATES) {
        // There may be more, and theirs among them: a new record could be their second (FND-170).
        return Err(crate::Error::conflict(
            "too many people are like PID-3 to say whether this one is known",
        ));
    }
    Ok(found)
}

/// How many people a search for an identifier asks for.
const CANDIDATES: u32 = 50;

/// Resolve a PID without creating a record. A merge replay may only use
/// a survivor that already exists.
async fn existing_person(
    client: &dyn PersonClient,
    pid: &crate::hl7v2::Segment,
    upstream_ctx: &UpstreamUserContext,
) -> Result<Option<uuid::Uuid>, crate::Error> {
    let id = MessageId::read(&pid.raw(3))
        .ok_or_else(|| crate::Error::validation("PID-3.1 (MRN) is required"))?;
    find_person(client, &id, birth_date_of(pid).as_deref(), upstream_ctx).await
}

/// The existing upstream person the PID means, or one created from it.
async fn dedup_or_create_person(
    client: &dyn PersonClient,
    pid: &crate::hl7v2::Segment,
    upstream_ctx: &UpstreamUserContext,
) -> Result<(uuid::Uuid, bool), crate::Error> {
    if let Some(found) = existing_person(client, pid, upstream_ctx).await? {
        return Ok((found, false));
    }
    let person = client
        .create(pid_to_person_create(pid), upstream_ctx)
        .await?;
    Ok((person.id, true))
}

// ─── /api/hl7/v2/parse ──────────────────────────────────────────────────

/// Passive parse: parse the wire, ACK AA with no side-effects. Useful
/// for client debugging.
#[utoipa::path(
    post,
    path = "/api/hl7/v2/parse",
    tag = "Hl7",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn parse(body: String) -> impl IntoResponse {
    match parse_message(&body) {
        Ok(msg) => {
            let h = msh_header(&msg);
            aa(&h.inbound, Some("parsed"))
        }
        Err(e) => ar(&Inbound::unknown(), &e.to_string()),
    }
}

// ─── /api/hl7/v2/patient (ADT^A28 add person) ──────────────────────────

// ─── /api/hl7/v2/admit (ADT^A01) ───────────────────────────────────────

// ─── /api/hl7/v2/transfer (ADT^A02) ────────────────────────────────────

// ─── /api/hl7/v2/discharge (ADT^A03) ───────────────────────────────────

// ─── Helpers shared across the ADT handlers ─────────────────────────────

/// Parse without side effects. A40 must resolve MRG-1 before creating a survivor.
fn person_request(
    state: &AppState,
    headers: &HeaderMap,
    body: &str,
) -> Result<PersonRequest, Hl7Response> {
    let msg = parse_message(body).map_err(|e| ar(&Inbound::unknown(), &e.to_string()))?;
    let h = msh_header(&msg);
    let pid = msg
        .segment("PID")
        .ok_or_else(|| ae(&h.inbound, "PID segment missing"))?
        .clone();
    let client = state.person_client.clone().ok_or_else(|| {
        ae(
            &h.inbound,
            "PERSON_SERVICE_URL unset; PAS cannot resolve PID",
        )
    })?;
    let audit = request_audit_ctx(headers);
    let up = upstream_ctx(&audit);
    Ok(PersonRequest {
        person_id: (),
        message: msg,
        inbound: h.inbound,
        pid,
        audit,
        upstream: up,
        client,
    })
}

/// Only a resolved request can supply a UUID to an appointment or admission.
type PersonRequest = PersonHeader<()>;
type ResolvedHeader = PersonHeader<uuid::Uuid>;

struct PersonHeader<T> {
    person_id: T,
    message: crate::hl7v2::Message,
    inbound: Inbound,
    pid: crate::hl7v2::Segment,
    audit: RepoUserContext,
    upstream: UpstreamUserContext,
    client: std::sync::Arc<dyn PersonClient>,
}

impl PersonRequest {
    fn resolved(self, person_id: uuid::Uuid) -> ResolvedHeader {
        PersonHeader {
            person_id,
            message: self.message,
            inbound: self.inbound,
            pid: self.pid,
            audit: self.audit,
            upstream: self.upstream,
            client: self.client,
        }
    }
}

/// For a message that may introduce a patient: the person its PID means, created when there is none.
async fn resolve_person_or_ack(
    state: &AppState,
    headers: &HeaderMap,
    body: &str,
) -> Result<ResolvedHeader, Hl7Response> {
    let r = person_request(state, headers, body)?;
    let (person_id, _) = dedup_or_create_person(r.client.as_ref(), &r.pid, &r.upstream)
        .await
        .map_err(|e| ae(&r.inbound, &client_text(&e)))?;
    Ok(r.resolved(person_id))
}

/// For a message about something the PAS already holds, such as a stay or a booking: the person its PID means, who must
/// exist. A mistyped number is refused and creates nobody (FR-288).
async fn known_person_or_ack(
    state: &AppState,
    headers: &HeaderMap,
    body: &str,
) -> Result<ResolvedHeader, Hl7Response> {
    let r = person_request(state, headers, body)?;
    let person_id = known_person(r.client.as_ref(), &r.pid, &r.upstream, &r.inbound).await?;
    Ok(r.resolved(person_id))
}

/// The person the PID means, or the AE to answer.
async fn known_person(
    client: &dyn PersonClient,
    pid: &crate::hl7v2::Segment,
    upstream_ctx: &UpstreamUserContext,
    inbound: &Inbound,
) -> Result<uuid::Uuid, Hl7Response> {
    match existing_person(client, pid, upstream_ctx).await {
        Ok(Some(id)) => Ok(id),
        Ok(None) => Err(ae(inbound, "patient in PID-3 not found")),
        Err(e) => Err(ae(inbound, &client_text(&e))),
    }
}

// ─── /api/hl7/v2/register (ADT^A04 register outpatient) ────────────────

// ─── /api/hl7/v2/pre-admit (ADT^A05) ───────────────────────────────────

// ─── /api/hl7/v2/cancel-pre-admit (ADT^A38) ────────────────────────────

// ─── /api/hl7/v2/change-to-inpatient (ADT^A06) ─────────────────────────

// ─── /api/hl7/v2/change-to-outpatient (ADT^A07) ────────────────────────

// ─── /api/hl7/v2/update (ADT^A08 update patient info) ──────────────────

// ─── /api/hl7/v2/cancel-admit (ADT^A11) ────────────────────────────────

// ─── /api/hl7/v2/cancel-transfer (ADT^A12) ─────────────────────────────

// ─── /api/hl7/v2/cancel-discharge (ADT^A13) ────────────────────────────

// ─── /api/hl7/v2/leave-start (ADT^A21) ─────────────────────────────────

// ─── /api/hl7/v2/leave-end (ADT^A22) ───────────────────────────────────

// ─── /api/hl7/v2/delete-patient (ADT^A23) ──────────────────────────────

// ─── /api/hl7/v2/merge (ADT^A40) ───────────────────────────────────────

// ─── /api/hl7/v2/dft (DFT^P03 financial transaction) ────────────────────

// ─── /api/hl7/v2/schedule-book (SIU^S12) ───────────────────────────────

// ─── /api/hl7/v2/schedule-reschedule (SIU^S13) ─────────────────────────

// ─── /api/hl7/v2/schedule-modify (SIU^S14) ─────────────────────────────

// ─── /api/hl7/v2/schedule-cancel (SIU^S15) ─────────────────────────────

// ─── /api/hl7/v2/mfn-staff (MFN^M02) ───────────────────────────────────

// ─── /api/hl7/v2/mfn-location (MFN^M05) ────────────────────────────────

// ─── /api/hl7/v2/batch (FHS/BHS envelope dispatcher) ───────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upstream::{
        MergeOutcome, Person, PersonCreate, PersonMatch, StubPersonClient, UpstreamAuditEntry,
        Worker, WorkerMatch,
    };
    use async_trait::async_trait;
    use axum::response::IntoResponse;
    use std::sync::Arc;
    use uuid::Uuid;

    /// person-service keeps its own audit log, so it is told who asked and from where.
    #[test]
    fn person_service_is_told_who_asked() {
        let to = upstream_ctx(&RepoUserContext {
            user_id: Some("nurse-7".into()),
            user_ip: Some("10.0.0.7".into()),
            user_agent: Some("ward-pc".into()),
        });
        assert_eq!(to.user_id.as_deref(), Some("nurse-7"));
        assert_eq!(to.user_ip.as_deref(), Some("10.0.0.7"));
        assert_eq!(to.user_agent.as_deref(), Some("ward-pc"));
    }

    async fn closed_state(with_person: bool) -> AppState {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let state = AppState::new(
            pool,
            Arc::new(crate::streaming::InMemoryEventPublisher::new()),
        );
        if with_person {
            state.with_person_client(Arc::new(StubPersonClient::new()))
        } else {
            state
        }
    }

    async fn ack_body(resp: impl IntoResponse) -> String {
        let r = resp.into_response();
        let bytes = axum::body::to_bytes(r.into_body(), 1024 * 1024)
            .await
            .expect("body");
        String::from_utf8(bytes.to_vec()).expect("utf8")
    }

    struct FailingPersonClient;

    #[async_trait]
    impl PersonClient for FailingPersonClient {
        async fn ping(&self) -> crate::Result<()> {
            Err(crate::Error::upstream("down"))
        }
        async fn create(&self, _: PersonCreate, _: &UpstreamUserContext) -> crate::Result<Person> {
            Err(crate::Error::upstream("create down"))
        }
        async fn get(&self, _: Uuid, _: &UpstreamUserContext) -> crate::Result<Person> {
            Err(crate::Error::upstream("get down"))
        }
        async fn update(
            &self,
            _: Uuid,
            _: PersonCreate,
            _: &UpstreamUserContext,
        ) -> crate::Result<Person> {
            Err(crate::Error::upstream("update down"))
        }
        async fn delete(&self, _: Uuid, _: &UpstreamUserContext) -> crate::Result<()> {
            Err(crate::Error::upstream("delete down"))
        }
        async fn search(
            &self,
            _: &str,
            _: u32,
            _: &UpstreamUserContext,
        ) -> crate::Result<Vec<Person>> {
            Err(crate::Error::upstream("search down"))
        }
        async fn match_persons(
            &self,
            _: PersonCreate,
            _: &UpstreamUserContext,
        ) -> crate::Result<Vec<PersonMatch>> {
            Err(crate::Error::upstream("match down"))
        }
        async fn check_duplicates(
            &self,
            _: PersonCreate,
            _: &UpstreamUserContext,
        ) -> crate::Result<Vec<PersonMatch>> {
            Err(crate::Error::upstream("dup down"))
        }
        async fn merge(
            &self,
            _: Uuid,
            _: Uuid,
            _: &UpstreamUserContext,
        ) -> crate::Result<MergeOutcome> {
            Err(crate::Error::upstream("merge down"))
        }
        async fn masked(&self, _: Uuid, _: &UpstreamUserContext) -> crate::Result<Person> {
            Err(crate::Error::upstream("masked down"))
        }
        async fn export(
            &self,
            _: Uuid,
            _: &UpstreamUserContext,
        ) -> crate::Result<serde_json::Value> {
            Err(crate::Error::upstream("export down"))
        }
        async fn audit(
            &self,
            _: Uuid,
            _: u32,
            _: &UpstreamUserContext,
        ) -> crate::Result<Vec<UpstreamAuditEntry>> {
            Err(crate::Error::upstream("audit down"))
        }
        async fn bulk_export(
            &self,
            _: &str,
            _: &UpstreamUserContext,
        ) -> crate::Result<(String, Vec<u8>)> {
            Err(crate::Error::upstream("bulk_export down"))
        }
        async fn bulk_import(
            &self,
            _: &str,
            _: Vec<u8>,
            _: &UpstreamUserContext,
        ) -> crate::Result<serde_json::Value> {
            Err(crate::Error::upstream("bulk_import down"))
        }
    }

    struct ConfigurableWorkerClient {
        fail_search: bool,
        fail_mutate: bool,
        existing: Option<Worker>,
    }

    #[async_trait]
    impl WorkerClient for ConfigurableWorkerClient {
        async fn ping(&self) -> crate::Result<()> {
            Ok(())
        }
        async fn create(&self, _: WorkerCreate, _: &UpstreamUserContext) -> crate::Result<Worker> {
            if self.fail_mutate {
                return Err(crate::Error::upstream("create down"));
            }
            Ok(Worker {
                id: Uuid::new_v4(),
                data: serde_json::Map::new(),
            })
        }
        async fn get(&self, _: Uuid, _: &UpstreamUserContext) -> crate::Result<Worker> {
            Err(crate::Error::upstream("unused"))
        }
        async fn update(
            &self,
            id: Uuid,
            _: WorkerCreate,
            _: &UpstreamUserContext,
        ) -> crate::Result<Worker> {
            if self.fail_mutate {
                return Err(crate::Error::upstream("update down"));
            }
            Ok(Worker {
                id,
                data: serde_json::Map::new(),
            })
        }
        async fn delete(&self, _: Uuid, _: &UpstreamUserContext) -> crate::Result<()> {
            if self.fail_mutate {
                return Err(crate::Error::upstream("delete down"));
            }
            Ok(())
        }
        async fn search(
            &self,
            _: &str,
            _: u32,
            _: &UpstreamUserContext,
        ) -> crate::Result<Vec<Worker>> {
            if self.fail_search {
                return Err(crate::Error::upstream("search down"));
            }
            Ok(self.existing.clone().into_iter().collect())
        }
        async fn match_workers(
            &self,
            _: WorkerCreate,
            _: &UpstreamUserContext,
        ) -> crate::Result<Vec<WorkerMatch>> {
            Ok(Vec::new())
        }
        async fn check_duplicates(
            &self,
            _: WorkerCreate,
            _: &UpstreamUserContext,
        ) -> crate::Result<Vec<WorkerMatch>> {
            Ok(Vec::new())
        }
        async fn merge(
            &self,
            _: Uuid,
            _: Uuid,
            _: &UpstreamUserContext,
        ) -> crate::Result<MergeOutcome> {
            Err(crate::Error::upstream("unused"))
        }
        async fn masked(&self, _: Uuid, _: &UpstreamUserContext) -> crate::Result<Worker> {
            Err(crate::Error::upstream("unused"))
        }
        async fn export(
            &self,
            _: Uuid,
            _: &UpstreamUserContext,
        ) -> crate::Result<serde_json::Value> {
            Err(crate::Error::upstream("unused"))
        }
        async fn audit(
            &self,
            _: Uuid,
            _: u32,
            _: &UpstreamUserContext,
        ) -> crate::Result<Vec<UpstreamAuditEntry>> {
            Ok(Vec::new())
        }
    }

    /// FR-272: worker-service cannot undo what it has taken, so the sender is told how many entries to leave out next
    /// time, before a reason that may fill the field.
    #[tokio::test]
    async fn a_staff_file_that_stops_part_way_says_how_far_it_got() {
        // It takes the first entry and then does not know the person: the second entry fails.
        let state =
            closed_state(false)
                .await
                .with_worker_client(Arc::new(ConfigurableWorkerClient {
                    fail_search: false,
                    fail_mutate: false,
                    existing: None,
                }));
        let file = "MSH|^~\\&|S|F|P|H|20260101120000||MFN^M02|M1|P|2.5\rMFI|PRA|||UPD|AL\r\
                    MFE|MAD||20260101|W1\rSTF|W1||Okafor^Ada||F|19800105|A\r\
                    MFE|MUP||20260101|W1\rSTF|W1||Okafor^Ada||F|19800105|A\r";
        let ack = ack_body(mfn_staff(State(state), HeaderMap::new(), file.into()).await).await;
        assert!(ack.contains("MSA|AE|"), "{ack}");
        assert!(
            ack.contains("1 of 2 entries applied, send only the rest"),
            "{ack}"
        );
    }

    #[tokio::test]
    async fn adt_and_adt_changes_return_ae_acks_on_db_and_upstream_errors() {
        let state = closed_state(true).await;
        let no_person = closed_state(false).await;
        let failing_person = closed_state(false)
            .await
            .with_person_client(Arc::new(FailingPersonClient));
        let headers = HeaderMap::new();

        let msg_pv1 = "MSH|^~\\&|S|F|P|H|20260101120000||ADT^A01|M1|P|2.5\rPID|1||MRN1||Doe^Jane\rPV1|1|I|W1^R1^B1";
        // Missing person client on transfer and discharge.
        assert!(
            ack_body(transfer(State(no_person.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(discharge(State(no_person), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );

        // Failing person client on add_person, admit, transfer, discharge.
        assert!(
            ack_body(
                add_person(
                    State(failing_person.clone()),
                    headers.clone(),
                    msg_pv1.into()
                )
                .await
            )
            .await
            .contains("MSA|AE|")
        );
        assert!(
            ack_body(
                admit(
                    State(failing_person.clone()),
                    headers.clone(),
                    msg_pv1.into()
                )
                .await
            )
            .await
            .contains("MSA|AE|")
        );
        assert!(
            ack_body(
                transfer(
                    State(failing_person.clone()),
                    headers.clone(),
                    msg_pv1.into()
                )
                .await
            )
            .await
            .contains("MSA|AE|")
        );
        assert!(
            ack_body(discharge(State(failing_person), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );

        // Closed DB error branches across admit, transfer, discharge, register, and every adt_changes handler.
        assert!(
            ack_body(admit(State(state.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(transfer(State(state.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(discharge(State(state.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(register(State(state.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(pre_admit(State(state.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(cancel_pre_admit(State(state.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(
                change_to_inpatient(State(state.clone()), headers.clone(), msg_pv1.into()).await
            )
            .await
            .contains("MSA|AE|")
        );
        assert!(
            ack_body(
                change_to_outpatient(State(state.clone()), headers.clone(), msg_pv1.into()).await
            )
            .await
            .contains("MSA|AE|")
        );
        assert!(
            ack_body(cancel_admit(State(state.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(cancel_transfer(State(state.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(cancel_discharge(State(state.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(leave_start(State(state.clone()), headers.clone(), msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(leave_end(State(state), headers, msg_pv1.into()).await)
                .await
                .contains("MSA|AE|")
        );
    }

    #[tokio::test]
    async fn master_and_scheduling_handlers_cover_validation_and_upstream_error_branches() {
        let state = closed_state(true).await;
        let headers = HeaderMap::new();

        // mfn_staff without worker_client.
        let staff_mad = "MSH|^~\\&|S|F|P|H|20260101120000||MFN^M02|S1|P|2.5\rMFI|PRA||UPD\rMFE|MAD|||STF1\rSTF|STF1||Jones^Gareth^Owen||M|19800101|A";
        assert!(
            ack_body(mfn_staff(State(state.clone()), headers.clone(), staff_mad.into()).await)
                .await
                .contains("MSA|AE|")
        );

        // mfn_staff with failing search, failing create, failing update, failing delete.
        let existing_worker = Worker {
            id: Uuid::new_v4(),
            data: serde_json::json!({"identifiers": [{"system": "urn:hl7v2:staff:id", "value": "STF1"}]})
                .as_object()
                .cloned()
                .unwrap(),
        };
        let s_search_fail = state
            .clone()
            .with_worker_client(Arc::new(ConfigurableWorkerClient {
                fail_search: true,
                fail_mutate: false,
                existing: None,
            }));
        assert!(
            ack_body(mfn_staff(State(s_search_fail), headers.clone(), staff_mad.into()).await)
                .await
                .contains("MSA|AE|")
        );

        let s_create_fail = state
            .clone()
            .with_worker_client(Arc::new(ConfigurableWorkerClient {
                fail_search: false,
                fail_mutate: true,
                existing: None,
            }));
        assert!(
            ack_body(mfn_staff(State(s_create_fail), headers.clone(), staff_mad.into()).await)
                .await
                .contains("MSA|AE|")
        );

        let s_mut_fail = state
            .clone()
            .with_worker_client(Arc::new(ConfigurableWorkerClient {
                fail_search: false,
                fail_mutate: true,
                existing: Some(existing_worker),
            }));
        let staff_mup = staff_mad.replace("MFE|MAD|", "MFE|MUP|");
        let staff_mdl = staff_mad.replace("MFE|MAD|", "MFE|MDL|");
        assert!(
            ack_body(mfn_staff(State(s_mut_fail.clone()), headers.clone(), staff_mup).await)
                .await
                .contains("MSA|AE|")
        );
        assert!(
            ack_body(mfn_staff(State(s_mut_fail), headers.clone(), staff_mdl).await)
                .await
                .contains("MSA|AE|")
        );

        // worker_has_identifier without identifiers + check_staff_items unsupported event code.
        let bare_worker = Worker {
            id: Uuid::new_v4(),
            data: serde_json::Map::new(),
        };
        assert!(!master::worker_has_identifier(&bare_worker, "STF1"));
        let full_item = crate::hl7v2::pid_translation::StaffItem {
            event_code: "BAD".into(),
            staff_id: "STF1".into(),
            family: "Jones".into(),
            given: "Gareth".into(),
            middle: Some("Owen".into()),
            gender: Some("male".into()),
            birth_date: Some("1980-01-01".into()),
            active: true,
        };
        let wc = master::staff_item_to_worker_create(&full_item);
        assert_eq!(wc.fields["gender"], "male");
        assert_eq!(wc.fields["birth_date"], "1980-01-01");
        let up = UpstreamUserContext {
            user_id: None,
            user_ip: None,
            user_agent: None,
        };
        let ok_wc = ConfigurableWorkerClient {
            fail_search: false,
            fail_mutate: false,
            existing: None,
        };
        assert!(
            master::check_staff_items(&ok_wc, std::slice::from_ref(&full_item), &up)
                .await
                .is_err()
        );

        // mfn_location validation: LOC without MFE and empty pairs.
        let loc_orphan =
            "MSH|^~\\&|S|F|P|H|20260101120000||MFN^M05|L1|P|2.5\rMFI|LOC||UPD\rLOC|W1^R1^B1";
        assert!(
            ack_body(mfn_location(State(state.clone()), headers.clone(), loc_orphan.into()).await)
                .await
                .contains("MSA|AE|")
        );
        let loc_empty = "MSH|^~\\&|S|F|P|H|20260101120000||MFN^M05|L2|P|2.5\rMFI|LOC||UPD";
        assert!(
            ack_body(mfn_location(State(state.clone()), headers.clone(), loc_empty.into()).await)
                .await
                .contains("MSA|AE|")
        );

        // scheduling: missing SCH-11, end overflow, missing SCH on modify, closed DB on reschedule/modify.
        let fid = Uuid::new_v4();
        let s13_no_start = format!(
            "MSH|^~\\&|S|F|P|H|20260101120000||SIU^S13|R1|P|2.5\rSCH||{fid}\rPID|1||MRN1||Doe^Jane"
        );
        assert!(
            ack_body(
                schedule_reschedule(State(state.clone()), headers.clone(), s13_no_start).await
            )
            .await
            .contains("MSA|AE|")
        );
        let s13_overflow = format!(
            "MSH|^~\\&|S|F|P|H|20260101120000||SIU^S13|R2|P|2.5\rSCH||{fid}|||||||999999999|MIN|^^^99991231235959\rPID|1||MRN1||Doe^Jane"
        );
        assert!(
            ack_body(
                schedule_reschedule(State(state.clone()), headers.clone(), s13_overflow).await
            )
            .await
            .contains("MSA|AE|")
        );
        let s13_db = format!(
            "MSH|^~\\&|S|F|P|H|20260101120000||SIU^S13|R3|P|2.5\rSCH||{fid}|||||||30|MIN|^^^20260601100000\rPID|1||MRN1||Doe^Jane"
        );
        assert!(
            ack_body(schedule_reschedule(State(state.clone()), headers.clone(), s13_db).await)
                .await
                .contains("MSA|AE|")
        );
        let s14_no_sch =
            "MSH|^~\\&|S|F|P|H|20260101120000||SIU^S14|R4|P|2.5\rPID|1||MRN1||Doe^Jane";
        assert!(
            ack_body(
                schedule_modify(State(state.clone()), headers.clone(), s14_no_sch.into()).await
            )
            .await
            .contains("MSA|AE|")
        );
        let s14_db = format!(
            "MSH|^~\\&|S|F|P|H|20260101120000||SIU^S14|R5|P|2.5\rSCH||{fid}\rPID|1||MRN1||Doe^Jane"
        );
        assert!(
            ack_body(schedule_modify(State(state), headers, s14_db).await)
                .await
                .contains("MSA|AE|")
        );
    }

    #[tokio::test]
    async fn empty_staff_item_and_no_msh_batch_and_merge_delete_errors_are_handled() {
        let bare_item = crate::hl7v2::pid_translation::StaffItem {
            event_code: "MAD".into(),
            staff_id: "STF2".into(),
            family: String::new(),
            given: String::new(),
            middle: None,
            gender: None,
            birth_date: None,
            active: false,
        };
        let wc = master::staff_item_to_worker_create(&bare_item);
        assert!(!wc.fields.contains_key("name"));
        assert!(!wc.fields.contains_key("gender"));
        assert!(!wc.fields.contains_key("birth_date"));

        let state = closed_state(true).await;
        let headers = HeaderMap::new();
        // Empty message (no MSH) in batch dispatch returns AR ACK.
        let empty_msg = crate::hl7v2::Message {
            separators: Default::default(),
            segments: vec![],
        };
        let batch_ack = batches::dispatch_inner_to_ack_body(&state, &headers, &empty_msg).await;
        assert!(batch_ack.contains("MSA|AR|"), "{batch_ack}");

        // A08 update and A23 delete with StubPersonClient succeed; A40 merge hits closed DB propagation error.
        let stub = Arc::new(StubPersonClient::new());
        let src_id = Uuid::new_v4();
        stub.insert(Person {
            id: src_id,
            data: serde_json::json!({"identifiers": [{"value": "SRC-MRN"}]})
                .as_object()
                .cloned()
                .unwrap(),
        });
        let merge_state = closed_state(false).await.with_person_client(stub);
        let a40 = "MSH|^~\\&|S|F|P|H|20260101120000||ADT^A40|MG1|P|2.5\rPID|1||TGT-MRN||Doe^Jane\rMRG|SRC-MRN";
        let merge_ack = ack_body(merge(State(merge_state), headers, a40.into()).await).await;
        assert!(merge_ack.contains("MSA|AE|"), "{merge_ack}");
    }
}
