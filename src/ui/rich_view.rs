use std::ops::Range;

use gpui_kit::base::{StyledExt as _, h_flex, v_flex};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diff::{BlockHighlight, ChangeKind};
use crate::doc::BlockKind;
use crate::session::ReviewState;

use super::{DiffAnyApp, DiffPalette, Side};

impl DiffAnyApp {
    /// 渲染结构化流式文档面板（DOCX / DOC / PPTX / PPT / Markdown / TXT / HTML），
    /// 支持精确字节区间内联高亮（含蓝色移动块）、Ctrl+F 原文查找高亮与右侧 Minimap 差异密度热力条。
    pub(super) fn render_rich_pane(
        &self,
        side: Side,
        palette: DiffPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.lang;
        let bg = cx.theme().background;
        let secondary = cx.theme().secondary;
        let border = cx.theme().border;
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let primary = cx.theme().primary;

        let (doc_opt, scroll_handle, title_tag, pane_id, scroll_id) = match side {
            Side::Left => (
                &self.left_doc,
                &self.left_scroll,
                lang.pick("基准文档（左）", "Baseline (Left)"),
                "rich-pane-left",
                "rich-scroll-left",
            ),
            Side::Right => (
                &self.right_doc,
                &self.right_scroll,
                lang.pick("校对文档（右）", "Target (Right)"),
                "rich-pane-right",
                "rich-scroll-right",
            ),
        };

        let Some(doc) = doc_opt else {
            return div().size_full().into_any_element();
        };
        let Some(blocks) = doc.rich_blocks() else {
            return div().size_full().into_any_element();
        };

        let block_highlights: Option<&Vec<Vec<BlockHighlight>>> = self.report.as_ref().map(|r| {
            match side {
                Side::Left => &r.left_block_highlights,
                Side::Right => &r.right_block_highlights,
            }
        });

        let total_highlights: usize = block_highlights
            .map(|v| v.iter().map(|b| b.len()).sum())
            .unwrap_or(0);

        let doc_query = self.doc_search_query.trim().to_lowercase();
        let mut block_elements: Vec<AnyElement> = Vec::with_capacity(blocks.len());
        let mut minimap_markers: Vec<(f32, ChangeKind, usize)> = Vec::new();
        let total_blocks = blocks.len().max(1) as f32;

        let side_tag = match side {
            Side::Left => "l",
            Side::Right => "r",
        };

        for block in blocks {
            let hls = block_highlights
                .and_then(|v| v.get(block.block_index))
                .map(|v| v.as_slice())
                .unwrap_or(&[]);

            if let Some(first) = hls.first() {
                minimap_markers.push((
                    block.block_index as f32 / total_blocks,
                    first.kind,
                    first.change_id,
                ));
            }

            let active_hl = hls
                .iter()
                .find(|h| self.selected_change_id == Some(h.change_id));
            let first_hl = active_hl.or_else(|| hls.first());
            let first_change_id = first_hl.map(|h| h.change_id);
            let is_selected = active_hl.is_some();

            let text_el = if (self.show_highlights && !hls.is_empty()) || !doc_query.is_empty() {
                build_block_styled_text(
                    &block.text,
                    if self.show_highlights { hls } else { &[] },
                    &doc_query,
                    self.selected_change_id,
                    &self.review,
                    self.dim_reviewed,
                    palette,
                )
            } else {
                div().child(block.text.clone()).into_any_element()
            };

            let accent_border = first_hl
                .map(|h| palette.badge_color(h.kind))
                .unwrap_or(Hsla::transparent_black());

            let block_bg = if is_selected {
                accent_border.opacity(0.11)
            } else if block.kind == BlockKind::Code {
                secondary.opacity(0.75)
            } else if block.kind == BlockKind::TableRow {
                secondary.opacity(0.35)
            } else if block.kind == BlockKind::Annotation {
                palette.moved_border.opacity(0.08)
            } else {
                Hsla::transparent_black()
            };

            let mut card = h_flex()
                .id(SharedString::from(format!(
                    "rich-blk-{side_tag}-{}",
                    block.block_index
                )))
                .w_full()
                .min_w_0()
                .overflow_x_hidden()
                .px_3()
                .py_1p5()
                .gap_2p5()
                .rounded(px(6.))
                .bg(block_bg)
                .border_l_2()
                .border_color(if is_selected {
                    accent_border
                } else if !hls.is_empty() && self.show_highlights {
                    accent_border.opacity(0.6)
                } else {
                    Hsla::transparent_black()
                })
                .items_start()
                .when(first_change_id.is_some(), |el| el.cursor_pointer())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(cid) = first_change_id {
                        this.select_change(cid, cx);
                    }
                }))
                .child(
                    div()
                        .w(px(34.))
                        .flex_shrink_0()
                        .pt(px(2.))
                        .text_xs()
                        .text_color(muted)
                        .child(format!("{}", block.block_index + 1)),
                );

            let content_box = match block.kind {
                BlockKind::SectionTitle => div()
                    .flex_1()
                    .min_w_0()
                    .pt_2()
                    .pb_1()
                    .border_b_1()
                    .border_color(border)
                    .text_base()
                    .font_semibold()
                    .text_color(primary)
                    .child(text_el),
                BlockKind::Heading(1) => div()
                    .flex_1()
                    .min_w_0()
                    .pt_1()
                    .text_xl()
                    .font_semibold()
                    .text_color(fg)
                    .child(text_el),
                BlockKind::Heading(2) => div()
                    .flex_1()
                    .min_w_0()
                    .pt_1()
                    .text_lg()
                    .font_semibold()
                    .text_color(fg)
                    .child(text_el),
                BlockKind::Heading(_) => div()
                    .flex_1()
                    .min_w_0()
                    .text_base()
                    .font_semibold()
                    .text_color(fg)
                    .child(text_el),
                BlockKind::ListItem => div()
                    .flex_1()
                    .min_w_0()
                    .pl_2()
                    .text_sm()
                    .text_color(fg)
                    .child(text_el),
                BlockKind::TableRow => div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border.opacity(0.6))
                    .text_xs()
                    .text_color(fg)
                    .child(text_el),
                BlockKind::Code => div()
                    .flex_1()
                    .min_w_0()
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(5.))
                    .text_xs()
                    .text_color(fg)
                    .child(text_el),
                BlockKind::Annotation => div()
                    .flex_1()
                    .min_w_0()
                    .px_2p5()
                    .py_1()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(palette.moved_border.opacity(0.35))
                    .text_xs()
                    .text_color(fg)
                    .child(text_el),
                BlockKind::Paragraph => div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(fg)
                    .child(text_el),
            };

            card = card.child(content_box);

            if let Some(active) = active_hl {
                card = card.child(
                    div()
                        .flex_shrink_0()
                        .px_1p5()
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(palette.badge_color(active.kind))
                        .text_color(gpui::white())
                        .text_size(px(10.))
                        .font_semibold()
                        .child(format!("#{}", active.change_id + 1)),
                );
            }

            block_elements.push(card.into_any_element());
        }

        // 右侧 Minimap 差异密度热力条
        let minimap = self.render_minimap_track(side_tag, minimap_markers, palette, cx);

        v_flex()
            .id(pane_id)
            .size_full()
            .bg(bg)
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                this.handle_dropped_paths(paths.paths(), side, window, cx);
            }))
            .child(
                h_flex()
                    .h(px(34.))
                    .w_full()
                    .px_3()
                    .bg(secondary)
                    .border_b_1()
                    .border_color(border)
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .overflow_hidden()
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(if side == Side::Left {
                                        palette.delete_border.opacity(0.18)
                                    } else {
                                        palette.insert_border.opacity(0.18)
                                    })
                                    .text_color(if side == Side::Left {
                                        palette.delete_border
                                    } else {
                                        palette.insert_border
                                    })
                                    .font_semibold()
                                    .child(title_tag),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(bg)
                                    .border_1()
                                    .border_color(border)
                                    .text_color(muted)
                                    .child(doc.format_badge()),
                            )
                            .child(
                                div()
                                    .font_medium()
                                    .text_color(fg)
                                    .truncate()
                                    .child(doc.display_name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(muted)
                            .child(lang.pick_owned(
                                format!("{} · {} 处高亮", doc.unit_count_label_lang(lang), total_highlights),
                                format!("{} · {} highlights", doc.unit_count_label_lang(lang), total_highlights),
                            )),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .overflow_hidden()
                            .child(
                                div()
                                    .id(scroll_id)
                                    .track_scroll(scroll_handle)
                                    .overflow_y_scroll()
                                    .overflow_x_hidden()
                                    .size_full()
                                    .child(
                                        v_flex()
                                            .w_full()
                                            .min_w_0()
                                            .p_4()
                                            .gap_1p5()
                                            .children(block_elements),
                                    ),
                            )
                            .vertical_scrollbar(scroll_handle),
                    )
                    .child(minimap),
            )
            .into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn build_block_styled_text(
    text: &str,
    highlights: &[BlockHighlight],
    doc_query: &str,
    selected_id: Option<usize>,
    review: &ReviewState,
    dim_reviewed: bool,
    palette: DiffPalette,
) -> AnyElement {
    let mut sorted: Vec<&BlockHighlight> = highlights.iter().collect();
    sorted.sort_by_key(|h| (h.byte_start, h.byte_end));

    let mut runs: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut cursor = 0usize;

    for h in sorted {
        let start = h.byte_start.max(cursor).min(text.len());
        let end = h.byte_end.min(text.len());
        if end <= start || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        let is_selected = selected_id == Some(h.change_id);
        let is_reviewed = review.is_reviewed(h.change_id);
        let (mut bg_col, fg_col) = match h.kind {
            ChangeKind::Replace => (palette.text_rep_bg, palette.text_rep_fg),
            ChangeKind::Insert => (palette.text_ins_bg, palette.text_ins_fg),
            ChangeKind::Delete => (palette.text_del_bg, palette.text_del_fg),
            ChangeKind::Moved => (palette.text_mov_bg, palette.text_mov_fg),
            ChangeKind::LayoutShift => (palette.text_layout_bg, palette.text_layout_fg),
        };
        if is_selected {
            bg_col = bg_col.opacity(0.62);
        } else if is_reviewed && dim_reviewed {
            bg_col = bg_col.opacity(0.14);
        }

        runs.push((
            start..end,
            HighlightStyle {
                color: Some(fg_col),
                background_color: Some(bg_col),
                font_weight: Some(FontWeight::SEMIBOLD),
                underline: is_selected.then_some(UnderlineStyle {
                    thickness: px(2.),
                    color: Some(palette.badge_color(h.kind)),
                    wavy: false,
                }),
                ..Default::default()
            },
        ));
        cursor = end;
    }

    // 当开启 Ctrl+F 查找时，为未与差异区间重叠的命中词叠加亮黄色搜索底色
    if !doc_query.is_empty() && runs.is_empty() {
        let lower = text.to_lowercase();
        let mut pos = 0usize;
        while let Some(rel) = lower[pos..].find(doc_query) {
            let s = pos + rel;
            let e = s + doc_query.len();
            if text.is_char_boundary(s) && text.is_char_boundary(e) {
                runs.push((
                    s..e,
                    HighlightStyle {
                        background_color: Some(hsla(52.0 / 360.0, 0.96, 0.54, 0.48)),
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                ));
            }
            pos = e.max(pos + 1);
        }
    }

    if runs.is_empty() {
        div().child(text.to_string()).into_any_element()
    } else {
        StyledText::new(text.to_string())
            .with_highlights(runs)
            .into_any_element()
    }
}
