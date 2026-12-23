//! What the work queue shows and is asked for (TSC-1, TSC-7): an item, a filter, a saved view. Storing and listing need the
//! database and live in the server's `work_queue` module, which re-exports this one.

use super::{HIGH, LOW, WorkKind, WorkStatus, check_queue};
use crate::{Error, Result};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One work item, as the API sends it.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
pub struct WorkItem {
    pub id: Uuid,
    #[schema(value_type = String)]
    pub kind: WorkKind,
    /// The row of the source list this item stands for.
    pub source_id: Uuid,
    #[schema(required = true)]
    pub person_id: Option<Uuid>,
    /// `appointment`, `pathway`, `profile` or `alert`.
    #[schema(required = true)]
    pub subject_kind: Option<String>,
    #[schema(required = true)]
    pub subject_id: Option<Uuid>,
    pub queue: String,
    /// 1 is high, 3 is low.
    pub priority: i16,
    pub due_at: Timestamp,
    /// Due before now and not closed.
    pub overdue: bool,
    #[schema(value_type = String)]
    pub status: WorkStatus,
    #[schema(required = true)]
    pub owner: Option<String>,
    pub title: String,
    pub opened_at: Timestamp,
    #[schema(required = true)]
    pub claimed_at: Option<Timestamp>,
    #[schema(required = true)]
    pub closed_at: Option<Timestamp>,
}

/// What a list asks for.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub queue: Option<String>,
    /// Only items this person has.
    pub owner: Option<String>,
    /// Only items nobody has.
    pub unclaimed: bool,
    /// Only items due before now.
    pub overdue: bool,
    /// Only items of this priority (1 high to 3 low).
    pub priority: Option<i16>,
    /// Only items of this kind.
    pub kind: Option<WorkKind>,
}

/// A person's reminders: their items already past due, and those due by the end of the current working day.
#[derive(Debug, Clone, Default, PartialEq, Serialize, utoipa::ToSchema)]
pub struct Reminders {
    pub overdue: Vec<WorkItem>,
    pub due_today: Vec<WorkItem>,
    /// The end of the working day the reminders are counted to.
    pub due_by: Timestamp,
}

/// What one sync did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct SyncReport {
    pub opened: usize,
    pub reopened: usize,
    pub closed: usize,
    pub open_now: usize,
}

crate::string_enum! {
    /// What a work item is about, as `work_items.subject_kind` stores it (QUAL-28).
    pub enum SubjectKind {
        Appointment = "appointment",
        Pathway = "pathway",
        Profile = "profile",
        Alert = "alert",
        WaitlistEntry = "waitlist_entry",
    }
}

/// One saved view, as the API sends it.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
pub struct WorkView {
    pub id: Uuid,
    pub name: String,
    /// Who saved it; only they may share or delete it.
    pub created_by: String,
    #[schema(required = true)]
    pub queue: Option<String>,
    /// `me` (whoever looks), `none` (nobody has the item), or a person's name.
    #[schema(required = true)]
    pub owner: Option<String>,
    #[schema(required = true)]
    pub priority: Option<i16>,
    pub overdue: bool,
    #[schema(required = true, value_type = Option<String>)]
    pub kind: Option<WorkKind>,
    /// The role it is shared with, or none (only its maker sees it).
    #[schema(required = true)]
    pub shared_with_role: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A view to save.
#[derive(Debug, Clone, Default, Deserialize, utoipa::ToSchema)]
pub struct NewView {
    pub name: String,
    pub queue: Option<String>,
    /// `me`, `none`, or a person's name.
    pub owner: Option<String>,
    pub priority: Option<i16>,
    #[serde(default)]
    pub overdue: bool,
    #[schema(value_type = Option<String>)]
    pub kind: Option<WorkKind>,
}

impl WorkView {
    /// The filter this view stands for, as `viewer` sees it.
    pub fn filter_for(&self, viewer: &str) -> Filter {
        let mut f = Filter {
            queue: self.queue.clone(),
            overdue: self.overdue,
            priority: self.priority,
            kind: self.kind,
            ..Filter::default()
        };
        match self.owner.as_deref() {
            None => {}
            Some("none") => f.unclaimed = true,
            Some("me") => f.owner = Some(viewer.to_string()),
            Some(name) => f.owner = Some(name.to_string()),
        }
        f
    }

    /// What the audit log keeps of a view: its name and who it is shared with.
    pub fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({ "name": self.name, "shared_with_role": self.shared_with_role })
    }
}

impl NewView {
    /// The view's name and owner, trimmed. Refused without a name, or with a queue or priority there is none of.
    pub fn check(&self) -> Result<(String, Option<String>)> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            return Err(Error::validation("a view's name is 1 to 100 characters"));
        }
        if let Some(q) = &self.queue {
            check_queue(q)?;
        }
        if let Some(p) = self.priority
            && !(HIGH..=LOW).contains(&p)
        {
            return Err(Error::validation("priority is 1 (high) to 3 (low)"));
        }
        let owner = self.owner.as_deref().map(str::trim);
        let owner = owner.filter(|o| !o.is_empty()).map(str::to_string);
        Ok((name.to_string(), owner))
    }
}

/// The role a view is shared with, trimmed; a blank one is none.
pub fn check_role(role: Option<&str>) -> Result<Option<&str>> {
    let role = role.map(str::trim).filter(|r| !r.is_empty());
    if role.is_some_and(|r| r.chars().count() > 100) {
        return Err(Error::validation("a role is at most 100 characters"));
    }
    Ok(role)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_to_save_is_trimmed_and_checked_at_each_limit() {
        let new = |name: &str| NewView {
            name: name.into(),
            ..NewView::default()
        };
        let hundred = "山".repeat(100);
        assert_eq!(
            new(" My calls ").check().unwrap(),
            ("My calls".into(), None)
        );
        assert!(new(&hundred).check().is_ok());
        assert!(new(&"山".repeat(101)).check().is_err());
        assert!(new("  ").check().is_err());
        for (priority, taken) in [(0, false), (HIGH, true), (LOW, true), (4, false)] {
            let v = NewView {
                priority: Some(priority),
                ..new("a")
            };
            assert_eq!(v.check().is_ok(), taken, "{priority}");
        }
        let queued = |q: &str| NewView {
            queue: Some(q.into()),
            ..new("a")
        };
        assert!(queued("booking").check().is_ok());
        assert!(queued("nobody").check().is_err());
        let owned = |o: &str| NewView {
            owner: Some(o.into()),
            ..new("a")
        };
        assert_eq!(owned(" me ").check().unwrap().1, Some("me".into()));
        assert_eq!(owned("  ").check().unwrap().1, None);
        assert_eq!(check_role(Some(" clerk ")).unwrap(), Some("clerk"));
        assert_eq!(check_role(Some(" ")).unwrap(), None);
        assert!(check_role(Some(&hundred)).is_ok());
        assert!(check_role(Some(&"山".repeat(101))).is_err());
    }

    #[test]
    fn a_view_stands_for_its_filter_as_the_viewer_sees_it() {
        let view = |owner: Option<&str>| WorkView {
            id: Uuid::nil(),
            name: "Late calls".into(),
            created_by: "Bo".into(),
            queue: Some("booking".into()),
            owner: owner.map(str::to_string),
            priority: Some(HIGH),
            overdue: true,
            kind: Some(WorkKind::Call),
            shared_with_role: Some("clerk".into()),
            created_at: Timestamp::UNIX_EPOCH,
            updated_at: Timestamp::UNIX_EPOCH,
        };
        let f = view(None).filter_for("Ama");
        assert_eq!(f.queue.as_deref(), Some("booking"));
        assert_eq!((f.priority, f.kind), (Some(HIGH), Some(WorkKind::Call)));
        assert!(f.overdue && !f.unclaimed && f.owner.is_none());
        let f = view(Some("none")).filter_for("Ama");
        assert!(f.unclaimed && f.owner.is_none());
        for (owner, who) in [("me", "Ama"), ("Cy", "Cy")] {
            let f = view(Some(owner)).filter_for("Ama");
            assert_eq!(f.owner.as_deref(), Some(who));
            assert!(!f.unclaimed);
        }
        let kept = view(None).snapshot();
        assert_eq!(kept["name"], "Late calls");
        assert_eq!(kept["shared_with_role"], "clerk");
    }
}
