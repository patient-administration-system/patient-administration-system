//! NFR-52: container files, compose stacks, workflows, scripts, and dependency inventory comply with
//! `spec/containerization-with-podman/index.md` (no Docker/Google registries, digest pinning, FROM scratch,
//! numeric non-root UID:GID, loopback ports, no secrets/privileged/sockets). No database needed.

use std::path::Path;
use std::process::Command;

#[test]
fn container_policy_checker_passes_on_repository() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root");
    let out = Command::new("python3")
        .arg(root.join("scripts/check-containers.py"))
        .current_dir(root)
        .output()
        .expect("run scripts/check-containers.py");
    assert!(
        out.status.success(),
        "check-containers.py failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn container_dependencies_inventory_flags_upstream_mirrors_and_pins_digests() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root");
    let text = std::fs::read_to_string(root.join("podman/dependencies.json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let images = json["images"].as_array().expect("images array");
    assert!(images.len() >= 5, "expected at least 5 pinned images");
    let pg = images
        .iter()
        .find(|i| i["id"] == "postgres-19")
        .expect("postgres-19 entry");
    assert!(
        !pg["upstream_flags"].as_array().unwrap().is_empty(),
        "postgres-19 ECR mirror must flag its docker-library/postgres upstream dependency"
    );
    for img in images {
        let reference = img["reference"].as_str().unwrap();
        assert!(
            reference.contains("@sha256:") && reference.contains('/'),
            "image reference must be qualified and digest-pinned: {reference}"
        );
    }
    assert!(root.join("podman/postgres/Containerfile").exists());
    assert!(root.join("podman/base/build-base.sh").exists());
    assert!(root.join("podman/zot/compose.registry.yml").exists());
}
