//! The `pas-load` program itself.

/// A command line that cannot be read is exit status 2, not 1: 1 says that the server was too slow.
#[test]
fn a_bad_command_line_ends_with_two_and_says_why() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_pas-load"))
        .args(["--workers", "many"])
        .output()
        .expect("run pas-load");
    assert_eq!(out.status.code(), Some(2));
    assert!(!out.stderr.is_empty());
}
