use gpui_kit::base::{StyledExt as _, h_flex, v_flex};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::{Icon, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diff::{ChangeKind, DiffChange};
use crate::i18n::Lang;
use crate::session::ReviewDecision;

use super::{DiffAnyApp, DiffFilter, DiffPalette};

impl DiffAnyApp {
    pub(super) fn render_sidebar(
        &self,
        palette: DiffPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let lang = self.lang;
        let sidebar_bg = cx.theme().sidebar;
        let border = cx.theme().border;
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let secondary = cx.theme().secondary;
        let primary = cx.theme().primary;

        let stats = self.report.as_ref().map(|r| r.stats).unwrap_or_default();
        let reviewed_count = self.review.reviewed_count();
        let progress_ratio = if stats.total == 0 {
            1.0
        } else {
            (reviewed_count as f32 / stats.total as f32).clamp(0.0, 1.0)
        };

        let filtered_ids = self.filtered_change_ids();
        let report_changes: Vec<DiffChange> = self
            .report
            .as_ref()
            .map(|r| {
                filtered_ids
                    .iter()
                    .filter_map(|&id| r.changes.get(id).cloned())
                    .collect()
            })
            .unwrap_or_default();

        let cards_empty = report_changes.is_empty();
        let mut card_elements: Vec<AnyElement> = Vec::with_capacity(report_changes.len());
        for change in report_changes {
            card_elements.push(
                self.render_change_card(change, palette, cx)
                    .into_any_element(),
            );
        }

        let selected_id = self.selected_change_id;

        v_flex()
            .size_full()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(border)
            .child(
                v_flex()
                    .p_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(fg)
                                    .child(lang.pick_owned(
                                        format!("差异清单 ({})", stats.total),
                                        format!("Changes ({})", stats.total),
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(lang.pick_owned(
                                        format!("已核对 {reviewed_count}/{}", stats.total),
                                        format!("Reviewed {reviewed_count}/{}", stats.total),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .h(px(4.))
                            .w_full()
                            .rounded(px(2.))
                            .bg(secondary)
                            .overflow_hidden()
                            .child(div().h_full().w(relative(progress_ratio)).bg(primary)),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(stat_pill(
                                lang.pick("改", "Mod"),
                                stats.replaced,
                                palette.replace_border,
                                secondary,
                            ))
                            .child(stat_pill(
                                lang.pick("增", "Ins"),
                                stats.inserted,
                                palette.insert_border,
                                secondary,
                            ))
                            .child(stat_pill(
                                lang.pick("删", "Del"),
                                stats.deleted,
                                palette.delete_border,
                                secondary,
                            ))
                            .child(stat_pill(
                                lang.pick("移", "Mov"),
                                stats.moved,
                                palette.moved_border,
                                secondary,
                            ))
                            .when(
                                stats.layout_shifted > 0 || self.diff_options.precision_pdf_layout,
                                |row| {
                                    row.child(stat_pill(
                                        lang.pick("偏", "Lay"),
                                        stats.layout_shifted,
                                        palette.layout_border,
                                        secondary,
                                    ))
                                },
                            )
                            .child(stat_pill(
                                lang.pick("敏", "Risk"),
                                stats.high_risk,
                                palette.risk_color,
                                secondary,
                            )),
                    )
                    .child(
                        Input::new(&self.search_input)
                            .small()
                            .cleanable(true)
                            .prefix(Icon::new(IconName::Search).xsmall()),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .child(self.filter_chip(lang.pick("全部", "All"), DiffFilter::All, cx))
                            .child(self.filter_chip(
                                lang.pick("高敏感", "High-Risk"),
                                DiffFilter::HighRisk,
                                cx,
                            ))
                            .child(self.filter_chip(lang.pick("修改", "Mod"), DiffFilter::Replace, cx))
                            .child(self.filter_chip(lang.pick("新增", "Ins"), DiffFilter::Insert, cx))
                            .child(self.filter_chip(lang.pick("删除", "Del"), DiffFilter::Delete, cx))
                            .child(self.filter_chip(lang.pick("移动", "Mov"), DiffFilter::Moved, cx))
                            .when(
                                stats.layout_shifted > 0 || self.diff_options.precision_pdf_layout,
                                |row| {
                                    row.child(self.filter_chip(
                                        lang.pick("排版微移", "Layout"),
                                        DiffFilter::LayoutShift,
                                        cx,
                                    ))
                                },
                            )
                            .child(self.filter_chip(
                                lang.pick("待核对", "Pending"),
                                DiffFilter::Unreviewed,
                                cx,
                            ))
                            .child(self.filter_chip(
                                lang.pick("需退回", "Rejected"),
                                DiffFilter::Rejected,
                                cx,
                            )),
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
                            .id("diff-sidebar-scroll")
                            .track_scroll(&self.sidebar_scroll)
                            .overflow_y_scroll()
                            .size_full()
                            .p_2()
                            .gap_2()
                            .when(cards_empty, |list| {
                                list.child(
                                    v_flex()
                                        .py_10()
                                        .px_4()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Icon::new(IconName::CircleCheck)
                                                .large()
                                                .text_color(muted),
                                        )
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(muted)
                                                .text_center()
                                                .child(if stats.total == 0 {
                                                    lang.pick(
                                                        "两份文档内容完全一致，未发现差异。",
                                                        "Documents are identical under current rules.",
                                                    )
                                                } else {
                                                    lang.pick(
                                                        "当前筛选条件下没有匹配的差异项。",
                                                        "No changes match the current filter.",
                                                    )
                                                }),
                                        ),
                                )
                            })
                            .children(card_elements),
                    )
                    .vertical_scrollbar(&self.sidebar_scroll),
            )
            // 底部选中差异审阅批注栏
            .when_some(selected_id, |bar, cid| {
                bar.child(
                    v_flex()
                        .p_2p5()
                        .gap_1p5()
                        .bg(cx.theme().background)
                        .border_t_1()
                        .border_color(border)
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(fg)
                                        .child(lang.pick_owned(
                                            format!("差异 #{} 审阅备注", cid + 1),
                                            format!("Review Note for #{}", cid + 1),
                                        )),
                                )
                                .child(
                                    Button::new("save-note-btn")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Check)
                                        .label(lang.pick("保存", "Save"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.commit_active_note(cx);
                                        })),
                                ),
                        )
                        .child(Input::new(&self.note_input).small().cleanable(true)),
                )
            })
    }

    fn filter_chip(
        &self,
        label: &'static str,
        target: DiffFilter,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.filter == target;
        let theme = cx.theme();
        div()
            .id(SharedString::from(format!("filter-chip-{target:?}")))
            .px_2()
            .py_0p5()
            .rounded(px(5.))
            .text_xs()
            .cursor_pointer()
            .bg(if active { theme.primary } else { theme.secondary })
            .text_color(if active {
                theme.primary_foreground
            } else {
                theme.muted_foreground
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.filter = target;
                cx.notify();
            }))
            .child(label)
    }

    fn render_change_card(
        &self,
        change: DiffChange,
        palette: DiffPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let lang = self.lang;
        let theme = cx.theme();
        let is_selected = self.selected_change_id == Some(change.id);
        let decision = self.review.decision(change.id);
        let is_reviewed = decision != ReviewDecision::Pending;
        let note_preview = self.review.note(change.id).to_string();
        let badge_color = palette.badge_color(change.kind);
        let change_id = change.id;

        let card_bg = if is_selected {
            theme.accent
        } else {
            theme.background
        };
        let border_col = if is_selected {
            badge_color
        } else if decision == ReviewDecision::Rejected {
            palette.risk_color
        } else {
            theme.border
        };

        let kind_text = match (lang, change.kind, change.moved_similarity, &change.layout_detail) {
            (Lang::Zh, ChangeKind::Moved, Some(sim), _) => format!("移动 {:.0}%", sim * 100.0),
            (Lang::En, ChangeKind::Moved, Some(sim), _) => format!("Moved {:.0}%", sim * 100.0),
            (Lang::Zh, ChangeKind::LayoutShift, _, Some(detail)) => {
                detail.target.label_zh().to_string()
            }
            (Lang::En, ChangeKind::LayoutShift, _, Some(detail)) => {
                detail.target.label_en().to_string()
            }
            (Lang::Zh, k, _, _) => k.label().to_string(),
            (Lang::En, k, _, _) => k.label_en().to_string(),
        };

        let copy_payload = if change.old_text.is_empty() {
            change.new_text.clone()
        } else if change.new_text.is_empty() {
            change.old_text.clone()
        } else {
            format!("- {}\n+ {}", change.old_text, change.new_text)
        };

        let risk_pills: Vec<AnyElement> = change
            .risks
            .iter()
            .map(|r| {
                let lbl = match lang {
                    Lang::Zh => r.label(),
                    Lang::En => r.label_en(),
                };
                div()
                    .px_1()
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(palette.risk_color.opacity(0.16))
                    .text_size(px(10.))
                    .font_semibold()
                    .text_color(palette.risk_color)
                    .child(lbl)
                    .into_any_element()
            })
            .collect();

        v_flex()
            .id(SharedString::from(format!("diff-card-{change_id}")))
            .w_full()
            .p_2p5()
            .gap_1p5()
            .rounded(px(8.))
            .bg(card_bg)
            .border_1()
            .border_color(border_col)
            .cursor_pointer()
            .when(is_reviewed && !is_selected, |el| el.opacity(0.72))
            .hover(|s| s.border_color(badge_color))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_change_with_window(change_id, window, cx);
            }))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .overflow_hidden()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("#{}", change_id + 1)),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(badge_color.opacity(0.16))
                                    .text_xs()
                                    .font_medium()
                                    .text_color(badge_color)
                                    .child(kind_text),
                            )
                            .children(risk_pills)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(change.location_label),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_0p5()
                            .flex_shrink_0()
                            .child(
                                Button::new(SharedString::from(format!("copy-diff-{change_id}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Copy)
                                    .tooltip(lang.pick("复制差异内容", "Copy diff text"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.copy_text_to_clipboard(&copy_payload, window, cx);
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("approve-diff-{change_id}")))
                                    .ghost()
                                    .xsmall()
                                    .toggled(decision == ReviewDecision::Approved)
                                    .icon(IconName::ThumbsUp)
                                    .tooltip(lang.pick("标记为已通过", "Mark Approved"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.review.toggle_approved(change_id);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("reject-diff-{change_id}")))
                                    .ghost()
                                    .xsmall()
                                    .toggled(decision == ReviewDecision::Rejected)
                                    .icon(IconName::ThumbsDown)
                                    .tooltip(lang.pick("标记为需退回", "Mark Rejected"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let next = if this.review.decision(change_id)
                                            == ReviewDecision::Rejected
                                        {
                                            ReviewDecision::Pending
                                        } else {
                                            ReviewDecision::Rejected
                                        };
                                        this.review.set_decision(change_id, next);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .when(change.kind == ChangeKind::LayoutShift, |card| {
                card.when(!change.old_text.is_empty(), |c| {
                    c.child(
                        div()
                            .w_full()
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .bg(theme.secondary)
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(preview_text(&change.old_text, 80)),
                    )
                })
                .when(!change.new_text.is_empty(), |c| {
                    c.child(
                        div()
                            .w_full()
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .bg(palette.text_layout_bg)
                            .text_xs()
                            .font_medium()
                            .text_color(palette.text_layout_fg)
                            .child(preview_text(&change.new_text, 96)),
                    )
                })
            })
            .when(
                change.kind != ChangeKind::LayoutShift && !change.old_text.is_empty(),
                |card| {
                    card.child(
                        div()
                            .w_full()
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .bg(palette.text_del_bg)
                            .text_xs()
                            .text_color(palette.text_del_fg)
                            .child(format!("- {}", preview_text(&change.old_text, 80))),
                    )
                },
            )
            .when(
                change.kind != ChangeKind::LayoutShift && !change.new_text.is_empty(),
                |card| {
                    card.child(
                        div()
                            .w_full()
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .bg(palette.text_ins_bg)
                            .text_xs()
                            .text_color(palette.text_ins_fg)
                            .child(format!("+ {}", preview_text(&change.new_text, 80))),
                    )
                },
            )
            .when(!note_preview.is_empty(), |card| {
                card.child(
                    div()
                        .w_full()
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .bg(palette.moved_border.opacity(0.12))
                        .border_l_2()
                        .border_color(palette.moved_border)
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(format!("✎ {note_preview}")),
                )
            })
            .when(
                change.kind != ChangeKind::LayoutShift
                    && (!change.context_before.is_empty() || !change.context_after.is_empty()),
                |card| {
                    let ctx = if change.context_after.is_empty() {
                        change.context_before
                    } else {
                        format!(
                            "…{} [{}] {}…",
                            change.context_before,
                            match change.kind {
                                ChangeKind::Insert => "+",
                                ChangeKind::Delete => "-",
                                ChangeKind::Moved => "↕",
                                ChangeKind::Replace => "⇄",
                                ChangeKind::LayoutShift => "⤢",
                            },
                            change.context_after
                        )
                    };
                    card.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(ctx),
                    )
                },
            )
    }
}

fn stat_pill(label: &'static str, count: usize, color: Hsla, bg: Hsla) -> impl IntoElement {
    h_flex()
        .flex_1()
        .px_1p5()
        .py_1()
        .rounded(px(6.))
        .bg(bg)
        .items_center()
        .justify_between()
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .child(div().size(px(6.)).rounded(px(2.)).bg(color))
                .child(div().text_size(px(11.)).child(label)),
        )
        .child(
            div()
                .text_size(px(11.))
                .font_semibold()
                .text_color(color)
                .child(count.to_string()),
        )
}

fn preview_text(text: &str, max_chars: usize) -> String {
    let cleaned = text.replace('\n', " ");
    let chars: Vec<char> = cleaned.chars().collect();
    if chars.len() <= max_chars {
        cleaned
    } else {
        let prefix: String = chars[..max_chars].iter().collect();
        format!("{prefix}…")
    }
}
