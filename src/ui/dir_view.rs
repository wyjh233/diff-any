use gpui_kit::base::{StyledExt as _, h_flex, v_flex};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::{Icon, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diff::dir::DirEntryStatus;

use super::{DiffAnyApp, DiffPalette, DirFilter};

impl DiffAnyApp {
    /// 现代化文件夹递归批量比对视图：展示目录变更统计、状态筛选、高敏感计数，点击任一变更文件直达双栏校对。
    pub(super) fn render_dir_compare_view(
        &self,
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
        let primary_fg = cx.theme().primary_foreground;

        let Some(dir_report) = &self.dir_report else {
            return div().size_full().into_any_element();
        };

        let left_root = dir_report.left_root.display().to_string();
        let right_root = dir_report.right_root.display().to_string();
        let changed = dir_report.changed_files;
        let identical = dir_report.identical_files;
        let only_left = dir_report.only_left_files;
        let only_right = dir_report.only_right_files;
        let elapsed_ms = dir_report.elapsed_ms;

        let filtered_entries: Vec<_> = dir_report
            .entries
            .iter()
            .filter(|e| match self.dir_filter {
                DirFilter::All => true,
                DirFilter::Changed => e.status == DirEntryStatus::Changed,
                DirFilter::OnlyOneSide => {
                    matches!(e.status, DirEntryStatus::OnlyLeft | DirEntryStatus::OnlyRight)
                }
                DirFilter::Identical => e.status == DirEntryStatus::Identical,
            })
            .cloned()
            .collect();

        let mut row_elements: Vec<AnyElement> = Vec::with_capacity(filtered_entries.len());
        for (idx, entry) in filtered_entries.into_iter().enumerate() {
            let status_color = match entry.status {
                DirEntryStatus::Changed => palette.replace_border,
                DirEntryStatus::Identical => palette.insert_border,
                DirEntryStatus::OnlyLeft => palette.delete_border,
                DirEntryStatus::OnlyRight => palette.moved_border,
                DirEntryStatus::Error => palette.risk_color,
            };
            let status_label = match lang {
                crate::i18n::Lang::Zh => entry.status.label(),
                crate::i18n::Lang::En => entry.status.label_en(),
            };
            let can_open = entry.left_path.is_some() && entry.right_path.is_some();
            let lp = entry.left_path.clone();
            let rp = entry.right_path.clone();

            row_elements.push(
                h_flex()
                    .id(SharedString::from(format!("dir-entry-{idx}")))
                    .w_full()
                    .px_4()
                    .py_2p5()
                    .gap_3()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(border.opacity(0.6))
                    .when(can_open, |el| {
                        el.cursor_pointer().hover(|s| s.bg(secondary.opacity(0.65)))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let (Some(l), Some(r)) = (lp.clone(), rp.clone()) {
                            this.open_dir_entry_pair(l, r, window, cx);
                        }
                    }))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2p5()
                            .items_center()
                            .child(
                                Icon::new(IconName::FileText)
                                    .small()
                                    .text_color(status_color),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_medium()
                                            .text_color(fg)
                                            .truncate()
                                            .child(entry.rel_path),
                                    )
                                    .when_some(entry.error_msg, |el, msg| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.risk_color)
                                                .truncate()
                                                .child(msg),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(secondary)
                                    .text_xs()
                                    .text_color(muted)
                                    .child(entry.format_label),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(status_color.opacity(0.16))
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(status_color)
                                    .child(status_label),
                            )
                            .when(entry.total_diffs > 0, |el| {
                                el.child(
                                    div()
                                        .px_2()
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .bg(palette.replace_border.opacity(0.16))
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(palette.replace_border)
                                        .child(lang.pick_owned(
                                            format!("{} 处差异", entry.total_diffs),
                                            format!("{} diffs", entry.total_diffs),
                                        )),
                                )
                            })
                            .when(entry.high_risk_diffs > 0, |el| {
                                el.child(
                                    div()
                                        .px_2()
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .bg(palette.risk_color.opacity(0.16))
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(palette.risk_color)
                                        .child(lang.pick_owned(
                                            format!("高敏感 {}", entry.high_risk_diffs),
                                            format!("Risk {}", entry.high_risk_diffs),
                                        )),
                                )
                            })
                            .when(can_open, |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(primary)
                                        .child(lang.pick("打开校对 →", "Inspect →")),
                                )
                            }),
                    )
                    .into_any_element(),
            );
        }

        let dir_chip = |id: &'static str, label: String, target: DirFilter, cx: &mut Context<Self>| {
            let active = self.dir_filter == target;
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dir_filter = target;
                    cx.notify();
                }))
                .child(label)
        };

        v_flex()
            .size_full()
            .bg(bg)
            .child(
                v_flex()
                    .px_5()
                    .py_3()
                    .gap_2p5()
                    .bg(secondary)
                    .border_b_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .overflow_hidden()
                                    .child(Icon::new(IconName::Folder).small().text_color(primary))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .text_color(fg)
                                            .child(lang.pick("文件夹批量比对", "Directory Batch Diff")),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .truncate()
                                            .child(format!("{left_root}  ↔  {right_root}  ({elapsed_ms} ms)")),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .flex_shrink_0()
                                    .child(
                                        Button::new("export-dir-html-btn")
                                            .outline()
                                            .small()
                                            .icon(IconName::ExternalLink)
                                            .label(lang.pick("导出目录报告", "Export Dir Report"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.export_dir_report(window, cx);
                                            })),
                                    )
                                    .when(self.left_doc.is_some() && self.right_doc.is_some(), |el| {
                                        el.child(
                                            Button::new("close-dir-view-btn")
                                                .ghost()
                                                .small()
                                                .label(lang.pick("返回单文件校对", "Back to File Diff"))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.show_dir_view = false;
                                                    cx.notify();
                                                })),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(dir_chip(
                                "dir-f-all",
                                lang.pick_owned(
                                    format!("全部 ({})", dir_report.entries.len()),
                                    format!("All ({})", dir_report.entries.len()),
                                ),
                                DirFilter::All,
                                cx,
                            ))
                            .child(dir_chip(
                                "dir-f-chg",
                                lang.pick_owned(
                                    format!("有变更 ({changed})"),
                                    format!("Changed ({changed})"),
                                ),
                                DirFilter::Changed,
                                cx,
                            ))
                            .child(dir_chip(
                                "dir-f-one",
                                lang.pick_owned(
                                    format!("仅单侧 ({})", only_left + only_right),
                                    format!("One-Side ({})", only_left + only_right),
                                ),
                                DirFilter::OnlyOneSide,
                                cx,
                            ))
                            .child(dir_chip(
                                "dir-f-same",
                                lang.pick_owned(
                                    format!("一致 ({identical})"),
                                    format!("Identical ({identical})"),
                                ),
                                DirFilter::Identical,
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
                            .id("dir-diff-scroll")
                            .track_scroll(&self.dir_scroll)
                            .overflow_y_scroll()
                            .size_full()
                            .children(row_elements),
                    )
                    .vertical_scrollbar(&self.dir_scroll),
            )
            .into_any_element()
    }
}
