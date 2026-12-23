//! RCA-DECL-1: each figure declared in `spec/figures.md` is still where its row says. No database is needed.

use std::path::Path;

#[test]
fn every_declared_figure_is_where_its_row_says() {
    let krate = Path::new(env!("CARGO_MANIFEST_DIR"));
    let doc = std::fs::read_to_string(krate.join("../spec/figures.md")).unwrap();
    let mut rows = 0;
    let mut wrong = Vec::new();
    for line in doc.lines().filter(|l| l.starts_with("| ")) {
        let cells: Vec<&str> = line.trim_matches('|').split(" | ").map(str::trim).collect();
        if cells.first() == Some(&"Figure") {
            continue;
        }
        assert_eq!(cells.len(), 7, "a declaration has seven cells: {line}");
        assert!(cells.iter().all(|c| !c.is_empty()), "an empty cell: {line}");
        rows += 1;
        // The last cell is a file and what to find in it, each in backticks.
        let code: Vec<&str> = cells[6].split('`').collect();
        let (file, symbol) = (code[1], code[3]);
        let text = std::fs::read_to_string(krate.join(file)).unwrap_or_default();
        if !text.contains(symbol) {
            wrong.push(format!("{}: no `{symbol}` in {file}", cells[0]));
        }
    }
    assert!(rows > 20, "only {rows} declarations were read");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
