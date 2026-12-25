use gpui_kit::base::{StyledExt as _, h_flex, v_flex};
use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diff::ChangeKind;
use crate::doc::spreadsheet::col_index_to_letters;

use super::{DiffAnyApp, DiffPalette};

impl DiffAnyApp {
    /// 专用双栏电子表格差异视图（Excel / ODS / CSV）：
    /// 支持工作表切换、计算值/公式模式切换、按主键列智能行对齐、仅看差异行与单元格级联动跳转。
    pub(super) fn render_table_compare_view(
        &self,
        palette: DiffPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let lang = self.lang;
        let bg = cx.theme().background;
        let secondary = cx.theme().secondary;
        let border = cx.theme().border;
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let primary = cx.theme().primary;
        let primary_fg = cx.theme().primary_foreground;

        let Some(table_diff) = self.report.as_ref().and_then(|r| r.table_diff.as_ref()) else {
            return div().size_full().into_any_element();
        };

        let sheet_tabs: Vec<(usize, String, usize)> = table_diff
            .sheets
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.name.clone(), s.diff_count))
            .collect();

        let active_idx = self
            .active_sheet_idx
            .min(table_diff.sheets.len().saturating_sub(1));
        let active_sheet = table_diff.sheets.get(active_idx).cloned();

        let mut tab_elements: Vec<AnyElement> = Vec::with_capacity(sheet_tabs.len());
        for (idx, name, diff_count) in sheet_tabs {
            let is_active = idx == active_idx;
            tab_elements.push(
                h_flex()
                    .id(SharedString::from(format!("sheet-tab-{idx}")))
                    .px_2p5()
                    .py_1()
                    .gap_1p5()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .bg(if is_active { primary } else { bg })
                    .border_1()
                    .border_color(if is_active { primary } else { border })
                    .text_xs()
                    .text_color(if is_active { primary_fg } else { fg })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active_sheet_idx = idx;
                        cx.notify();
                    }))
                    .child(name)
                    .when(diff_count > 0, |el| {
                        el.child(
                            div()
                                .px_1()
                                .rounded(px(4.))
                                .bg(if is_active {
                                    gpui::white().opacity(0.22)
                                } else {
                                    palette.replace_border.opacity(0.18)
                                })
                                .text_color(if is_active {
                                    primary_fg
                                } else {
                                    palette.replace_border
                                })
                                .font_semibold()
                                .child(diff_count.to_string()),
                        )
                    })
                    .into_any_element(),
            );
        }

        let Some(sheet) = active_sheet else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(lang.pick("工作表为空", "Empty worksheet"))
                .into_any_element();
        };

        let col_count = sheet.col_count.min(40);
        let cell_width = px(164.);
        let key_col = self.diff_options.table_key_column;

        let key_col_label = match key_col {
            None => lang.pick("主键列: 自动行序", "Key Col: Auto").to_string(),
            Some(c) => lang.pick_owned(
                format!("主键列: {} 列", col_index_to_letters(c)),
                format!("Key Col: {}", col_index_to_letters(c)),
            ),
        };

        // 表头列字母行（点击列头可直接设为/取消主键列！）
        let mut col_headers: Vec<AnyElement> = Vec::with_capacity(col_count);
        for c in 0..col_count {
            let is_key = key_col == Some(c);
            let col_letter = col_index_to_letters(c);
            col_headers.push(
                h_flex()
                    .id(SharedString::from(format!("tbl-col-hdr-{c}")))
                    .w(cell_width)
                    .flex_shrink_0()
                    .px_2()
                    .items_center()
                    .justify_between()
                    .border_r_1()
                    .border_color(border)
                    .cursor_pointer()
                    .when(is_key, |el| el.bg(primary.opacity(0.16)).text_color(primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.diff_options.table_key_column =
                            if this.diff_options.table_key_column == Some(c) {
                                None
                            } else {
                                Some(c)
                            };
                        this.recompute_diff();
                        cx.notify();
                    }))
                    .child(col_letter)
                    .when(is_key, |el| {
                        el.child(
                            div()
                                .text_size(px(10.))
                                .font_semibold()
                                .child(lang.pick("主键", "KEY")),
                        )
                    })
                    .into_any_element(),
            );
        }

        let header_row = h_flex()
            .h(px(30.))
            .bg(secondary)
            .border_b_1()
            .border_color(border)
            .items_center()
            .text_xs()
            .font_semibold()
            .text_color(muted)
            .child(
                div()
                    .w(px(92.))
                    .flex_shrink_0()
                    .px_2()
                    .border_r_1()
                    .border_color(border)
                    .whitespace_nowrap()
                    .child(lang.pick("行号 (左/右)", "Row (L/R)")),
            )
            .children(col_headers);

        let visible_rows: Vec<_> = sheet
            .rows
            .into_iter()
            .filter(|r| !self.table_only_diffs || r.row_kind.is_some())
            .collect();

        let mut row_elements: Vec<AnyElement> = Vec::with_capacity(visible_rows.len());
        for (vis_idx, row) in visible_rows.into_iter().enumerate() {
            let row_bg = match row.row_kind {
                None => bg,
                Some(ChangeKind::Delete) => palette.row_del_bg,
                Some(ChangeKind::Insert) => palette.row_ins_bg,
                Some(ChangeKind::Replace) => palette.row_rep_bg.opacity(0.45),
                Some(ChangeKind::Moved) => palette.row_mov_bg,
                Some(ChangeKind::LayoutShift) => palette.row_layout_bg,
            };
            let gutter_text = format!(
                "{} / {}",
                row.left_row_no
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "—".to_string()),
                row.right_row_no
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "—".to_string()),
            );

            let mut cell_els: Vec<AnyElement> = Vec::with_capacity(col_count);
            for c in 0..col_count {
                let Some(cell) = row.cells.get(c) else {
                    cell_els.push(
                        div()
                            .w(cell_width)
                            .flex_shrink_0()
                            .px_2()
                            .py_1()
                            .border_r_1()
                            .border_color(border.opacity(0.6))
                            .into_any_element(),
                    );
                    continue;
                };

                let is_selected = cell
                    .change_id
                    .is_some_and(|id| self.selected_change_id == Some(id));
                let is_reviewed = cell
                    .change_id
                    .is_some_and(|id| self.review.is_reviewed(id));
                let cid = cell.change_id;

                let cell_bg = match cell.kind {
                    None => Hsla::transparent_black(),
                    Some(ChangeKind::Delete) => palette.row_del_bg,
                    Some(ChangeKind::Insert) => palette.row_ins_bg,
                    Some(ChangeKind::Replace) => palette.row_rep_bg,
                    Some(ChangeKind::Moved) => palette.row_mov_bg,
                    Some(ChangeKind::LayoutShift) => palette.row_layout_bg,
                };
                let cell_border = if is_selected {
                    cell.kind
                        .map(|k| palette.badge_color(k))
                        .unwrap_or(primary)
                } else {
                    border.opacity(0.6)
                };

                let cell_content: AnyElement = match cell.kind {
                    None => div()
                        .text_xs()
                        .text_color(fg)
                        .truncate()
                        .child(if cell.left_val.is_empty() {
                            " ".to_string()
                        } else {
                            cell.left_val.clone()
                        })
                        .into_any_element(),
                    Some(ChangeKind::Delete) => div()
                        .text_xs()
                        .text_color(palette.text_del_fg)
                        .font_medium()
                        .truncate()
                        .child(format!("- {}", cell.left_val))
                        .into_any_element(),
                    Some(ChangeKind::Insert) => div()
                        .text_xs()
                        .text_color(palette.text_ins_fg)
                        .font_medium()
                        .truncate()
                        .child(format!("+ {}", cell.right_val))
                        .into_any_element(),
                    Some(ChangeKind::Replace)
                    | Some(ChangeKind::Moved)
                    | Some(ChangeKind::LayoutShift) => v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .px_1()
                                .rounded(px(3.))
                                .bg(palette.text_del_bg)
                                .text_xs()
                                .text_color(palette.text_del_fg)
                                .truncate()
                                .child(format!("- {}", cell.left_val)),
                        )
                        .child(
                            div()
                                .px_1()
                                .rounded(px(3.))
                                .bg(palette.text_ins_bg)
                                .text_xs()
                                .text_color(palette.text_ins_fg)
                                .truncate()
                                .child(format!("+ {}", cell.right_val)),
                        )
                        .into_any_element(),
                };

                cell_els.push(
                    div()
                        .id(SharedString::from(format!("tbl-c-{active_idx}-{vis_idx}-{c}")))
                        .w(cell_width)
                        .flex_shrink_0()
                        .px_2()
                        .py_1()
                        .bg(if self.show_highlights {
                            cell_bg
                        } else {
                            Hsla::transparent_black()
                        })
                        .border_r_1()
                        .border_color(cell_border)
                        .when(is_selected, |el| el.border_2().border_color(cell_border))
                        .when(is_reviewed && self.dim_reviewed && !is_selected, |el| {
                            el.opacity(0.6)
                        })
                        .when(cid.is_some(), |el| el.cursor_pointer())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(id) = cid {
                                this.select_change(id, cx);
                            }
                        }))
                        .child(cell_content)
                        .into_any_element(),
                );
            }

            row_elements.push(
                h_flex()
                    .bg(if self.show_highlights { row_bg } else { bg })
                    .border_b_1()
                    .border_color(border.opacity(0.55))
                    .items_stretch()
                    .child(
                        div()
                            .w(px(92.))
                            .flex_shrink_0()
                            .px_2()
                            .py_1()
                            .border_r_1()
                            .border_color(border)
                            .text_xs()
                            .text_color(muted)
                            .whitespace_nowrap()
                            .child(gutter_text),
                    )
                    .children(cell_els)
                    .into_any_element(),
            );
        }

        v_flex()
            .size_full()
            .bg(bg)
            .child(
                h_flex()
                    .h(px(42.))
                    .w_full()
                    .px_3()
                    .bg(secondary)
                    .border_b_1()
                    .border_color(border)
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .overflow_hidden()
                            .children(tab_elements),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .flex_shrink_0()
                            .child(
                                Button::new("table-key-col-cycle")
                                    .outline()
                                    .xsmall()
                                    .label(key_col_label)
                                    .tooltip(lang.pick(
                                        "点击任意列字母(A/B/C)或此按钮切换主键列，乱序表格也能精准配对行",
                                        "Click column header or cycle key column to align reordered rows",
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.diff_options.table_key_column = match this.diff_options.table_key_column {
                                            None => Some(0),
                                            Some(c) if c + 1 < col_count.min(6) => Some(c + 1),
                                            _ => None,
                                        };
                                        this.recompute_diff();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(lang.pick("比对公式", "Formulas")),
                                    )
                                    .child(
                                        Switch::new("table-formula-sw")
                                            .checked(self.diff_options.table_compare_formulas)
                                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                                this.diff_options.table_compare_formulas = *checked;
                                                this.recompute_diff();
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(lang.pick("仅差异行", "Diffs Only")),
                                    )
                                    .child(
                                        Switch::new("table-only-diffs-sw")
                                            .checked(self.table_only_diffs)
                                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                                this.table_only_diffs = *checked;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        v_flex()
                            .id("table-diff-scroll")
                            .track_scroll(&self.table_scroll)
                            .overflow_scroll()
                            .size_full()
                            .child(header_row)
                            .children(row_elements),
                    )
                    .vertical_scrollbar(&self.table_scroll)
                    .horizontal_scrollbar(&self.table_scroll),
            )
            .into_any_element()
    }
}
