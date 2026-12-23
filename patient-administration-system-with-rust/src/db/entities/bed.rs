//! The row of the `beds` table.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::Result;
use crate::db::row::RowExt;
use crate::db::sql::{FromRow, Param, Row, Table};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub id: Uuid,
    pub room_id: Uuid,
    pub name: String,
    pub code: String,
    pub status: String,
    pub closure_pending: bool,
    pub created_at: jiff::Timestamp,
    pub updated_at: jiff::Timestamp,
}

impl FromRow for Model {
    fn from_row(row: &Row) -> Result<Self> {
        Ok(Self {
            id: row.col("id")?,
            room_id: row.col("room_id")?,
            name: row.col("name")?,
            code: row.col("code")?,
            status: row.col("status")?,
            closure_pending: row.col("closure_pending")?,
            created_at: row.col("created_at")?,
            updated_at: row.col("updated_at")?,
        })
    }
}

impl Table for Model {
    const NAME: &'static str = "beds";
    const COLUMNS: &'static [&'static str] = &[
        "id",
        "room_id",
        "name",
        "code",
        "status",
        "closure_pending",
        "created_at",
        "updated_at",
    ];

    fn id(&self) -> Uuid {
        self.id
    }

    fn values(&self) -> Vec<Param> {
        vec![
            self.id.into(),
            self.room_id.into(),
            self.name.clone().into(),
            self.code.clone().into(),
            self.status.clone().into(),
            self.closure_pending.into(),
            self.created_at.into(),
            self.updated_at.into(),
        ]
    }
}
