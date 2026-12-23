//! FND-120, NFR-26: a limit in characters counts characters. Counted in bytes, a name in Japanese or a reason in Hindi was
//! refused at a third of the length an English one may have.

use crate::common;

use patient_administration_system::contact::ProfileInput;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::referrals::NewReferral;
use patient_administration_system::standby::StandbyInput;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// A letter of one, two, three and four bytes.
const LETTERS: [char; 4] = ['a', 'é', 'अ', '𠮷'];

fn of(letter: char, n: usize) -> String {
    std::iter::repeat_n(letter, n).collect()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_script_may_be_as_long_as_english() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    for letter in LETTERS {
        for (over, taken) in [(0, true), (1, false)] {
            let what = format!("{letter} {over} over");
            for (service, reason) in [(200 + over, 1000), (200, 1000 + over)] {
                let new = NewReferral {
                    person_id: Uuid::new_v4(),
                    source: "gp".into(),
                    external_ref: None,
                    target_service: of(letter, service),
                    reason: Some(of(letter, reason)),
                    referring_worker_id: None,
                    received_at: None,
                };
                let made = s.referrals.create(new, &ctx).await;
                assert_eq!(made.is_ok(), taken, "referral, {what}: {:?}", made.err());
            }
            let person = Uuid::new_v4();
            let contact = ProfileInput {
                alternate_name: Some(of(letter, 120 + over)),
                alternate_relationship: Some(of(letter, 60)),
                ..ProfileInput::default()
            };
            let kept = s.contact.put(person, contact, &ctx).await;
            assert_eq!(kept.is_ok(), taken, "contact, {what}: {:?}", kept.err());
            let standby = StandbyInput {
                person_id: person,
                service_type: of(letter, 80 + over),
                short_notice_ok: true,
                language: None,
                needs_transport: false,
                phone_only: false,
            };
            let added = s.standby.add(standby, &ctx).await;
            assert_eq!(added.is_ok(), taken, "standby, {what}: {:?}", added.err());
        }
    }
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// A refusal that says "characters" beside a length in bytes. It reads text, so it sees only the usual way to write one.
#[test]
fn no_limit_in_characters_is_counted_in_bytes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("domain/src"), &mut files);
    assert!(files.len() > 100, "{} files read", files.len());
    let mut found = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let in_bytes = line.contains(".len() > ") || line.contains(".len() <= ");
            let said = lines.iter().skip(i).take(7);
            if in_bytes && said.into_iter().any(|l| l.contains("characters")) {
                found.push(format!("{}:{}: {}", file.display(), i + 1, line.trim()));
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}
