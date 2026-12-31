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
    // `up` is Prometheus's own series, and `job` on it is the scrape's name.
    let rules = fs::read_to_string(root().join("operations/alerts/pas.rules.yml"))
        .unwrap()
        .replace("up{job=\"pas\"}", "up");
    for bad in ["{job=", ",job=", "$labels.job"] {
        assert!(
            !rules.contains(bad),
            "a rule uses the server's old job label: {bad}"
        );
    }
}

/// The label keys inside the braces that follow each `pas_...` name in `text`, as `name{key="…", key="…"}`.
fn labels(text: &str) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for (i, _) in text.match_indices("pas_") {
        let tail = &text[i..];
        let end = tail
            .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
            .unwrap_or(tail.len());
        // `{{` and `}}` are how a Rust format string writes one brace; `{x}` between them is a value.
        let after = &tail[end..];
        let inside = if let Some(inside) = after.strip_prefix("{{") {
            inside.split("}}").next()
        } else {
            after.strip_prefix('{').and_then(|i| i.split('}').next())
        };
        let inside = inside.unwrap_or_default();
        for part in inside.split(',') {
            if let Some((key, _)) = part.split_once('=') {
                out.insert((tail[..end].to_string(), key.trim().to_string()));
            }
        }
    }
    out
}

/// FND-68: the operator documents name only metrics that the server writes, with the labels it writes on them. The
/// runbook told operators to alert on `{job="ladder"}`, a label the server does not write, so the alert could not fire.
#[test]
fn the_operator_documents_name_metrics_and_labels_the_server_writes() {
    let source =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/metrics.rs")).unwrap();
    let production = source
        .split("#[cfg(test)]")
        .next()
        .unwrap()
        .replace("\\\"", "\"");
    let (names, written) = (metric_names(&production), labels(&production));
    let task = ("pas_job_runs_total".to_string(), "task".to_string());
    assert!(written.contains(&task), "{written:?}");
    let mut checked = 0;
    for entry in fs::read_dir(root().join("operations")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "md") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        for used in labels(&text) {
            assert!(written.contains(&used), "{}: {used:?}", path.display());
            checked += 1;
        }
        // Only what is written as a metric: `pas_` also begins a database's and a volume's name.
        for name in metric_names(&text) {
            let metric = [
                "_total", "_seconds", "_open", "_row", "_letters", "_pending",
            ];
            if metric.iter().any(|end| name.ends_with(end)) {
                assert!(names.contains(&name), "{}: {name}", path.display());
            }
        }
    }
    assert!(checked >= 4, "only {checked} labels were read");
    // The text as it was is refused.
    let old = labels(r#"time() - pas_job_last_success_timestamp_seconds{job="ladder"}"#);
    assert!(old.iter().all(|l| !written.contains(l)) && !old.is_empty());
}
