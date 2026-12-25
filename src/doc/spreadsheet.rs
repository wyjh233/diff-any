use std::path::Path;

use anyhow::{Context as _, Result};
use calamine::{Data, Reader as _, open_workbook_auto};

use super::office::build_tokens_and_lines_from_blocks;
use super::text::decode_text_bytes;
use super::{BlockKind, DocFormat, DocPayload, LoadedDocument, RichBlock, SheetData};

/// 加载 Excel (`.xlsx`/`.xls`/`.xlsm`/`.xlsb`), OpenDocument (`.ods`) 或 `.csv`/`.tsv` 表格文档。
/// 同时提取计算值与原始公式（`worksheet_formula`），并生成扁平 `RichBlock` 供跨格式互比。
pub fn load_spreadsheet(path: &Path, format: DocFormat) -> Result<LoadedDocument> {
    let sheets = if format == DocFormat::Csv {
        load_csv_sheets(path)?
    } else {
        load_workbook_sheets(path)?
    };

    let mut blocks = Vec::new();
    for (sheet_idx, sheet) in sheets.iter().enumerate() {
        let idx = blocks.len();
        blocks.push(RichBlock {
            block_index: idx,
            section_index: sheet_idx,
            kind: BlockKind::SectionTitle,
            text: format!("工作表：{}", sheet.name),
        });

        for row in &sheet.rows {
            if row.iter().all(|c| c.trim().is_empty()) {
                continue;
            }
            let bidx = blocks.len();
            blocks.push(RichBlock {
                block_index: bidx,
                section_index: sheet_idx,
                kind: BlockKind::TableRow,
                text: row.join(" | "),
            });
        }
    }

    let (tokens, lines, total_chars) = build_tokens_and_lines_from_blocks(&blocks);

    let display_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("表格文件")
        .to_string();

    Ok(LoadedDocument {
        path: path.to_path_buf(),
        display_name,
        format,
        payload: DocPayload::Spreadsheet { sheets, blocks },
        tokens,
        lines,
        total_chars,
        ocr_pages: Vec::new(),
        warnings: Vec::new(),
    })
}

fn load_workbook_sheets(path: &Path) -> Result<Vec<SheetData>> {
    let mut workbook = open_workbook_auto(path)
        .with_context(|| format!("无法打开电子表格文件: {}", path.display()))?;
    let sheet_names = workbook.sheet_names().to_vec();
    let mut sheets = Vec::with_capacity(sheet_names.len());

    for name in sheet_names {
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut max_cols = 0usize;
        let mut val_start = (0u32, 0u32);

        if let Ok(range) = workbook.worksheet_range(&name) {
            if let Some(start) = range.start() {
                val_start = start;
            }
            for r in range.rows() {
                let mut cells: Vec<String> = r.iter().map(format_cell).collect();
                while cells.last().is_some_and(|s| s.is_empty()) {
                    cells.pop();
                }
                max_cols = max_cols.max(cells.len());
                rows.push(cells);
            }
        }

        while rows.last().is_some_and(|r| r.is_empty()) {
            rows.pop();
        }

        for r in &mut rows {
            r.resize(max_cols, String::new());
        }

        // 读取对应工作表的公式矩阵并对齐到 rows 坐标
        let mut formulas: Vec<Vec<Option<String>>> = vec![vec![None; max_cols]; rows.len()];
        if let Ok(f_range) = workbook.worksheet_formula(&name) {
            let f_start = f_range.start().unwrap_or((0, 0));
            for (r_rel, row_slice) in f_range.rows().enumerate() {
                let abs_r = f_start.0 as usize + r_rel;
                if abs_r < val_start.0 as usize {
                    continue;
                }
                let target_r = abs_r - val_start.0 as usize;
                if target_r >= formulas.len() {
                    continue;
                }
                for (c_rel, f_str) in row_slice.iter().enumerate() {
                    let trimmed = f_str.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let abs_c = f_start.1 as usize + c_rel;
                    if abs_c < val_start.1 as usize {
                        continue;
                    }
                    let target_c = abs_c - val_start.1 as usize;
                    if target_c < max_cols {
                        let normalized = if trimmed.starts_with('=') {
                            trimmed.to_string()
                        } else {
                            format!("={trimmed}")
                        };
                        formulas[target_r][target_c] = Some(normalized);
                    }
                }
            }
        }

        sheets.push(SheetData {
            name,
            rows,
            formulas,
            max_cols,
        });
    }

    Ok(sheets)
}

fn load_csv_sheets(path: &Path) -> Result<Vec<SheetData>> {
    let bytes =
        std::fs::read(path).with_context(|| format!("无法读取 CSV/TSV 文件: {}", path.display()))?;
    let decoded = decode_text_bytes(&bytes);
    let is_tsv = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("tsv"));

    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(if is_tsv { b'\t' } else { b',' })
        .from_reader(decoded.as_bytes());

    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut max_cols = 0usize;

    for record in rdr.records() {
        let rec = record.with_context(|| format!("解析 CSV 行失败: {}", path.display()))?;
        let row: Vec<String> = rec.iter().map(|s| s.trim().to_string()).collect();
        max_cols = max_cols.max(row.len());
        rows.push(row);
    }

    for r in &mut rows {
        r.resize(max_cols, String::new());
    }
    let formulas = vec![vec![None; max_cols]; rows.len()];

    let sheet_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Sheet1")
        .to_string();

    Ok(vec![SheetData {
        name: sheet_name,
        rows,
        formulas,
        max_cols,
    }])
}

fn format_cell(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Int(v) => v.to_string(),
        Data::Float(v) => {
            if (v.fract()).abs() < 1e-9 && v.abs() < 1e15 {
                format!("{}", *v as i64)
            } else {
                let s = format!("{v:.8}");
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        }
        Data::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Data::DateTime(dt) => dt.to_string(),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
        Data::Error(e) => format!("#ERR({e:?})"),
    }
}

/// 将 0 基列号转换为 Excel 列字母（0 -> A, 25 -> Z, 26 -> AA）。
pub fn col_index_to_letters(mut col: usize) -> String {
    let mut chars = Vec::new();
    loop {
        chars.push((b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    chars.into_iter().rev().collect()
}
