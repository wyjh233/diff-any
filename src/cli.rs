use std::path::PathBuf;

use anyhow::{Result, bail};

use crate::diff::dir::compare_directories;
use crate::diff::{DiffOptions, compute_diff};
use crate::doc::{LoadOptions, load_document};
use crate::export::{
    export_annotated_pdf, export_dir_html_report, export_dir_markdown_report, export_html_report,
    export_json_report, export_markdown_report,
};
use crate::i18n::Lang;
use crate::session::ReviewState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliFormat {
    Markdown,
    Html,
    Json,
    AnnotatedPdf,
}

/// 启动参数解析结果：决定进入 Headless CLI 模式还是桌面 GUI 模式。
pub enum LaunchMode {
    Gui {
        left: Option<PathBuf>,
        right: Option<PathBuf>,
    },
    CliExit(i32),
}

/// 解析命令行参数；如果传入 `--cli` / `-h` / `--help` / `-V` / `--version`，直接执行无头模式并返回退出码。
pub fn maybe_run_cli() -> LaunchMode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return LaunchMode::Gui {
            left: None,
            right: None,
        };
    }

    let wants_help = args.iter().any(|a| a == "-h" || a == "--help");
    let wants_ver = args.iter().any(|a| a == "-V" || a == "--version");
    let wants_cli = args.iter().any(|a| a == "--cli");

    if wants_help || wants_ver || wants_cli {
        attach_windows_parent_console();
    }

    if wants_help {
        print_help();
        return LaunchMode::CliExit(0);
    }
    if wants_ver {
        println!("diff-any {}", env!("CARGO_PKG_VERSION"));
        return LaunchMode::CliExit(0);
    }
    if !wants_cli {
        // 兼容 `git difftool`（`diff-any <LOCAL> <REMOTE>`）及桌面直接传参打开 GUI
        let mut positional: Vec<PathBuf> = args
            .into_iter()
            .filter(|a| !a.starts_with('-'))
            .map(PathBuf::from)
            .collect();
        let left = if !positional.is_empty() {
            Some(positional.remove(0))
        } else {
            None
        };
        let right = if !positional.is_empty() {
            Some(positional.remove(0))
        } else {
            None
        };
        return LaunchMode::Gui { left, right };
    }

    match run_headless_cli(&args) {
        Ok(code) => LaunchMode::CliExit(code),
        Err(err) => {
            eprintln!("diff-any error: {err:#}");
            LaunchMode::CliExit(2)
        }
    }
}

fn run_headless_cli(args: &[String]) -> Result<i32> {
    let mut positional: Vec<PathBuf> = Vec::new();
    let mut dir_mode = false;
    let mut format = CliFormat::Markdown;
    let mut out_path: Option<PathBuf> = None;
    let mut fail_on_diff = false;
    let mut lang = Lang::detect_system();
    let mut load_options = LoadOptions::default();
    let mut diff_options = DiffOptions::default();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--cli" => {}
            "--dir" => dir_mode = true,
            "--fail-on-diff" => fail_on_diff = true,
            "--force-ocr" => load_options.force_ocr = true,
            "--no-ocr-cache" => load_options.use_ocr_cache = false,
            "--ignore-case" => diff_options.ignore_case = true,
            "--ignore-punct" => diff_options.ignore_punctuation = true,
            "--ignore-page-numbers" => diff_options.ignore_page_numbers = true,
            "--ignore-trad-simp" => diff_options.ignore_traditional_simplified = true,
            "--no-move-detect" => diff_options.detect_moved_blocks = false,
            "--table-formulas" => diff_options.table_compare_formulas = true,
            "--precision-layout" => diff_options.precision_pdf_layout = true,
            "--no-style-diff" => diff_options.detect_style_changes = false,
            "--layout-tolerance" => {
                i += 1;
                let pt: f32 = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| anyhow::anyhow!("--layout-tolerance 需要 pt 浮点阈值（例如 0.5 或 1.0）"))?;
                diff_options.layout_tolerance_pt = pt.clamp(0.1, 20.0);
                diff_options.precision_pdf_layout = true;
            }
            "--format" | "-f" => {
                i += 1;
                let v = args.get(i).map(String::as_str).unwrap_or("md");
                format = match v.to_lowercase().as_str() {
                    "md" | "markdown" => CliFormat::Markdown,
                    "html" => CliFormat::Html,
                    "json" => CliFormat::Json,
                    "pdf" => CliFormat::AnnotatedPdf,
                    other => bail!("不支持的输出格式: {other}（可选 md / html / json / pdf）"),
                };
            }
            "--out" | "-o" => {
                i += 1;
                let p = args.get(i).ok_or_else(|| anyhow::anyhow!("--out 缺少输出路径"))?;
                out_path = Some(PathBuf::from(p));
            }
            "--password" => {
                i += 1;
                load_options.password = args.get(i).cloned();
            }
            "--ignore-header" => {
                i += 1;
                let pct: f32 = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| anyhow::anyhow!("--ignore-header 需要 0..35 的百分比数值"))?;
                diff_options.ignore_header_pct = (pct / 100.0).clamp(0.0, 0.35);
            }
            "--ignore-footer" => {
                i += 1;
                let pct: f32 = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| anyhow::anyhow!("--ignore-footer 需要 0..35 的百分比数值"))?;
                diff_options.ignore_footer_pct = (pct / 100.0).clamp(0.0, 0.35);
            }
            "--ignore-regex" => {
                i += 1;
                diff_options.ignore_regex_pattern = args.get(i).cloned().unwrap_or_default();
            }
            "--key-col" => {
                i += 1;
                let col: usize = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| anyhow::anyhow!("--key-col 需要 1 基列号（例如 1 表示 A 列）"))?;
                diff_options.table_key_column = col.checked_sub(1);
            }
            "--left-pages" => {
                i += 1;
                diff_options.left_page_range = args.get(i).and_then(|s| parse_page_range(s));
            }
            "--right-pages" => {
                i += 1;
                diff_options.right_page_range = args.get(i).and_then(|s| parse_page_range(s));
            }
            "--lang" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    lang = if v.eq_ignore_ascii_case("en") {
                        Lang::En
                    } else {
                        Lang::Zh
                    };
                }
            }
            other if other.starts_with('-') => bail!("未知参数: {other}（运行 --help 查看帮助）"),
            _ => positional.push(PathBuf::from(arg)),
        }
        i += 1;
    }

    if positional.len() < 2 {
        bail!("CLI 模式需要提供左右两个文件或目录路径，例如: diff-any --cli left.pdf right.pdf");
    }

    let left_path = &positional[0];
    let right_path = &positional[1];
    if left_path.is_dir() && right_path.is_dir() {
        dir_mode = true;
    }

    if dir_mode {
        let dir_report = compare_directories(left_path, right_path, &load_options, &diff_options)?;
        let content = match format {
            CliFormat::Json => serde_json::to_string_pretty(&dir_report)?,
            CliFormat::Html => export_dir_html_report(&dir_report, lang),
            CliFormat::Markdown | CliFormat::AnnotatedPdf => export_dir_markdown_report(&dir_report, lang),
        };
        if let Some(out) = out_path {
            std::fs::write(&out, content)?;
            eprintln!("Directory diff report saved to {}", out.display());
        } else {
            println!("{content}");
        }
        let has_diffs = dir_report.changed_files > 0
            || dir_report.only_left_files > 0
            || dir_report.only_right_files > 0;
        return Ok(if fail_on_diff && has_diffs { 1 } else { 0 });
    }

    let left_doc = load_document(left_path, load_options.clone())?;
    let right_doc = load_document(right_path, load_options)?;
    let report = compute_diff(&left_doc, &right_doc, &diff_options);
    let review = ReviewState::default();

    match format {
        CliFormat::AnnotatedPdf => {
            let out = out_path.ok_or_else(|| {
                anyhow::anyhow!("--format pdf 需要通过 --out <output.pdf> 指定输出路径")
            })?;
            let (target_doc, boxes) = if matches!(right_doc.payload, crate::doc::DocPayload::Pdf { .. }) {
                (&right_doc, &report.right_page_highlights)
            } else {
                (&left_doc, &report.left_page_highlights)
            };
            let count = export_annotated_pdf(target_doc, boxes, &report, &review, &out)?;
            eprintln!("Annotated PDF exported ({count} highlights) -> {}", out.display());
        }
        CliFormat::Json => {
            let json = export_json_report(&left_doc, &right_doc, &report, &review)?;
            write_or_print(out_path.as_ref(), &json)?;
        }
        CliFormat::Html => {
            let html = export_html_report(&left_doc, &right_doc, &report, &review, lang);
            write_or_print(out_path.as_ref(), &html)?;
        }
        CliFormat::Markdown => {
            let md = export_markdown_report(&left_doc, &right_doc, &report, &review, lang);
            write_or_print(out_path.as_ref(), &md)?;
        }
    }

    Ok(if fail_on_diff && report.stats.total > 0 { 1 } else { 0 })
}

fn write_or_print(out_path: Option<&PathBuf>, content: &str) -> Result<()> {
    if let Some(out) = out_path {
        std::fs::write(out, content)?;
        eprintln!("Report exported -> {}", out.display());
    } else {
        println!("{content}");
    }
    Ok(())
}

pub fn parse_page_range(spec: &str) -> Option<(usize, usize)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((a, b)) = trimmed.split_once('-') {
        let start: usize = a.trim().parse().ok()?;
        let end: usize = b.trim().parse().ok()?;
        if start >= 1 && end >= start {
            return Some((start, end));
        }
    } else if let Ok(single) = trimmed.parse::<usize>() {
        if single >= 1 {
            return Some((single, single));
        }
    }
    None
}

fn print_help() {
    println!(
        r#"DiffAny {} — Diff anything. Native, offline, instant.

USAGE:
  diff-any [LEFT] [RIGHT]                       Launch native GPUI desktop app (compatible with git difftool)
  diff-any --cli <LEFT> <RIGHT> [OPTIONS]       Run headless document/folder diff & export report

OPTIONS:
  --cli                       Run in headless CLI mode without opening GUI
  --dir                       Recursively compare two directories
  -f, --format <FMT>          Output format: md (default), html, json, pdf (native highlights)
  -o, --out <PATH>            Write report to file instead of stdout
  --fail-on-diff              Exit with code 1 when differences are detected (for CI / git hooks)
  --force-ocr                 Force PP-OCRv6 OCR on PDF pages
  --no-ocr-cache              Bypass local SHA-256 OCR disk cache
  --password <PWD>            Password for encrypted PDFs
  --ignore-header <PCT>       Ignore top header area (0-35%)
  --ignore-footer <PCT>       Ignore bottom footer area (0-35%)
  --ignore-page-numbers       Ignore standalone page-number lines
  --ignore-regex <PATTERN>    Ignore tokens/lines matching regex
  --ignore-trad-simp          Treat Traditional and Simplified Chinese as equivalent
  --ignore-case               Case-insensitive diff
  --ignore-punct              Ignore punctuation differences
  --no-move-detect            Disable moved-block detection
  --precision-layout          Enable PDF precision layout/graphic micro-shift & style detection
  --layout-tolerance <PT>     Position/size shift threshold in pt (default: 0.8 pt ≈ 0.28 mm)
  --no-style-diff             In precision mode, check coordinates only (skip font/size/color)
  --table-formulas            Compare Excel formulas instead of calculated values
  --key-col <N>               Match spreadsheet rows by 1-based key column (e.g. 1 = Column A)
  --left-pages <A-B>          Compare only pages A..=B of left visual document
  --right-pages <A-B>         Compare only pages A..=B of right visual document
  --lang <zh|en>              Report language
  -h, --help                  Show help
  -V, --version               Show version

GIT DIFFTOOL INTEGRATION:
  git config --global diff.tool diffany
  git config --global difftool.diffany.cmd 'diff-any "$LOCAL" "$REMOTE"'
"#,
        env!("CARGO_PKG_VERSION")
    );
}

#[cfg(target_os = "windows")]
fn attach_windows_parent_console() {
    unsafe {
        let _ = windows_sys::Win32::System::Console::AttachConsole(
            windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn attach_windows_parent_console() {}
