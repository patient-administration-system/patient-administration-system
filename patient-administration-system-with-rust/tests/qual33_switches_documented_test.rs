//! QUAL-33, FND-64: every setting the server reads is documented for operators. No database needed.
//!
//! The settings are the string literals in `src/`, outside unit tests, that are written like one: capitals with an
//! underscore (`"PAS_…"`, `"PERSON_SERVICE_WEBHOOK_SECRET"`); the operator documents are
//! `operations/deployment.md` and `operations/runbook.md`. A new switch fails this test until it is
//! written down there.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Written like a setting, and not one: Cargo sets it while the server is built.
const NOT_SETTINGS: [&str; 1] = ["CARGO_PKG_VERSION"];

/// Every `"SOME_NAME"` literal: a quote, a capital, capitals, digits or underscores with at least one underscore, a
/// quote.
fn switches(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (i, _) in text.match_indices('"') {
        let rest = &text[i + 1..];
        let end = rest
            .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
            .unwrap_or(rest.len());
        let name = &rest[..end];
        if rest[end..].starts_with('"')
            && name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.contains('_')
            && !NOT_SETTINGS.contains(&name)
        {
            found.insert(name.to_string());
        }
    }
    found
}

#[test]
fn every_setting_the_server_reads_is_in_the_operations_documents() {
    let mut files = Vec::new();
    rust_files(&crate_dir().join("src"), &mut files);
    rust_files(&crate_dir().join("domain/src"), &mut files);
    rust_files(&crate_dir().join("hl7v2/src"), &mut files);
    let mut used = BTreeSet::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        // Unit tests below a file's first `#[cfg(test)]` may name made-up switches.
        let code = text.split("#[cfg(test)]").next().unwrap_or_default();
        used.extend(switches(code));
    }
    assert!(
        used.len() > 40,
        "found only {} switches: {used:?}",
        used.len()
    );

    let ops = crate_dir().join("../operations");
    let docs = ["deployment.md", "runbook.md"]
        .iter()
        .map(|d| std::fs::read_to_string(ops.join(d)).unwrap())
        .collect::<String>();
    // The names the identity services need, so that a change to the scanner cannot lose them unseen (FND-64).
    for name in ["PERSON_SERVICE_WEBHOOK_SECRET", "WORKER_SERVICE_TOKEN"] {
        assert!(used.contains(name), "{name} was not found in the code");
    }
    // In backticks, whole: `PAS_HOLD` is not documented by `PAS_HOLD_MINUTES`. `=` begins a value, and `<` the rest of
    // a name that the operator chooses.
    let missing: Vec<_> = used
        .iter()
        .filter(|s| {
            !docs.contains(&format!("`{s}`"))
                && !docs.contains(&format!("`{s}="))
                && !docs.contains(&format!("`{s}<"))
        })
        .collect();
    assert!(
        missing.is_empty(),
        "undocumented switches (add them to operations/deployment.md): {missing:?}"
    );
}

#[test]
fn the_scanner_takes_whole_quoted_names_only() {
    let found =
        switches(r#"env("PAS_A_1") "PAS_B" PAS_C "PAS_lower" "PAS_D.x" "OTHER_NAME" "GET" "_X""#);
    assert_eq!(
        found.into_iter().collect::<Vec<_>>(),
        ["OTHER_NAME", "PAS_A_1", "PAS_B"]
    );
}
