//! The example alert rules (`operations/alerts/pas.rules.yml`) stay true to the server: a rule cannot name a
//! metric that is not emitted, and every metric family the server emits is either alerted on or listed here
//! as deliberately not. No database needed.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Emitted, and on purpose not the subject of a rule of its own.
const NOT_ALERTED_ALONE: [&str; 1] = [
    // A count of which key exchange each MLLP TLS peer used: a measure of adoption, not a fault.
    "pas_hl7_tls_handshakes_total",
];

fn root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

/// Every `pas_...` metric name in `text`.
fn metric_names(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some(i) = rest.find("pas_") {
        let tail = &rest[i..];
        let end = tail
            .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
            .unwrap_or(tail.len());
        out.insert(tail[..end].to_string());
        rest = &tail[end..];
    }
    out
}

#[test]
fn the_example_alert_rules_name_only_metrics_the_server_emits_and_miss_none() {
    let rules = fs::read_to_string(root().join("operations/alerts/pas.rules.yml")).unwrap();
    // Comments are prose, not rules.
    let body: String = rules
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let source =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/metrics.rs")).unwrap();
    // Only what the server writes, not what its tests mention.
    let production = source.split("#[cfg(test)]").next().unwrap();
    let emitted = metric_names(production);
    assert!(
        emitted.len() >= 10,
        "could not read the metric names: {emitted:?}"
    );
    let used = metric_names(&body);

    let unknown: Vec<_> = used.difference(&emitted).collect();
    assert!(
        unknown.is_empty(),
        "rules name metrics the server does not emit: {unknown:?}"
    );
    let allowed: BTreeSet<String> = NOT_ALERTED_ALONE.iter().map(|s| (*s).to_string()).collect();
    let missed: Vec<_> = emitted
        .difference(&used)
        .filter(|m| !allowed.contains(*m))
        .collect();
    assert!(
        missed.is_empty(),
        "emitted metrics with no rule (add one, or list it in NOT_ALERTED_ALONE with a reason): {missed:?}"
    );

    let count = |needle: &str| {
        body.lines()
            .filter(|l| l.trim_start().starts_with(needle))
            .count()
    };
    let alerts = count("- alert:");
    assert!(alerts >= 8, "{alerts} alerts");
    for part in ["expr:", "severity:", "summary:", "description:", "runbook:"] {
        assert_eq!(count(part), alerts, "every alert needs {part}");
    }
    // Each runbook pointer is a file that exists.
    for line in body
        .lines()
        .filter(|l| l.trim_start().starts_with("runbook:"))
    {
        let target = line.split('"').nth(1).unwrap_or_default();
        let file = target.split('#').next().unwrap_or_default();
        assert!(
            root().join(file).is_file(),
            "runbook pointer to a missing file: {target}"
        );
    }
}

/// Prometheus sets `job` and `instance` on every series it scrapes; a server label of the same name is renamed
/// to `exported_job` or `exported_instance` (unless the scrape sets `honor_labels`), and a rule that selects
/// on it silently never matches. The background jobs were labelled `job` until 2026-12-11.
#[test]
fn the_server_writes_no_label_that_prometheus_sets_itself() {
    let source =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/metrics.rs")).unwrap();
    let production = source.split("#[cfg(test)]").next().unwrap();
    for label in ["job", "instance"] {
        for opener in ["{", ","] {
            let written = format!("{opener}{label}=");
            assert!(
                !production.contains(&written),
                "src/metrics.rs writes a label named {label:?}, which Prometheus renames on scrape"
            );
        }
    }
    let rules = fs::read_to_string(root().join("operations/alerts/pas.rules.yml")).unwrap();
    for bad in ["{job=", ",job=", "$labels.job"] {
        assert!(
            !rules.contains(bad),
            "a rule uses the server's old job label: {bad}"
        );
    }
}
