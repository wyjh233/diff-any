pub mod image_doc;
pub mod layout;
pub mod office;
pub mod pdf;
#[cfg(test)]
pub mod sample;
pub mod spreadsheet;
pub mod text;
pub mod tokenize;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, bail};
use gpui_kit::RenderImage;
use image::DynamicImage;
use serde::{Deserialize, Serialize};

/// 归一化到页面左上角坐标系的矩形（范围 `[0.0, 1.0]`）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl NormRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        let x0 = x.clamp(0.0, 1.0);
        let y0 = y.clamp(0.0, 1.0);
        let x1 = (x + w).clamp(x0, 1.0);
        let y1 = (y + h).clamp(y0, 1.0);
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.002),
            h: (y1 - y0).max(0.004),
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn center_y(&self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn union(&self, other: &Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.002),
            h: (y1 - y0).max(0.004),
        }
    }

    /// 判断两个矩形是否处于同一行且水平相邻，适合合并成连续的高亮带。
    pub fn can_merge_on_same_line(&self, other: &Self) -> bool {
        let min_h = self.h.min(other.h).max(0.004);
        let max_h = self.h.max(other.h).max(0.004);
        let v_overlap = self.bottom().min(other.bottom()) - self.y.max(other.y);
        let same_row = v_overlap >= min_h * 0.35
            || (self.center_y() - other.center_y()).abs() <= max_h * 0.45;
        if !same_row {
            return false;
        }
        let h_gap = if other.x >= self.x {
            other.x - self.right()
        } else {
            self.x - other.right()
        };
        h_gap <= (max_h * 1.6).max(0.025)
    }
}

/// 词元分类，用于控制忽略空白与忽略标点等校对选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenKind {
    Word,
    Punctuation,
    Whitespace,
}

/// 统一文档锚点：支持视觉页面坐标或结构化段落字节区间，使跨格式互比可双向定位。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum DocAnchor {
    PageRect {
        page_index: usize,
        rect: NormRect,
    },
    BlockSpan {
        block_index: usize,
        byte_start: usize,
        byte_end: usize,
    },
}

/// PDF 等矢量文档的文字排版样式元数据（供高精度样式差异校对）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextStyleMeta {
    pub font_name: String,
    pub font_size: f32,
    pub is_bold: bool,
    pub is_italic: bool,
    pub color_rgb: [u8; 3],
}

/// 统一最小可比对文本单元。
#[derive(Debug, Clone)]
pub struct DocToken {
    pub text: String,
    pub kind: TokenKind,
    pub anchor: DocAnchor,
    pub style: Option<Arc<TextStyleMeta>>,
}

/// 文档来源格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocFormat {
    Pdf,
    Image,
    Docx,
    Doc,
    Pptx,
    Ppt,
    Spreadsheet,
    Csv,
    Markdown,
    Html,
    Text,
}

impl DocFormat {
    pub fn label(self) -> &'static str {
        match self {
            DocFormat::Pdf => "PDF",
            DocFormat::Image => "图片",
            DocFormat::Docx => "Word (.docx)",
            DocFormat::Doc => "Word (.doc)",
            DocFormat::Pptx => "PPT (.pptx)",
            DocFormat::Ppt => "PPT (.ppt)",
            DocFormat::Spreadsheet => "表格 (Excel/ODS)",
            DocFormat::Csv => "表格 (CSV)",
            DocFormat::Markdown => "Markdown",
            DocFormat::Html => "HTML",
            DocFormat::Text => "纯文本",
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_lowercase();
        match ext.as_str() {
            "pdf" => Some(DocFormat::Pdf),
            "png" | "jpg" | "jpeg" | "webp" | "tif" | "tiff" | "bmp" => Some(DocFormat::Image),
            "docx" => Some(DocFormat::Docx),
            "doc" => Some(DocFormat::Doc),
            "pptx" => Some(DocFormat::Pptx),
            "ppt" => Some(DocFormat::Ppt),
            "xlsx" | "xls" | "xlsm" | "xlsb" | "ods" => Some(DocFormat::Spreadsheet),
            "csv" | "tsv" => Some(DocFormat::Csv),
            "md" | "markdown" => Some(DocFormat::Markdown),
            "html" | "htm" => Some(DocFormat::Html),
            "txt" | "log" | "json" | "xml" | "yaml" | "yml" | "toml" | "ini" | "conf" | "rs"
            | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "cpp" | "h" | "hpp" | "java" | "go"
            | "sql" | "sh" => Some(DocFormat::Text),
            _ => None,
        }
    }

    pub fn is_supported_path(path: &Path) -> bool {
        Self::from_path(path).is_some()
    }
}

/// PDF 页面内提取的图形对象类别（用于高精度微移/缩放/替换检测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GraphicObjectKind {
    /// 嵌入位图图片、公章、签名图或照片
    Image,
    /// 矢量路径、Logo、边框、分隔线或色块
    Vector,
}

/// PDF 页面内单个可定位图形对象（包含精确 pt 浮点包围盒与稳定内容指纹）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageGraphicObject {
    pub kind: GraphicObjectKind,
    /// 页面左上角坐标系下的精确浮点包围盒 `(x, y, w, h)`（单位 pt，1 pt = 0.3528 mm）
    pub rect_pt: (f32, f32, f32, f32),
    /// 归一化到 `[0.0, 1.0]` 的矩形，供 UI 高亮框叠加
    pub norm: NormRect,
    /// 跨 PDF 稳定的内容/几何指纹（图片 raw stream 摘要或矢量平移无关相对路径摘要）
    pub content_hash: [u8; 16],
    /// 位图原始像素尺寸 `(width, height)`
    pub pixel_size: Option<(u32, u32)>,
    /// 主色 RGB（供矢量/单色图形变化判断）
    pub color_rgb: Option<[u8; 3]>,
    /// 由变换矩阵估算的旋转角度（度）
    pub rotation_deg: f32,
}

/// 单个视觉页面（PDF 页或图片页）。
#[derive(Debug, Clone)]
pub struct VisualPage {
    pub width_pt: f32,
    pub height_pt: f32,
    pub ocr_applied: bool,
    pub objects: Vec<PageGraphicObject>,
}

/// 聚合后的文本行，用于通用逐字文本对比视图。
#[derive(Debug, Clone)]
pub struct TextLine {
    pub location_index: usize,
    pub text: String,
    pub rect: Option<NormRect>,
}

/// 结构化富文本块类型（供 DOCX / DOC / PPT / Markdown / TXT 渲染）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockKind {
    SectionTitle,
    Heading(u8),
    Paragraph,
    ListItem,
    TableRow,
    Code,
    /// 批注、脚注、修订提示等文档元数据块
    Annotation,
}

/// 结构化富文本块。
#[derive(Debug, Clone)]
pub struct RichBlock {
    pub block_index: usize,
    pub section_index: usize,
    pub kind: BlockKind,
    pub text: String,
}

/// 电子表格工作表数据（同时保留计算值与可选公式字符串）。
#[derive(Debug, Clone)]
pub struct SheetData {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    /// 若某单元格含公式，存储形如 `"=SUM(B2:B10)"` 的原始公式，否则为 `None`。
    pub formulas: Vec<Vec<Option<String>>>,
    pub max_cols: usize,
}

/// 光栅化完成的单页图像结果。
#[derive(Clone)]
pub struct RenderedPage {
    pub image: Arc<RenderImage>,
}

/// 文档主展现载荷类型。
#[derive(Clone)]
pub enum DocPayload {
    /// PDF 文档：可按需按缩放比例通过 hayro 清晰光栅化。
    Pdf {
        raw_bytes: Arc<Vec<u8>>,
        password: Option<String>,
        pages: Vec<VisualPage>,
    },
    /// 单图或多图文档（含剪贴板截图）：图像已直接加载为 RenderImage。
    Images {
        pages: Vec<VisualPage>,
        rendered: Vec<RenderedPage>,
    },
    /// 结构化流式文档（DOCX / DOC / PPTX / PPT / MD / TXT / HTML / 剪贴板文本）。
    RichBlocks {
        blocks: Vec<RichBlock>,
    },
    /// 电子表格文档（XLSX / XLS / XLSB / ODS / CSV）。
    Spreadsheet {
        sheets: Vec<SheetData>,
        blocks: Vec<RichBlock>,
    },
}

/// 文档加载/OCR 逐页实时进度信息。
#[derive(Debug, Clone)]
pub struct LoadProgress {
    pub current: usize,
    pub total: usize,
    pub stage: String,
}

/// 统一加载选项（支持强制 OCR、PDF 密码、磁盘缓存、实时进度与取消令牌）。
#[derive(Clone)]
pub struct LoadOptions {
    pub force_ocr: bool,
    pub password: Option<String>,
    pub use_ocr_cache: bool,
    pub cancel: Option<Arc<AtomicBool>>,
    pub on_progress: Option<Arc<dyn Fn(LoadProgress) + Send + Sync>>,
}

impl Default for LoadOptions {
    fn default() -> Self {
        Self {
            force_ocr: false,
            password: None,
            use_ocr_cache: true,
            cancel: None,
            on_progress: None,
        }
    }
}

impl LoadOptions {
    pub fn is_cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    pub fn report_progress(&self, current: usize, total: usize, stage: impl Into<String>) {
        if let Some(cb) = &self.on_progress {
            cb(LoadProgress {
                current,
                total,
                stage: stage.into(),
            });
        }
    }
}

/// 检测错误是否表示“PDF 受密码保护，需要用户输入密码”。
pub fn is_password_required_error(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}").to_lowercase();
    msg.contains("password")
        || msg.contains("encrypted")
        || msg.contains("decrypt")
        || msg.contains("密码")
}

/// 检测错误是否由用户主动取消触发。
pub fn is_cancelled_error(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}");
    msg.contains("DIFF_ANY_CANCELLED") || msg.contains("已取消")
}

/// 任意格式解析后的统一文档结构。
#[derive(Clone)]
pub struct LoadedDocument {
    pub path: PathBuf,
    pub display_name: String,
    pub format: DocFormat,
    pub payload: DocPayload,
    pub tokens: Vec<DocToken>,
    pub lines: Vec<TextLine>,
    pub total_chars: usize,
    pub ocr_pages: Vec<usize>,
    pub warnings: Vec<String>,
}

impl LoadedDocument {
    pub fn is_visual(&self) -> bool {
        matches!(self.payload, DocPayload::Pdf { .. } | DocPayload::Images { .. })
    }

    pub fn is_spreadsheet(&self) -> bool {
        matches!(self.payload, DocPayload::Spreadsheet { .. })
    }

    pub fn visual_pages(&self) -> Option<&[VisualPage]> {
        match &self.payload {
            DocPayload::Pdf { pages, .. } | DocPayload::Images { pages, .. } => Some(pages),
            _ => None,
        }
    }

    pub fn rich_blocks(&self) -> Option<&[RichBlock]> {
        match &self.payload {
            DocPayload::RichBlocks { blocks } | DocPayload::Spreadsheet { blocks, .. } => {
                Some(blocks)
            }
            _ => None,
        }
    }

    pub fn sheets(&self) -> Option<&[SheetData]> {
        match &self.payload {
            DocPayload::Spreadsheet { sheets, .. } => Some(sheets),
            _ => None,
        }
    }

    pub fn unit_count_label(&self) -> String {
        self.unit_count_label_lang(crate::i18n::Lang::Zh)
    }

    pub fn unit_count_label_lang(&self, lang: crate::i18n::Lang) -> String {
        match &self.payload {
            DocPayload::Pdf { pages, .. } | DocPayload::Images { pages, .. } => lang.pick_owned(
                format!("{} 页", pages.len()),
                format!("{} pages", pages.len()),
            ),
            DocPayload::RichBlocks { blocks } => lang.pick_owned(
                format!("{} 段", blocks.len()),
                format!("{} blocks", blocks.len()),
            ),
            DocPayload::Spreadsheet { sheets, .. } => lang.pick_owned(
                format!("{} 个工作表", sheets.len()),
                format!("{} sheets", sheets.len()),
            ),
        }
    }

    pub fn format_badge(&self) -> String {
        if !self.ocr_pages.is_empty() {
            format!("{} · OCR", self.format.label())
        } else {
            self.format.label().to_string()
        }
    }

    pub fn page_count(&self) -> usize {
        self.visual_pages().map(|p| p.len()).unwrap_or(0)
    }

    pub fn block_count(&self) -> usize {
        self.rich_blocks().map(|b| b.len()).unwrap_or(0)
    }
}

/// 统一文档加载入口：根据文件扩展名自动分发至对应格式解析器。
pub fn load_document(path: &Path, options: LoadOptions) -> Result<LoadedDocument> {
    let format = DocFormat::from_path(path).ok_or_else(|| {
        anyhow::anyhow!(
            "暂不支持该文件格式: {}（支持 PDF / 图片 / DOC / DOCX / PPT / PPTX / XLSX / XLS / ODS / CSV / MD / TXT / HTML）",
            path.display()
        )
    })?;

    match format {
        DocFormat::Pdf => pdf::load_pdf(path, options),
        DocFormat::Image => image_doc::load_images(&[path.to_path_buf()], options),
        DocFormat::Docx | DocFormat::Doc | DocFormat::Pptx | DocFormat::Ppt => {
            office::load_office_document(path, format)
        }
        DocFormat::Spreadsheet | DocFormat::Csv => spreadsheet::load_spreadsheet(path, format),
        DocFormat::Markdown | DocFormat::Html | DocFormat::Text => {
            text::load_text_document(path, format)
        }
    }
}

/// 将多张图片合并加载为一个多页视觉文档（便于手机连拍合同照片校对）。
pub fn load_multi_image_document(paths: &[PathBuf], options: LoadOptions) -> Result<LoadedDocument> {
    if paths.is_empty() {
        bail!("未选择任何图片文件");
    }
    image_doc::load_images(paths, options)
}

/// 从内存图像（如系统剪贴板截图 `Ctrl+V`）即时创建视觉文档并执行 PP-OCRv6 识别。
pub fn load_memory_image_document(
    display_name: String,
    image: DynamicImage,
    options: LoadOptions,
) -> Result<LoadedDocument> {
    image_doc::load_memory_image(display_name, image, options)
}

/// 从内存文本（如系统剪贴板文本 `Ctrl+V`）即时创建文本文档。
pub fn load_memory_text_document(display_name: String, content: String) -> LoadedDocument {
    text::load_memory_text(display_name, content)
}
