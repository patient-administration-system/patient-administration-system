//! The program itself, as a deployment runs it.

/// `check` prints the settings that would be used, asks nothing of a database, and shows no password.
#[test]
fn check_prints_the_settings_without_the_password() {
    let out =
        std::process::Command::new(env!("CARGO_BIN_EXE_patient-administration-system-frontend"))
            .arg("check")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("APP_ENV", "development")
            .env("DB_URL", "postgres://pas:not-to-be-shown@localhost:1/pas")
            .output()
            .expect("run the front-end");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("localhost:1"),
        "the database it would use: {text}"
    );
    assert!(!text.contains("not-to-be-shown"), "{text}");
}
