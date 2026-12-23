//! Demo reference data (`pas-seed`, QUAL-36): the places a ward needs, and nothing about people.
//!
//! One facility, one ward, one room and three beds, found by their codes and created only if missing, so
//! running it twice changes nothing. People and staff are not seeded here because the PAS holds none: they
//! live in `person-service` and `worker-service`, and an admission refers to a person by the id that service
//! gave them. Create people there, then use their ids with the PAS.

use crate::db::sql::{Pool, Transact};
use uuid::Uuid;

use crate::Result;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::repositories::bed::BedRepository;
use crate::db::repositories::facility::{FacilityRepository, RoomRepository, WardRepository};
use crate::models::Address;
use crate::models::facility::{Bed, Facility, Room, Ward};

pub const FACILITY_CODE: &str = "DEMO";
pub const WARD_CODE: &str = "WARD-A";
pub const ROOM_CODE: &str = "ROOM-1";
pub const BED_CODES: [&str; 3] = ["BED-1", "BED-2", "BED-3"];

/// What the seed found or made.
#[derive(Debug, Clone)]
pub struct Seeded {
    pub facility_id: Uuid,
    pub ward_id: Uuid,
    pub room_id: Uuid,
    pub bed_ids: Vec<Uuid>,
    /// How many records this run created (0 when everything was already there).
    pub created: usize,
}

/// Create the demo facility, ward, room and beds that do not exist yet, in one transaction.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
)]
pub async fn run(db: &Pool) -> Result<Seeded> {
    db.in_txn::<_, Seeded>(|txn| {
        Box::pin(async move {
            let ctx = UserContext::system();
            let mut created = 0usize;

            let facility = match FacilityRepository::list(txn)
                .await?
                .into_iter()
                .find(|f| f.code == FACILITY_CODE)
            {
                Some(f) => f,
                None => {
                    let f = FacilityRepository::create(
                        txn,
                        &Facility::new(
                            "Demo Hospital".into(),
                            FACILITY_CODE.into(),
                            Address::default(),
                        ),
                    )
                    .await?;
                    AuditLogRepository::log(txn, "facility", f.id, "seed", None, None, &ctx)
                        .await?;
                    created += 1;
                    f
                }
            };
            let ward = match WardRepository::list_by_facility(txn, facility.id)
                .await?
                .into_iter()
                .find(|w| w.code == WARD_CODE)
            {
                Some(w) => w,
                None => {
                    let w = WardRepository::create(
                        txn,
                        &Ward::new(facility.id, "Ward A".into(), WARD_CODE.into(), 3),
                    )
                    .await?;
                    AuditLogRepository::log(txn, "ward", w.id, "seed", None, None, &ctx).await?;
                    created += 1;
                    w
                }
            };
            let room = match RoomRepository::list_by_ward(txn, ward.id)
                .await?
                .into_iter()
                .find(|r| r.code == ROOM_CODE)
            {
                Some(r) => r,
                None => {
                    let r = RoomRepository::create(
                        txn,
                        &Room::new(ward.id, "Room 1".into(), ROOM_CODE.into()),
                    )
                    .await?;
                    AuditLogRepository::log(txn, "room", r.id, "seed", None, None, &ctx).await?;
                    created += 1;
                    r
                }
            };
            let beds = BedRepository::list_by_ward(txn, ward.id).await?;
            let mut bed_ids = Vec::new();
            for (i, code) in BED_CODES.iter().enumerate() {
                let bed = match beds.iter().find(|b| b.code == *code).cloned() {
                    Some(b) => b,
                    None => {
                        #[expect(
                            clippy::arithmetic_side_effects,
                            reason = "RCA-EXC-2: `i` indexes the beds of one room in the seed list, a handful, so `i + 1` cannot overflow"
                        )]
                        let b = BedRepository::create(
                            txn,
                            &Bed::new(
                                room.id,
                                format!("Bed {}", i + 1),
                                (*code).into(),
                            ),
                        )
                        .await?;
                        AuditLogRepository::log(txn, "bed", b.id, "seed", None, None, &ctx).await?;
                        created += 1;
                        b
                    }
                };
                bed_ids.push(bed.id);
            }
            Ok(Seeded {
                facility_id: facility.id,
                ward_id: ward.id,
                room_id: room.id,
                bed_ids,
                created,
            })
        })
    })
    .await
}
