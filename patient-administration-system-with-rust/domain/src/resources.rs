//! Beds and wards (WPAS-4): the ward overview's shape and how full a ward is. Reading and changing beds need the database and
//! live in the server's `resources` module, which re-exports this one.

use crate::models::facility::{Bed, BedStatus};
use uuid::Uuid;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct WardOccupancy {
    pub ward_id: Uuid,
    pub total_beds: usize,
    pub available: usize,
    pub occupied: usize,
    pub cleaning: usize,
    pub reserved: usize,
    pub out_of_service: usize,
}

/// One bed on the ward overview (WPAS-4, FR-218). Nothing clinical: who, where, since when.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct BedLine {
    pub bed_id: Uuid,
    pub bed: String,
    pub room: String,
    pub status: BedStatus,
    /// The person in the bed, if anyone is.
    #[schema(required = true)]
    pub person_id: Option<Uuid>,
    #[schema(required = true)]
    pub encounter_id: Option<Uuid>,
    #[schema(required = true)]
    pub admission_id: Option<Uuid>,
    /// When the person was put in this bed.
    #[schema(required = true)]
    pub in_bed_since: Option<jiff::Timestamp>,
    #[schema(required = true)]
    pub admitted_at: Option<jiff::Timestamp>,
    /// Whole days since admission, counted in the service's time zone.
    #[schema(required = true)]
    pub days_in_hospital: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct WardOverview {
    pub ward_id: Uuid,
    pub occupancy: WardOccupancy,
    pub beds: Vec<BedLine>,
}

/// How many of a ward's beds are in each state.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
)]
pub fn tally_occupancy(ward_id: Uuid, beds: &[Bed]) -> WardOccupancy {
    let mut occ = WardOccupancy {
        ward_id,
        total_beds: beds.len(),
        available: 0,
        occupied: 0,
        cleaning: 0,
        reserved: 0,
        out_of_service: 0,
    };
    for b in beds {
        match b.status {
            BedStatus::Available => occ.available += 1,
            BedStatus::Occupied => occ.occupied += 1,
            BedStatus::Cleaning => occ.cleaning += 1,
            BedStatus::Reserved => occ.reserved += 1,
            BedStatus::OutOfService => occ.out_of_service += 1,
        }
    }
    occ
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_bed(status: BedStatus) -> Bed {
        let mut b = Bed::new(Uuid::new_v4(), "B1".into(), "B1".into());
        b.status = status;
        b
    }

    #[test]
    fn test_tally_occupancy_mixed() {
        let ward_id = Uuid::new_v4();
        let beds = vec![
            make_bed(BedStatus::Available),
            make_bed(BedStatus::Available),
            make_bed(BedStatus::Occupied),
            make_bed(BedStatus::Cleaning),
            make_bed(BedStatus::OutOfService),
        ];
        let occ = tally_occupancy(ward_id, &beds);
        assert_eq!(occ.total_beds, 5);
        assert_eq!(occ.available, 2);
        assert_eq!(occ.occupied, 1);
        assert_eq!(occ.cleaning, 1);
        assert_eq!(occ.out_of_service, 1);
        assert_eq!(occ.reserved, 0);
    }

    #[test]
    fn a_reserved_bed_is_counted_and_an_empty_ward_has_none() {
        let occ = tally_occupancy(Uuid::nil(), &[make_bed(BedStatus::Reserved)]);
        assert_eq!((occ.total_beds, occ.reserved, occ.available), (1, 1, 0));
        assert_eq!(tally_occupancy(Uuid::nil(), &[]).total_beds, 0);
    }
}
