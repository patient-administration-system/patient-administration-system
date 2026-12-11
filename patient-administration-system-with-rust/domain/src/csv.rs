//! One CSV cell, written safely.
//!
//! Every CSV this service writes (activity reports, analytics, the mail house's print file) is opened in a
//! spreadsheet by somebody. A cell that starts with `=`, `+`, `-`, `@`, a tab or a carriage return can be run
//! as a formula there, so such a cell is prefixed with an apostrophe; then the usual quoting applies.

/// `v` as one CSV cell: defused if a spreadsheet could run it as a formula, quoted if it holds a comma, a
/// quote or a line break.
pub fn field(v: &str) -> String {
    let v = if v.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{v}")
    } else {
        v.to_string()
    };
    if v.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::field;

    #[test]
    fn test_a_cell_a_spreadsheet_could_run_is_defused_and_a_cell_with_a_separator_is_quoted() {
        for lead in ['=', '+', '-', '@', '\t'] {
            assert_eq!(field(&format!("{lead}1+1")), format!("'{lead}1+1"));
        }
        assert_eq!(field("\rx"), "\"'\rx\"");
        assert_eq!(
            field("=HYPERLINK(\"http://x\",\"y\")"),
            "\"'=HYPERLINK(\"\"http://x\"\",\"\"y\"\")\""
        );
        assert_eq!(field("a,b"), "\"a,b\"");
        assert_eq!(field("two\nlines"), "\"two\nlines\"");
        assert_eq!(field("plain"), "plain");
        assert_eq!(field(""), "");
    }
}
