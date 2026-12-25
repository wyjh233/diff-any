use gpui_kit::base::{StyledExt as _, h_flex, v_flex};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::{Disableable as _, Icon, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diff::visual::PixelViewMode;
use crate::doc::DocFormat;

use super::{DiffAnyApp, ExportKind, Side, ViewMode};

impl DiffAnyApp {
    pub(super) fn render_toolbar(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let lang = self.lang;
        let theme = cx.theme();
        let is_dark = theme.is_dark();

        let left_label = self
            .left_doc
            .as_ref()
            .map(|d| truncate_name(&d.display_name, 14))
            .unwrap_or_else(|| lang.pick("基准（左）", "Left Doc").to_string());
        let right_label = self
            .right_doc
            .as_ref()
            .map(|d| truncate_name(&d.display_name, 14))
            .unwrap_or_else(|| lang.pick("校对（右）", "Right Doc").to_string());

        let filtered = self.filtered_change_ids();
        let nav_text = if filtered.is_empty() {
            "0 / 0".to_string()
        } else {
            let pos = self
                .selected_change_id
                .and_then(|id| filtered.iter().position(|&x| x == id))
                .map(|i| i + 1)
                .unwrap_or(0);
            format!("{pos} / {}", filtered.len())
        };

        let both_visual = self.both_visual_sides();
        let active_tab = match self.view_mode {
            ViewMode::SmartCompare => 0,
            ViewMode::TextDiff => 1,
            ViewMode::PixelDiff => 2,
        };
        let primary_tab_label = if self.is_table_mode() {
            lang.pick("表格对比", "Table")
        } else {
            lang.pick("智能对照", "Smart")
        };

        let has_report = self.report.is_some();
        let has_any_pdf = self
            .left_doc
            .as_ref()
            .is_some_and(|d| d.format == DocFormat::Pdf)
            || self
                .right_doc
                .as_ref()
                .is_some_and(|d| d.format == DocFormat::Pdf);
        let show_visual_controls = (self.view_mode == ViewMode::SmartCompare
            && !self.is_table_mode()
            && self.has_any_visual_side())
            || self.view_mode == ViewMode::PixelDiff;
        let zoom_pct = format!("{}%", (self.zoom * 100.0).round() as i32);

        let opts = self.diff_options.clone();
        let force_ocr = self.force_ocr;
        let use_ocr_cache = self.use_ocr_cache;
        let show_hl = self.show_highlights;
        let dim_rev = self.dim_reviewed;
        let entity = cx.entity().clone();
        let entity_exp = cx.entity().clone();
        let entity_clip = cx.entity().clone();
        let regex_input = self.regex_input.clone();
        let left_range_input = self.left_range_input.clone();
        let right_range_input = self.right_range_input.clone();

        h_flex()
            .h(px(48.))
            .w_full()
            .px_3()
            .gap_2()
            .bg(theme.title_bar)
            .border_b_1()
            .border_color(theme.border)
            .items_center()
            .justify_between()
            // 左侧：品牌 + 文件/文件夹/剪贴板输入
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Button::new("toggle-sidebar-btn")
                            .ghost()
                            .small()
                            .icon(if self.show_sidebar {
                                IconName::PanelLeftClose
                            } else {
                                IconName::PanelLeftOpen
                            })
                            .tooltip(lang.pick("展开/收起差异列表 (Ctrl+B)", "Toggle Sidebar (Ctrl+B)"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_sidebar = !this.show_sidebar;
                                cx.notify();
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .pr_1p5()
                            .child(Icon::new(IconName::FileText).small().text_color(theme.primary))
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child("DiffAny"),
                            ),
                    )
                    .child(
                        Button::new("open-left-btn")
                            .outline()
                            .small()
                            .icon(IconName::FolderOpen)
                            .label(left_label)
                            .loading(self.left_loading)
                            .tooltip(
                                self.left_doc
                                    .as_ref()
                                    .map(|d| format!("{} ({})", d.path.display(), d.format_badge()))
                                    .unwrap_or_else(|| {
                                        lang.pick("打开左侧基准文档或图片", "Open Left Baseline Document")
                                            .to_string()
                                    }),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.prompt_open_file(Side::Left, window, cx);
                            })),
                    )
                    .child(
                        Button::new("swap-docs-btn")
                            .ghost()
                            .small()
                            .icon(IconName::Replace)
                            .tooltip(lang.pick("交换左右文档", "Swap Left & Right"))
                            .disabled(self.left_doc.is_none() && self.right_doc.is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.swap_documents(window, cx);
                            })),
                    )
                    .child(
                        Button::new("open-right-btn")
                            .outline()
                            .small()
                            .icon(IconName::FolderOpen)
                            .label(right_label)
                            .loading(self.right_loading)
                            .tooltip(
                                self.right_doc
                                    .as_ref()
                                    .map(|d| format!("{} ({})", d.path.display(), d.format_badge()))
                                    .unwrap_or_else(|| {
                                        lang.pick("打开右侧校对文档或图片", "Open Right Target Document")
                                            .to_string()
                                    }),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.prompt_open_file(Side::Right, window, cx);
                            })),
                    )
                    .child(
                        Button::new("compare-dirs-btn")
                            .ghost()
                            .small()
                            .toggled(self.show_dir_view)
                            .icon(IconName::Folder)
                            .tooltip(lang.pick(
                                "文件夹递归批量比对（对比两个目录内全部文档）",
                                "Compare Two Folders Recursively",
                            ))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.dir_report.is_some() {
                                    this.show_dir_view = !this.show_dir_view;
                                    cx.notify();
                                } else {
                                    this.prompt_compare_directories(window, cx);
                                }
                            })),
                    )
                    .child(
                        Popover::new("clipboard-paste-popover")
                            .trigger(
                                Button::new("clipboard-paste-btn")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Copy)
                                    .tooltip(lang.pick(
                                        "从剪贴板直接粘贴截图或文本对比 (Ctrl+Shift+1 / 2)",
                                        "Paste Image or Text from Clipboard (Ctrl+Shift+1 / 2)",
                                    )),
                            )
                            .content(move |_, _, cx| {
                                let t = cx.theme();
                                let el = entity_clip.clone();
                                let er = entity_clip.clone();
                                v_flex()
                                    .w(px(210.))
                                    .p_2()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(t.muted_foreground)
                                            .child(lang.pick(
                                                "剪贴板快速粘贴（支持截图 OCR & 文本）",
                                                "Paste Clipboard (Image OCR / Text)",
                                            )),
                                    )
                                    .child(
                                        Button::new("clip-paste-left")
                                            .ghost()
                                            .small()
                                            .w_full()
                                            .label(lang.pick("粘贴到左侧基准 (Ctrl+Shift+1)", "Paste to Left"))
                                            .on_click(move |_, window, cx| {
                                                el.update(cx, |app, cx| {
                                                    app.paste_from_clipboard(Side::Left, window, cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("clip-paste-right")
                                            .ghost()
                                            .small()
                                            .w_full()
                                            .label(lang.pick("粘贴到右侧校对 (Ctrl+Shift+2)", "Paste to Right"))
                                            .on_click(move |_, window, cx| {
                                                er.update(cx, |app, cx| {
                                                    app.paste_from_clipboard(Side::Right, window, cx);
                                                });
                                            }),
                                    )
                            }),
                    ),
            )
            // 中部：视图模式切换（智能/表格 | 逐字文本 | 像素画面）+ 差异导航
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        TabBar::new("view-mode-tabs")
                            .segmented()
                            .small()
                            .selected_index(active_tab.min(if both_visual { 2 } else { 1 }))
                            .on_click(cx.listener(move |this, ix: &usize, window, cx| {
                                this.show_dir_view = false;
                                this.view_mode = match *ix {
                                    0 => ViewMode::SmartCompare,
                                    1 => ViewMode::TextDiff,
                                    _ => {
                                        if this.pixel_view_mode == PixelViewMode::TextHighlights {
                                            this.pixel_view_mode = PixelViewMode::RedBlueOverlay;
                                        }
                                        this.ensure_pixel_diffs_computed(window, cx);
                                        ViewMode::PixelDiff
                                    }
                                };
                                cx.notify();
                            }))
                            .child(Tab::new().label(primary_tab_label))
                            .child(Tab::new().label(lang.pick("逐字文本", "Text")))
                            .when(both_visual, |tabs| {
                                tabs.child(Tab::new().label(lang.pick("像素画面", "Pixel")))
                            }),
                    )
                    .when(both_visual && has_any_pdf, |bar| {
                        let active = self.diff_options.precision_pdf_layout;
                        bar.child(
                            Button::new("precision-pdf-toggle-btn")
                                .outline()
                                .small()
                                .toggled(active)
                                .label(lang.pick("高精排版", "Precision"))
                                .tooltip(lang.pick(
                                    "PDF 高精度排版校对：检测文字/图片/矢量微小挪动、缩放与字体字号样式变化（默认容差 0.8pt ≈ 0.28mm）",
                                    "PDF Precision Layout Diff: detect subtle text/image/vector shifts, resizes & font/style changes",
                                ))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let next = !this.diff_options.precision_pdf_layout;
                                    this.diff_options.precision_pdf_layout = next;
                                    if !next && this.filter == super::DiffFilter::LayoutShift {
                                        this.filter = super::DiffFilter::All;
                                    }
                                    // 同步像素比对模式：开启高精排版时自动切入 216 DPI 绝对坐标严格模式
                                    if next && !this.pixel_diff_options.strict_precision {
                                        this.pixel_diff_options =
                                            crate::diff::visual::PixelDiffOptions::strict_pdf();
                                        this.pixel_diffs.clear();
                                        if this.view_mode == ViewMode::PixelDiff {
                                            this.ensure_pixel_diffs_computed(window, cx);
                                        }
                                    }
                                    this.recompute_diff();
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(6.))
                            .bg(theme.secondary)
                            .border_1()
                            .border_color(theme.border)
                            .child(
                                Button::new("prev-diff-btn")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ChevronUp)
                                    .tooltip(lang.pick("上一处差异 (Shift+F7)", "Prev Diff (Shift+F7)"))
                                    .disabled(filtered.is_empty())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.navigate_diff(false, window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .min_w(px(52.))
                                    .text_center()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.foreground)
                                    .child(nav_text),
                            )
                            .child(
                                Button::new("next-diff-btn")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ChevronDown)
                                    .tooltip(lang.pick("下一处差异 (F7)", "Next Diff (F7)"))
                                    .disabled(filtered.is_empty())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.navigate_diff(true, window, cx);
                                    })),
                            ),
                    ),
            )
            // 右侧：缩放 + 同步滚动 + Ctrl+F查找 + 高级设置 + 导出/会话 + 模型管理 + 语言 + 主题
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .when(show_visual_controls, |bar| {
                        bar.child(
                            h_flex()
                                .gap_0p5()
                                .items_center()
                                .child(
                                    Button::new("zoom-out-btn")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Minus)
                                        .tooltip(lang.pick("缩小 (Ctrl+-)", "Zoom Out"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.set_zoom(this.zoom - 0.15, window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("zoom-reset-btn")
                                        .ghost()
                                        .small()
                                        .label(zoom_pct)
                                        .tooltip(lang.pick("重置缩放 100%", "Reset Zoom"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.set_zoom(1.0, window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("zoom-in-btn")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Plus)
                                        .tooltip(lang.pick("放大 (Ctrl+=)", "Zoom In"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.set_zoom(this.zoom + 0.15, window, cx);
                                        })),
                                ),
                        )
                    })
                    .when(
                        self.view_mode == ViewMode::SmartCompare && !self.is_table_mode(),
                        |bar| {
                            bar.child(
                                Button::new("sync-scroll-btn")
                                    .ghost()
                                    .small()
                                    .toggled(self.sync_scroll)
                                    .icon(IconName::ChevronsUpDown)
                                    .tooltip(lang.pick("同步滚动开关", "Toggle Sync Scroll"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sync_scroll = !this.sync_scroll;
                                        cx.notify();
                                    })),
                            )
                        },
                    )
                    .child(
                        Button::new("doc-search-btn")
                            .ghost()
                            .small()
                            .toggled(self.show_doc_search)
                            .icon(IconName::Search)
                            .tooltip(lang.pick("在文档正文中查找 (Ctrl+F)", "Find in Document (Ctrl+F)"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_doc_search = !this.show_doc_search;
                                cx.notify();
                            })),
                    )
                    // 高级校对与忽略区域设置 Popover
                    .child(
                        Popover::new("diff-options-popover")
                            .trigger(
                                Button::new("diff-options-btn")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Settings2)
                                    .tooltip(lang.pick(
                                        "校对规则、页眉页脚忽略、正则与 OCR 设置",
                                        "Proofreading, Ignore Zones & OCR Settings",
                                    )),
                            )
                            .content(move |_, _, cx| {
                                let t = cx.theme();
                                let e_ws = entity.clone();
                                let e_case = entity.clone();
                                let e_punct = entity.clone();
                                let e_width = entity.clone();
                                let e_ts = entity.clone();
                                let e_pgnum = entity.clone();
                                let e_move = entity.clone();
                                let e_prec = entity.clone();
                                let e_style = entity.clone();
                                let e_tol = entity.clone();
                                let e_focr = entity.clone();
                                let e_cache = entity.clone();
                                let e_hl = entity.clone();
                                let e_dim = entity.clone();
                                let e_hdr = entity.clone();
                                let e_ftr = entity.clone();

                                let hdr_pct = (opts.ignore_header_pct * 100.0).round() as i32;
                                let ftr_pct = (opts.ignore_footer_pct * 100.0).round() as i32;

                                v_flex()
                                    .w(px(330.))
                                    .p_3()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .text_color(t.foreground)
                                            .child(lang.pick("高级校对与忽略规则", "Proofreading & Ignore Rules")),
                                    )
                                    .child(option_switch_row(
                                        "sw-ignore-ws",
                                        lang.pick("忽略空白与换行", "Ignore Whitespace"),
                                        opts.ignore_whitespace,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_ws.update(cx, |app, cx| {
                                                app.diff_options.ignore_whitespace = *checked;
                                                app.recompute_diff();
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(option_switch_row(
                                        "sw-ignore-case",
                                        lang.pick("忽略英文大小写", "Case-Insensitive"),
                                        opts.ignore_case,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_case.update(cx, |app, cx| {
                                                app.diff_options.ignore_case = *checked;
                                                app.recompute_diff();
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(option_switch_row(
                                        "sw-ignore-punct",
                                        lang.pick("忽略标点符号", "Ignore Punctuation"),
                                        opts.ignore_punctuation,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_punct.update(cx, |app, cx| {
                                                app.diff_options.ignore_punctuation = *checked;
                                                app.recompute_diff();
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(option_switch_row(
                                        "sw-norm-width",
                                        lang.pick("全角/半角字符归一化", "Full/Half-Width Normalize"),
                                        opts.normalize_width,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_width.update(cx, |app, cx| {
                                                app.diff_options.normalize_width = *checked;
                                                app.recompute_diff();
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(option_switch_row(
                                        "sw-trad-simp",
                                        lang.pick("繁简体中文等价忽略", "Ignore Trad/Simp Chinese"),
                                        opts.ignore_traditional_simplified,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_ts.update(cx, |app, cx| {
                                                app.diff_options.ignore_traditional_simplified = *checked;
                                                app.recompute_diff();
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(option_switch_row(
                                        "sw-page-nums",
                                        lang.pick("自动忽略独立页码行", "Ignore Page Number Lines"),
                                        opts.ignore_page_numbers,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_pgnum.update(cx, |app, cx| {
                                                app.diff_options.ignore_page_numbers = *checked;
                                                app.recompute_diff();
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(option_switch_row(
                                        "sw-move-det",
                                        lang.pick("段落移动识别（蓝色标注）", "Detect Moved Blocks"),
                                        opts.detect_moved_blocks,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_move.update(cx, |app, cx| {
                                                app.diff_options.detect_moved_blocks = *checked;
                                                app.recompute_diff();
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(div().h(px(1.)).w_full().bg(t.border))
                                    .child(option_switch_row(
                                        "sw-precision-layout",
                                        lang.pick(
                                            "PDF 高精度排版/图形微移（紫色标注）",
                                            "PDF Precision Layout & Graphic Shift",
                                        ),
                                        opts.precision_pdf_layout,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_prec.update(cx, |app, cx| {
                                                app.diff_options.precision_pdf_layout = *checked;
                                                if !*checked
                                                    && app.filter == super::DiffFilter::LayoutShift
                                                {
                                                    app.filter = super::DiffFilter::All;
                                                }
                                                app.recompute_diff();
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(option_switch_row(
                                        "sw-style-diff",
                                        lang.pick(
                                            "高精模式下检测字体/字号/颜色变化",
                                            "Detect Font / Size / Color Changes",
                                        ),
                                        opts.detect_style_changes,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_style.update(cx, |app, cx| {
                                                app.diff_options.detect_style_changes = *checked;
                                                if app.diff_options.precision_pdf_layout {
                                                    app.recompute_diff();
                                                }
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(t.foreground)
                                                    .child(lang.pick("微移检测阈值", "Shift Tolerance")),
                                            )
                                            .child(
                                                h_flex().gap_1().children(
                                                    [
                                                        (0.3f32, "0.3pt"),
                                                        (0.8f32, "0.8pt"),
                                                        (1.5f32, "1.5pt"),
                                                        (3.0f32, "3pt"),
                                                    ]
                                                    .into_iter()
                                                    .map(move |(tol, lbl)| {
                                                        let e = e_tol.clone();
                                                        let active =
                                                            (opts.layout_tolerance_pt - tol).abs()
                                                                < 0.15;
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "tol-pt-{lbl}"
                                                            )))
                                                            .px_1p5()
                                                            .py(px(2.))
                                                            .rounded(px(4.))
                                                            .text_xs()
                                                            .cursor_pointer()
                                                            .bg(if active {
                                                                t.primary
                                                            } else {
                                                                t.secondary
                                                            })
                                                            .text_color(if active {
                                                                t.primary_foreground
                                                            } else {
                                                                t.muted_foreground
                                                            })
                                                            .on_click(move |_, _, cx| {
                                                                e.update(cx, |app, cx| {
                                                                    app.diff_options
                                                                        .layout_tolerance_pt = tol;
                                                                    app.diff_options
                                                                        .precision_pdf_layout =
                                                                        true;
                                                                    app.recompute_diff();
                                                                    cx.notify();
                                                                });
                                                            })
                                                            .child(lbl)
                                                    }),
                                                ),
                                            ),
                                    )
                                    .child(div().h(px(1.)).w_full().bg(t.border))
                                    // 页眉/页脚忽略百分比选择
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(t.foreground)
                                                    .child(lang.pick("忽略页眉高度", "Ignore Header")),
                                            )
                                            .child(
                                                h_flex().gap_1().children([0, 5, 8, 12, 15].into_iter().map(move |pct| {
                                                    let e = e_hdr.clone();
                                                    let active = hdr_pct == pct;
                                                    div()
                                                        .id(SharedString::from(format!("hdr-pct-{pct}")))
                                                        .px_1p5()
                                                        .py(px(2.))
                                                        .rounded(px(4.))
                                                        .text_xs()
                                                        .cursor_pointer()
                                                        .bg(if active { t.primary } else { t.secondary })
                                                        .text_color(if active { t.primary_foreground } else { t.muted_foreground })
                                                        .on_click(move |_, _, cx| {
                                                            e.update(cx, |app, cx| {
                                                                app.diff_options.ignore_header_pct = pct as f32 / 100.0;
                                                                app.recompute_diff();
                                                                cx.notify();
                                                            });
                                                        })
                                                        .child(format!("{pct}%"))
                                                })),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(t.foreground)
                                                    .child(lang.pick("忽略页脚高度", "Ignore Footer")),
                                            )
                                            .child(
                                                h_flex().gap_1().children([0, 5, 8, 12, 15].into_iter().map(move |pct| {
                                                    let e = e_ftr.clone();
                                                    let active = ftr_pct == pct;
                                                    div()
                                                        .id(SharedString::from(format!("ftr-pct-{pct}")))
                                                        .px_1p5()
                                                        .py(px(2.))
                                                        .rounded(px(4.))
                                                        .text_xs()
                                                        .cursor_pointer()
                                                        .bg(if active { t.primary } else { t.secondary })
                                                        .text_color(if active { t.primary_foreground } else { t.muted_foreground })
                                                        .on_click(move |_, _, cx| {
                                                            e.update(cx, |app, cx| {
                                                                app.diff_options.ignore_footer_pct = pct as f32 / 100.0;
                                                                app.recompute_diff();
                                                                cx.notify();
                                                            });
                                                        })
                                                        .child(format!("{pct}%"))
                                                })),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(t.muted_foreground)
                                                    .child(lang.pick("正则忽略规则（如日期/编号）", "Ignore Regex Pattern")),
                                            )
                                            .child(Input::new(&regex_input).small().cleanable(true)),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(t.muted_foreground)
                                                            .child(lang.pick("左页范围 (如 1-5)", "Left Pages")),
                                                    )
                                                    .child(Input::new(&left_range_input).small().cleanable(true)),
                                            )
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(t.muted_foreground)
                                                            .child(lang.pick("右页范围 (如 2-6)", "Right Pages")),
                                                    )
                                                    .child(Input::new(&right_range_input).small().cleanable(true)),
                                            ),
                                    )
                                    .child(div().h(px(1.)).w_full().bg(t.border))
                                    .child(option_switch_row(
                                        "sw-force-ocr",
                                        lang.pick("PDF 强制走 PP-OCRv6 识别", "Force PP-OCRv6 on PDF"),
                                        force_ocr,
                                        t.foreground,
                                        move |checked, window, cx| {
                                            e_focr.update(cx, |app, cx| {
                                                app.force_ocr = *checked;
                                                app.reload_pdfs_for_ocr_toggle(window, cx);
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(option_switch_row(
                                        "sw-ocr-cache",
                                        lang.pick("启用本地 OCR 磁盘缓存", "Enable Local OCR Cache"),
                                        use_ocr_cache,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_cache.update(cx, |app, cx| {
                                                app.use_ocr_cache = *checked;
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(option_switch_row(
                                        "sw-show-hl",
                                        lang.pick("显示差异高亮叠加", "Show Diff Highlights"),
                                        show_hl,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_hl.update(cx, |app, cx| {
                                                app.show_highlights = *checked;
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(option_switch_row(
                                        "sw-dim-rev",
                                        lang.pick("淡化已核对差异", "Dim Reviewed Highlights"),
                                        dim_rev,
                                        t.foreground,
                                        move |checked, _, cx| {
                                            e_dim.update(cx, |app, cx| {
                                                app.dim_reviewed = *checked;
                                                cx.notify();
                                            });
                                        },
                                    ))
                            }),
                    )
                    // 交付级多格式导出 + 会话存取 Popover
                    .child(
                        Popover::new("export-session-popover")
                            .trigger(
                                Button::new("export-menu-btn")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ExternalLink)
                                    .tooltip(lang.pick(
                                        "导出报告（HTML / 原生批注 PDF / Markdown / JSON）与工程会话",
                                        "Export Reports (HTML / Annotated PDF / MD / JSON) & Session",
                                    )),
                            )
                            .content(move |_, _, cx| {
                                let t = cx.theme();
                                let e_html = entity_exp.clone();
                                let e_pdf = entity_exp.clone();
                                let e_md = entity_exp.clone();
                                let e_json = entity_exp.clone();
                                let e_save = entity_exp.clone();
                                let e_load = entity_exp.clone();
                                v_flex()
                                    .w(px(238.))
                                    .p_2()
                                    .gap_1()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(t.muted_foreground)
                                            .child(lang.pick("交付级报告导出", "Export Reports")),
                                    )
                                    .child(
                                        Button::new("exp-html")
                                            .ghost()
                                            .small()
                                            .w_full()
                                            .justify_start()
                                            .disabled(!has_report)
                                            .label(lang.pick("单文件交互式 HTML 报告 (.html)", "Interactive HTML5 (.html)"))
                                            .on_click(move |_, window, cx| {
                                                e_html.update(cx, |app, cx| {
                                                    app.export_report_as(ExportKind::Html, window, cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("exp-pdf")
                                            .ghost()
                                            .small()
                                            .w_full()
                                            .justify_start()
                                            .disabled(!has_report || !has_any_pdf)
                                            .label(lang.pick("原生高亮批注 PDF (.pdf)", "Annotated PDF (.pdf)"))
                                            .on_click(move |_, window, cx| {
                                                e_pdf.update(cx, |app, cx| {
                                                    app.export_report_as(ExportKind::AnnotatedPdf, window, cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("exp-md")
                                            .ghost()
                                            .small()
                                            .w_full()
                                            .justify_start()
                                            .disabled(!has_report)
                                            .label(lang.pick("Markdown 审阅报告 (.md)", "Markdown Report (.md)"))
                                            .on_click(move |_, window, cx| {
                                                e_md.update(cx, |app, cx| {
                                                    app.export_report_as(ExportKind::Markdown, window, cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("exp-json")
                                            .ghost()
                                            .small()
                                            .w_full()
                                            .justify_start()
                                            .disabled(!has_report)
                                            .label(lang.pick("结构化 JSON 数据 (.json)", "Structured JSON (.json)"))
                                            .on_click(move |_, window, cx| {
                                                e_json.update(cx, |app, cx| {
                                                    app.export_report_as(ExportKind::Json, window, cx);
                                                });
                                            }),
                                    )
                                    .child(div().h(px(1.)).w_full().bg(t.border).my_1())
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(t.muted_foreground)
                                            .child(lang.pick("审阅工程会话 (.diffany)", "Review Session (.diffany)")),
                                    )
                                    .child(
                                        Button::new("sess-save")
                                            .ghost()
                                            .small()
                                            .w_full()
                                            .justify_start()
                                            .disabled(!has_report)
                                            .label(lang.pick("保存校对进度与备注", "Save Session & Notes"))
                                            .on_click(move |_, window, cx| {
                                                e_save.update(cx, |app, cx| {
                                                    app.save_session_file(window, cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("sess-load")
                                            .ghost()
                                            .small()
                                            .w_full()
                                            .justify_start()
                                            .label(lang.pick("打开历史 .diffany 会话", "Open .diffany Session"))
                                            .on_click(move |_, window, cx| {
                                                e_load.update(cx, |app, cx| {
                                                    app.load_session_file(window, cx);
                                                });
                                            }),
                                    )
                            }),
                    )
                    // OCR 模型管理器入口
                    .child(
                        Button::new("model-manager-btn")
                            .ghost()
                            .small()
                            .toggled(self.show_model_manager)
                            .icon(IconName::Cpu)
                            .tooltip(lang.pick(
                                "OCR 模型管理、在线下载与缓存清理",
                                "OCR Model Manager & Cache",
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_model_manager = !this.show_model_manager;
                                this.refresh_model_manager_state();
                                cx.notify();
                            })),
                    )
                    // 中/英双语切换
                    .child(
                        Button::new("toggle-lang-btn")
                            .ghost()
                            .small()
                            .label(lang.code())
                            .tooltip(lang.pick("切换界面语言 (中文 / English)", "Switch Language (ZH / EN)"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_language(window, cx);
                            })),
                    )
                    // 主题切换
                    .child(
                        Button::new("toggle-theme-btn")
                            .ghost()
                            .small()
                            .icon(if is_dark {
                                IconName::Sun
                            } else {
                                IconName::Moon
                            })
                            .tooltip(lang.pick("切换亮色 / 暗色主题", "Toggle Light / Dark Theme"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_theme(window, cx);
                            })),
                    ),
            )
    }
}

fn option_switch_row(
    id: &'static str,
    title: &'static str,
    checked: bool,
    fg: Hsla,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(div().text_xs().text_color(fg).child(title))
        .child(Switch::new(id).checked(checked).on_change(on_change))
}

fn truncate_name(name: &str, max_chars: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max_chars {
        name.to_string()
    } else {
        let prefix: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        format!("{prefix}…")
    }
}
