//! One communication profile of two, when two records of one patient are merged (FND-78). It keeps the needs of both. Where
//! the two say different things the surviving record's word stands, except that letters only, from either, holds.

use serde_json::{Map, Value};

/// A stored profile, by column.
pub type Row = Map<String, Value>;

/// Columns that say one thing together. The first ones say whether it is said at all.
struct Group {
    name: &'static str,
    said_by: &'static [&'static str],
    with: &'static [&'static str],
}

const GROUPS: [Group; 5] = [
    Group {
        name: "mobile",
        said_by: &["mobile_e164"],
        with: &["mobile_verified_at", "mobile_verification_method"],
    },
    Group {
        name: "alternate_contact",
        said_by: &["alternate_name", "alternate_phone_e164", "alternate_email"],
        with: &[
            "alternate_relationship",
            "alternate_is_carer",
            "alternate_is_emergency",
        ],
    },
    Group {
        name: "preferred_channel",
        said_by: &["preferred_channel"],
        with: &[],
    },
    Group {
        name: "preferred_language",
        said_by: &["preferred_language"],
        with: &[],
    },
    Group {
        name: "interpreter",
        said_by: &["interpreter_kind", "interpreter_language"],
        with: &[],
    },
];

fn at<'a>(row: &'a Row, column: &str) -> &'a Value {
    row.get(column).unwrap_or(&Value::Null)
}

fn texts(row: &Row, column: &str) -> Vec<String> {
    at(row, column)
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}

/// The one profile of two, and what the two said differently.
pub fn merged(kept: &Row, retired: &Row) -> (Row, Vec<String>) {
    let mut out = kept.clone();
    let mut differ = Vec::new();
    for g in &GROUPS {
        let said = |row: &Row| g.said_by.iter().any(|c| !at(row, c).is_null());
        if !said(retired) {
            continue;
        }
        let same = g.said_by.iter().all(|c| at(kept, c) == at(retired, c));
        let take = if !said(kept) {
            true
        } else if same {
            // The same number, checked with the patient only on the other record.
            g.name == "mobile" && at(kept, "mobile_verified_at").is_null()
        } else {
            differ.push(g.name.to_string());
            g.name == "preferred_channel" && at(retired, "preferred_channel") == "print"
        };
        if take {
            for c in g.said_by.iter().chain(g.with) {
                out.insert((*c).to_string(), at(retired, c).clone());
            }
        }
    }
    let mut needs = texts(kept, "accessibility_needs");
    let mut others = texts(retired, "accessibility_needs");
    needs.sort();
    others.sort();
    if needs != others {
        differ.push("accessibility_needs".to_string());
        needs.extend(others);
        needs.sort();
        needs.dedup();
        out.insert("accessibility_needs".to_string(), needs.into());
    }
    (out, differ)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(v: Value) -> Row {
        let Value::Object(mut row) = v else { panic!() };
        row.entry("accessibility_needs").or_insert(json!([]));
        row
    }

    #[test]
    fn what_only_one_record_says_is_kept_and_is_no_difference() {
        let kept = row(json!({ "preferred_channel": "sms" }));
        let retired = row(json!({
            "preferred_language": "cy", "interpreter_kind": "bsl",
            "mobile_e164": "+447700900001", "mobile_verified_at": "2026-01-01T00:00:00Z",
        }));
        let (out, differ) = merged(&kept, &retired);
        assert_eq!(out["preferred_channel"], "sms");
        assert_eq!(out["preferred_language"], "cy");
        assert_eq!(out["interpreter_kind"], "bsl");
        assert_eq!(out["mobile_verified_at"], "2026-01-01T00:00:00Z");
        assert!(differ.is_empty(), "{differ:?}");
        let (out, differ) = merged(&retired, &kept);
        assert_eq!(out["preferred_channel"], "sms");
        assert!(differ.is_empty(), "{differ:?}");
    }

    #[test]
    fn needs_are_added_up_and_a_difference_is_told() {
        let kept = row(json!({ "accessibility_needs": ["large_print"] }));
        let retired = row(json!({ "accessibility_needs": ["letter_only", "large_print"] }));
        let (out, differ) = merged(&kept, &retired);
        assert_eq!(
            out["accessibility_needs"],
            json!(["large_print", "letter_only"])
        );
        assert_eq!(differ, ["accessibility_needs"]);
        assert!(merged(&kept, &kept).1.is_empty());
    }

    #[test]
    fn the_surviving_record_wins_except_that_paper_does() {
        let kept = row(json!({
            "preferred_channel": "sms", "mobile_e164": "+447700900001", "alternate_name": "Ann",
            "alternate_relationship": "sister",
        }));
        let retired = row(json!({
            "preferred_channel": "print", "mobile_e164": "+447700900002",
            "mobile_verified_at": "2026-01-01T00:00:00Z", "alternate_name": "Bob",
        }));
        let (out, differ) = merged(&kept, &retired);
        assert_eq!(out["preferred_channel"], "print");
        assert_eq!(out["mobile_e164"], "+447700900001");
        assert_eq!(out.get("mobile_verified_at"), None, "of the other number");
        assert_eq!(out["alternate_name"], "Ann");
        assert_eq!(out["alternate_relationship"], "sister");
        assert_eq!(differ, ["mobile", "alternate_contact", "preferred_channel"]);
        assert_eq!(merged(&retired, &kept).0["preferred_channel"], "print");
    }

    #[test]
    fn the_same_number_keeps_the_check_made_on_either_record() {
        let checked = row(json!({
            "mobile_e164": "+447700900001", "mobile_verified_at": "2026-01-01T00:00:00Z",
            "mobile_verification_method": "staff",
        }));
        let plain = row(json!({ "mobile_e164": "+447700900001" }));
        for (a, b) in [(&checked, &plain), (&plain, &checked)] {
            let (out, differ) = merged(a, b);
            assert_eq!(out["mobile_verification_method"], "staff");
            assert!(differ.is_empty());
        }
    }
}
