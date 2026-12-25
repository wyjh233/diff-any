use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use gpui_kit::RenderImage;
use image::{DynamicImage, Frame, GenericImageView as _, RgbaImage};
use smallvec::smallvec;

use crate::ocr;

use super::tokenize::{MappedChar, tokenize_mapped_chars};
use super::{
    DocAnchor, DocFormat, DocPayload, DocToken, LoadOptions, LoadedDocument, NormRect,
    RenderedPage, TextLine, TokenKind, VisualPage,
};

/// 将一张或多张图片（PNG/JPG/WEBP/TIFF/BMP）加载为多页视觉文档，并执行带缓存的 PP-OCRv6 识别。
pub fn load_images(paths: &[PathBuf], options: LoadOptions) -> Result<LoadedDocument> {
    let total = paths.len();
    let mut pages = Vec::with_capacity(total);
    let mut rendered = Vec::with_capacity(total);
    let mut all_tokens = Vec::new();
    let mut all_lines = Vec::new();
    let mut ocr_pages = Vec::new();
    let mut warnings = Vec::new();

    for (page_idx, path) in paths.iter().enumerate() {
        if options.is_cancelled() {
            bail!("DIFF_ANY_CANCELLED: 用户取消了图片加载");
        }
        options.report_progress(
            page_idx + 1,
            total,
            format!("OCR 识别图片 {}/{total}", page_idx + 1),
        );

        let raw_bytes = std::fs::read(path)
            .with_context(|| format!("无法读取图片文件: {}", path.display()))?;
        let doc_hash = ocr::cache::hash_bytes(&raw_bytes);
        let dyn_img = image::load_from_memory(&raw_bytes)
            .with_context(|| format!("无法解码图片文件: {}", path.display()))?;

        let (vpage, rpage, page_tokens, page_lines, ocr_ok, warn) =
            process_single_image(&dyn_img, &doc_hash, page_idx, options.use_ocr_cache);
        rendered.push(rpage);
        if ocr_ok {
            ocr_pages.push(page_idx);
        }
        if let Some(w) = warn {
            warnings.push(format!("图片 {} {w}", path.display()));
        }
        all_tokens.extend(page_tokens);
        all_lines.extend(page_lines);
        pages.push(vpage);
    }

    let total_chars = all_tokens
        .iter()
        .filter(|t| t.kind != TokenKind::Whitespace)
        .map(|t| t.text.chars().count())
        .sum();

    let first_path = paths[0].clone();
    let display_name = if paths.len() == 1 {
        first_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("图片")
            .to_string()
    } else {
        let base = first_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("图片");
        format!("{base} 等 {} 张图片", paths.len())
    };

    Ok(LoadedDocument {
        path: first_path,
        display_name,
        format: DocFormat::Image,
        payload: DocPayload::Images { pages, rendered },
        tokens: all_tokens,
        lines: all_lines,
        total_chars,
        ocr_pages,
        warnings,
    })
}

/// 从内存图像（如剪贴板截图 `Ctrl+V`）即时构建单页视觉文档并执行 PP-OCRv6 识别。
pub fn load_memory_image(
    display_name: String,
    dyn_img: DynamicImage,
    options: LoadOptions,
) -> Result<LoadedDocument> {
    options.report_progress(1, 1, "OCR 识别剪贴板图片");
    let rgba_raw = dyn_img.to_rgba8();
    let doc_hash = ocr::cache::hash_bytes(rgba_raw.as_raw());

    let (vpage, rpage, tokens, lines, ocr_ok, warn) =
        process_single_image(&dyn_img, &doc_hash, 0, options.use_ocr_cache);
    let total_chars = tokens
        .iter()
        .filter(|t| t.kind != TokenKind::Whitespace)
        .map(|t| t.text.chars().count())
        .sum();

    let mut warnings = Vec::new();
    if let Some(w) = warn {
        warnings.push(w);
    }

    Ok(LoadedDocument {
        path: PathBuf::from(&display_name),
        display_name,
        format: DocFormat::Image,
        payload: DocPayload::Images {
            pages: vec![vpage],
            rendered: vec![rpage],
        },
        tokens,
        lines,
        total_chars,
        ocr_pages: if ocr_ok { vec![0] } else { Vec::new() },
        warnings,
    })
}

fn process_single_image(
    dyn_img: &DynamicImage,
    doc_hash: &str,
    page_idx: usize,
    use_cache: bool,
) -> (
    VisualPage,
    RenderedPage,
    Vec<DocToken>,
    Vec<TextLine>,
    bool,
    Option<String>,
) {
    let (img_w, img_h) = dyn_img.dimensions();
    let logical_w = 595.0f32;
    let logical_h = logical_w * (img_h.max(1) as f32 / img_w.max(1) as f32);

    // 转换为 GPUI BGRA8 RenderImage
    let mut bgra = dyn_img.to_rgba8();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let render_image = Arc::new(RenderImage::new(smallvec![Frame::new(bgra)]));
    let rpage = RenderedPage {
        image: render_image,
    };

    let mut tokens = Vec::new();
    let mut page_lines = Vec::new();
    let mut ocr_applied = false;
    let mut warning = None;

    match ocr::recognize_image_cached(dyn_img, doc_hash, page_idx, use_cache) {
        Ok(ocr_lines) => {
            ocr_applied = true;
            for line in ocr_lines {
                let mapped: Vec<MappedChar> = line
                    .chars
                    .into_iter()
                    .map(|c| MappedChar {
                        ch: c.ch,
                        rect: c.rect,
                        style: None,
                    })
                    .collect();
                tokenize_mapped_chars(page_idx, &mapped, &mut tokens);
                tokens.push(DocToken {
                    text: "\n".to_string(),
                    kind: TokenKind::Whitespace,
                    anchor: DocAnchor::PageRect {
                        page_index: page_idx,
                        rect: NormRect::new(
                            line.rect.right().min(0.995),
                            line.rect.y,
                            0.003,
                            line.rect.h,
                        ),
                    },
                    style: None,
                });
                page_lines.push(TextLine {
                    location_index: page_idx,
                    text: line.text,
                    rect: Some(line.rect),
                });
            }
        }
        Err(err) => {
            warning = Some(format!("OCR 失败: {err}"));
        }
    }

    let vpage = VisualPage {
        width_pt: logical_w,
        height_pt: logical_h,
        ocr_applied,
        objects: Vec::new(),
    };
    (vpage, rpage, tokens, page_lines, ocr_applied, warning)
}

/// 从 GPUI `RenderImage`（BGRA8）无损提取标准 `RgbaImage`（供像素比对与 HTML 缩略图使用）。
pub fn rgba_from_render_image(render_img: &RenderImage) -> Option<RgbaImage> {
    let size = render_img.size(0);
    let w = u32::from(size.width);
    let h = u32::from(size.height);
    let bytes = render_img.as_bytes(0)?;
    let mut rgba = bytes.to_vec();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    RgbaImage::from_raw(w, h, rgba)
}
