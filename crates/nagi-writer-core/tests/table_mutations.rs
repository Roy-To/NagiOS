use nagi_writer_core::{Error, Table};

fn grid(height: usize, width: usize) -> Table {
    Table::new(
        (0..height)
            .map(|row| (0..width).map(|col| format!("行{row}列{col}")).collect())
            .collect(),
    )
    .unwrap()
}

#[test]
fn insert_then_delete_at_every_boundary_keeps_neighbor_cells() {
    for height in 1..=4 {
        for width in 1..=4 {
            let original = grid(height, width);
            for row in 0..=height {
                let mut table = original.clone();
                let cells = vec!["追加".to_string(); width];
                table.insert_row(row, cells.clone()).unwrap();
                assert_eq!(table.rows[row], cells);
                assert_eq!(table.validate((height + 1) * width), Ok(()));
                table.delete_row(row).unwrap();
                assert_eq!(table, original);
            }
            for col in 0..=width {
                let mut table = original.clone();
                table.insert_column(col).unwrap();
                assert!(table.rows.iter().all(|r| r[col].is_empty()));
                for row in 0..height {
                    let text = format!("🌊{row}");
                    table.set_cell(row, col, text.clone()).unwrap();
                    assert_eq!(table.rows[row][col], text);
                }
                assert_eq!(table.validate(height * (width + 1)), Ok(()));
                table.delete_column(col).unwrap();
                assert_eq!(table, original);
            }
        }
    }
}

fn unchanged(original: &Table, error: Error, edit: impl FnOnce(&mut Table) -> Result<(), Error>) {
    let mut table = original.clone();
    assert_eq!(edit(&mut table), Err(error));
    assert_eq!(&table, original);
}

#[test]
fn invalid_indexes_and_final_row_or_column_cannot_change_the_table() {
    let table = grid(2, 3);
    for (row, col) in [(3, 4), (usize::MAX, usize::MAX)] {
        unchanged(&table, Error::InvalidIndex, |t| t.insert_column(col));
        unchanged(&table, Error::InvalidIndex, |t| {
            t.insert_row(row, vec![String::new(); 3])
        });
    }
    for width in [0, 2, 4] {
        unchanged(&table, Error::InvalidIndex, |t| {
            t.insert_row(1, vec![String::new(); width])
        });
    }
    for (row, col) in [(2, 3), (usize::MAX, usize::MAX)] {
        unchanged(&table, Error::InvalidIndex, |t| t.delete_row(row));
        unchanged(&table, Error::InvalidIndex, |t| t.delete_column(col));
        unchanged(&table, Error::InvalidIndex, |t| {
            t.set_cell(row, 0, "x".into())
        });
        unchanged(&table, Error::InvalidIndex, |t| {
            t.set_cell(0, col, "x".into())
        });
    }
    unchanged(&grid(1, 3), Error::InvalidIndex, |t| t.delete_row(0));
    unchanged(&grid(3, 1), Error::InvalidIndex, |t| t.delete_column(0));
}

#[test]
fn malformed_rows_fail_before_any_cell_is_touched() {
    // The public rows can be populated without going through Table::new.
    for rows in [
        vec![],
        vec![vec![]],
        vec![vec!["a".into(), "b".into()], vec!["c".into()]],
        vec![vec!["a".into()], vec!["b".into(), "c".into()]],
    ] {
        let table = Table { rows };
        unchanged(&table, Error::InvalidStructure, |t| {
            t.insert_row(0, vec!["x".into()])
        });
        unchanged(&table, Error::InvalidStructure, |t| t.delete_row(0));
        unchanged(&table, Error::InvalidStructure, |t| t.insert_column(1));
        unchanged(&table, Error::InvalidStructure, |t| t.delete_column(1));
        unchanged(&table, Error::InvalidStructure, |t| {
            t.set_cell(0, 0, "x".into())
        });
    }
}
