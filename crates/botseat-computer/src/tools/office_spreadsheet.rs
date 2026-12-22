//! Pure Rust Excel spreadsheet reader (`calamine`) & writer (`rust_xlsxwriter`) (`FP-049`).
//!
//! Zero external LibreOffice / Python / Node process dependencies.

use std::path::Path;

use calamine::{Data, Reader, open_workbook_auto};
use rust_xlsxwriter::{Format, Workbook};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum SpreadsheetCell {
    Empty,
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Formula(String),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetSheet {
    pub name: String,
    pub rows: Vec<Vec<SpreadsheetCell>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbookData {
    pub sheets: Vec<SpreadsheetSheet>,
}

/// Read `.xlsx`, `.xls`, `.xlsb`, or `.ods` workbook into structured multi-sheet cell data.
pub fn read_workbook(path: &Path) -> Result<WorkbookData, String> {
    let mut wb = open_workbook_auto(path)
        .map_err(|e| format!("Failed to open spreadsheet '{}': {e}", path.display()))?;
    let names = wb.sheet_names();
    let mut sheets = Vec::with_capacity(names.len());

    for name in names {
        let range = wb
            .worksheet_range(&name)
            .map_err(|e| format!("Failed to read sheet '{name}': {e}"))?;
        let mut rows = Vec::with_capacity(range.height());
        for row in range.rows() {
            let cells = row
                .iter()
                .map(|c| match c {
                    Data::Empty => SpreadsheetCell::Empty,
                    Data::String(s) => SpreadsheetCell::String(s.clone()),
                    Data::Int(i) => SpreadsheetCell::Int(*i),
                    Data::Float(f) => SpreadsheetCell::Float(*f),
                    Data::Bool(b) => SpreadsheetCell::Bool(*b),
                    Data::DateTime(dt) => SpreadsheetCell::Float(dt.as_f64()),
                    Data::DateTimeIso(s) | Data::DurationIso(s) => {
                        SpreadsheetCell::String(s.clone())
                    }
                    Data::Error(err) => SpreadsheetCell::Error(format!("{err:?}")),
                })
                .collect();
            rows.push(cells);
        }
        sheets.push(SpreadsheetSheet { name, rows });
    }

    Ok(WorkbookData { sheets })
}

/// Write a formatted multi-sheet `.xlsx` workbook using pure Rust `rust_xlsxwriter`.
pub fn write_xlsx_workbook(
    path: &Path,
    data: &WorkbookData,
    bold_header_row: bool,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;
    }
    let mut workbook = Workbook::new();
    let header_fmt = Format::new().set_bold();

    for sheet in &data.sheets {
        let ws = workbook.add_worksheet();
        ws.set_name(&sheet.name)
            .map_err(|e| format!("Invalid worksheet name '{}': {e}", sheet.name))?;

        for (r_idx, row) in sheet.rows.iter().enumerate() {
            let r = r_idx as u32;
            let is_header = bold_header_row && r_idx == 0;
            for (c_idx, cell) in row.iter().enumerate() {
                let c = c_idx as u16;
                match cell {
                    SpreadsheetCell::Empty => {}
                    SpreadsheetCell::String(s) => {
                        if is_header {
                            ws.write_string_with_format(r, c, s, &header_fmt)
                        } else {
                            ws.write_string(r, c, s)
                        }
                        .map_err(|e| format!("Write string failed at ({r},{c}): {e}"))?;
                    }
                    SpreadsheetCell::Int(i) => {
                        if is_header {
                            ws.write_number_with_format(r, c, *i as f64, &header_fmt)
                        } else {
                            ws.write_number(r, c, *i as f64)
                        }
                        .map_err(|e| format!("Write int failed at ({r},{c}): {e}"))?;
                    }
                    SpreadsheetCell::Float(f) => {
                        if is_header {
                            ws.write_number_with_format(r, c, *f, &header_fmt)
                        } else {
                            ws.write_number(r, c, *f)
                        }
                        .map_err(|e| format!("Write float failed at ({r},{c}): {e}"))?;
                    }
                    SpreadsheetCell::Bool(b) => {
                        if is_header {
                            ws.write_boolean_with_format(r, c, *b, &header_fmt)
                        } else {
                            ws.write_boolean(r, c, *b)
                        }
                        .map_err(|e| format!("Write bool failed at ({r},{c}): {e}"))?;
                    }
                    SpreadsheetCell::Formula(formula) => {
                        ws.write_formula(r, c, formula.as_str())
                            .map_err(|e| format!("Write formula failed at ({r},{c}): {e}"))?;
                    }
                    SpreadsheetCell::Error(err) => {
                        ws.write_string(r, c, err)
                            .map_err(|e| format!("Write error text failed at ({r},{c}): {e}"))?;
                    }
                }
            }
        }
    }

    workbook
        .save(path)
        .map_err(|e| format!("Failed to save workbook '{}': {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_multi_sheet_xlsx_workbook() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("report.xlsx");
        let wb = WorkbookData {
            sheets: vec![
                SpreadsheetSheet {
                    name: "Summary".into(),
                    rows: vec![
                        vec![
                            SpreadsheetCell::String("Metric".into()),
                            SpreadsheetCell::String("Value".into()),
                            SpreadsheetCell::String("Active".into()),
                        ],
                        vec![
                            SpreadsheetCell::String("Revenue".into()),
                            SpreadsheetCell::Float(1234.5),
                            SpreadsheetCell::Bool(true),
                        ],
                    ],
                },
                SpreadsheetSheet {
                    name: "Detail".into(),
                    rows: vec![vec![
                        SpreadsheetCell::String("Row1".into()),
                        SpreadsheetCell::Int(42),
                    ]],
                },
            ],
        };

        write_xlsx_workbook(&file, &wb, true).unwrap();
        let read_back = read_workbook(&file).unwrap();
        assert_eq!(read_back.sheets.len(), 2);
        assert_eq!(read_back.sheets[0].name, "Summary");
        assert_eq!(
            read_back.sheets[0].rows[1][0],
            SpreadsheetCell::String("Revenue".into())
        );
        assert_eq!(
            read_back.sheets[0].rows[1][1],
            SpreadsheetCell::Float(1234.5)
        );
        assert_eq!(read_back.sheets[0].rows[1][2], SpreadsheetCell::Bool(true));
        assert_eq!(read_back.sheets[1].name, "Detail");
    }
}
