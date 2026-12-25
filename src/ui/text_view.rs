use std::ops::Range;

use gpui_kit::base::{StyledExt as _, h_flex, v_flex};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diff::{AlignedTextRow, ChangeKind, InlineSegment, SegmentStyle};

use super::{DiffAnyApp, DiffPalette};

impl DiffAnyApp {
    pub(super) fn render_text_compare_view(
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

        let left_name = self
            .left_doc
            .as_ref()
            .map(|d| format!("{} ({})", d.display_name, d.format_badge()))
            .unwrap_or_default();
        let right_name = self
            .right_doc
            .as_ref()
            .map(|d| format!("{} ({})", d.display_name, d.format_badge()))
            .unwrap_or_default();

        let doc_query = self.doc_search_query.trim().to_lowercase();

        let rows: Vec<AlignedTextRow> = self
            .report
            .as_ref()
            .map(|r| {
                r.text_rows
                    .iter()
                    .filter(|row| !self.text_only_diffs || row.kind.is_some())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let mut row_elements: Vec<AnyElement> = Vec::with_capacity(rows.len());
        for (idx, row) in rows.into_iter().enumerate() {
            row_elements.push(
                self.render_aligned_text_row(idx, row, &doc_query, palette, cx)
                    .into_any_element(),
            );
        }

        v_flex()
            .size_full()
            .bg(bg)
            .child(
                h_flex()
                    .h(px(36.))
                    .w_full()
                    .px_3()
                    .bg(secondary)
                    .border_b_1()
                    .border_color(border)
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .flex_1()
                            .gap_4()
                            .items_center()
                            .text_xs()
                            .child(
                                div()
                                    .flex_1()
                                    .font_semibold()
                                    .text_color(fg)
                                    .truncate()
                                    .child(format!(
                                        "{}: {left_name}",
                                        lang.pick("基准文档（左）", "Baseline (Left)")
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .font_semibold()
                                    .text_color(fg)
                                    .truncate()
                                    .child(format!(
                                        "{}: {right_name}",
                                        lang.pick("校对文档（右）", "Target (Right)")
                                    )),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(lang.pick("仅显示差异行", "Diffs Only")),
                            )
                            .child(
                                Switch::new("text-only-diffs-sw")
                                    .checked(self.text_only_diffs)
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        this.text_only_diffs = *checked;
                                        cx.notify();
                                    })),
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
                            .id("text-diff-scroll")
                            .track_scroll(&self.text_scroll)
                            .overflow_y_scroll()
                            .size_full()
                            .children(row_elements),
                    )
                    .vertical_scrollbar(&self.text_scroll),
            )
    }

    fn render_aligned_text_row(
        &self,
        row_idx: usize,
        row: AlignedTextRow,
        doc_query: &str,
        palette: DiffPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let is_selected = row
            .linked_change_id
            .is_some_and(|id| self.selected_change_id == Some(id));

        let (left_bg, right_bg, marker_color) = match row.kind {
            None => (theme.background, theme.background, Hsla::transparent_black()),
            Some(ChangeKind::Delete) => (
                palette.row_del_bg,
                theme.secondary.opacity(0.4),
                palette.delete_border,
            ),
            Some(ChangeKind::Insert) => (
                theme.secondary.opacity(0.4),
                palette.row_ins_bg,
                palette.insert_border,
            ),
            Some(ChangeKind::Replace) => (
                palette.row_del_bg,
                palette.row_ins_bg,
                palette.replace_border,
            ),
            Some(ChangeKind::Moved) => (
                palette.row_mov_bg,
                palette.row_mov_bg,
                palette.moved_border,
            ),
            Some(ChangeKind::LayoutShift) => (
                palette.row_layout_bg,
                palette.row_layout_bg,
                palette.layout_border,
            ),
        };

        let left_gutter = row.left_loc.unwrap_or_else(|| "—".to_string());
        let right_gutter = row.right_loc.unwrap_or_else(|| "—".to_string());

        let left_text_el = build_highlighted_text(&row.left_segments, doc_query, palette);
        let right_text_el = build_highlighted_text(&row.right_segments, doc_query, palette);
        let linked = row.linked_change_id;

        h_flex()
            .id(SharedString::from(format!("text-row-{row_idx}")))
            .w_full()
            .border_b_1()
            .border_color(if is_selected {
                marker_color
            } else {
                theme.border.opacity(0.55)
            })
            .when(linked.is_some(), |el| el.cursor_pointer())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(cid) = linked {
                    this.select_change(cid, cx);
                }
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .bg(left_bg)
                    .border_l_2()
                    .border_color(if is_selected {
                        marker_color
                    } else if row.kind == Some(ChangeKind::Delete)
                        || row.kind == Some(ChangeKind::Replace)
                        || row.kind == Some(ChangeKind::Moved)
                    {
                        marker_color.opacity(0.7)
                    } else {
                        Hsla::transparent_black()
                    })
                    .border_r_1()
                    .border_color(theme.border)
                    .items_start()
                    .child(
                        div()
                            .w(px(54.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(left_gutter),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(left_text_el),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .bg(right_bg)
                    .border_l_2()
                    .border_color(if is_selected {
                        marker_color
                    } else if row.kind == Some(ChangeKind::Insert)
                        || row.kind == Some(ChangeKind::Replace)
                        || row.kind == Some(ChangeKind::Moved)
                    {
                        marker_color.opacity(0.7)
                    } else {
                        Hsla::transparent_black()
                    })
                    .items_start()
                    .child(
                        div()
                            .w(px(54.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(right_gutter),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(right_text_el),
                    ),
            )
    }
}

fn build_highlighted_text(
    segments: &[InlineSegment],
    doc_query: &str,
    palette: DiffPalette,
) -> AnyElement {
    if segments.is_empty() {
        return div().child(" ").into_any_element();
    }
    let mut full = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();

    for seg in segments {
        let start = full.len();
        full.push_str(&seg.text);
        let end = full.len();
        if start == end {
            continue;
        }
        match seg.style {
            SegmentStyle::Normal => {}
            SegmentStyle::Deleted => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(palette.text_del_fg),
                        background_color: Some(palette.text_del_bg),
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                ));
            }
            SegmentStyle::Inserted => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(palette.text_ins_fg),
                        background_color: Some(palette.text_ins_bg),
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                ));
            }
        }
    }

    // 叠加文档内 Ctrl+F 查找高亮（非重叠位置）
    if !doc_query.is_empty() && highlights.is_empty() {
        let lower = full.to_lowercase();
        let mut pos = 0usize;
        while let Some(rel) = lower[pos..].find(doc_query) {
            let s = pos + rel;
            let e = s + doc_query.len();
            if full.is_char_boundary(s) && full.is_char_boundary(e) {
                highlights.push((
                    s..e,
                    HighlightStyle {
                        background_color: Some(hsla(52.0 / 360.0, 0.96, 0.54, 0.45)),
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                ));
            }
            pos = e.max(pos + 1);
        }
    }

    if highlights.is_empty() {
        div().child(full).into_any_element()
    } else {
        StyledText::new(full)
            .with_highlights(highlights)
            .into_any_element()
    }
}
