mod dir_view;
mod rich_view;
mod sidebar;
mod table_view;
mod text_view;
mod toolbar;
mod visual_view;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::base::{StyledExt as _, h_flex, v_flex};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::theme::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::component::{Disableable as _, Icon, IconName, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::cli::parse_page_range;
use crate::clipboard::{ClipboardContent, read_clipboard_content, write_clipboard_text};
use crate::diff::dir::{DirDiffReport, compare_directories};
use crate::diff::visual::{
    PagePixelDiff, PixelDiffOptions, PixelViewMode, compute_page_pixel_diff_with_options,
};
use crate::diff::{ChangeKind, DiffOptions, DiffReport, compute_diff};
use crate::doc::image_doc::rgba_from_render_image;
use crate::doc::pdf::{render_pdf_page_rgba, render_pdf_page_subset};
use crate::doc::{
    DocAnchor, DocFormat, DocPayload, LoadOptions, LoadProgress, LoadedDocument, NormRect,
    RenderedPage, is_cancelled_error, is_password_required_error, load_document,
    load_memory_image_document, load_memory_text_document, load_multi_image_document,
};
use crate::export::{
    export_annotated_pdf, export_dir_html_report, export_html_report, export_json_report,
    export_markdown_report,
};
use crate::i18n::Lang;
use crate::model_manager::{ModelStatusRow, download_model, list_model_statuses};
use crate::ocr::{OcrStatus, cache as ocr_cache, probe_ocr_status, select_model_and_reload};
use crate::session::{DiffSessionFile, ReviewDecision, ReviewState};

actions!(
    diff_any,
    [
        NextDiff,
        PrevDiff,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ToggleSidebar,
        ToggleTheme,
        ToggleDocSearch,
        PasteLeft,
        PasteRight,
    ]
);

pub const KEY_CONTEXT: &str = "DiffAnyWorkspace";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f7", NextDiff, Some(KEY_CONTEXT)),
        KeyBinding::new("alt-down", NextDiff, Some(KEY_CONTEXT)),
        KeyBinding::new("shift-f7", PrevDiff, Some(KEY_CONTEXT)),
        KeyBinding::new("alt-up", PrevDiff, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-=", ZoomIn, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-+", ZoomIn, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl--", ZoomOut, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-0", ZoomReset, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-b", ToggleSidebar, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-f", ToggleDocSearch, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-shift-1", PasteLeft, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-shift-2", PasteRight, Some(KEY_CONTEXT)),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    SmartCompare,
    TextDiff,
    PixelDiff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffFilter {
    All,
    HighRisk,
    Replace,
    Insert,
    Delete,
    Moved,
    LayoutShift,
    Unreviewed,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirFilter {
    All,
    Changed,
    OnlyOneSide,
    Identical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    Html,
    AnnotatedPdf,
    Markdown,
    Json,
}

/// 后台加载/OCR/模型下载的实时进度状态与取消令牌。
#[derive(Clone)]
pub struct ActiveTaskProgress {
    pub shared: Arc<Mutex<(f32, String)>>,
    pub cancel: Arc<AtomicBool>,
}

/// 语义高亮色板（覆盖修改/新增/删除/移动/高敏感风险，兼顾明暗主题）。
#[derive(Clone, Copy)]
pub struct DiffPalette {
    pub replace_fill: Hsla,
    pub replace_fill_active: Hsla,
    pub replace_border: Hsla,
    pub insert_fill: Hsla,
    pub insert_fill_active: Hsla,
    pub insert_border: Hsla,
    pub delete_fill: Hsla,
    pub delete_fill_active: Hsla,
    pub delete_border: Hsla,
    pub moved_fill: Hsla,
    pub moved_fill_active: Hsla,
    pub moved_border: Hsla,
    pub layout_fill: Hsla,
    pub layout_fill_active: Hsla,
    pub layout_border: Hsla,
    pub risk_color: Hsla,
    pub text_del_bg: Hsla,
    pub text_del_fg: Hsla,
    pub text_ins_bg: Hsla,
    pub text_ins_fg: Hsla,
    pub text_rep_bg: Hsla,
    pub text_rep_fg: Hsla,
    pub text_mov_bg: Hsla,
    pub text_mov_fg: Hsla,
    pub text_layout_bg: Hsla,
    pub text_layout_fg: Hsla,
    pub row_del_bg: Hsla,
    pub row_ins_bg: Hsla,
    pub row_rep_bg: Hsla,
    pub row_mov_bg: Hsla,
    pub row_layout_bg: Hsla,
}

impl DiffPalette {
    pub fn for_theme(is_dark: bool) -> Self {
        if is_dark {
            Self {
                replace_fill: hsla(38.0 / 360.0, 0.92, 0.50, 0.28),
                replace_fill_active: hsla(38.0 / 360.0, 0.95, 0.50, 0.44),
                replace_border: hsla(32.0 / 360.0, 0.95, 0.48, 0.95),
                insert_fill: hsla(152.0 / 360.0, 0.76, 0.42, 0.26),
                insert_fill_active: hsla(152.0 / 360.0, 0.80, 0.42, 0.44),
                insert_border: hsla(156.0 / 360.0, 0.82, 0.40, 0.95),
                delete_fill: hsla(0.0, 0.84, 0.58, 0.26),
                delete_fill_active: hsla(0.0, 0.88, 0.58, 0.44),
                delete_border: hsla(0.0, 0.78, 0.54, 0.95),
                moved_fill: hsla(217.0 / 360.0, 0.88, 0.58, 0.24),
                moved_fill_active: hsla(217.0 / 360.0, 0.92, 0.58, 0.44),
                moved_border: hsla(217.0 / 360.0, 0.90, 0.62, 0.95),
                layout_fill: hsla(272.0 / 360.0, 0.86, 0.62, 0.22),
                layout_fill_active: hsla(272.0 / 360.0, 0.92, 0.62, 0.42),
                layout_border: hsla(272.0 / 360.0, 0.90, 0.66, 0.95),
                risk_color: hsla(350.0 / 360.0, 0.88, 0.60, 1.0),
                text_del_bg: hsla(0.0, 0.72, 0.42, 0.38),
                text_del_fg: hsla(0.0, 0.95, 0.84, 1.0),
                text_ins_bg: hsla(152.0 / 360.0, 0.70, 0.34, 0.38),
                text_ins_fg: hsla(152.0 / 360.0, 0.90, 0.82, 1.0),
                text_rep_bg: hsla(38.0 / 360.0, 0.80, 0.40, 0.36),
                text_rep_fg: hsla(40.0 / 360.0, 0.95, 0.84, 1.0),
                text_mov_bg: hsla(217.0 / 360.0, 0.78, 0.46, 0.36),
                text_mov_fg: hsla(213.0 / 360.0, 0.94, 0.84, 1.0),
                text_layout_bg: hsla(272.0 / 360.0, 0.72, 0.48, 0.34),
                text_layout_fg: hsla(272.0 / 360.0, 0.95, 0.88, 1.0),
                row_del_bg: hsla(0.0, 0.55, 0.30, 0.18),
                row_ins_bg: hsla(152.0 / 360.0, 0.55, 0.28, 0.18),
                row_rep_bg: hsla(38.0 / 360.0, 0.62, 0.34, 0.18),
                row_mov_bg: hsla(217.0 / 360.0, 0.62, 0.36, 0.18),
                row_layout_bg: hsla(272.0 / 360.0, 0.60, 0.38, 0.18),
            }
        } else {
            Self {
                replace_fill: hsla(38.0 / 360.0, 0.95, 0.52, 0.26),
                replace_fill_active: hsla(38.0 / 360.0, 0.98, 0.50, 0.44),
                replace_border: hsla(30.0 / 360.0, 0.92, 0.42, 0.92),
                insert_fill: hsla(152.0 / 360.0, 0.76, 0.42, 0.24),
                insert_fill_active: hsla(152.0 / 360.0, 0.80, 0.40, 0.42),
                insert_border: hsla(156.0 / 360.0, 0.84, 0.32, 0.92),
                delete_fill: hsla(0.0, 0.84, 0.60, 0.24),
                delete_fill_active: hsla(0.0, 0.88, 0.56, 0.42),
                delete_border: hsla(0.0, 0.76, 0.46, 0.92),
                moved_fill: hsla(217.0 / 360.0, 0.88, 0.56, 0.22),
                moved_fill_active: hsla(217.0 / 360.0, 0.90, 0.54, 0.40),
                moved_border: hsla(220.0 / 360.0, 0.86, 0.48, 0.92),
                layout_fill: hsla(272.0 / 360.0, 0.84, 0.56, 0.20),
                layout_fill_active: hsla(272.0 / 360.0, 0.90, 0.54, 0.38),
                layout_border: hsla(272.0 / 360.0, 0.82, 0.46, 0.94),
                risk_color: hsla(350.0 / 360.0, 0.82, 0.44, 1.0),
                text_del_bg: hsla(0.0, 0.88, 0.62, 0.28),
                text_del_fg: hsla(0.0, 0.72, 0.34, 1.0),
                text_ins_bg: hsla(152.0 / 360.0, 0.74, 0.46, 0.26),
                text_ins_fg: hsla(156.0 / 360.0, 0.76, 0.24, 1.0),
                text_rep_bg: hsla(38.0 / 360.0, 0.92, 0.56, 0.30),
                text_rep_fg: hsla(28.0 / 360.0, 0.82, 0.28, 1.0),
                text_mov_bg: hsla(217.0 / 360.0, 0.88, 0.60, 0.24),
                text_mov_fg: hsla(222.0 / 360.0, 0.76, 0.34, 1.0),
                text_layout_bg: hsla(272.0 / 360.0, 0.84, 0.62, 0.22),
                text_layout_fg: hsla(272.0 / 360.0, 0.76, 0.32, 1.0),
                row_del_bg: hsla(0.0, 0.85, 0.95, 0.78),
                row_ins_bg: hsla(150.0 / 360.0, 0.75, 0.94, 0.78),
                row_rep_bg: hsla(42.0 / 360.0, 0.92, 0.93, 0.78),
                row_mov_bg: hsla(217.0 / 360.0, 0.88, 0.94, 0.82),
                row_layout_bg: hsla(272.0 / 360.0, 0.84, 0.95, 0.82),
            }
        }
    }

    pub fn colors_for_kind(&self, kind: ChangeKind, active: bool) -> (Hsla, Hsla) {
        match kind {
            ChangeKind::Replace => (
                if active { self.replace_fill_active } else { self.replace_fill },
                self.replace_border,
            ),
            ChangeKind::Insert => (
                if active { self.insert_fill_active } else { self.insert_fill },
                self.insert_border,
            ),
            ChangeKind::Delete => (
                if active { self.delete_fill_active } else { self.delete_fill },
                self.delete_border,
            ),
            ChangeKind::Moved => (
                if active { self.moved_fill_active } else { self.moved_fill },
                self.moved_border,
            ),
            ChangeKind::LayoutShift => (
                if active { self.layout_fill_active } else { self.layout_fill },
                self.layout_border,
            ),
        }
    }

    pub fn badge_color(&self, kind: ChangeKind) -> Hsla {
        match kind {
            ChangeKind::Replace => self.replace_border,
            ChangeKind::Insert => self.insert_border,
            ChangeKind::Delete => self.delete_border,
            ChangeKind::Moved => self.moved_border,
            ChangeKind::LayoutShift => self.layout_border,
        }
    }
}

pub struct DiffAnyApp {
    pub lang: Lang,
    pub focus_handle: FocusHandle,
    pub left_doc: Option<Arc<LoadedDocument>>,
    pub right_doc: Option<Arc<LoadedDocument>>,
    pub left_source_paths: Vec<PathBuf>,
    pub right_source_paths: Vec<PathBuf>,
    pub left_page_cache: HashMap<usize, RenderedPage>,
    pub right_page_cache: HashMap<usize, RenderedPage>,
    pub left_render_scale: f32,
    pub right_render_scale: f32,
    pub left_loading: bool,
    pub right_loading: bool,
    pub left_rendering: bool,
    pub right_rendering: bool,
    pub active_progress: Option<ActiveTaskProgress>,
    pub report: Option<DiffReport>,
    pub diff_options: DiffOptions,
    pub force_ocr: bool,
    pub use_ocr_cache: bool,
    pub ocr_status: OcrStatus,
    pub view_mode: ViewMode,
    pub pixel_view_mode: PixelViewMode,
    pub pixel_diff_options: PixelDiffOptions,
    pub pixel_diffs: HashMap<usize, PagePixelDiff>,
    pub pixel_computing: bool,
    pub curtain_split_pct: f32,
    pub dir_report: Option<DirDiffReport>,
    pub show_dir_view: bool,
    pub dir_filter: DirFilter,
    pub filter: DiffFilter,
    pub search_input: Entity<InputState>,
    pub search_query: String,
    pub doc_search_input: Entity<InputState>,
    pub doc_search_query: String,
    pub show_doc_search: bool,
    pub note_input: Entity<InputState>,
    pub regex_input: Entity<InputState>,
    pub left_range_input: Entity<InputState>,
    pub right_range_input: Entity<InputState>,
    pub password_input: Entity<InputState>,
    pub pending_password_prompt: Option<(Side, Vec<PathBuf>)>,
    pub show_model_manager: bool,
    pub model_rows: Vec<ModelStatusRow>,
    pub use_china_mirror: bool,
    pub cache_stats: (usize, u64),
    pub selected_change_id: Option<usize>,
    pub active_sheet_idx: usize,
    pub review: ReviewState,
    pub show_sidebar: bool,
    pub sync_scroll: bool,
    pub show_highlights: bool,
    pub dim_reviewed: bool,
    pub text_only_diffs: bool,
    pub table_only_diffs: bool,
    pub zoom: f32,
    pub status_message: Option<String>,
    pub left_scroll: ScrollHandle,
    pub right_scroll: ScrollHandle,
    pub sidebar_scroll: ScrollHandle,
    pub text_scroll: ScrollHandle,
    pub table_scroll: ScrollHandle,
    pub pixel_scroll: ScrollHandle,
    pub dir_scroll: ScrollHandle,
    pub last_left_scroll_y: f32,
    pub last_right_scroll_y: f32,
    _subscriptions: Vec<Subscription>,
}

impl DiffAnyApp {
    pub fn new(
        initial_left: Option<PathBuf>,
        initial_right: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let lang = Lang::detect_system();

        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(lang.pick(
                "搜索差异内容、单元格或关键词...",
                "Search diffs, cells or keywords...",
            ))
        });
        let doc_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(lang.pick(
                "在正文中查找关键词 (Ctrl+F)...",
                "Find in document text (Ctrl+F)...",
            ))
        });
        let note_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(lang.pick(
                "输入此条差异的审阅意见（回车或点保存）...",
                "Add review note for this change...",
            ))
        });
        let regex_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(lang.pick(
                "例如: \\d{4}-\\d{2}-\\d{2} 或 V\\d+\\.\\d+",
                "e.g. \\d{4}-\\d{2}-\\d{2}",
            ))
        });
        let left_range_input = cx.new(|cx| InputState::new(window, cx).placeholder("1-10"));
        let right_range_input = cx.new(|cx| InputState::new(window, cx).placeholder("1-10"));
        let password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(lang.pick("输入 PDF 打开密码...", "Enter PDF password..."))
                .masked(true)
        });

        let sub_search = cx.subscribe_in(&search_input, window, |this, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = state.read(cx).value().to_string();
                cx.notify();
            }
        });
        let sub_doc_search =
            cx.subscribe_in(&doc_search_input, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.doc_search_query = state.read(cx).value().to_string();
                    cx.notify();
                }
            });
        let sub_note = cx.subscribe_in(&note_input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.commit_active_note(cx);
            }
        });
        let sub_regex = cx.subscribe_in(&regex_input, window, |this, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.diff_options.ignore_regex_pattern = state.read(cx).value().to_string();
                this.recompute_diff();
                cx.notify();
            }
        });
        let sub_lrange =
            cx.subscribe_in(&left_range_input, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let v = state.read(cx).value().to_string();
                    this.diff_options.left_page_range = parse_page_range(&v);
                    this.recompute_diff();
                    cx.notify();
                }
            });
        let sub_rrange =
            cx.subscribe_in(&right_range_input, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let v = state.read(cx).value().to_string();
                    this.diff_options.right_page_range = parse_page_range(&v);
                    this.recompute_diff();
                    cx.notify();
                }
            });
        let sub_pwd = cx.subscribe_in(&password_input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_pdf_password(window, cx);
            }
        });

        let focus_handle = cx.focus_handle();
        let ocr_status = probe_ocr_status();
        let model_rows = list_model_statuses();
        let cache_stats = ocr_cache::cache_stats();

        let mut app = Self {
            lang,
            focus_handle,
            left_doc: None,
            right_doc: None,
            left_source_paths: Vec::new(),
            right_source_paths: Vec::new(),
            left_page_cache: HashMap::new(),
            right_page_cache: HashMap::new(),
            left_render_scale: 1.5,
            right_render_scale: 1.5,
            left_loading: false,
            right_loading: false,
            left_rendering: false,
            right_rendering: false,
            active_progress: None,
            report: None,
            diff_options: DiffOptions::default(),
            force_ocr: false,
            use_ocr_cache: true,
            ocr_status,
            view_mode: ViewMode::SmartCompare,
            pixel_view_mode: PixelViewMode::RedBlueOverlay,
            pixel_diff_options: PixelDiffOptions::standard(),
            pixel_diffs: HashMap::new(),
            pixel_computing: false,
            curtain_split_pct: 0.5,
            dir_report: None,
            show_dir_view: false,
            dir_filter: DirFilter::All,
            filter: DiffFilter::All,
            search_input,
            search_query: String::new(),
            doc_search_input,
            doc_search_query: String::new(),
            show_doc_search: false,
            note_input,
            regex_input,
            left_range_input,
            right_range_input,
            password_input,
            pending_password_prompt: None,
            show_model_manager: false,
            model_rows,
            use_china_mirror: lang == Lang::Zh,
            cache_stats,
            selected_change_id: None,
            active_sheet_idx: 0,
            review: ReviewState::default(),
            show_sidebar: true,
            sync_scroll: true,
            show_highlights: true,
            dim_reviewed: true,
            text_only_diffs: false,
            table_only_diffs: false,
            zoom: 1.0,
            status_message: None,
            left_scroll: ScrollHandle::new(),
            right_scroll: ScrollHandle::new(),
            sidebar_scroll: ScrollHandle::new(),
            text_scroll: ScrollHandle::new(),
            table_scroll: ScrollHandle::new(),
            pixel_scroll: ScrollHandle::new(),
            dir_scroll: ScrollHandle::new(),
            last_left_scroll_y: 0.0,
            last_right_scroll_y: 0.0,
            _subscriptions: vec![
                sub_search,
                sub_doc_search,
                sub_note,
                sub_regex,
                sub_lrange,
                sub_rrange,
                sub_pwd,
            ],
        };

        // 如果命令行传入两个目录，直接启动文件夹批量比对；若传入 .diffany 会话则直接恢复；否则打开左右文档
        match (initial_left, initial_right) {
            (Some(l), Some(r)) if l.is_dir() && r.is_dir() => {
                app.run_directory_compare(l, r, window, cx);
            }
            (Some(l), None) if l.extension().is_some_and(|e| e == "diffany") => {
                app.apply_session_from_path(&l, window, cx);
            }
            (left, right) => {
                if let Some(p) = left {
                    app.load_paths(Side::Left, vec![p], None, window, cx);
                }
                if let Some(p) = right {
                    app.load_paths(Side::Right, vec![p], None, window, cx);
                }
            }
        }

        app
    }

    fn start_progress_tracker(
        &mut self,
        initial_label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ActiveTaskProgress {
        let tracker = ActiveTaskProgress {
            shared: Arc::new(Mutex::new((0.02, initial_label))),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        self.active_progress = Some(tracker.clone());

        // 启动轻量化 UI 进度刷新心跳，直到后台任务结束或取消
        let shared_ref = tracker.shared.clone();
        let cancel_ref = tracker.cancel.clone();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(90)).await;
                let keep_going = this
                    .update(cx, |app, cx| {
                        let still_mine = app
                            .active_progress
                            .as_ref()
                            .is_some_and(|p| Arc::ptr_eq(&p.shared, &shared_ref));
                        if still_mine {
                            cx.notify();
                        }
                        still_mine && !cancel_ref.load(Ordering::Relaxed)
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        tracker
    }

    pub fn cancel_active_task(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &self.active_progress {
            p.cancel.store(true, Ordering::Relaxed);
        }
        self.status_message = Some(self.lang.pick("正在取消任务...", "Cancelling task...").to_string());
        cx.notify();
    }

    pub fn prompt_open_file(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.lang.pick(
            "选择文档、图片或 .diffany 会话（支持多选图片）",
            "Select documents, images, or .diffany session",
        );
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(prompt.into()),
        });

        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            let _ = this.update_in(cx, |app, window, cx| {
                app.handle_selected_paths(paths, side, false, window, cx);
            });
        })
        .detach();
    }

    pub fn prompt_compare_directories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt_l = self.lang.pick("选择基准文件夹（左）", "Select Baseline Folder (Left)");
        let prompt_r = self.lang.pick("选择校对文件夹（右）", "Select Target Folder (Right)");
        let rx_l = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt_l.into()),
        });

        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(left_dirs))) = rx_l.await else {
                return;
            };
            let Some(left_dir) = left_dirs.into_iter().next() else {
                return;
            };
            let rx_r = cx.update(|_, cx| {
                cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(prompt_r.into()),
                })
            });
            let Ok(rx_r) = rx_r else { return };
            let Ok(Ok(Some(right_dirs))) = rx_r.await else {
                return;
            };
            let Some(right_dir) = right_dirs.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |app, window, cx| {
                app.run_directory_compare(left_dir, right_dir, window, cx);
            });
        })
        .detach();
    }

    pub fn run_directory_compare(
        &mut self,
        left_dir: PathBuf,
        right_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tracker = self.start_progress_tracker(
            self.lang
                .pick("正在扫描并批量比对文件夹...", "Scanning & comparing directories...")
                .to_string(),
            window,
            cx,
        );
        let shared = tracker.shared.clone();
        let load_opts = LoadOptions {
            force_ocr: self.force_ocr,
            password: None,
            use_ocr_cache: self.use_ocr_cache,
            cancel: Some(tracker.cancel.clone()),
            on_progress: Some(Arc::new(move |p: LoadProgress| {
                if let Ok(mut g) = shared.lock() {
                    let frac = if p.total > 0 {
                        (p.current as f32 / p.total as f32).clamp(0.02, 0.99)
                    } else {
                        0.5
                    };
                    *g = (frac, p.stage);
                }
            })),
        };
        let diff_opts = self.diff_options.clone();
        let bg = cx.background_executor().clone();

        cx.spawn_in(window, async move |this, cx| {
            let res = bg
                .spawn(async move { compare_directories(&left_dir, &right_dir, &load_opts, &diff_opts) })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                app.active_progress = None;
                match res {
                    Ok(report) => {
                        app.status_message = Some(app.lang.pick_owned(
                            format!(
                                "目录比对完成：有变更 {} / 一致 {} / 仅左 {} / 仅右 {}（{} ms）",
                                report.changed_files,
                                report.identical_files,
                                report.only_left_files,
                                report.only_right_files,
                                report.elapsed_ms
                            ),
                            format!(
                                "Directory diff done: {} changed, {} identical, {} left-only, {} right-only ({} ms)",
                                report.changed_files,
                                report.identical_files,
                                report.only_left_files,
                                report.only_right_files,
                                report.elapsed_ms
                            ),
                        ));
                        app.dir_report = Some(report);
                        app.show_dir_view = true;
                    }
                    Err(err) if !is_cancelled_error(&err) => {
                        window.push_notification(
                            Notification::error(format!("目录比对失败: {err}")),
                            cx,
                        );
                    }
                    Err(_) => {
                        app.status_message = Some(app.lang.pick("已取消目录比对", "Directory diff cancelled").to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn open_dir_entry_pair(
        &mut self,
        left: PathBuf,
        right: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_dir_view = false;
        self.load_paths(Side::Left, vec![left], None, window, cx);
        self.load_paths(Side::Right, vec![right], None, window, cx);
    }

    pub fn handle_dropped_paths(
        &mut self,
        paths: &[PathBuf],
        preferred_side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_selected_paths(paths.to_vec(), preferred_side, true, window, cx);
    }

    fn handle_selected_paths(
        &mut self,
        paths: Vec<PathBuf>,
        preferred_side: Side,
        split_two_files: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 拖入 2 个文件夹：直接触发文件夹批量比对！
        if paths.len() == 2 && paths[0].is_dir() && paths[1].is_dir() {
            self.run_directory_compare(paths[0].clone(), paths[1].clone(), window, cx);
            return;
        }
        // 拖入 .diffany 工程会话：直接恢复历史校对进度
        if paths.len() == 1 && paths[0].extension().is_some_and(|e| e == "diffany") {
            self.apply_session_from_path(&paths[0], window, cx);
            return;
        }

        let supported: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| DocFormat::is_supported_path(p))
            .collect();

        if supported.is_empty() {
            window.push_notification(
                Notification::warning(self.lang.pick(
                    "不支持该文件格式（支持 PDF / 图片 / DOC / DOCX / PPT / XLSX / XLS / ODS / CSV / MD / TXT / HTML）",
                    "Unsupported file format",
                )),
                cx,
            );
            return;
        }

        let all_images = supported
            .iter()
            .all(|p| DocFormat::from_path(p) == Some(DocFormat::Image));

        if split_two_files
            && supported.len() == 2
            && (!all_images || (self.left_doc.is_none() && self.right_doc.is_none()))
        {
            self.load_paths(Side::Left, vec![supported[0].clone()], None, window, cx);
            self.load_paths(Side::Right, vec![supported[1].clone()], None, window, cx);
            return;
        }

        if all_images {
            self.load_paths(preferred_side, supported, None, window, cx);
        } else {
            self.load_paths(preferred_side, vec![supported[0].clone()], None, window, cx);
        }
    }

    pub fn load_paths(
        &mut self,
        side: Side,
        paths: Vec<PathBuf>,
        password: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        match side {
            Side::Left => {
                self.left_source_paths = paths.clone();
                self.left_loading = true;
                self.left_page_cache.clear();
            }
            Side::Right => {
                self.right_source_paths = paths.clone();
                self.right_loading = true;
                self.right_page_cache.clear();
            }
        }
        self.pixel_diffs.clear();

        let label = if paths.len() == 1 {
            paths[0]
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string()
        } else {
            format!("{} images", paths.len())
        };

        let tracker = self.start_progress_tracker(
            self.lang
                .pick_owned(format!("正在解析 {label}..."), format!("Loading {label}..."))
                .to_string(),
            window,
            cx,
        );
        let shared = tracker.shared.clone();
        let options = LoadOptions {
            force_ocr: self.force_ocr,
            password,
            use_ocr_cache: self.use_ocr_cache,
            cancel: Some(tracker.cancel.clone()),
            on_progress: Some(Arc::new(move |p: LoadProgress| {
                if let Ok(mut g) = shared.lock() {
                    let frac = if p.total > 0 {
                        (p.current as f32 / p.total as f32).clamp(0.05, 0.99)
                    } else {
                        0.5
                    };
                    *g = (frac, p.stage);
                }
            })),
        };
        cx.notify();

        let bg = cx.background_executor().clone();
        let err_label = label.clone();
        let paths_for_pwd = paths.clone();

        cx.spawn_in(window, async move |this, cx| {
            let parsed = bg
                .spawn(async move {
                    if paths.len() > 1 {
                        load_multi_image_document(&paths, options)
                    } else {
                        load_document(&paths[0], options)
                    }
                })
                .await;

            let _ = this.update_in(cx, |app, window, cx| {
                match side {
                    Side::Left => app.left_loading = false,
                    Side::Right => app.right_loading = false,
                }
                if !app.left_loading && !app.right_loading {
                    app.active_progress = None;
                }
                app.ocr_status = probe_ocr_status();
                app.cache_stats = ocr_cache::cache_stats();

                match parsed {
                    Ok(doc) => app.finish_loaded_doc(side, doc, window, cx),
                    Err(err) if is_cancelled_error(&err) => {
                        app.status_message = Some(app.lang.pick("已取消加载", "Loading cancelled").to_string());
                        cx.notify();
                    }
                    Err(err) if is_password_required_error(&err) => {
                        app.pending_password_prompt = Some((side, paths_for_pwd));
                        app.password_input.update(cx, |inp, cx| inp.set_value("", window, cx));
                        app.status_message = Some(
                            app.lang
                                .pick("该 PDF 受密码保护，请输入打开密码", "PDF is password-protected")
                                .to_string(),
                        );
                        cx.notify();
                    }
                    Err(err) => {
                        app.status_message = Some(format!("打开失败 {err_label}: {err}"));
                        window.push_notification(
                            Notification::error(format!("无法打开文档 ({err_label}): {err}")),
                            cx,
                        );
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn finish_loaded_doc(
        &mut self,
        side: Side,
        doc: LoadedDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for warn in &doc.warnings {
            window.push_notification(Notification::warning(warn.clone()), cx);
        }
        let pre_rendered = match &doc.payload {
            DocPayload::Images { rendered, .. } => Some(rendered.clone()),
            _ => None,
        };
        let is_pdf = matches!(doc.payload, DocPayload::Pdf { .. });

        let doc_arc = Arc::new(doc);
        match side {
            Side::Left => {
                self.left_doc = Some(doc_arc.clone());
                self.left_page_cache.clear();
                if let Some(imgs) = pre_rendered {
                    for (i, rp) in imgs.into_iter().enumerate() {
                        self.left_page_cache.insert(i, rp);
                    }
                }
            }
            Side::Right => {
                self.right_doc = Some(doc_arc.clone());
                self.right_page_cache.clear();
                if let Some(imgs) = pre_rendered {
                    for (i, rp) in imgs.into_iter().enumerate() {
                        self.right_page_cache.insert(i, rp);
                    }
                }
            }
        }
        self.status_message = Some(format!(
            "已加载 {}（{} · {} · {} 字符）",
            doc_arc.display_name,
            doc_arc.format_badge(),
            doc_arc.unit_count_label(),
            doc_arc.total_chars
        ));
        self.recompute_diff();
        if is_pdf {
            self.trigger_render_visible_pages(side, 0, window, cx);
        }
        if self.view_mode == ViewMode::PixelDiff && self.both_visual_sides() {
            self.ensure_pixel_diffs_computed(window, cx);
        }
        cx.notify();
    }

    /// 从系统剪贴板直接粘贴图片（走 PP-OCRv6 视觉比对）或纯文本到左/右侧！
    pub fn paste_from_clipboard(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let side_name = match (self.lang, side) {
            (Lang::Zh, Side::Left) => "剪贴板(左)",
            (Lang::Zh, Side::Right) => "剪贴板(右)",
            (Lang::En, Side::Left) => "Clipboard (Left)",
            (Lang::En, Side::Right) => "Clipboard (Right)",
        }
        .to_string();

        match read_clipboard_content() {
            Ok(ClipboardContent::Text(text)) => {
                let doc = load_memory_text_document(format!("{side_name}.txt"), text);
                self.show_dir_view = false;
                self.finish_loaded_doc(side, doc, window, cx);
            }
            Ok(ClipboardContent::Image(img)) => {
                self.show_dir_view = false;
                match side {
                    Side::Left => self.left_loading = true,
                    Side::Right => self.right_loading = true,
                }
                let tracker = self.start_progress_tracker(
                    self.lang
                        .pick("正在对剪贴板截图执行 PP-OCRv6 识别...", "Running PP-OCRv6 on clipboard image...")
                        .to_string(),
                    window,
                    cx,
                );
                let opts = LoadOptions {
                    force_ocr: true,
                    password: None,
                    use_ocr_cache: self.use_ocr_cache,
                    cancel: Some(tracker.cancel.clone()),
                    on_progress: None,
                };
                let bg = cx.background_executor().clone();
                let name = format!("{side_name}.png");
                cx.spawn_in(window, async move |this, cx| {
                    let res = bg
                        .spawn(async move { load_memory_image_document(name, img, opts) })
                        .await;
                    let _ = this.update_in(cx, |app, window, cx| {
                        match side {
                            Side::Left => app.left_loading = false,
                            Side::Right => app.right_loading = false,
                        }
                        app.active_progress = None;
                        app.ocr_status = probe_ocr_status();
                        match res {
                            Ok(doc) => app.finish_loaded_doc(side, doc, window, cx),
                            Err(err) => window.push_notification(
                                Notification::error(format!("剪贴板 OCR 失败: {err}")),
                                cx,
                            ),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Err(err) => {
                window.push_notification(Notification::warning(format!("{err}")), cx);
            }
        }
    }

    pub fn copy_text_to_clipboard(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match write_clipboard_text(text) {
            Ok(()) => window.push_notification(
                Notification::success(self.lang.pick("已复制到剪贴板", "Copied to clipboard")),
                cx,
            ),
            Err(err) => {
                window.push_notification(Notification::error(format!("复制失败: {err}")), cx)
            }
        }
    }

    pub fn submit_pdf_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((side, paths)) = self.pending_password_prompt.take() else {
            return;
        };
        let pwd = self.password_input.read(cx).value().to_string();
        if pwd.is_empty() {
            self.pending_password_prompt = Some((side, paths));
            return;
        }
        self.load_paths(side, paths, Some(pwd), window, cx);
    }

    pub fn reload_pdfs_for_ocr_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .left_doc
            .as_ref()
            .is_some_and(|d| d.format == DocFormat::Pdf)
            && !self.left_source_paths.is_empty()
        {
            let p = self.left_source_paths.clone();
            self.load_paths(Side::Left, p, None, window, cx);
        }
        if self
            .right_doc
            .as_ref()
            .is_some_and(|d| d.format == DocFormat::Pdf)
            && !self.right_source_paths.is_empty()
        {
            let p = self.right_source_paths.clone();
            self.load_paths(Side::Right, p, None, window, cx);
        }
    }

    pub fn swap_documents(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.left_doc.is_none() && self.right_doc.is_none() {
            return;
        }
        std::mem::swap(&mut self.left_doc, &mut self.right_doc);
        std::mem::swap(&mut self.left_source_paths, &mut self.right_source_paths);
        std::mem::swap(&mut self.left_page_cache, &mut self.right_page_cache);
        self.pixel_diffs.clear();
        self.recompute_diff();
        cx.notify();
    }

    pub fn recompute_diff(&mut self) {
        self.selected_change_id = None;
        self.active_sheet_idx = 0;

        if let (Some(left), Some(right)) = (&self.left_doc, &self.right_doc) {
            let report = compute_diff(left, right, &self.diff_options);
            self.selected_change_id = report.changes.first().map(|c| c.id);
            if let Some(first_sheet) = report
                .changes
                .first()
                .and_then(|c| c.table_target)
                .map(|t| t.sheet_idx)
            {
                self.active_sheet_idx = first_sheet;
            }
            let layout_zh = if report.stats.layout_shifted > 0 {
                format!(" / 微移 {}", report.stats.layout_shifted)
            } else {
                String::new()
            };
            let layout_en = if report.stats.layout_shifted > 0 {
                format!(" / Layout {}", report.stats.layout_shifted)
            } else {
                String::new()
            };
            self.status_message = Some(self.lang.pick_owned(
                format!(
                    "比对完成（{} ↔ {}）：共 {} 处（改 {} / 增 {} / 删 {} / 移 {}{} / 高敏感 {}），{} ms",
                    left.format_badge(),
                    right.format_badge(),
                    report.stats.total,
                    report.stats.replaced,
                    report.stats.inserted,
                    report.stats.deleted,
                    report.stats.moved,
                    layout_zh,
                    report.stats.high_risk,
                    report.elapsed_ms
                ),
                format!(
                    "Done ({} ↔ {}): {} diffs (Mod {} / Ins {} / Del {} / Mov {}{} / Risk {}), {} ms",
                    left.format_badge(),
                    right.format_badge(),
                    report.stats.total,
                    report.stats.replaced,
                    report.stats.inserted,
                    report.stats.deleted,
                    report.stats.moved,
                    layout_en,
                    report.stats.high_risk,
                    report.elapsed_ms
                ),
            ));
            self.report = Some(report);
        } else {
            self.report = None;
        }
    }

    pub fn has_any_visual_side(&self) -> bool {
        self.left_doc.as_ref().is_some_and(|d| d.is_visual())
            || self.right_doc.as_ref().is_some_and(|d| d.is_visual())
    }

    pub fn both_visual_sides(&self) -> bool {
        self.left_doc.as_ref().is_some_and(|d| d.is_visual())
            && self.right_doc.as_ref().is_some_and(|d| d.is_visual())
    }

    pub fn is_table_mode(&self) -> bool {
        self.report
            .as_ref()
            .is_some_and(|r| r.table_diff.is_some())
    }

    fn render_scale_for_zoom(&self) -> f32 {
        (self.zoom * 1.5).clamp(1.25, 2.6)
    }

    /// 按需高清渲染围绕 `center_page` 的页窗（同时配合 LRU 淘汰控制显存/内存占用）。
    fn trigger_render_visible_pages(
        &mut self,
        side: Side,
        center_page: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let doc = match side {
            Side::Left => self.left_doc.clone(),
            Side::Right => self.right_doc.clone(),
        };
        let Some(doc) = doc else { return };
        let DocPayload::Pdf {
            raw_bytes,
            password,
            pages,
        } = &doc.payload
        else {
            return;
        };

        let total = pages.len();
        if total == 0 {
            return;
        }
        let scale = self.render_scale_for_zoom();
        let (cache_ref, prev_scale) = match side {
            Side::Left => (&mut self.left_page_cache, &mut self.left_render_scale),
            Side::Right => (&mut self.right_page_cache, &mut self.right_render_scale),
        };
        if (*prev_scale - scale).abs() >= 0.18 {
            cache_ref.clear();
            *prev_scale = scale;
        }

        // 小文档（<= 16 页）一次渲染全集体验最丝滑；大文档只按需渲染当前页前后 6 页窗口！
        let indices: Vec<usize> = if total <= 16 {
            (0..total).filter(|i| !cache_ref.contains_key(i)).collect()
        } else {
            let start = center_page.saturating_sub(4);
            let end = (center_page + 8).min(total);
            (start..end).filter(|i| !cache_ref.contains_key(i)).collect()
        };

        if indices.is_empty() {
            return;
        }

        match side {
            Side::Left => self.left_rendering = true,
            Side::Right => self.right_rendering = true,
        }

        let bytes = raw_bytes.clone();
        let pwd = password.clone();
        let bg = cx.background_executor().clone();

        cx.spawn_in(window, async move |this, cx| {
            let rendered = bg
                .spawn(async move { render_pdf_page_subset(bytes, pwd.as_deref(), &indices, scale) })
                .await;

            let _ = this.update_in(cx, |app, window, cx| {
                match side {
                    Side::Left => app.left_rendering = false,
                    Side::Right => app.right_rendering = false,
                }
                match rendered {
                    Ok(batch) => {
                        let cache = match side {
                            Side::Left => &mut app.left_page_cache,
                            Side::Right => &mut app.right_page_cache,
                        };
                        for (idx, rp) in batch {
                            cache.insert(idx, rp);
                        }
                        // LRU 内存保护：百页以上大 PDF 最多保留离当前页最近的 24 页位图
                        if cache.len() > 24 {
                            let mut keys: Vec<usize> = cache.keys().copied().collect();
                            keys.sort_by_key(|&k| k.abs_diff(center_page));
                            let keep: HashSet<usize> = keys.into_iter().take(24).collect();
                            cache.retain(|k, _| keep.contains(k));
                        }
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(format!("PDF 页面渲染失败: {err}")),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 异步计算双侧视觉页面的像素级比对图（红蓝叠图 / 差异热区 / 卷帘对齐图）。
    pub fn ensure_pixel_diffs_computed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pixel_computing || !self.both_visual_sides() {
            return;
        }
        let (Some(left_doc), Some(right_doc)) = (self.left_doc.clone(), self.right_doc.clone())
        else {
            return;
        };
        let count = left_doc.page_count().min(right_doc.page_count());
        let missing: Vec<usize> = (0..count)
            .filter(|i| !self.pixel_diffs.contains_key(i))
            .collect();
        if missing.is_empty() {
            return;
        }

        self.pixel_computing = true;
        let pixel_opts = self.pixel_diff_options;
        let pdf_scale = if pixel_opts.strict_precision { 3.0 } else { 1.5 };
        let bg = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let computed = bg
                .spawn(async move {
                    let mut out = Vec::with_capacity(missing.len());
                    for idx in missing {
                        let l_rgba = extract_doc_page_rgba(&left_doc, idx, pdf_scale);
                        let r_rgba = extract_doc_page_rgba(&right_doc, idx, pdf_scale);
                        if let (Some(l), Some(r)) = (l_rgba, r_rgba) {
                            out.push(compute_page_pixel_diff_with_options(idx, &l, &r, pixel_opts));
                        }
                    }
                    out
                })
                .await;

            let _ = this.update_in(cx, |app, window, cx| {
                app.pixel_computing = false;
                // 若计算期间用户切换了像素精度或配准参数，则放弃过期批次并立刻按最新参数重启计算
                if app.pixel_diff_options == pixel_opts {
                    for item in computed {
                        app.pixel_diffs.insert(item.page_index, item);
                    }
                } else {
                    app.pixel_diffs.clear();
                    app.ensure_pixel_diffs_computed(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn filtered_change_ids(&self) -> Vec<usize> {
        let Some(report) = &self.report else {
            return Vec::new();
        };
        let query = self.search_query.trim().to_lowercase();
        report
            .changes
            .iter()
            .filter(|c| match self.filter {
                DiffFilter::All => true,
                DiffFilter::HighRisk => c.is_high_risk(),
                DiffFilter::Replace => c.kind == ChangeKind::Replace,
                DiffFilter::Insert => c.kind == ChangeKind::Insert,
                DiffFilter::Delete => c.kind == ChangeKind::Delete,
                DiffFilter::Moved => c.kind == ChangeKind::Moved,
                DiffFilter::LayoutShift => c.kind == ChangeKind::LayoutShift,
                DiffFilter::Unreviewed => !self.review.is_reviewed(c.id),
                DiffFilter::Rejected => self.review.decision(c.id) == ReviewDecision::Rejected,
            })
            .filter(|c| {
                if query.is_empty() {
                    true
                } else {
                    c.old_text.to_lowercase().contains(&query)
                        || c.new_text.to_lowercase().contains(&query)
                        || c.location_label.to_lowercase().contains(&query)
                        || c.context_before.to_lowercase().contains(&query)
                        || c.context_after.to_lowercase().contains(&query)
                        || self.review.note(c.id).to_lowercase().contains(&query)
                }
            })
            .map(|c| c.id)
            .collect()
    }

    pub fn commit_active_note(&mut self, cx: &mut Context<Self>) {
        if let Some(cid) = self.selected_change_id {
            let text = self.note_input.read(cx).value().to_string();
            self.review.set_note(cid, text);
            cx.notify();
        }
    }

    pub fn select_change(&mut self, change_id: usize, cx: &mut Context<Self>) {
        self.selected_change_id = Some(change_id);
        self.scroll_to_selected_change(change_id);
        cx.notify();
    }

    pub fn select_change_with_window(
        &mut self,
        change_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_active_note(cx);
        self.selected_change_id = Some(change_id);
        let existing_note = self.review.note(change_id).to_string();
        self.note_input
            .update(cx, |inp, cx| inp.set_value(existing_note, window, cx));
        self.scroll_to_selected_change(change_id);

        // 大 PDF 跳转到某页时按需触发该页附近高清渲染
        let anchors = self
            .report
            .as_ref()
            .and_then(|r| r.changes.get(change_id))
            .map(|c| (c.left_anchor, c.right_anchor));
        if let Some((left_anchor, right_anchor)) = anchors {
            if let Some(DocAnchor::PageRect { page_index, .. }) = left_anchor {
                self.trigger_render_visible_pages(Side::Left, page_index, window, cx);
            }
            if let Some(DocAnchor::PageRect { page_index, .. }) = right_anchor {
                self.trigger_render_visible_pages(Side::Right, page_index, window, cx);
            }
        }
        cx.notify();
    }

    fn scroll_to_selected_change(&mut self, change_id: usize) {
        let nav_info = self.report.as_ref().and_then(|report| {
            let change = report.changes.get(change_id)?;
            let text_row_idx = report
                .text_rows
                .iter()
                .filter(|r| !self.text_only_diffs || r.kind.is_some())
                .position(|r| r.linked_change_id == Some(change_id));
            let table_visible_row = change.table_target.and_then(|target| {
                let sheet = report.table_diff.as_ref()?.sheets.get(target.sheet_idx)?;
                if !self.table_only_diffs {
                    Some((target.sheet_idx, target.aligned_row_idx))
                } else {
                    let vis_idx = sheet
                        .rows
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| r.row_kind.is_some())
                        .position(|(orig_idx, _)| orig_idx == target.aligned_row_idx)?;
                    Some((target.sheet_idx, vis_idx))
                }
            });
            Some((
                change.left_anchor,
                change.right_anchor,
                text_row_idx,
                table_visible_row,
            ))
        });

        if let Some((left_anchor, right_anchor, text_row_idx, table_vis)) = nav_info {
            match self.view_mode {
                ViewMode::SmartCompare => {
                    if let Some((sheet_idx, row_idx)) = table_vis {
                        self.active_sheet_idx = sheet_idx;
                        self.table_scroll.scroll_to_top_of_item(row_idx);
                    } else {
                        if let Some(anchor) = left_anchor {
                            self.scroll_side_to_anchor(Side::Left, anchor);
                        }
                        if let Some(anchor) = right_anchor {
                            self.scroll_side_to_anchor(Side::Right, anchor);
                        }
                    }
                }
                ViewMode::TextDiff => {
                    if let Some(idx) = text_row_idx {
                        self.text_scroll.scroll_to_top_of_item(idx);
                    }
                }
                ViewMode::PixelDiff => {
                    if let Some(DocAnchor::PageRect { page_index, .. }) = left_anchor.or(right_anchor)
                    {
                        self.pixel_scroll.scroll_to_top_of_item(page_index);
                    }
                }
            }
        }
    }

    pub fn navigate_diff(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.filtered_change_ids();
        if ids.is_empty() {
            return;
        }
        let next_id = match self.selected_change_id {
            Some(cur) => match ids.iter().position(|&id| id == cur) {
                Some(pos) => {
                    if forward {
                        ids[(pos + 1) % ids.len()]
                    } else {
                        ids[(pos + ids.len() - 1) % ids.len()]
                    }
                }
                None => ids[0],
            },
            None => ids[0],
        };
        self.select_change_with_window(next_id, window, cx);
    }

    pub fn set_zoom(&mut self, new_zoom: f32, window: &mut Window, cx: &mut Context<Self>) {
        let clamped = ((new_zoom * 100.0).round() / 100.0).clamp(0.5, 2.25);
        if (clamped - self.zoom).abs() < 0.001 {
            return;
        }
        let prev_scale = self.render_scale_for_zoom();
        self.zoom = clamped;
        let next_scale = self.render_scale_for_zoom();
        if (next_scale - prev_scale).abs() >= 0.2 {
            self.trigger_render_visible_pages(Side::Left, 0, window, cx);
            self.trigger_render_visible_pages(Side::Right, 0, window, cx);
        }
        cx.notify();
    }

    pub fn export_report_as(
        &mut self,
        kind: ExportKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_active_note(cx);
        let (Some(left), Some(right), Some(report)) =
            (self.left_doc.clone(), self.right_doc.clone(), self.report.clone())
        else {
            window.push_notification(
                Notification::warning(self.lang.pick("请先加载两份文档", "Load two documents first")),
                cx,
            );
            return;
        };

        let review = self.review.clone();
        let lang = self.lang;
        let default_dir = left
            .path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let suggested_name = match kind {
            ExportKind::Html => "DiffAny_Report.html",
            ExportKind::AnnotatedPdf => "DiffAny_Annotated.pdf",
            ExportKind::Markdown => "DiffAny_Report.md",
            ExportKind::Json => "DiffAny_Report.json",
        };
        let rx = cx.prompt_for_new_path(&default_dir, Some(suggested_name));
        let bg = cx.background_executor().clone();

        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(target_path))) = rx.await else {
                return;
            };
            let res = bg
                .spawn(async move {
                    match kind {
                        ExportKind::Html => {
                            let html = export_html_report(&left, &right, &report, &review, lang);
                            std::fs::write(&target_path, html)?;
                            Ok(target_path)
                        }
                        ExportKind::Markdown => {
                            let md = export_markdown_report(&left, &right, &report, &review, lang);
                            std::fs::write(&target_path, md)?;
                            Ok(target_path)
                        }
                        ExportKind::Json => {
                            let json = export_json_report(&left, &right, &report, &review)?;
                            std::fs::write(&target_path, json)?;
                            Ok(target_path)
                        }
                        ExportKind::AnnotatedPdf => {
                            let (target_doc, boxes) =
                                if matches!(right.payload, DocPayload::Pdf { .. }) {
                                    (&right, &report.right_page_highlights)
                                } else {
                                    (&left, &report.left_page_highlights)
                                };
                            export_annotated_pdf(
                                target_doc,
                                boxes,
                                &report,
                                &review,
                                &target_path,
                            )?;
                            Ok::<PathBuf, anyhow::Error>(target_path)
                        }
                    }
                })
                .await;

            let _ = cx.update(|window, cx| match res {
                Ok(p) => window.push_notification(
                    Notification::success(format!("导出成功: {}", p.display())),
                    cx,
                ),
                Err(err) => {
                    window.push_notification(Notification::error(format!("导出失败: {err}")), cx)
                }
            });
        })
        .detach();
    }

    pub fn export_dir_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir_report) = self.dir_report.clone() else {
            return;
        };
        let lang = self.lang;
        let rx = cx.prompt_for_new_path(&dir_report.left_root, Some("DiffAny_Directory_Report.html"));
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let html = export_dir_html_report(&dir_report, lang);
            let res = std::fs::write(&path, html);
            let _ = cx.update(|window, cx| match res {
                Ok(()) => window.push_notification(
                    Notification::success(format!("目录报告已导出至 {}", path.display())),
                    cx,
                ),
                Err(err) => {
                    window.push_notification(Notification::error(format!("导出失败: {err}")), cx)
                }
            });
        })
        .detach();
    }

    pub fn save_session_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_active_note(cx);
        let session = DiffSessionFile {
            version: DiffSessionFile::CURRENT_VERSION,
            left_paths: self.left_source_paths.clone(),
            right_paths: self.right_source_paths.clone(),
            force_ocr: self.force_ocr,
            diff_options: self.diff_options.clone(),
            review: self.review.clone(),
        };
        let default_dir = self
            .left_source_paths
            .first()
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let rx = cx.prompt_for_new_path(&default_dir, Some("proofread.diffany"));

        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let res = session.save_to_path(&path);
            let _ = cx.update(|window, cx| match res {
                Ok(()) => window.push_notification(
                    Notification::success(format!("校对会话已保存至 {}", path.display())),
                    cx,
                ),
                Err(err) => {
                    window.push_notification(Notification::error(format!("保存失败: {err}")), cx)
                }
            });
        })
        .detach();
    }

    pub fn load_session_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 .diffany 校对工程会话文件".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |app, window, cx| {
                app.apply_session_from_path(&path, window, cx);
            });
        })
        .detach();
    }

    fn apply_session_from_path(
        &mut self,
        path: &PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match DiffSessionFile::load_from_path(path) {
            Ok(sess) => {
                self.force_ocr = sess.force_ocr;
                self.diff_options = sess.diff_options;
                self.review = sess.review;
                let re_val = self.diff_options.ignore_regex_pattern.clone();
                self.regex_input
                    .update(cx, |inp, cx| inp.set_value(re_val, window, cx));
                if !sess.left_paths.is_empty() {
                    self.load_paths(Side::Left, sess.left_paths, None, window, cx);
                }
                if !sess.right_paths.is_empty() {
                    self.load_paths(Side::Right, sess.right_paths, None, window, cx);
                }
                window.push_notification(
                    Notification::success(format!("已恢复校对会话: {}", path.display())),
                    cx,
                );
            }
            Err(err) => {
                window.push_notification(Notification::error(format!("加载会话失败: {err}")), cx);
            }
        }
    }

    pub fn refresh_model_manager_state(&mut self) {
        self.ocr_status = probe_ocr_status();
        self.model_rows = list_model_statuses();
        self.cache_stats = ocr_cache::cache_stats();
    }

    fn trigger_download_model(
        &mut self,
        model_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tracker = self.start_progress_tracker(
            format!("正在下载模型 {model_id}..."),
            window,
            cx,
        );
        let shared = tracker.shared.clone();
        let cancel = tracker.cancel.clone();
        let mirror = self.use_china_mirror;
        let bg = cx.background_executor().clone();

        cx.spawn_in(window, async move |this, cx| {
            let res = bg
                .spawn(async move {
                    download_model(&model_id, mirror, Some(cancel), move |frac, msg| {
                        if let Ok(mut g) = shared.lock() {
                            *g = (frac, msg);
                        }
                    })
                    .map(|dir| (model_id, dir))
                })
                .await;

            let _ = this.update_in(cx, |app, window, cx| {
                app.active_progress = None;
                match res {
                    Ok((id, dir)) => {
                        app.ocr_status = select_model_and_reload(Some(id));
                        app.refresh_model_manager_state();
                        window.push_notification(
                            Notification::success(format!("模型下载并切换完成 ({})", dir.display())),
                            cx,
                        );
                    }
                    Err(err) if !is_cancelled_error(&err) => {
                        window.push_notification(
                            Notification::error(format!("下载失败: {err}")),
                            cx,
                        );
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn page_display_size(&self, doc: &LoadedDocument, page_index: usize) -> (f32, f32) {
        let Some(pages) = doc.visual_pages() else {
            return (595.0, 842.0);
        };
        let page = &pages[page_index];
        let base_scale = 0.92 * self.zoom;
        (page.width_pt * base_scale, page.height_pt * base_scale)
    }

    fn scroll_side_to_anchor(&mut self, side: Side, anchor: DocAnchor) {
        match anchor {
            DocAnchor::PageRect { page_index, rect } => {
                self.scroll_visual_to_rect(side, page_index, rect);
            }
            DocAnchor::BlockSpan { block_index, .. } => {
                let handle = match side {
                    Side::Left => &self.left_scroll,
                    Side::Right => &self.right_scroll,
                };
                handle.scroll_to_top_of_item(block_index);
            }
        }
    }

    fn scroll_visual_to_rect(&mut self, side: Side, page_index: usize, rect: NormRect) {
        let (doc, handle) = match side {
            Side::Left => (&self.left_doc, &self.left_scroll),
            Side::Right => (&self.right_doc, &self.right_scroll),
        };
        let Some(doc) = doc else {
            return;
        };

        let mut y_acc: f32 = visual_view::CANVAS_TOP_PADDING;
        for idx in 0..page_index.min(doc.page_count()) {
            let (_, h) = self.page_display_size(doc, idx);
            y_acc += visual_view::PAGE_HEADER_HEIGHT + h + visual_view::PAGE_CARD_GAP;
        }
        if page_index < doc.page_count() {
            let (_, h) = self.page_display_size(doc, page_index);
            y_acc += visual_view::PAGE_HEADER_HEIGHT + rect.y * h;
        }

        let viewport_h = f32::from(handle.bounds().size.height).max(400.0);
        let max_y = f32::from(handle.max_offset().y).max(0.0);
        let target_scroll = (y_acc - viewport_h * 0.34).clamp(0.0, max_y);
        let offset = point(handle.offset().x, px(-target_scroll));
        handle.set_offset(offset);

        match side {
            Side::Left => self.last_left_scroll_y = -target_scroll,
            Side::Right => self.last_right_scroll_y = -target_scroll,
        }
    }

    pub fn sync_scroll_positions(&mut self) {
        if !self.sync_scroll || self.view_mode != ViewMode::SmartCompare || self.is_table_mode() {
            return;
        }
        let left_y = f32::from(self.left_scroll.offset().y);
        let right_y = f32::from(self.right_scroll.offset().y);

        let left_changed = (left_y - self.last_left_scroll_y).abs() > 0.5;
        let right_changed = (right_y - self.last_right_scroll_y).abs() > 0.5;

        if left_changed && !right_changed {
            let left_max = f32::from(self.left_scroll.max_offset().y).max(1.0);
            let right_max = f32::from(self.right_scroll.max_offset().y).max(1.0);
            let ratio = (-left_y / left_max).clamp(0.0, 1.0);
            let target_right_y = -(ratio * right_max);
            self.right_scroll
                .set_offset(point(self.right_scroll.offset().x, px(target_right_y)));
            self.last_left_scroll_y = left_y;
            self.last_right_scroll_y = target_right_y;
        } else if right_changed && !left_changed {
            let right_max = f32::from(self.right_scroll.max_offset().y).max(1.0);
            let left_max = f32::from(self.left_scroll.max_offset().y).max(1.0);
            let ratio = (-right_y / right_max).clamp(0.0, 1.0);
            let target_left_y = -(ratio * left_max);
            self.left_scroll
                .set_offset(point(self.left_scroll.offset().x, px(target_left_y)));
            self.last_right_scroll_y = right_y;
            self.last_left_scroll_y = target_left_y;
        } else {
            self.last_left_scroll_y = left_y;
            self.last_right_scroll_y = right_y;
        }
    }

    /// 滚动大 PDF 时按需触发视口附近页面的后台高清渲染。
    fn ensure_scrolled_pages_rendered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view_mode != ViewMode::SmartCompare {
            return;
        }
        for side in [Side::Left, Side::Right] {
            let (doc_opt, scroll, rendering, cache) = match side {
                Side::Left => (
                    &self.left_doc,
                    &self.left_scroll,
                    self.left_rendering,
                    &self.left_page_cache,
                ),
                Side::Right => (
                    &self.right_doc,
                    &self.right_scroll,
                    self.right_rendering,
                    &self.right_page_cache,
                ),
            };
            if rendering {
                continue;
            }
            let Some(doc) = doc_opt else { continue };
            if doc.format != DocFormat::Pdf || doc.page_count() <= 16 {
                continue;
            }
            let y_scrolled = (-f32::from(scroll.offset().y)).max(0.0);
            let max_y = f32::from(scroll.max_offset().y).max(1.0);
            let approx_page = ((y_scrolled / max_y) * doc.page_count().saturating_sub(1) as f32)
                .round() as usize;
            if !cache.contains_key(&approx_page) {
                self.trigger_render_visible_pages(side, approx_page, window, cx);
            }
        }
    }

    pub fn toggle_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.lang = self.lang.toggle();
        let lang = self.lang;
        window.set_window_title(lang.app_window_title());
        self.search_input.update(cx, |inp, cx| {
            inp.set_placeholder(
                lang.pick(
                    "搜索差异内容、单元格或关键词...",
                    "Search diffs, cells or keywords...",
                ),
                window,
                cx,
            );
        });
        self.doc_search_input.update(cx, |inp, cx| {
            inp.set_placeholder(
                lang.pick(
                    "在正文中查找关键词 (Ctrl+F)...",
                    "Find in document text (Ctrl+F)...",
                ),
                window,
                cx,
            );
        });
        self.note_input.update(cx, |inp, cx| {
            inp.set_placeholder(
                lang.pick(
                    "输入此条差异的审阅意见（回车或点保存）...",
                    "Add review note for this change...",
                ),
                window,
                cx,
            );
        });
        self.regex_input.update(cx, |inp, cx| {
            inp.set_placeholder(
                lang.pick(
                    "例如: \\d{4}-\\d{2}-\\d{2} 或 V\\d+\\.\\d+",
                    "e.g. \\d{4}-\\d{2}-\\d{2}",
                ),
                window,
                cx,
            );
        });
        self.password_input.update(cx, |inp, cx| {
            inp.set_placeholder(
                lang.pick("输入 PDF 打开密码...", "Enter PDF password..."),
                window,
                cx,
            );
        });
        if let (Some(left), Some(right), Some(report)) =
            (&self.left_doc, &self.right_doc, &self.report)
        {
            self.status_message = Some(lang.pick_owned(
                format!(
                    "比对完成（{} ↔ {}）：共 {} 处（改 {} / 增 {} / 删 {} / 移 {} / 高敏感 {}），{} ms",
                    left.format_badge(),
                    right.format_badge(),
                    report.stats.total,
                    report.stats.replaced,
                    report.stats.inserted,
                    report.stats.deleted,
                    report.stats.moved,
                    report.stats.high_risk,
                    report.elapsed_ms
                ),
                format!(
                    "Done ({} ↔ {}): {} diffs (Mod {} / Ins {} / Del {} / Mov {} / Risk {}), {} ms",
                    left.format_badge(),
                    right.format_badge(),
                    report.stats.total,
                    report.stats.replaced,
                    report.stats.inserted,
                    report.stats.deleted,
                    report.stats.moved,
                    report.stats.high_risk,
                    report.elapsed_ms
                ),
            ));
        }
        cx.notify();
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_mode = if cx.theme().is_dark() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        Theme::change(next_mode, Some(window), cx);
        cx.notify();
    }

    fn render_primary_compare_view(
        &self,
        palette: DiffPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.is_table_mode() {
            return self
                .render_table_compare_view(palette, cx)
                .into_any_element();
        }

        let left_el = self.render_adaptive_side_pane(Side::Left, palette, cx);
        let right_el = self.render_adaptive_side_pane(Side::Right, palette, cx);

        h_resizable("smart-dual-pane")
            .child(resizable_panel().child(left_el))
            .child(resizable_panel().child(right_el))
            .into_any_element()
    }

    fn render_adaptive_side_pane(
        &self,
        side: Side,
        palette: DiffPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let doc = match side {
            Side::Left => self.left_doc.as_ref(),
            Side::Right => self.right_doc.as_ref(),
        };
        let Some(doc) = doc else {
            return div().size_full().into_any_element();
        };

        if doc.is_visual() {
            self.render_visual_pane(side, palette, cx)
        } else {
            self.render_rich_pane(side, palette, cx)
        }
    }

    fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.lang;
        let theme = cx.theme();
        let bg = theme.background;
        let card_bg = theme.secondary;
        let border = theme.border;
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let primary = theme.primary;

        let left_info = self.left_doc.as_ref().map(|d| {
            format!(
                "{}（{} · {} / {} 字符）",
                d.display_name,
                d.format_badge(),
                d.unit_count_label(),
                d.total_chars
            )
        });
        let right_info = self.right_doc.as_ref().map(|d| {
            format!(
                "{}（{} · {} / {} 字符）",
                d.display_name,
                d.format_badge(),
                d.unit_count_label(),
                d.total_chars
            )
        });

        v_flex()
            .size_full()
            .bg(bg)
            .items_center()
            .justify_center()
            .p_8()
            .gap_5()
            .child(
                v_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_2xl()
                            .font_semibold()
                            .text_color(fg)
                            .child(lang.app_window_title()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .text_center()
                            .child(lang.pick(
                                "支持 PDF / 扫描件 OCR / 图片 / DOC & DOCX / PPT / Excel 公式与主键对齐 / 文件夹批量比对 / 剪贴板截图直贴。",
                                "Compare PDF, scanned OCR, images, DOC/DOCX, PPT, Excel (values & formulas), folders, or clipboard screenshots.",
                            )),
                    ),
            )
            .child(
                h_flex()
                    .w(px(820.))
                    .max_w_full()
                    .gap_5()
                    .child(self.render_drop_card(
                        Side::Left,
                        lang.pick("基准文档（原稿 / 左）", "Baseline Document (Left)"),
                        left_info,
                        self.left_loading,
                        card_bg,
                        border,
                        primary,
                        fg,
                        muted,
                        cx,
                    ))
                    .child(self.render_drop_card(
                        Side::Right,
                        lang.pick("校对文档（修订版 / 右）", "Target Document (Right)"),
                        right_info,
                        self.right_loading,
                        card_bg,
                        border,
                        primary,
                        fg,
                        muted,
                        cx,
                    )),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        Button::new("empty-dir-compare-btn")
                            .outline()
                            .small()
                            .icon(IconName::Folder)
                            .label(lang.pick("文件夹递归批量比对", "Compare Two Folders"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.prompt_compare_directories(window, cx);
                            })),
                    )
                    .child(
                        Button::new("empty-load-session-btn")
                            .outline()
                            .small()
                            .icon(IconName::HardDrive)
                            .label(lang.pick("打开历史 .diffany 会话", "Open .diffany Session"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.load_session_file(window, cx);
                            })),
                    )
                    .child(
                        Button::new("empty-model-mgr-btn")
                            .outline()
                            .small()
                            .icon(IconName::Cpu)
                            .label(lang.pick("OCR 模型管理", "OCR Model Manager"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_model_manager = true;
                                this.refresh_model_manager_state();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!(
                        "{} · F7 / Shift+F7 · Ctrl+F · Ctrl+Shift+1/2",
                        self.ocr_status.localized_detail(lang)
                    )),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_drop_card(
        &self,
        side: Side,
        title: &'static str,
        loaded_info: Option<String>,
        loading: bool,
        card_bg: Hsla,
        border: Hsla,
        primary: Hsla,
        fg: Hsla,
        muted: Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let lang = self.lang;
        let is_loaded = loaded_info.is_some();
        let id = match side {
            Side::Left => "drop-card-left",
            Side::Right => "drop-card-right",
        };
        let btn_id = match side {
            Side::Left => "drop-btn-left",
            Side::Right => "drop-btn-right",
        };
        let paste_id = match side {
            Side::Left => "drop-paste-left",
            Side::Right => "drop-paste-right",
        };

        v_flex()
            .id(id)
            .flex_1()
            .h(px(236.))
            .p_5()
            .rounded(px(12.))
            .bg(card_bg)
            .border_2()
            .border_color(if is_loaded { primary } else { border })
            .items_center()
            .justify_center()
            .gap_3()
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                this.handle_dropped_paths(paths.paths(), side, window, cx);
            }))
            .child(
                Icon::new(if is_loaded {
                    IconName::CircleCheck
                } else {
                    IconName::FileText
                })
                .large()
                .text_color(if is_loaded { primary } else { muted }),
            )
            .child(div().text_base().font_semibold().text_color(fg).child(title))
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .text_center()
                    .child(if loading {
                        lang.pick("正在解析文档（扫描件/图片将自动 OCR）...", "Loading document...")
                            .to_string()
                    } else if let Some(info) = loaded_info {
                        info
                    } else {
                        lang.pick(
                            "拖放文件/文件夹至此，或点击选择 / 粘贴剪贴板截图",
                            "Drop files/folders here, browse, or paste clipboard",
                        )
                        .to_string()
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new(btn_id)
                            .outline()
                            .small()
                            .icon(IconName::FolderOpen)
                            .label(lang.pick("选择文件", "Open File"))
                            .loading(loading)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.prompt_open_file(side, window, cx);
                            })),
                    )
                    .child(
                        Button::new(paste_id)
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .label(lang.pick("粘贴剪贴板", "Paste"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.paste_from_clipboard(side, window, cx);
                            })),
                    ),
            )
    }

    fn render_progress_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tracker = self.active_progress.as_ref()?;
        let (frac, label) = tracker
            .shared
            .lock()
            .map(|g| g.clone())
            .unwrap_or((0.1, String::new()));
        let theme = cx.theme();
        let lang = self.lang;

        Some(
            h_flex()
                .h(px(34.))
                .w_full()
                .px_4()
                .gap_3()
                .bg(theme.secondary)
                .border_b_1()
                .border_color(theme.border)
                .items_center()
                .child(Icon::new(IconName::Loader).xsmall().text_color(theme.primary))
                .child(
                    div()
                        .text_xs()
                        .font_medium()
                        .text_color(theme.foreground)
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .max_w(px(320.))
                        .child(Progress::new("active-task-progress").value((frac * 100.0).clamp(2.0, 100.0))),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{:.0}%", (frac * 100.0).clamp(0.0, 100.0))),
                )
                .child(
                    Button::new("cancel-task-btn")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .label(lang.pick("取消", "Cancel"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_active_task(cx);
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_doc_search_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.show_doc_search {
            return None;
        }
        let theme = cx.theme();
        let lang = self.lang;
        Some(
            h_flex()
                .h(px(38.))
                .w_full()
                .px_4()
                .gap_2()
                .bg(theme.secondary)
                .border_b_1()
                .border_color(theme.border)
                .items_center()
                .child(Icon::new(IconName::Search).small().text_color(theme.primary))
                .child(
                    div()
                        .w(px(320.))
                        .child(Input::new(&self.doc_search_input).small().cleanable(true)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(lang.pick(
                            "在结构化正文与逐字文本视图中实时高亮所有命中词",
                            "Highlights matching text in Rich & Text views",
                        )),
                )
                .child(div().flex_1())
                .child(
                    Button::new("close-doc-search")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_doc_search = false;
                            this.doc_search_query.clear();
                            this.doc_search_input
                                .update(cx, |inp, cx| inp.set_value("", window, cx));
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_password_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.pending_password_prompt.as_ref()?;
        let lang = self.lang;
        let theme = cx.theme();

        Some(
            div()
                .absolute()
                .inset_0()
                .bg(gpui::black().opacity(0.45))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    v_flex()
                        .w(px(400.))
                        .p_5()
                        .gap_3()
                        .rounded(px(12.))
                        .bg(theme.background)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_lg()
                        .child(
                            div()
                                .text_base()
                                .font_semibold()
                                .text_color(theme.foreground)
                                .child(lang.pick("PDF 已加密，请输入打开密码", "Encrypted PDF Password")),
                        )
                        .child(Input::new(&self.password_input).small())
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("pwd-cancel")
                                        .ghost()
                                        .small()
                                        .label(lang.pick("取消", "Cancel"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pending_password_prompt = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("pwd-submit")
                                        .primary()
                                        .small()
                                        .label(lang.pick("解密并打开", "Unlock"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_pdf_password(window, cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_model_manager_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.show_model_manager {
            return None;
        }
        let lang = self.lang;
        let theme = cx.theme();
        let (cache_files, cache_bytes) = self.cache_stats;
        let busy = self.active_progress.is_some();

        let mut cards: Vec<AnyElement> = Vec::with_capacity(self.model_rows.len());
        for row in &self.model_rows {
            let model_id = row.entry.id.to_string();
            let model_id_dl = model_id.clone();
            let desc = match lang {
                Lang::Zh => row.entry.desc_zh,
                Lang::En => row.entry.desc_en,
            };
            cards.push(
                h_flex()
                    .w_full()
                    .p_3()
                    .gap_3()
                    .rounded(px(8.))
                    .bg(theme.secondary)
                    .border_1()
                    .border_color(if row.active { theme.primary } else { theme.border })
                    .items_center()
                    .justify_between()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .text_color(theme.foreground)
                                            .child(row.entry.name),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(theme.background)
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(row.entry.size_label),
                                    )
                                    .when(row.active, |el| {
                                        el.child(
                                            div()
                                                .px_1p5()
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(theme.primary.opacity(0.18))
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(theme.primary)
                                                .child(lang.pick("当前生效", "Active")),
                                        )
                                    }),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(desc))
                            .when_some(row.local_dir.as_ref(), |el, dir| {
                                el.child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(dir.display().to_string()),
                                )
                            }),
                    )
                    .child(if row.installed {
                        Button::new(SharedString::from(format!("use-mdl-{model_id}")))
                            .outline()
                            .small()
                            .disabled(row.active || busy)
                            .label(if row.active {
                                lang.pick("已启用", "In Use")
                            } else {
                                lang.pick("切换使用", "Use Model")
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.ocr_status = select_model_and_reload(Some(model_id.clone()));
                                this.refresh_model_manager_state();
                                window.push_notification(
                                    Notification::success(format!("已切换 OCR 模型: {}", this.ocr_status.detail)),
                                    cx,
                                );
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        Button::new(SharedString::from(format!("dl-mdl-{model_id_dl}")))
                            .primary()
                            .small()
                            .disabled(busy)
                            .label(lang.pick("在线下载", "Download"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.trigger_download_model(model_id_dl.clone(), window, cx);
                            }))
                            .into_any_element()
                    })
                    .into_any_element(),
            );
        }

        Some(
            div()
                .absolute()
                .inset_0()
                .bg(gpui::black().opacity(0.45))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    v_flex()
                        .w(px(580.))
                        .max_w_full()
                        .p_5()
                        .gap_3()
                        .rounded(px(12.))
                        .bg(theme.background)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_lg()
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(Icon::new(IconName::Cpu).small().text_color(theme.primary))
                                        .child(
                                            div()
                                                .text_base()
                                                .font_semibold()
                                                .text_color(theme.foreground)
                                                .child(lang.pick(
                                                    "PP-OCRv6 模型管理与本地缓存",
                                                    "PP-OCRv6 Model Manager & Cache",
                                                )),
                                        ),
                                )
                                .child(
                                    Button::new("close-mm-btn")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.show_model_manager = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(self.ocr_status.localized_detail(lang)),
                                )
                                .when(!self.ocr_status.provider.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(theme.secondary)
                                            .text_size(px(10.))
                                            .font_semibold()
                                            .text_color(theme.primary)
                                            .child(self.ocr_status.provider.clone()),
                                    )
                                }),
                        )
                        .children(cards)
                        .child(
                            h_flex()
                                .pt_2()
                                .border_t_1()
                                .border_color(theme.border)
                                .items_center()
                                .justify_between()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child(lang.pick(
                                                    "使用国内镜像 (hf-mirror.com)",
                                                    "Use HF Mirror (hf-mirror.com)",
                                                )),
                                        )
                                        .child(
                                            Switch::new("mm-mirror-sw")
                                                .checked(self.use_china_mirror)
                                                .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                                    this.use_china_mirror = *checked;
                                                    cx.notify();
                                                })),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(lang.pick_owned(
                                                    format!(
                                                        "OCR 缓存: {} 页 ({:.1} KB)",
                                                        cache_files,
                                                        cache_bytes as f64 / 1024.0
                                                    ),
                                                    format!(
                                                        "OCR Cache: {} pages ({:.1} KB)",
                                                        cache_files,
                                                        cache_bytes as f64 / 1024.0
                                                    ),
                                                )),
                                        )
                                        .child(
                                            Button::new("clear-ocr-cache-btn")
                                                .outline()
                                                .xsmall()
                                                .disabled(cache_files == 0)
                                                .label(lang.pick("清空缓存", "Clear Cache"))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    let _ = ocr_cache::clear_cache();
                                                    this.refresh_model_manager_state();
                                                    window.push_notification(
                                                        Notification::success("已清空本地 OCR 磁盘缓存"),
                                                        cx,
                                                    );
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_status_bar(&self, palette: DiffPalette, cx: &Context<Self>) -> impl IntoElement {
        let lang = self.lang;
        let theme = cx.theme();
        let status = self.status_message.clone().unwrap_or_else(|| {
            lang.pick(
                "就绪 · 选择两份文档/文件夹，或直接 Ctrl+Shift+1/2 粘贴剪贴板截图开始校对",
                "Ready · Open two documents/folders or paste clipboard screenshots to diff",
            )
            .to_string()
        });

        h_flex()
            .h(px(28.))
            .w_full()
            .px_3()
            .bg(theme.title_bar)
            .border_t_1()
            .border_color(theme.border)
            .items_center()
            .justify_between()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .overflow_hidden()
                    .child(div().truncate().child(status)),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_color(if self.ocr_status.available {
                                palette.insert_border
                            } else {
                                theme.muted_foreground
                            })
                            .child(self.ocr_status.localized_detail(lang)),
                    )
                    .when(self.diff_options.precision_pdf_layout, |bar| {
                        bar.child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(palette.layout_border.opacity(0.16))
                                .text_color(palette.layout_border)
                                .font_medium()
                                .child(lang.pick_owned(
                                    format!("高精排版 {:.1}pt", self.diff_options.layout_tolerance_pt),
                                    format!("Precision {:.1}pt", self.diff_options.layout_tolerance_pt),
                                )),
                        )
                    })
                    .child(legend_dot(lang.pick("修改", "Mod"), palette.replace_border))
                    .child(legend_dot(lang.pick("新增", "Ins"), palette.insert_border))
                    .child(legend_dot(lang.pick("删除", "Del"), palette.delete_border))
                    .child(legend_dot(lang.pick("移动", "Mov"), palette.moved_border))
                    .child(legend_dot(lang.pick("微移", "Layout"), palette.layout_border)),
            )
    }
}

fn extract_doc_page_rgba(
    doc: &LoadedDocument,
    page_idx: usize,
    pdf_scale: f32,
) -> Option<image::RgbaImage> {
    match &doc.payload {
        DocPayload::Pdf {
            raw_bytes,
            password,
            ..
        } => render_pdf_page_rgba(raw_bytes.clone(), password.as_deref(), page_idx, pdf_scale).ok(),
        DocPayload::Images { rendered, .. } => {
            rendered.get(page_idx).and_then(|r| rgba_from_render_image(&r.image))
        }
        _ => None,
    }
}

fn legend_dot(label: &'static str, color: Hsla) -> impl IntoElement {
    h_flex()
        .gap_1()
        .items_center()
        .child(div().size(px(8.)).rounded(px(2.)).bg(color))
        .child(label)
}

impl Render for DiffAnyApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_scroll_positions();
        self.ensure_scrolled_pages_rendered(window, cx);

        let is_dark = cx.theme().is_dark();
        let palette = DiffPalette::for_theme(is_dark);
        let both_loaded = self.left_doc.is_some() && self.right_doc.is_some();

        let main_area: AnyElement = if self.show_dir_view && self.dir_report.is_some() {
            self.render_dir_compare_view(palette, cx)
        } else if !both_loaded {
            self.render_empty_state(cx).into_any_element()
        } else {
            let content_pane: AnyElement = match self.view_mode {
                ViewMode::SmartCompare => self.render_primary_compare_view(palette, cx),
                ViewMode::TextDiff => self.render_text_compare_view(palette, cx).into_any_element(),
                ViewMode::PixelDiff => self.render_pixel_compare_view(palette, cx),
            };

            if self.show_sidebar {
                h_resizable("main-split")
                    .child(
                        resizable_panel()
                            .size(px(340.))
                            .size_range(px(260.)..px(520.))
                            .child(self.render_sidebar(palette, cx)),
                    )
                    .child(resizable_panel().child(content_pane))
                    .into_any_element()
            } else {
                content_pane
            }
        };

        let progress_banner = self.render_progress_banner(cx);
        let doc_search_bar = self.render_doc_search_bar(cx);
        let pwd_modal = self.render_password_modal(cx);
        let mm_modal = self.render_model_manager_modal(cx);

        v_flex()
            .relative()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &NextDiff, window, cx| {
                this.navigate_diff(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PrevDiff, window, cx| {
                this.navigate_diff(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| {
                this.set_zoom(this.zoom + 0.15, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| {
                this.set_zoom(this.zoom - 0.15, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, window, cx| {
                this.set_zoom(1.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.show_sidebar = !this.show_sidebar;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleTheme, window, cx| {
                this.toggle_theme(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleDocSearch, _, cx| {
                this.show_doc_search = !this.show_doc_search;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &PasteLeft, window, cx| {
                this.paste_from_clipboard(Side::Left, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PasteRight, window, cx| {
                this.paste_from_clipboard(Side::Right, window, cx);
            }))
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_toolbar(window, cx))
            .children(progress_banner)
            .children(doc_search_bar)
            .child(div().flex_1().min_h_0().w_full().child(main_area))
            .child(self.render_status_bar(palette, cx))
            .children(pwd_modal)
            .children(mm_modal)
    }
}
