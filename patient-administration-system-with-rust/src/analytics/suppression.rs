//! Which cells of a table of counts are withheld, so that no published total gives a small one away (SEC-12).
//!
//! A cell under `k` is withheld. That is not enough: a reader who knows a total subtracts the cells they can see.
//! So the rule plays that reader. It takes every total they could have, works out each hidden cell that a
//! subtraction gives, and hides the smallest visible cell of any line where a small cell, or a group of hidden
//! cells that together are under `k`, could be read off. It repeats until nothing more can be learned that way.
//!
//! **Not covered.** Only subtraction along one line at a time is tried, not every combination of equations, and a
//! table with no visible cell left in those lines cannot be helped. A question over a different window is another table
//! (`governance/analytics-differencing.md`).

use super::Cell;
use patient_administration_system_domain::arith::checked_sum;
use std::collections::BTreeMap;

type Rows = Vec<(Vec<(String, String)>, i64)>;

/// Withhold the cells under `k`, and others as needed, when only the grand total is published beside them.
pub fn suppress(rows: Rows, k: i64) -> Vec<Cell> {
    let all = vec![(0..rows.len()).collect()];
    withhold(rows, all, k)
}

/// The same for a table the reader can ask for again with fewer dimensions: the totals of every row, column and
/// higher margin are then known too, and protected.
pub fn suppress_with_margins(rows: Rows, k: i64) -> Vec<Cell> {
    let lines = margins(&rows);
    withhold(rows, lines, k)
}

/// The grand total, or `None` when it is itself a group under `k`: beside withheld cells it would say how many
/// they hold, and beside a single one it would be that cell. Nobody at all (0) is no one's information.
pub fn shown_total(total: i64, k: i64) -> Option<i64> {
    (total == 0 || total >= k).then_some(total)
}

fn withhold(rows: Rows, lines: Vec<Vec<usize>>, k: i64) -> Vec<Cell> {
    let counts: Vec<i64> = rows.iter().map(|(_, n)| *n).collect();
    rows.into_iter()
        .zip(hidden_cells(&counts, lines, k))
        .map(|((dims, n), hide)| Cell {
            dims,
            count: (!hide).then_some(n),
            suppressed: hide,
        })
        .collect()
}

/// The cells added up by each total: one line for every value of every choice of fewer dimensions, the grand total
/// (no dimension) included.
fn margins(rows: &Rows) -> Vec<Vec<usize>> {
    let width = rows.first().map_or(0, |(dims, _)| dims.len());
    let mut kept: Vec<Vec<usize>> = vec![Vec::new()];
    for d in 0..width {
        let with_d: Vec<Vec<usize>> = kept
            .iter()
            .map(|s| s.iter().copied().chain([d]).collect())
            .collect();
        kept.extend(with_d);
    }
    kept.retain(|s| s.len() < width);
    let mut lines = Vec::new();
    for keep in kept {
        let mut by_value: BTreeMap<Vec<&str>, Vec<usize>> = BTreeMap::new();
        for (i, (dims, _)) in rows.iter().enumerate() {
            let key = keep
                .iter()
                .filter_map(|d| dims.get(*d).map(|(_, v)| v.as_str()))
                .collect();
            by_value.entry(key).or_default().push(i);
        }
        lines.extend(by_value.into_values());
    }
    lines
}

fn hidden_cells(counts: &[i64], mut lines: Vec<Vec<usize>>, k: i64) -> Vec<bool> {
    let count = |i: &usize| counts.get(*i).copied().unwrap_or(0);
    let is = |set: &[bool], i: &usize| set.get(*i).copied().unwrap_or(false);
    // A total that does not fit is not under k.
    let sum_of = |cells: &mut dyn Iterator<Item = i64>| checked_sum(cells).unwrap_or(i64::MAX);
    // A total under k is withheld wherever it would be shown, so it teaches the reader nothing.
    lines.retain(|line| sum_of(&mut line.iter().map(count)) >= k);

    let mut hidden: Vec<bool> = counts.iter().map(|n| *n < k).collect();
    // Each round hides a cell or is the last, so there are never more rounds than cells, and one to see it is done.
    for _ in 0..=counts.len() {
        // What the reader can work out: a line with one unknown cell gives it, which may settle another line.
        let mut unknown = hidden.clone();
        let mut leaks: Vec<&Vec<usize>> = Vec::new();
        let mut taught: Vec<&Vec<usize>> = Vec::new();
        for _ in 0..=counts.len() {
            let mut learned = false;
            for line in &lines {
                let mut left = line.iter().filter(|i| is(&unknown, i));
                if let (Some(i), None) = (left.next(), left.next()) {
                    if count(i) < k {
                        leaks.push(line);
                    }
                    if let Some(u) = unknown.get_mut(*i) {
                        *u = false;
                    }
                    taught.push(line);
                    learned = true;
                }
            }
            if !learned {
                break;
            }
        }
        // Several unknown cells that together are a small group: their sum is the total minus the rest.
        for line in &lines {
            let together = sum_of(&mut line.iter().filter(|i| is(&unknown, i)).map(count));
            if (1..k).contains(&together) {
                leaks.push(line);
            }
        }
        if leaks.is_empty() {
            return hidden;
        }
        let mut hid_one = false;
        for line in leaks {
            hid_one |= hide_smallest(&mut hidden, counts, &mut line.iter());
        }
        // Nothing left to hide in the line itself: hide in a line that settled one of its other cells.
        if !hid_one && !hide_smallest(&mut hidden, counts, &mut taught.into_iter().flatten()) {
            return hidden;
        }
    }
    // Not reached; were it, everything is withheld.
    vec![true; counts.len()]
}

/// Hide the smallest cell still visible among `line`; false when there is none.
fn hide_smallest(
    hidden: &mut [bool],
    counts: &[i64],
    line: &mut dyn Iterator<Item = &usize>,
) -> bool {
    let smallest = line
        .filter(|i| hidden.get(**i) == Some(&false))
        .min_by_key(|i| counts.get(**i).copied())
        .copied();
    match smallest.and_then(|i| hidden.get_mut(i)) {
        Some(h) => {
            *h = true;
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_way(counts: &[i64]) -> Rows {
        counts
            .iter()
            .enumerate()
            .map(|(i, n)| (vec![("d".to_string(), format!("v{i}"))], *n))
            .collect()
    }

    /// A table as rows of columns; a 0 is a combination with nobody in it, which a query does not list.
    fn two_way(table: &[&[i64]]) -> Rows {
        let mut rows = Vec::new();
        for (r, row) in table.iter().enumerate() {
            for (c, n) in row.iter().enumerate().filter(|(_, n)| **n > 0) {
                let dims = vec![
                    ("row".to_string(), format!("r{r}")),
                    ("col".to_string(), format!("c{c}")),
                ];
                rows.push((dims, *n));
            }
        }
        rows
    }

    fn shown(cells: &[Cell]) -> Vec<Option<i64>> {
        cells.iter().map(|c| c.count).collect()
    }

    #[test]
    fn a_small_cell_is_withheld_and_nothing_is_when_none_is_small() {
        assert_eq!(
            shown(&suppress(one_way(&[50, 9, 40, 8, 10]), 10)),
            [Some(50), None, Some(40), None, Some(10)],
            "10 is not under 10, and 9 + 8 is a group of 17"
        );
        assert_eq!(
            shown(&suppress(one_way(&[50, 12]), 10)),
            [Some(50), Some(12)]
        );
        assert!(suppress(Vec::new(), 10).is_empty());
    }

    #[test]
    fn one_hidden_cell_takes_the_smallest_visible_one_with_it() {
        assert_eq!(
            shown(&suppress(one_way(&[50, 3, 40, 12]), 10)),
            [Some(50), None, Some(40), None]
        );
    }

    /// No cell is listed for nobody, so two hidden cells that add up to 2 are 1 and 1.
    #[test]
    fn hidden_cells_that_together_are_a_small_group_take_another_with_them() {
        assert_eq!(
            shown(&suppress(one_way(&[50, 1, 40, 1]), 10)),
            [Some(50), None, None, None]
        );
        assert_eq!(
            shown(&suppress(one_way(&[50, 5, 40, 5]), 10)),
            [Some(50), None, Some(40), None],
            "a group of exactly k may be known"
        );
    }

    #[test]
    fn a_total_that_is_a_small_group_is_withheld() {
        assert_eq!(
            shown_total(3, 10),
            None,
            "one cell of 3 would be read off it"
        );
        assert_eq!(shown_total(9, 10), None);
        assert_eq!(shown_total(10, 10), Some(10));
        assert_eq!(shown_total(0, 10), Some(0));
        // And with such a total withheld, there is nothing to hide beside the cells themselves.
        assert_eq!(shown(&suppress(one_way(&[3]), 10)), [None]);
    }

    /// What the reader can work out from the visible cells and the margins of at least k, one subtraction at a
    /// time, written apart from the rule: the lines are the rows, the columns and the whole.
    fn reader_learns_a_small_cell(table: &[&[i64]], k: i64) -> bool {
        let cells = suppress_with_margins(two_way(table), k);
        let rows = two_way(table);
        let mut known: Vec<bool> = cells.iter().map(|c| !c.suppressed).collect();
        let line = |d: usize, v: &str| -> Vec<usize> {
            (0..rows.len()).filter(|i| rows[*i].0[d].1 == v).collect()
        };
        let mut lines: Vec<Vec<usize>> = vec![(0..rows.len()).collect()];
        for (dims, _) in &rows {
            lines.push(line(0, &dims[0].1));
            lines.push(line(1, &dims[1].1));
        }
        lines.retain(|l| l.iter().map(|i| rows[*i].1).fold(0, |a, b| a + b) >= k);
        for _ in 0..rows.len() {
            for l in &lines {
                let left: Vec<usize> = l.iter().copied().filter(|i| !known[*i]).collect();
                if let [only] = left[..] {
                    known[only] = true;
                }
            }
        }
        (0..rows.len()).any(|i| known[i] && rows[i].1 < k)
    }

    /// The same question asked by one dimension gives the row and column totals.
    #[test]
    fn a_row_or_column_total_does_not_give_a_hidden_cell_away() {
        let table: &[&[i64]] = &[&[3, 50, 60], &[40, 30, 70], &[45, 55, 80]];
        // With the grand total alone in mind, the pair (3, 30) is hidden, and the first row gives the 3.
        let total_only = suppress(two_way(table), 10);
        assert_eq!(total_only[0].count, None);
        assert_eq!(total_only[4].count, None, "30 goes with it");
        assert_eq!(
            total_only[1].count.zip(total_only[2].count),
            Some((50, 60)),
            "so 113 - 50 - 60 = 3"
        );
        assert!(!reader_learns_a_small_cell(table, 10));
        // It hides no more than a rectangle needs.
        let cells = suppress_with_margins(two_way(table), 10);
        assert_eq!(cells.iter().filter(|c| c.suppressed).count(), 4);
    }

    #[test]
    fn hostile_tables_give_no_small_cell_to_a_reader_with_every_margin() {
        let tables: [&[&[i64]]; 6] = [
            &[&[1, 20], &[20, 20]],
            &[&[1, 1, 30], &[30, 30, 30], &[30, 30, 30]],
            &[&[3, 50, 0], &[12, 0, 40], &[30, 25, 60]],
            &[&[9, 11, 12], &[13, 9, 14], &[15, 16, 9]],
            &[&[2, 100, 100, 100], &[100, 100, 100, 100]],
            &[&[5, 0, 25], &[0, 5, 25], &[25, 25, 5]],
        ];
        for table in tables {
            assert!(!reader_learns_a_small_cell(table, 10), "{table:?}");
        }
    }

    /// A cell of exactly k may be known, so learning it is no reason to hide another (FND-70): the last 50 stays.
    #[test]
    fn learning_a_cell_of_exactly_k_hides_nothing_more() {
        let table: &[&[i64]] = &[&[50, 10, 50], &[50, 1, 20]];
        assert_eq!(
            shown(&suppress_with_margins(two_way(table), 10)),
            [None, None, Some(50), None, None, None]
        );
        assert!(!reader_learns_a_small_cell(table, 10));
    }

    /// Many small tables from a fixed sequence. The one excuse is a table with nothing left to hide.
    #[test]
    fn no_generated_table_gives_a_small_cell_while_any_cell_is_still_shown() {
        let mut x: u32 = 1;
        let mut next = |limit: u32| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345) % (1 << 31);
            i64::from((x >> 8) % limit)
        };
        let mut protected = 0;
        for _ in 0..3_000 {
            let table: Vec<Vec<i64>> = (0..4).map(|_| (0..4).map(|_| next(30)).collect()).collect();
            let rows: Vec<&[i64]> = table.iter().map(Vec::as_slice).collect();
            let cells = suppress_with_margins(two_way(&rows), 10);
            if cells.iter().all(|c| c.suppressed) {
                continue;
            }
            assert!(!reader_learns_a_small_cell(&rows, 10), "{table:?}");
            protected += 1;
        }
        assert!(protected > 500, "most tables keep something: {protected}");
    }

    #[test]
    fn three_dimensions_have_every_smaller_choice_as_a_margin() {
        let rows: Rows = [("a", "x", "1"), ("a", "y", "1"), ("b", "x", "2")]
            .iter()
            .map(|(p, q, r)| {
                let d = |n: &str, v: &str| (n.to_string(), v.to_string());
                (vec![d("p", p), d("q", q), d("r", r)], 20)
            })
            .collect();
        let mut lines = margins(&rows);
        lines.sort();
        lines.dedup();
        // The whole; a (and 1, and a with 1); x; and the single cells that two dimensions already pick out.
        assert_eq!(
            lines,
            [
                vec![0],
                vec![0, 1],
                vec![0, 1, 2],
                vec![0, 2],
                vec![1],
                vec![2]
            ]
        );
    }
}
