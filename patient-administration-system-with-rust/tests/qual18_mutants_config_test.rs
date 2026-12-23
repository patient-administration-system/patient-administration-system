//! QUAL-18: each mutant that `.cargo/mutants.toml` leaves out is still at the line and column it names. When code moves, the
//! pattern stops matching, and the weekly job would fail on a mutant that changes nothing. No database is needed.

use std::path::{Path, PathBuf};

fn named(dir: &Path, name: &str, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "target") {
                named(&path, name, out);
            }
        } else if path.file_name().is_some_and(|n| n == name) {
            out.push(path);
        }
    }
}

/// Whether `text` has, at the line and column of `pattern`, the operator or the function body it says is replaced.
fn is_there(text: &str, line: usize, column: usize, what: &str) -> bool {
    let lines: Vec<&str> = text.lines().collect();
    let Some(at) = lines
        .get(line - 1)
        .map(|l| l.chars().skip(column - 1).collect::<String>())
    else {
        return false;
    };
    let word = what.split(' ').next().unwrap();
    if !word.contains("::") {
        return at.starts_with(&format!("{word} "));
    }
    // A whole function is replaced: its body starts on the line after its signature.
    let function = format!("fn {}(", word.rsplit("::").next().unwrap());
    !at.trim().is_empty() && line > 1 && lines[line - 2].contains(&function)
}

#[test]
fn every_excluded_mutant_is_where_its_pattern_says() {
    let krate = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config = std::fs::read_to_string(krate.join("../.cargo/mutants.toml")).unwrap();
    let patterns: Vec<&str> = config
        .lines()
        .map(str::trim)
        .filter_map(|l| l.strip_prefix('"')?.strip_suffix("\","))
        .collect();
    assert!(patterns.len() >= 3, "the exclusions were not read");
    for pattern in patterns {
        let (place, what) = pattern.split_once(": replace ").expect(pattern);
        let mut place = place.split(':');
        let file = place.next().unwrap();
        let mut number = || place.next().unwrap().parse::<usize>().unwrap();
        let (line, column) = (number(), number());
        let mut files = Vec::new();
        named(krate, file, &mut files);
        assert!(
            files
                .iter()
                .any(|f| { is_there(&std::fs::read_to_string(f).unwrap(), line, column, what) }),
            "{pattern}: not there any more; correct the line in .cargo/mutants.toml"
        );
    }
}
