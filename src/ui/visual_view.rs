use gpui_kit::base::{StyledExt as _, h_flex, v_flex};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::{Icon, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diff::visual::PixelViewMode;
use crate::diff::{ChangeKind, HighlightBox};

use super::{DiffAnyApp, DiffPalette, Side};

pub const CANVAS_TOP_PADDING: f32 = 18.0;
pub const PAGE_HEADER_HEIGHT: f32 = 24.0;
pub const PAGE_CARD_GAP: f32 = 20.0;

impl DiffAnyApp {
    /// 渲染视觉文档（PDF / 图片）单侧画布：
    /// 支持按需 LRU 高清页面渲染、页眉/页脚忽略区域虚线标示、精确文字/移动高亮框及右侧 Minimap 热力条。
    pub(super) fn render_visual_pane(
        &self,
        side: Side,
        palette: DiffPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.lang;
        let is_dark = cx.theme().is_dark();
        let border = cx.theme().border;
        let secondary = cx.theme().secondary;
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let primary = cx.theme().primary;
        let (doc_opt, page_cache, rendering, scroll_handle, title_tag, pane_id, scroll_id) =
            match side {
                Side::Left => (
                    &self.left_doc,
                    &self.left_page_cache,
                    self.left_rendering,
                    &self.left_scroll,
                    lang.pick("基准文档（左）", "Baseline (Left)"),
                    "visual-pane-left",
                    "visual-scroll-left",
                ),
                Side::Right => (
                    &self.right_doc,
                    &self.right_page_cache,
                    self.right_rendering,
                    &self.right_scroll,
                    lang.pick("校对文档（右）", "Target (Right)"),
                    "visual-pane-right",
                    "visual-scroll-right",
                ),
            };

        let Some(doc) = doc_opt else {
            return div().size_full().into_any_element();
        };
        let Some(visual_pages) = doc.visual_pages() else {
            return div().size_full().into_any_element();
        };

        let highlights_by_page: Option<&Vec<Vec<HighlightBox>>> = self.report.as_ref().map(|r| {
            match side {
                Side::Left => &r.left_page_highlights,
                Side::Right => &r.right_page_highlights,
            }
        });

        let total_pane_highlights: usize = highlights_by_page
            .map(|pages| pages.iter().map(|v| v.len()).sum())
            .unwrap_or(0);

        let canvas_bg = if is_dark {
            hsla(220.0 / 360.0, 0.14, 0.11, 1.0)
        } else {
            hsla(220.0 / 360.0, 0.16, 0.92, 1.0)
        };

        let header_pct = self.diff_options.ignore_header_pct.clamp(0.0, 0.35);
        let footer_pct = self.diff_options.ignore_footer_pct.clamp(0.0, 0.35);
        let total_pages_f = visual_pages.len().max(1) as f32;
        let mut minimap_markers: Vec<(f32, ChangeKind, usize)> = Vec::new();
        let side_tag = match side {
            Side::Left => "l",
            Side::Right => "r",
        };

        let page_elements: Vec<AnyElement> = visual_pages
            .iter()
            .enumerate()
            .map(|(page_idx, vpage)| {
                let (display_w, display_h) = self.page_display_size(doc, page_idx);
                let rendered_img = page_cache.get(&page_idx).map(|p| p.image.clone());
                let page_boxes = highlights_by_page
                    .and_then(|v| v.get(page_idx))
                    .map(|v| v.as_slice())
                    .unwrap_or(&[]);

                for hbox in page_boxes {
                    let frac = (page_idx as f32 + hbox.rect.y) / total_pages_f;
                    minimap_markers.push((frac, hbox.kind, hbox.change_id));
                }

                let mut page_surface = div()
                    .relative()
                    .w(px(display_w))
                    .h(px(display_h))
                    .bg(gpui::white())
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border)
                    .shadow_md()
                    .overflow_hidden();

                if let Some(render_img) = rendered_img {
                    page_surface = page_surface.child(
                        img(ImageSource::Render(render_img))
                            .w(px(display_w))
                            .h(px(display_h))
                            .object_fit(ObjectFit::Fill),
                    );
                } else {
                    page_surface = page_surface.child(
                        v_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .text_sm()
                            .text_color(gpui::rgb(0x64748b))
                            .child(Icon::new(IconName::Loader).large())
                            .child(lang.pick_owned(
                                format!("按需高清渲染第 {} 页...", page_idx + 1),
                                format!("Rendering page {}...", page_idx + 1),
                            )),
                    );
                }

                // 可视化标示页眉/页脚忽略区域，避免用户疑惑为何某区域未参与比对
                if header_pct > 0.005 {
                    let h_px = display_h * header_pct;
                    page_surface = page_surface.child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(0.))
                            .w(px(display_w))
                            .h(px(h_px))
                            .bg(hsla(215.0 / 360.0, 0.25, 0.55, 0.14))
                            .border_b_1()
                            .border_color(hsla(215.0 / 360.0, 0.65, 0.50, 0.55))
                            .px_2()
                            .pt(px(2.))
                            .text_size(px(10.))
                            .text_color(hsla(215.0 / 360.0, 0.65, 0.35, 0.85))
                            .child(lang.pick_owned(
                                format!("已忽略页眉区域 ({:.0}%)", header_pct * 100.0),
                                format!("Ignored Header ({:.0}%)", header_pct * 100.0),
                            )),
                    );
                }
                if footer_pct > 0.005 {
                    let f_px = display_h * footer_pct;
                    page_surface = page_surface.child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .bottom(px(0.))
                            .w(px(display_w))
                            .h(px(f_px))
                            .bg(hsla(215.0 / 360.0, 0.25, 0.55, 0.14))
                            .border_t_1()
                            .border_color(hsla(215.0 / 360.0, 0.65, 0.50, 0.55))
                            .px_2()
                            .pt(px(2.))
                            .text_size(px(10.))
                            .text_color(hsla(215.0 / 360.0, 0.65, 0.35, 0.85))
                            .child(lang.pick_owned(
                                format!("已忽略页脚区域 ({:.0}%)", footer_pct * 100.0),
                                format!("Ignored Footer ({:.0}%)", footer_pct * 100.0),
                            )),
                    );
                }

                if self.show_highlights {
                    let changes_slice = self.report.as_ref().map(|r| r.changes.as_slice());
                    for (box_idx, hbox) in page_boxes.iter().enumerate() {
                        let is_selected = self.selected_change_id == Some(hbox.change_id);
                        let is_reviewed = self.review.is_reviewed(hbox.change_id);
                        let (mut fill, mut border_col) =
                            palette.colors_for_kind(hbox.kind, is_selected);

                        if is_reviewed && self.dim_reviewed && !is_selected {
                            fill = fill.opacity(0.11);
                            border_col = border_col.opacity(0.35);
                        }

                        // 高精度排版微移：在当前页面叠加“对侧原位虚线幽灵框”，直观呈现位移方向与幅度
                        let layout_detail = if hbox.kind == ChangeKind::LayoutShift {
                            changes_slice
                                .and_then(|cs| cs.get(hbox.change_id))
                                .and_then(|c| c.layout_detail.as_ref())
                        } else {
                            None
                        };
                        if let Some(detail) = layout_detail {
                            let ghost_opt = match side {
                                Side::Left => detail.ghost_right_rect,
                                Side::Right => detail.ghost_left_rect,
                            };
                            if let Some(ghost) = ghost_opt {
                                let moved_enough = (ghost.x - hbox.rect.x).abs() > 0.0005
                                    || (ghost.y - hbox.rect.y).abs() > 0.0005
                                    || (ghost.w - hbox.rect.w).abs() > 0.0005
                                    || (ghost.h - hbox.rect.h).abs() > 0.0005;
                                if moved_enough {
                                    let gx = (ghost.x * display_w).max(0.0);
                                    let gy = (ghost.y * display_h).max(0.0);
                                    let gw = (ghost.w * display_w).max(6.0);
                                    let gh = (ghost.h * display_h).max(8.0);
                                    page_surface = page_surface.child(
                                        div()
                                            .absolute()
                                            .left(px(gx))
                                            .top(px(gy))
                                            .w(px(gw))
                                            .h(px(gh))
                                            .rounded(px(3.))
                                            .border_1()
                                            .border_dashed()
                                            .border_color(if is_selected {
                                                palette.layout_border
                                            } else {
                                                palette.layout_border.opacity(0.55)
                                            })
                                            .bg(if is_selected {
                                                palette.layout_border.opacity(0.08)
                                            } else {
                                                gpui::transparent_black()
                                            }),
                                    );
                                }
                            }
                        }

                        let left_px = (hbox.rect.x * display_w).max(0.0);
                        let top_px = (hbox.rect.y * display_h).max(0.0);
                        let width_px = (hbox.rect.w * display_w).max(6.0);
                        let height_px = (hbox.rect.h * display_h).max(10.0);
                        let change_id = hbox.change_id;

                        let mut overlay = div()
                            .id(SharedString::from(format!(
                                "hl-{side_tag}-{page_idx}-{box_idx}-{change_id}"
                            )))
                            .absolute()
                            .left(px(left_px))
                            .top(px(top_px))
                            .w(px(width_px))
                            .h(px(height_px))
                            .rounded(px(3.))
                            .bg(fill)
                            .border_color(border_col)
                            .cursor_pointer()
                            .hover(|s| s.border_2())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_change(change_id, cx);
                            }));

                        if is_selected {
                            overlay = overlay.border_2().shadow_sm();
                            let badge_top = if top_px >= 18.0 {
                                px(-17.)
                            } else {
                                px(height_px + 2.)
                            };
                            let badge_label = if let Some(detail) = layout_detail {
                                format!("#{} · {}", change_id + 1, detail.compact_delta_badge())
                            } else {
                                format!("#{}", change_id + 1)
                            };
                            overlay = overlay.child(
                                div()
                                    .absolute()
                                    .left(px(0.))
                                    .top(badge_top)
                                    .px_1()
                                    .py(px(1.))
                                    .rounded(px(3.))
                                    .bg(border_col)
                                    .text_color(gpui::white())
                                    .text_size(px(10.))
                                    .font_semibold()
                                    .line_height(px(12.))
                                    .whitespace_nowrap()
                                    .child(badge_label),
                            );
                        } else {
                            overlay = overlay.border_1();
                        }

                        page_surface = page_surface.child(overlay);
                    }
                }

                v_flex()
                    .items_center()
                    .gap_1()
                    .child(
                        h_flex()
                            .w(px(display_w))
                            .h(px(PAGE_HEADER_HEIGHT))
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(muted)
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(lang.pick_owned(
                                        format!("第 {} 页 / 共 {} 页", page_idx + 1, visual_pages.len()),
                                        format!("Page {} / {}", page_idx + 1, visual_pages.len()),
                                    ))
                                    .when(vpage.ocr_applied, |hdr| {
                                        hdr.child(
                                            div()
                                                .px_1p5()
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(primary.opacity(0.16))
                                                .text_color(primary)
                                                .font_medium()
                                                .child("PP-OCRv6"),
                                        )
                                    }),
                            )
                            .when(!page_boxes.is_empty(), |hdr| {
                                hdr.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(secondary)
                                        .text_color(fg)
                                        .child(lang.pick_owned(
                                            format!("{} 处高亮", page_boxes.len()),
                                            format!("{} highlights", page_boxes.len()),
                                        )),
                                )
                            }),
                    )
                    .child(page_surface)
                    .into_any_element()
            })
            .collect();

        let minimap = self.render_minimap_track(side_tag, minimap_markers, palette, cx);

        v_flex()
            .id(pane_id)
            .size_full()
            .bg(canvas_bg)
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
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_shrink_0()
                            .text_color(muted)
                            .when(rendering, |el| el.child(lang.pick("渲染中...", "Rendering...")))
                            .child(lang.pick_owned(
                                format!("{} · {} 处高亮", doc.unit_count_label_lang(lang), total_pane_highlights),
                                format!("{} · {} highlights", doc.unit_count_label_lang(lang), total_pane_highlights),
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
                            .min_h_0()
                            .h_full()
                            .child(
                                v_flex()
                                    .id(scroll_id)
                                    .track_scroll(scroll_handle)
                                    .overflow_scroll()
                                    .size_full()
                                    .pt(px(CANVAS_TOP_PADDING))
                                    .pb(px(36.))
                                    .px_5()
                                    .gap(px(PAGE_CARD_GAP))
                                    .items_center()
                                    .children(page_elements),
                            )
                            .vertical_scrollbar(scroll_handle)
                            .horizontal_scrollbar(scroll_handle),
                    )
                    .child(minimap),
            )
            .into_any_element()
    }

    /// 视觉像素级比对视图（红蓝叠图 Overlay / 差异热区 Heatmap / 滑动卷帘 Curtain），
    /// 精准捕获公章、签名、LOGO、插图与排版微移等纯视觉改动。
    pub(super) fn render_pixel_compare_view(
        &self,
        palette: DiffPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.lang;
        let is_dark = cx.theme().is_dark();
        let border = cx.theme().border;
        let secondary = cx.theme().secondary;
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let primary = cx.theme().primary;
        let primary_fg = cx.theme().primary_foreground;

        let (Some(left_doc), Some(right_doc)) = (&self.left_doc, &self.right_doc) else {
            return div().size_full().into_any_element();
        };

        let paired_pages = left_doc.page_count().min(right_doc.page_count());
        let canvas_bg = if is_dark {
            hsla(220.0 / 360.0, 0.14, 0.11, 1.0)
        } else {
            hsla(220.0 / 360.0, 0.16, 0.92, 1.0)
        };

        let mode = self.pixel_view_mode;
        let curtain_pct = self.curtain_split_pct.clamp(0.05, 0.95);

        let mode_btn = |id: &'static str, label: &'static str, target: PixelViewMode, cx: &mut Context<Self>| {
            let active = mode == target;
            div()
                .id(id)
                .px_2p5()
                .py_1()
                .rounded(px(6.))
                .text_xs()
                .cursor_pointer()
                .bg(if active { primary } else { bg })
                .border_1()
                .border_color(if active { primary } else { border })
                .text_color(if active { primary_fg } else { fg })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.pixel_view_mode = target;
                    this.ensure_pixel_diffs_computed(window, cx);
                    cx.notify();
                }))
                .child(label)
        };

        let mut page_cards: Vec<AnyElement> = Vec::with_capacity(paired_pages);
        for page_idx in 0..paired_pages {
            let (display_w, display_h) = self.page_display_size(left_doc, page_idx);
            let p_diff = self.pixel_diffs.get(&page_idx);

            let header_text = if let Some(pd) = p_diff {
                let align_desc_zh = if pd.auto_aligned {
                    format!("自动配准 ({:+}, {:+}) px", pd.alignment_shift.0, pd.alignment_shift.1)
                } else {
                    "锁定绝对坐标".to_string()
                };
                let align_desc_en = if pd.auto_aligned {
                    format!("auto-shift ({:+}, {:+}) px", pd.alignment_shift.0, pd.alignment_shift.1)
                } else {
                    "locked coordinates".to_string()
                };
                let mode_tag_zh = if pd.strict_precision { "高精" } else { "标准" };
                let mode_tag_en = if pd.strict_precision { "Strict" } else { "Std" };
                lang.pick_owned(
                    format!(
                        "第 {} 页 [{} {}×{}] · 像素变化 {:.3}% ({}/{}) · {} 处视觉变更区 · {}",
                        page_idx + 1,
                        mode_tag_zh,
                        pd.analyzed_size.0,
                        pd.analyzed_size.1,
                        pd.changed_percent,
                        pd.changed_pixels,
                        pd.total_pixels,
                        pd.regions.len(),
                        align_desc_zh
                    ),
                    format!(
                        "Page {} [{} {}×{}] · {:.3}% ({}/{}) changed · {} regions · {}",
                        page_idx + 1,
                        mode_tag_en,
                        pd.analyzed_size.0,
                        pd.analyzed_size.1,
                        pd.changed_percent,
                        pd.changed_pixels,
                        pd.total_pixels,
                        pd.regions.len(),
                        align_desc_en
                    ),
                )
            } else {
                lang.pick_owned(
                    format!("第 {} 页 · 正在计算像素差分...", page_idx + 1),
                    format!("Page {} · Computing pixel diff...", page_idx + 1),
                )
            };

            let mut surface = div()
                .relative()
                .w(px(display_w))
                .h(px(display_h))
                .bg(gpui::white())
                .rounded(px(4.))
                .border_1()
                .border_color(border)
                .shadow_md()
                .overflow_hidden();

            if let Some(pd) = p_diff {
                match mode {
                    PixelViewMode::RedBlueOverlay | PixelViewMode::TextHighlights => {
                        surface = surface.child(
                            img(ImageSource::Render(pd.overlay_image.clone()))
                                .w(px(display_w))
                                .h(px(display_h))
                                .object_fit(ObjectFit::Fill),
                        );
                    }
                    PixelViewMode::Heatmap => {
                        surface = surface.child(
                            img(ImageSource::Render(pd.heatmap_image.clone()))
                                .w(px(display_w))
                                .h(px(display_h))
                                .object_fit(ObjectFit::Fill),
                        );
                        for region in &pd.regions {
                            surface = surface.child(
                                div()
                                    .absolute()
                                    .left(px(region.rect.x * display_w))
                                    .top(px(region.rect.y * display_h))
                                    .w(px((region.rect.w * display_w).max(8.0)))
                                    .h(px((region.rect.h * display_h).max(8.0)))
                                    .rounded(px(3.))
                                    .border_2()
                                    .border_color(palette.risk_color)
                                    .bg(palette.risk_color.opacity(0.08)),
                            );
                        }
                    }
                    PixelViewMode::Curtain => {
                        let split_x = display_w * curtain_pct;
                        // 底层：右侧配准后图像
                        surface = surface
                            .child(
                                img(ImageSource::Render(pd.right_aligned.clone()))
                                    .w(px(display_w))
                                    .h(px(display_h))
                                    .object_fit(ObjectFit::Fill),
                            )
                            // 顶层左侧裁剪框：左侧图像
                            .child(
                                div()
                                    .absolute()
                                    .left(px(0.))
                                    .top(px(0.))
                                    .w(px(split_x))
                                    .h(px(display_h))
                                    .overflow_hidden()
                                    .child(
                                        img(ImageSource::Render(pd.left_aligned.clone()))
                                            .w(px(display_w))
                                            .h(px(display_h))
                                            .object_fit(ObjectFit::Fill),
                                    ),
                            )
                            // 卷帘亮蓝分隔线
                            .child(
                                div()
                                    .absolute()
                                    .left(px((split_x - 1.5).max(0.0)))
                                    .top(px(0.))
                                    .w(px(3.))
                                    .h(px(display_h))
                                    .bg(primary)
                                    .shadow_sm(),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(px(10.))
                                    .top(px(10.))
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(palette.delete_border.opacity(0.85))
                                    .text_color(gpui::white())
                                    .text_xs()
                                    .font_semibold()
                                    .child(lang.pick("基准（左）", "Left")),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .right(px(10.))
                                    .top(px(10.))
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(palette.insert_border.opacity(0.85))
                                    .text_color(gpui::white())
                                    .text_xs()
                                    .font_semibold()
                                    .child(lang.pick("校对（右）", "Right")),
                            );
                    }
                }
            } else {
                surface = surface.child(
                    v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .text_sm()
                        .text_color(muted)
                        .child(Icon::new(IconName::Loader).large())
                        .child(lang.pick("正在执行像素配准与差分...", "Aligning & computing pixel diff...")),
                );
            }

            page_cards.push(
                v_flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .w(px(display_w))
                            .text_xs()
                            .text_color(muted)
                            .child(header_text),
                    )
                    .child(surface)
                    .into_any_element(),
            );
        }

        v_flex()
            .size_full()
            .bg(canvas_bg)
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
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(mode_btn(
                                "px-mode-overlay",
                                lang.pick("红蓝叠图", "Red/Blue Overlay"),
                                PixelViewMode::RedBlueOverlay,
                                cx,
                            ))
                            .child(mode_btn(
                                "px-mode-heatmap",
                                lang.pick("差异热区框", "Heatmap Regions"),
                                PixelViewMode::Heatmap,
                                cx,
                            ))
                            .child(mode_btn(
                                "px-mode-curtain",
                                lang.pick("滑动卷帘对比", "Curtain Split"),
                                PixelViewMode::Curtain,
                                cx,
                            ))
                            .child(div().w(px(1.)).h(px(18.)).bg(border).mx_1())
                            .child({
                                let strict = self.pixel_diff_options.strict_precision;
                                div()
                                    .id("px-strict-toggle")
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .text_xs()
                                    .cursor_pointer()
                                    .bg(if strict {
                                        palette.layout_border
                                    } else {
                                        bg
                                    })
                                    .border_1()
                                    .border_color(if strict {
                                        palette.layout_border
                                    } else {
                                        border
                                    })
                                    .text_color(if strict { gpui::white() } else { fg })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let next = !this.pixel_diff_options.strict_precision;
                                        this.pixel_diff_options = if next {
                                            crate::diff::visual::PixelDiffOptions::strict_pdf()
                                        } else {
                                            crate::diff::visual::PixelDiffOptions::standard()
                                        };
                                        this.pixel_diffs.clear();
                                        this.ensure_pixel_diffs_computed(window, cx);
                                        cx.notify();
                                    }))
                                    .child(lang.pick("高精 216 DPI", "Strict 216 DPI"))
                            })
                            .child({
                                let auto_align = self.pixel_diff_options.auto_align;
                                div()
                                    .id("px-align-toggle")
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .text_xs()
                                    .cursor_pointer()
                                    .bg(if !auto_align {
                                        primary.opacity(0.16)
                                    } else {
                                        bg
                                    })
                                    .border_1()
                                    .border_color(if !auto_align { primary } else { border })
                                    .text_color(if !auto_align { primary } else { fg })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pixel_diff_options.auto_align =
                                            !this.pixel_diff_options.auto_align;
                                        this.pixel_diffs.clear();
                                        this.ensure_pixel_diffs_computed(window, cx);
                                        cx.notify();
                                    }))
                                    .child(if auto_align {
                                        lang.pick("自动配准: 开", "Auto-Align: On")
                                    } else {
                                        lang.pick("锁定绝对坐标", "Locked Coords")
                                    })
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .when(mode == PixelViewMode::Curtain, |bar| {
                                bar.child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(lang.pick_owned(
                                            format!("卷帘位置 {:.0}%", curtain_pct * 100.0),
                                            format!("Split {:.0}%", curtain_pct * 100.0),
                                        )),
                                )
                                .child(
                                    Button::new("curtain-left")
                                        .outline()
                                        .xsmall()
                                        .label("◀")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.curtain_split_pct = (this.curtain_split_pct - 0.1).clamp(0.05, 0.95);
                                            cx.notify();
                                        })),
                                )
                                .children([0.2f32, 0.5, 0.8].into_iter().map(|p| {
                                    Button::new(SharedString::from(format!("curtain-p-{}", (p * 100.0) as i32)))
                                        .ghost()
                                        .xsmall()
                                        .label(format!("{}%", (p * 100.0) as i32))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.curtain_split_pct = p;
                                            cx.notify();
                                        }))
                                }))
                                .child(
                                    Button::new("curtain-right")
                                        .outline()
                                        .xsmall()
                                        .label("▶")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.curtain_split_pct = (this.curtain_split_pct + 0.1).clamp(0.05, 0.95);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(mode != PixelViewMode::Curtain, |bar| {
                                bar.child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(lang.pick(
                                            "红色 = 基准独有 / 蓝青 = 校对新增（自动识别公章、签名、插图与微移）",
                                            "Red = Left Only / Cyan = Right Added (detects stamps, signatures & graphics)",
                                        )),
                                )
                            }),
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
                            .id("pixel-diff-scroll")
                            .track_scroll(&self.pixel_scroll)
                            .overflow_scroll()
                            .size_full()
                            .pt(px(CANVAS_TOP_PADDING))
                            .pb(px(36.))
                            .px_5()
                            .gap(px(PAGE_CARD_GAP))
                            .items_center()
                            .children(page_cards),
                    )
                    .vertical_scrollbar(&self.pixel_scroll)
                    .horizontal_scrollbar(&self.pixel_scroll),
            )
            .into_any_element()
    }

    /// 右侧 14px Minimap 差异密度热力条（点击任意刻度直接跳转至该差异）。
    pub(super) fn render_minimap_track(
        &self,
        tag: &'static str,
        markers: Vec<(f32, ChangeKind, usize)>,
        palette: DiffPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let border = cx.theme().border;
        let bg = cx.theme().secondary.opacity(0.6);

        let mut dots: Vec<AnyElement> = Vec::with_capacity(markers.len().min(220));
        for (idx, (frac, kind, cid)) in markers.into_iter().take(220).enumerate() {
            let color = palette.badge_color(kind);
            let is_sel = self.selected_change_id == Some(cid);
            dots.push(
                div()
                    .id(SharedString::from(format!("mm-{tag}-{idx}-{cid}")))
                    .absolute()
                    .left(px(2.))
                    .top(relative(frac.clamp(0.0, 0.985)))
                    .w(px(10.))
                    .h(px(if is_sel { 6. } else { 3. }))
                    .rounded(px(1.5))
                    .bg(if is_sel { color } else { color.opacity(0.75) })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_change(cid, cx);
                    }))
                    .into_any_element(),
            );
        }

        div()
            .relative()
            .w(px(14.))
            .h_full()
            .flex_shrink_0()
            .bg(bg)
            .border_l_1()
            .border_color(border)
            .children(dots)
            .into_any_element()
    }
}
