use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use similar::{Algorithm, DiffOp, capture_diff_slices};

use crate::doc::spreadsheet::col_index_to_letters;
use crate::doc::{LoadedDocument, SheetData};

use super::{ChangeKind, DiffChange, DiffOptions, DiffStats, detect_risk_tags, normalize_text};

/// 表格差异定位目标（用于在双栏表格视图中跳转到具体工作表与行列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableTarget {
    pub sheet_idx: usize,
    pub aligned_row_idx: usize,
    pub col_idx: usize,
}

#[derive(Debug, Clone)]
pub struct AlignedCell {
    pub left_val: String,
    pub right_val: String,
    pub kind: Option<ChangeKind>,
    pub change_id: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct AlignedSheetRow {
    pub left_row_no: Option<usize>,
    pub right_row_no: Option<usize>,
    pub row_kind: Option<ChangeKind>,
    pub cells: Vec<AlignedCell>,
}

#[derive(Debug, Clone)]
pub struct SheetDiff {
    pub name: String,
    pub col_count: usize,
    pub rows: Vec<AlignedSheetRow>,
    pub diff_count: usize,
}

#[derive(Debug, Clone)]
pub struct TableDiffData {
    pub sheets: Vec<SheetDiff>,
}

/// 对两份电子表格文档执行工作表级、行级与单元格级精准差异比对：
/// - 支持计算值模式与公式模式（`table_compare_formulas`）切换；
/// - 支持按主键列（`table_key_column`）精准对齐乱序行，避免排序变更引起整表爆红。
pub fn compute_table_diff(
    left: &LoadedDocument,
    right: &LoadedDocument,
    options: &DiffOptions,
) -> (TableDiffData, Vec<DiffChange>, DiffStats) {
    let left_sheets = left.sheets().unwrap_or(&[]);
    let right_sheets = right.sheets().unwrap_or(&[]);

    let pairs: Vec<(String, Option<&SheetData>, Option<&SheetData>)> =
        if left_sheets.len() == 1 && right_sheets.len() == 1 {
            let name = if left_sheets[0].name == right_sheets[0].name {
                left_sheets[0].name.clone()
            } else {
                format!("{} ↔ {}", left_sheets[0].name, right_sheets[0].name)
            };
            vec![(name, Some(&left_sheets[0]), Some(&right_sheets[0]))]
        } else {
            let right_map: HashMap<&str, &SheetData> =
                right_sheets.iter().map(|s| (s.name.as_str(), s)).collect();
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for ls in left_sheets {
                seen.insert(ls.name.as_str());
                out.push((
                    ls.name.clone(),
                    Some(ls),
                    right_map.get(ls.name.as_str()).copied(),
                ));
            }
            for rs in right_sheets {
                if !seen.contains(rs.name.as_str()) {
                    out.push((rs.name.clone(), None, Some(rs)));
                }
            }
            out
        };

    let mut changes = Vec::new();
    let mut stats = DiffStats::default();
    let mut sheet_diffs = Vec::with_capacity(pairs.len());

    for (sheet_idx, (name, l_opt, r_opt)) in pairs.into_iter().enumerate() {
        let l_rows = l_opt
            .map(|s| materialize_sheet_rows(s, options.table_compare_formulas))
            .unwrap_or_default();
        let r_rows = r_opt
            .map(|s| materialize_sheet_rows(s, options.table_compare_formulas))
            .unwrap_or_default();
        let col_count = l_opt
            .map(|s| s.max_cols)
            .unwrap_or(0)
            .max(r_opt.map(|s| s.max_cols).unwrap_or(0))
            .max(1);

        let (aligned_rows, sheet_diff_count) = if let Some(key_col) = options.table_key_column {
            if key_col < col_count {
                diff_sheet_by_key_column(
                    sheet_idx,
                    &name,
                    &l_rows,
                    &r_rows,
                    col_count,
                    key_col,
                    options,
                    &mut changes,
                    &mut stats,
                )
            } else {
                diff_sheet_by_myers(
                    sheet_idx,
                    &name,
                    &l_rows,
                    &r_rows,
                    col_count,
                    options,
                    &mut changes,
                    &mut stats,
                )
            }
        } else {
            diff_sheet_by_myers(
                sheet_idx,
                &name,
                &l_rows,
                &r_rows,
                col_count,
                options,
                &mut changes,
                &mut stats,
            )
        };

        sheet_diffs.push(SheetDiff {
            name,
            col_count,
            rows: aligned_rows,
            diff_count: sheet_diff_count,
        });
    }

    (TableDiffData { sheets: sheet_diffs }, changes, stats)
}

fn materialize_sheet_rows(sheet: &SheetData, use_formulas: bool) -> Vec<Vec<String>> {
    if !use_formulas {
        return sheet.rows.clone();
    }
    sheet
        .rows
        .iter()
        .enumerate()
        .map(|(r_idx, row)| {
            row.iter()
                .enumerate()
                .map(|(c_idx, val)| {
                    sheet
                        .formulas
                        .get(r_idx)
                        .and_then(|fr| fr.get(c_idx))
                        .and_then(|opt| opt.as_ref())
                        .cloned()
                        .unwrap_or_else(|| val.clone())
                })
                .collect()
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn diff_sheet_by_key_column(
    sheet_idx: usize,
    name: &str,
    l_rows: &[Vec<String>],
    r_rows: &[Vec<String>],
    col_count: usize,
    key_col: usize,
    options: &DiffOptions,
    changes: &mut Vec<DiffChange>,
    stats: &mut DiffStats,
) -> (Vec<AlignedSheetRow>, usize) {
    let mut aligned_rows = Vec::new();
    let mut sheet_diff_count = 0usize;

    // 默认将第 1 行作为表头直接配对，剩余数据行按 key_col 精准配对
    let mut start_row = 0usize;
    if !l_rows.is_empty() && !r_rows.is_empty() {
        let (row, diffs) = compare_paired_row(
            sheet_idx,
            name,
            1,
            1,
            &l_rows[0],
            &r_rows[0],
            col_count,
            aligned_rows.len(),
            options,
            changes,
            stats,
        );
        aligned_rows.push(row);
        sheet_diff_count += diffs;
        start_row = 1;
    }

    let mut right_buckets: HashMap<String, VecDeque<usize>> = HashMap::new();
    for (r_idx, rr) in r_rows.iter().enumerate().skip(start_row) {
        let key = normalize_text(rr.get(key_col).map(String::as_str).unwrap_or(""), options);
        right_buckets.entry(key).or_default().push_back(r_idx);
    }

    let mut matched_right: HashSet<usize> = HashSet::new();

    for (l_idx, lr) in l_rows.iter().enumerate().skip(start_row) {
        let key = normalize_text(lr.get(key_col).map(String::as_str).unwrap_or(""), options);
        let matched = if !key.is_empty() {
            right_buckets.get_mut(&key).and_then(|q| q.pop_front())
        } else {
            None
        };

        if let Some(r_idx) = matched {
            matched_right.insert(r_idx);
            let (row, diffs) = compare_paired_row(
                sheet_idx,
                name,
                l_idx + 1,
                r_idx + 1,
                lr,
                &r_rows[r_idx],
                col_count,
                aligned_rows.len(),
                options,
                changes,
                stats,
            );
            aligned_rows.push(row);
            sheet_diff_count += diffs;
        } else {
            let row = push_deleted_row(
                sheet_idx,
                name,
                l_idx + 1,
                lr,
                col_count,
                aligned_rows.len(),
                changes,
                stats,
            );
            aligned_rows.push(row);
            sheet_diff_count += 1;
        }
    }

    for (r_idx, rr) in r_rows.iter().enumerate().skip(start_row) {
        if !matched_right.contains(&r_idx) {
            let row = push_inserted_row(
                sheet_idx,
                name,
                r_idx + 1,
                rr,
                col_count,
                aligned_rows.len(),
                changes,
                stats,
            );
            aligned_rows.push(row);
            sheet_diff_count += 1;
        }
    }

    (aligned_rows, sheet_diff_count)
}

#[allow(clippy::too_many_arguments)]
fn diff_sheet_by_myers(
    sheet_idx: usize,
    name: &str,
    l_rows: &[Vec<String>],
    r_rows: &[Vec<String>],
    col_count: usize,
    options: &DiffOptions,
    changes: &mut Vec<DiffChange>,
    stats: &mut DiffStats,
) -> (Vec<AlignedSheetRow>, usize) {
    let l_keys: Vec<String> = l_rows
        .iter()
        .map(|r| row_compare_key(r, options))
        .collect();
    let r_keys: Vec<String> = r_rows
        .iter()
        .map(|r| row_compare_key(r, options))
        .collect();
    let l_refs: Vec<&str> = l_keys.iter().map(|s| s.as_str()).collect();
    let r_refs: Vec<&str> = r_keys.iter().map(|s| s.as_str()).collect();

    let ops = capture_diff_slices(Algorithm::Myers, &l_refs, &r_refs);
    let mut aligned_rows = Vec::new();
    let mut sheet_diff_count = 0usize;

    for op in ops {
        match op {
            DiffOp::Equal {
                old_index,
                new_index,
                len,
            } => {
                for off in 0..len {
                    let lr = &l_rows[old_index + off];
                    let rr = &r_rows[new_index + off];
                    let cells = (0..col_count)
                        .map(|c| AlignedCell {
                            left_val: lr.get(c).cloned().unwrap_or_default(),
                            right_val: rr.get(c).cloned().unwrap_or_default(),
                            kind: None,
                            change_id: None,
                        })
                        .collect();
                    aligned_rows.push(AlignedSheetRow {
                        left_row_no: Some(old_index + off + 1),
                        right_row_no: Some(new_index + off + 1),
                        row_kind: None,
                        cells,
                    });
                }
            }
            DiffOp::Delete {
                old_index,
                old_len,
                ..
            } => {
                for off in 0..old_len {
                    let row = push_deleted_row(
                        sheet_idx,
                        name,
                        old_index + off + 1,
                        &l_rows[old_index + off],
                        col_count,
                        aligned_rows.len(),
                        changes,
                        stats,
                    );
                    aligned_rows.push(row);
                    sheet_diff_count += 1;
                }
            }
            DiffOp::Insert {
                new_index,
                new_len,
                ..
            } => {
                for off in 0..new_len {
                    let row = push_inserted_row(
                        sheet_idx,
                        name,
                        new_index + off + 1,
                        &r_rows[new_index + off],
                        col_count,
                        aligned_rows.len(),
                        changes,
                        stats,
                    );
                    aligned_rows.push(row);
                    sheet_diff_count += 1;
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let paired = old_len.min(new_len);
                for off in 0..paired {
                    let (row, diffs) = compare_paired_row(
                        sheet_idx,
                        name,
                        old_index + off + 1,
                        new_index + off + 1,
                        &l_rows[old_index + off],
                        &r_rows[new_index + off],
                        col_count,
                        aligned_rows.len(),
                        options,
                        changes,
                        stats,
                    );
                    aligned_rows.push(row);
                    sheet_diff_count += diffs;
                }
                for off in paired..old_len {
                    let row = push_deleted_row(
                        sheet_idx,
                        name,
                        old_index + off + 1,
                        &l_rows[old_index + off],
                        col_count,
                        aligned_rows.len(),
                        changes,
                        stats,
                    );
                    aligned_rows.push(row);
                    sheet_diff_count += 1;
                }
                for off in paired..new_len {
                    let row = push_inserted_row(
                        sheet_idx,
                        name,
                        new_index + off + 1,
                        &r_rows[new_index + off],
                        col_count,
                        aligned_rows.len(),
                        changes,
                        stats,
                    );
                    aligned_rows.push(row);
                    sheet_diff_count += 1;
                }
            }
        }
    }

    (aligned_rows, sheet_diff_count)
}

#[allow(clippy::too_many_arguments)]
fn compare_paired_row(
    sheet_idx: usize,
    name: &str,
    l_row_no: usize,
    r_row_no: usize,
    lr: &[String],
    rr: &[String],
    col_count: usize,
    aligned_row_idx: usize,
    options: &DiffOptions,
    changes: &mut Vec<DiffChange>,
    stats: &mut DiffStats,
) -> (AlignedSheetRow, usize) {
    let mut cells = Vec::with_capacity(col_count);
    let mut diff_count = 0usize;

    for c in 0..col_count {
        let lv = lr.get(c).cloned().unwrap_or_default();
        let rv = rr.get(c).cloned().unwrap_or_default();
        let same = normalize_text(&lv, options) == normalize_text(&rv, options);
        if same {
            cells.push(AlignedCell {
                left_val: lv,
                right_val: rv,
                kind: None,
                change_id: None,
            });
        } else {
            diff_count += 1;
            let kind = if lv.is_empty() {
                ChangeKind::Insert
            } else if rv.is_empty() {
                ChangeKind::Delete
            } else {
                ChangeKind::Replace
            };
            match kind {
                ChangeKind::Replace => stats.replaced += 1,
                ChangeKind::Insert => stats.inserted += 1,
                ChangeKind::Delete => stats.deleted += 1,
                ChangeKind::Moved => stats.moved += 1,
                ChangeKind::LayoutShift => stats.layout_shifted += 1,
            }
            stats.total += 1;

            let risks = detect_risk_tags(&lv, &rv, "", "");
            if !risks.is_empty() {
                stats.high_risk += 1;
            }

            let change_id = changes.len();
            let col_letter = col_index_to_letters(c);
            let cell_ref = if l_row_no == r_row_no {
                format!("{name}!{col_letter}{l_row_no}")
            } else {
                format!("{name}!{col_letter}{l_row_no}→{r_row_no}")
            };
            let row_hint = lr
                .first()
                .or_else(|| rr.first())
                .cloned()
                .unwrap_or_default();

            changes.push(DiffChange {
                id: change_id,
                kind,
                old_text: lv.clone(),
                new_text: rv.clone(),
                context_before: row_hint,
                context_after: String::new(),
                location_label: cell_ref,
                left_anchor: None,
                right_anchor: None,
                table_target: Some(TableTarget {
                    sheet_idx,
                    aligned_row_idx,
                    col_idx: c,
                }),
                risks,
                moved_similarity: None,
                layout_detail: None,
            });

            cells.push(AlignedCell {
                left_val: lv,
                right_val: rv,
                kind: Some(kind),
                change_id: Some(change_id),
            });
        }
    }

    let row = AlignedSheetRow {
        left_row_no: Some(l_row_no),
        right_row_no: Some(r_row_no),
        row_kind: (diff_count > 0).then_some(ChangeKind::Replace),
        cells,
    };
    (row, diff_count)
}

#[allow(clippy::too_many_arguments)]
fn push_deleted_row(
    sheet_idx: usize,
    name: &str,
    row_no: usize,
    lr: &[String],
    col_count: usize,
    aligned_row_idx: usize,
    changes: &mut Vec<DiffChange>,
    stats: &mut DiffStats,
) -> AlignedSheetRow {
    let change_id = changes.len();
    let summary = lr
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" | ");
    let risks = detect_risk_tags(&summary, "", "", "");
    if !risks.is_empty() {
        stats.high_risk += 1;
    }
    stats.deleted += 1;
    stats.total += 1;
    changes.push(DiffChange {
        id: change_id,
        kind: ChangeKind::Delete,
        old_text: summary,
        new_text: String::new(),
        context_before: format!("{name} 第 {row_no} 行"),
        context_after: String::new(),
        location_label: format!("{name}!行{row_no}"),
        left_anchor: None,
        right_anchor: None,
        table_target: Some(TableTarget {
            sheet_idx,
            aligned_row_idx,
            col_idx: 0,
        }),
        risks,
        moved_similarity: None,
        layout_detail: None,
    });
    let cells = (0..col_count)
        .map(|c| AlignedCell {
            left_val: lr.get(c).cloned().unwrap_or_default(),
            right_val: String::new(),
            kind: Some(ChangeKind::Delete),
            change_id: Some(change_id),
        })
        .collect();
    AlignedSheetRow {
        left_row_no: Some(row_no),
        right_row_no: None,
        row_kind: Some(ChangeKind::Delete),
        cells,
    }
}

#[allow(clippy::too_many_arguments)]
fn push_inserted_row(
    sheet_idx: usize,
    name: &str,
    row_no: usize,
    rr: &[String],
    col_count: usize,
    aligned_row_idx: usize,
    changes: &mut Vec<DiffChange>,
    stats: &mut DiffStats,
) -> AlignedSheetRow {
    let change_id = changes.len();
    let summary = rr
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" | ");
    let risks = detect_risk_tags("", &summary, "", "");
    if !risks.is_empty() {
        stats.high_risk += 1;
    }
    stats.inserted += 1;
    stats.total += 1;
    changes.push(DiffChange {
        id: change_id,
        kind: ChangeKind::Insert,
        old_text: String::new(),
        new_text: summary,
        context_before: format!("{name} 第 {row_no} 行"),
        context_after: String::new(),
        location_label: format!("{name}!行{row_no}"),
        left_anchor: None,
        right_anchor: None,
        table_target: Some(TableTarget {
            sheet_idx,
            aligned_row_idx,
            col_idx: 0,
        }),
        risks,
        moved_similarity: None,
        layout_detail: None,
    });
    let cells = (0..col_count)
        .map(|c| AlignedCell {
            left_val: String::new(),
            right_val: rr.get(c).cloned().unwrap_or_default(),
            kind: Some(ChangeKind::Insert),
            change_id: Some(change_id),
        })
        .collect();
    AlignedSheetRow {
        left_row_no: None,
        right_row_no: Some(row_no),
        row_kind: Some(ChangeKind::Insert),
        cells,
    }
}

fn row_compare_key(row: &[String], options: &DiffOptions) -> String {
    row.iter()
        .map(|c| normalize_text(c, options))
        .collect::<Vec<_>>()
        .join("\u{1F}")
}
