use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Context as _, Result, anyhow, bail};
use gpui_kit::RenderImage;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_interpret::font::{FallbackFontQuery, FontData, FontQuery};
use hayro::hayro_syntax::Pdf as HayroPdf;
use hayro::kurbo;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use image::{DynamicImage, Frame, RgbaImage};
use pdf_oxide::document::PdfDocument;
use pdf_oxide::layout::{TextChar, TextSpan};
use smallvec::smallvec;

use crate::ocr;

use super::layout::{PositionedItem, reorder_reading_order_xy_cut};
use super::tokenize::{MappedChar, build_visual_lines, tokenize_mapped_chars};
use super::{
    DocAnchor, DocFormat, DocPayload, DocToken, LoadOptions, LoadedDocument, NormRect,
    RenderedPage, TextLine, TokenKind, VisualPage,
};

struct SystemFontRegistry {
    db: fontdb::Database,
    cache: Mutex<HashMap<fontdb::ID, Option<FontData>>>,
}

static SYSTEM_FONTS: LazyLock<SystemFontRegistry> = LazyLock::new(|| {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    SystemFontRegistry {
        db,
        cache: Mutex::new(HashMap::new()),
    }
});

impl SystemFontRegistry {
    fn resolve_fallback(&self, query: &FallbackFontQuery) -> Option<(FontData, u32)> {
        let mut family_candidates: Vec<String> = Vec::new();
        if let Some(fam) = &query.font_family {
            family_candidates.push(fam.clone());
        }
        if let Some(name) = &query.font_name {
            family_candidates.push(name.clone());
        }
        if let Some(ps) = &query.post_script_name {
            family_candidates.push(ps.clone());
        }

        let looks_cjk = query.character_collection.is_some()
            || family_candidates.iter().any(|n| {
                let lower = n.to_lowercase();
                lower.contains("song")
                    || lower.contains("simsun")
                    || lower.contains("simhei")
                    || lower.contains("kaiti")
                    || lower.contains("fangsong")
                    || lower.contains("yahei")
                    || lower.contains("pingfang")
                    || lower.contains("heiti")
                    || lower.contains("noto")
                    || lower.contains("sourcehan")
                    || lower.contains("cjk")
                    || lower.contains("gb")
                    || lower.contains("ming")
                    || lower.contains("gothic")
            });

        let mut families: Vec<fontdb::Family<'_>> = Vec::new();
        for name in &family_candidates {
            families.push(fontdb::Family::Name(name.as_str()));
        }

        if looks_cjk {
            if query.is_serif {
                families.push(fontdb::Family::Name("Noto Serif CJK SC"));
                families.push(fontdb::Family::Name("Noto Sans CJK SC"));
                families.push(fontdb::Family::Name("SimSun"));
            } else {
                families.push(fontdb::Family::Name("Noto Sans CJK SC"));
                families.push(fontdb::Family::Name("Microsoft YaHei"));
                families.push(fontdb::Family::Name("Noto Serif CJK SC"));
            }
            families.push(fontdb::Family::Name("WenQuanYi Micro Hei"));
            families.push(fontdb::Family::Name("Droid Sans Fallback"));
        }

        if query.is_fixed_pitch {
            families.push(fontdb::Family::Monospace);
        } else if query.is_serif {
            families.push(fontdb::Family::Serif);
        } else {
            families.push(fontdb::Family::SansSerif);
        }

        let weight = if query.is_bold || query.font_weight >= 600 {
            fontdb::Weight::BOLD
        } else {
            fontdb::Weight::NORMAL
        };
        let style = if query.is_italic {
            fontdb::Style::Italic
        } else {
            fontdb::Style::Normal
        };

        let id = self.db.query(&fontdb::Query {
            families: &families,
            weight,
            stretch: fontdb::Stretch::Normal,
            style,
        })?;

        let face = self.db.face(id)?;
        let face_index = face.index;
        let font_data = self.load_font_data(id)?;
        Some((font_data, face_index))
    }

    fn load_font_data(&self, id: fontdb::ID) -> Option<FontData> {
        if let Ok(guard) = self.cache.lock() {
            if let Some(cached) = guard.get(&id) {
                return cached.clone();
            }
        }

        let face = self.db.face(id)?;
        let loaded: Option<FontData> = match &face.source {
            fontdb::Source::File(path) => std::fs::read(path)
                .ok()
                .map(|bytes| Arc::new(bytes) as FontData),
            fontdb::Source::Binary(bin) => {
                Some(Arc::new(bin.as_ref().as_ref().to_vec()) as FontData)
            }
            fontdb::Source::SharedFile(_, bin) => {
                Some(Arc::new(bin.as_ref().as_ref().to_vec()) as FontData)
            }
        };

        if let Ok(mut guard) = self.cache.lock() {
            guard.insert(id, loaded.clone());
        }
        loaded
    }
}

fn build_interpreter_settings() -> InterpreterSettings {
    let mut settings = InterpreterSettings::default();
    settings.font_resolver = Arc::new(|query| match query {
        FontQuery::Standard(std_font) => Some(std_font.get_font_data()),
        FontQuery::Fallback(fallback) => SYSTEM_FONTS
            .resolve_fallback(fallback)
            .or_else(|| Some(fallback.pick_standard_font().get_font_data())),
    });
    settings
}

struct PositionedSpan<'a> {
    span: &'a TextSpan,
    norm: NormRect,
}

impl PositionedItem for PositionedSpan<'_> {
    fn item_rect(&self) -> NormRect {
        self.norm
    }
}

/// 加载并解析 PDF（支持加密 PDF 密码、多栏 XY-Cut 阅读重排、扫描页自动 PP-OCRv6 识别、磁盘缓存与逐页进度/取消）。
pub fn load_pdf(path: &Path, options: LoadOptions) -> Result<LoadedDocument> {
    let raw_bytes =
        std::fs::read(path).with_context(|| format!("无法读取 PDF 文件: {}", path.display()))?;
    let doc_hash = ocr::cache::hash_bytes(&raw_bytes);
    let raw_arc = Arc::new(raw_bytes);

    let oxide_doc = match options.password.as_deref() {
        Some(pwd) if !pwd.is_empty() => PdfDocument::open_with_password(path, pwd)
            .with_context(|| format!("PDF 密码错误或无法解密: {}", path.display()))?,
        _ => PdfDocument::open(path)
            .with_context(|| format!("pdf_oxide 无法解析 PDF 文件: {}", path.display()))?,
    };
    let page_count = oxide_doc
        .page_count()
        .with_context(|| format!("无法读取 PDF 页数: {}", path.display()))?;
    if page_count == 0 {
        bail!("PDF 文件不包含任何页面: {}", path.display());
    }

    let hayro_pdf = HayroPdf::new_with_password(
        raw_arc.clone(),
        options.password.as_deref().unwrap_or(""),
    )
    .map_err(|err| anyhow!("hayro 无法解析 PDF 文件（可能受密码保护） {}: {err:?}", path.display()))?;
    let hayro_pages = hayro_pdf.pages();
    let render_cache = RenderCache::new();
    let interpreter_settings = build_interpreter_settings();
    let render_settings = RenderSettings::default();

    let mut pages = Vec::with_capacity(page_count);
    let mut all_tokens = Vec::new();
    let mut all_lines = Vec::new();
    let mut ocr_pages = Vec::new();
    let mut warnings = Vec::new();

    for page_idx in 0..page_count {
        if options.is_cancelled() {
            bail!("DIFF_ANY_CANCELLED: 用户取消了文档加载");
        }
        options.report_progress(
            page_idx + 1,
            page_count,
            format!("解析第 {}/{} 页", page_idx + 1, page_count),
        );

        let hayro_page = hayro_pages.get(page_idx);
        let page_text = oxide_doc
            .extract_page_text(page_idx)
            .with_context(|| format!("提取第 {} 页文字失败", page_idx + 1))?;

        let (render_w, render_h, pdf_to_render) = if let Some(hp) = hayro_page {
            let (w, h) = hp.render_dimensions();
            let t = hp.initial_transform(true);
            (w.max(1.0), h.max(1.0), Some(kurbo::Affine::new(t.as_coeffs())))
        } else {
            (
                page_text.page_width.max(1.0),
                page_text.page_height.max(1.0),
                None,
            )
        };

        let mut page_tokens = if options.force_ocr {
            Vec::new()
        } else {
            extract_pdf_page_tokens(
                page_idx,
                &page_text.spans,
                render_w,
                render_h,
                pdf_to_render,
            )
        };

        let non_ws_chars: usize = page_tokens
            .iter()
            .filter(|t| t.kind != TokenKind::Whitespace)
            .map(|t| t.text.chars().count())
            .sum();
        let bad_chars: usize = page_tokens
            .iter()
            .flat_map(|t| t.text.chars())
            .filter(|&c| c == '\u{FFFD}')
            .count();

        let needs_ocr = options.force_ocr
            || non_ws_chars == 0
            || (non_ws_chars > 0 && bad_chars * 2 > non_ws_chars);

        let mut ocr_applied = false;
        let mut page_lines: Vec<TextLine>;

        if needs_ocr {
            options.report_progress(
                page_idx + 1,
                page_count,
                format!("OCR 识别第 {}/{} 页", page_idx + 1, page_count),
            );
            if let Some(hp) = hayro_page {
                // 先检查本地磁盘缓存，命中则无需重新光栅化与推理
                let cached_hit = if options.use_ocr_cache {
                    let model_key = ocr::active_model_cache_key();
                    ocr::cache::load_cached_page(&doc_hash, page_idx, &model_key)
                } else {
                    None
                };

                let ocr_result = if let Some(cached_lines) = cached_hit {
                    Ok(cached_lines)
                } else {
                    let ocr_scale = (1440.0 / render_w.max(render_h)).clamp(1.6, 2.6);
                    let pixmap = hayro::render(
                        hp,
                        &render_cache,
                        &interpreter_settings,
                        &render_settings,
                        &PixmapSettings {
                            x_scale: ocr_scale,
                            y_scale: ocr_scale,
                            bg_color: WHITE,
                        },
                    );
                    let pix_w = u32::from(pixmap.width());
                    let pix_h = u32::from(pixmap.height());
                    let rgba = pixmap.take_rgba8(ImageAlphaType::Alpha);
                    if let Some(rgba_img) = RgbaImage::from_raw(pix_w, pix_h, rgba) {
                        let dyn_img = DynamicImage::ImageRgba8(rgba_img);
                        ocr::recognize_image_cached(
                            &dyn_img,
                            &doc_hash,
                            page_idx,
                            options.use_ocr_cache,
                        )
                    } else {
                        Err(anyhow!("无法构造第 {} 页 OCR 图像缓冲", page_idx + 1))
                    }
                };

                match ocr_result {
                    Ok(ocr_lines) => {
                        ocr_applied = true;
                        ocr_pages.push(page_idx);
                        page_tokens.clear();
                        page_lines = Vec::with_capacity(ocr_lines.len());
                        for line in ocr_lines {
                            let mapped: Vec<MappedChar> = line
                                .chars
                                .into_iter()
                                .map(|c| MappedChar {
                                    ch: c.ch,
                                    rect: c.rect,
                                })
                                .collect();
                            tokenize_mapped_chars(page_idx, &mapped, &mut page_tokens);
                            page_tokens.push(DocToken {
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
                            });
                            page_lines.push(TextLine {
                                location_index: page_idx,
                                text: line.text,
                                rect: Some(line.rect),
                            });
                        }
                    }
                    Err(err) => {
                        warnings.push(format!("第 {} 页 OCR 识别失败: {err}", page_idx + 1));
                        page_lines = build_visual_lines(page_idx, &page_tokens);
                    }
                }
            } else {
                page_lines = build_visual_lines(page_idx, &page_tokens);
            }
        } else {
            page_lines = build_visual_lines(page_idx, &page_tokens);
        }

        all_tokens.extend(page_tokens);
        all_lines.extend(page_lines);
        pages.push(VisualPage {
            width_pt: render_w,
            height_pt: render_h,
            ocr_applied,
        });
    }

    let total_chars = all_tokens
        .iter()
        .filter(|t| t.kind != TokenKind::Whitespace)
        .map(|t| t.text.chars().count())
        .sum();

    let display_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("未命名.pdf")
        .to_string();

    Ok(LoadedDocument {
        path: path.to_path_buf(),
        display_name,
        format: DocFormat::Pdf,
        payload: DocPayload::Pdf {
            raw_bytes: raw_arc,
            password: options.password,
            pages,
        },
        tokens: all_tokens,
        lines: all_lines,
        total_chars,
        ocr_pages,
        warnings,
    })
}

fn map_rect_to_norm(
    rect: pdf_oxide::geometry::Rect,
    page_rotation_applied: i32,
    render_w: f32,
    render_h: f32,
    pdf_to_render: Option<kurbo::Affine>,
) -> NormRect {
    let rw = render_w.max(1.0);
    let rh = render_h.max(1.0);

    if page_rotation_applied == 0 {
        if let Some(affine) = pdf_to_render {
            let krect = kurbo::Rect::new(
                rect.x as f64,
                rect.y as f64,
                (rect.x + rect.width) as f64,
                (rect.y + rect.height) as f64,
            );
            let mapped = affine.transform_rect_bbox(krect);
            return NormRect::new(
                (mapped.x0 as f32) / rw,
                (mapped.y0 as f32) / rh,
                ((mapped.x1 - mapped.x0) as f32) / rw,
                ((mapped.y1 - mapped.y0) as f32) / rh,
            );
        }
    }

    let top_y = rh - (rect.y + rect.height);
    NormRect::new(rect.x / rw, top_y / rh, rect.width / rw, rect.height / rh)
}

fn extract_pdf_page_tokens(
    page_idx: usize,
    spans: &[TextSpan],
    render_w: f32,
    render_h: f32,
    pdf_to_render: Option<kurbo::Affine>,
) -> Vec<DocToken> {
    let positioned: Vec<PositionedSpan<'_>> = spans
        .iter()
        .filter(|s| !s.text.is_empty())
        .map(|span| PositionedSpan {
            span,
            norm: map_rect_to_norm(
                span.bbox,
                span.page_rotation_applied,
                render_w,
                render_h,
                pdf_to_render,
            ),
        })
        .collect();

    // 经 XY-Cut 多栏阅读重排，确保双栏/三栏论文与合同按正确阅读顺序提取词元
    let ordered = reorder_reading_order_xy_cut(positioned);

    let mut tokens = Vec::new();
    let mut prev_span_rect: Option<NormRect> = None;

    for item in ordered {
        let span = item.span;
        let span_norm = item.norm;

        if let Some(prev) = prev_span_rect {
            let same_line = prev.can_merge_on_same_line(&span_norm)
                || (prev.center_y() - span_norm.center_y()).abs()
                    <= prev.h.max(span_norm.h) * 0.55;
            if !same_line {
                let ws_rect = NormRect::new(prev.right().min(0.995), prev.y, 0.003, prev.h);
                tokens.push(DocToken {
                    text: "\n".to_string(),
                    kind: TokenKind::Whitespace,
                    anchor: DocAnchor::PageRect {
                        page_index: page_idx,
                        rect: ws_rect,
                    },
                });
            } else {
                let gap = span_norm.x - prev.right();
                let need_space = gap > prev.h.min(span_norm.h) * 0.22
                    && !tokens
                        .last()
                        .is_some_and(|t| t.kind == TokenKind::Whitespace)
                    && !span.text.starts_with(char::is_whitespace);
                if need_space {
                    let ws_rect = NormRect::new(
                        prev.right(),
                        prev.y.min(span_norm.y),
                        gap.max(0.002),
                        prev.h.max(span_norm.h),
                    );
                    tokens.push(DocToken {
                        text: " ".to_string(),
                        kind: TokenKind::Whitespace,
                        anchor: DocAnchor::PageRect {
                            page_index: page_idx,
                            rect: ws_rect,
                        },
                    });
                }
            }
        }

        let chars: Vec<TextChar> = span.to_chars();
        let mapped: Vec<MappedChar> = chars
            .into_iter()
            .map(|tc| MappedChar {
                ch: tc.char,
                rect: map_rect_to_norm(
                    tc.bbox,
                    span.page_rotation_applied,
                    render_w,
                    render_h,
                    pdf_to_render,
                ),
            })
            .collect();

        tokenize_mapped_chars(page_idx, &mapped, &mut tokens);
        prev_span_rect = Some(span_norm);
    }

    tokens
}

/// 将指定 PDF 的单页光栅化为标准 `RgbaImage`（供像素级比对与 HTML 报告缩略图使用）。
pub fn render_pdf_page_rgba(
    raw_bytes: Arc<Vec<u8>>,
    password: Option<&str>,
    page_index: usize,
    scale: f32,
) -> Result<RgbaImage> {
    let pdf = HayroPdf::new_with_password(raw_bytes, password.unwrap_or(""))
        .map_err(|err| anyhow!("hayro 解析 PDF 失败: {err:?}"))?;
    let page = pdf
        .pages()
        .get(page_index)
        .ok_or_else(|| anyhow!("PDF 页码越界: {}", page_index + 1))?;
    let cache = RenderCache::new();
    let interpreter_settings = build_interpreter_settings();
    let render_settings = RenderSettings::default();
    let clamped_scale = scale.clamp(0.4, 3.0);

    let pixmap = hayro::render(
        page,
        &cache,
        &interpreter_settings,
        &render_settings,
        &PixmapSettings {
            x_scale: clamped_scale,
            y_scale: clamped_scale,
            bg_color: WHITE,
        },
    );

    let width_px = u32::from(pixmap.width());
    let height_px = u32::from(pixmap.height());
    let rgba = pixmap.take_rgba8(ImageAlphaType::Alpha);
    RgbaImage::from_raw(width_px, height_px, rgba)
        .ok_or_else(|| anyhow!("第 {} 页位图缓冲尺寸不匹配", page_index + 1))
}

/// 按需光栅化指定页列表（支持虚拟化按需加载 + LRU 缓存，避免百页 PDF 内存暴涨）。
pub fn render_pdf_page_subset(
    raw_bytes: Arc<Vec<u8>>,
    password: Option<&str>,
    page_indices: &[usize],
    scale: f32,
) -> Result<Vec<(usize, RenderedPage)>> {
    let pdf = HayroPdf::new_with_password(raw_bytes, password.unwrap_or(""))
        .map_err(|err| anyhow!("hayro 解析 PDF 失败: {err:?}"))?;
    let pages = pdf.pages();
    let cache = RenderCache::new();
    let interpreter_settings = build_interpreter_settings();
    let render_settings = RenderSettings::default();
    let clamped_scale = scale.clamp(0.5, 3.0);

    let mut out = Vec::with_capacity(page_indices.len());
    for &page_index in page_indices {
        let Some(page) = pages.get(page_index) else {
            continue;
        };
        let pixmap = hayro::render(
            page,
            &cache,
            &interpreter_settings,
            &render_settings,
            &PixmapSettings {
                x_scale: clamped_scale,
                y_scale: clamped_scale,
                bg_color: WHITE,
            },
        );
        let width_px = u32::from(pixmap.width());
        let height_px = u32::from(pixmap.height());
        let mut bgra = pixmap.take_rgba8(ImageAlphaType::Alpha);
        for pixel in bgra.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let rgba_img = RgbaImage::from_raw(width_px, height_px, bgra)
            .ok_or_else(|| anyhow!("第 {} 页位图缓冲尺寸不匹配", page_index + 1))?;
        let render_image = Arc::new(RenderImage::new(smallvec![Frame::new(rgba_img)]));
        out.push((
            page_index,
            RenderedPage {
                image: render_image,
            },
        ));
    }
    Ok(out)
}

/// 将指定 PDF 的所有页面光栅化为 GPUI 可直接显示的 `RenderImage`（BGRA8 格式）。
#[allow(dead_code)]
pub fn render_pdf_pages(
    raw_bytes: Arc<Vec<u8>>,
    password: Option<&str>,
    scale: f32,
) -> Result<Vec<RenderedPage>> {
    let pdf = HayroPdf::new_with_password(raw_bytes.clone(), password.unwrap_or(""))
        .map_err(|err| anyhow!("hayro 解析 PDF 失败: {err:?}"))?;
    let indices: Vec<usize> = (0..pdf.pages().len()).collect();
    let rendered = render_pdf_page_subset(raw_bytes, password, &indices, scale)?;
    Ok(rendered.into_iter().map(|(_, p)| p).collect())
}

#[cfg(test)]
pub fn find_system_cjk_fonts() -> Vec<std::path::PathBuf> {
    let mut candidates = Vec::new();
    let preferred_paths = [
        "/usr/share/fonts/wqy-microhei-fonts/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
        "/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc",
    ];
    for p in preferred_paths {
        let path = std::path::PathBuf::from(p);
        if path.exists() && !candidates.contains(&path) {
            candidates.push(path);
        }
    }

    let db = &SYSTEM_FONTS.db;
    for face in db.faces() {
        if let fontdb::Source::File(path) = &face.source {
            let ext_ok = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("ttc"));
            if !ext_ok || candidates.contains(path) {
                continue;
            }
            let name_match = face.families.iter().any(|(fam, _)| {
                let lower = fam.to_lowercase();
                lower.contains("wenquanyi")
                    || lower.contains("noto sans sc")
                    || lower.contains("noto sans cjk")
                    || lower.contains("source han")
                    || lower.contains("simhei")
                    || lower.contains("yahei")
            });
            if name_match {
                candidates.push(path.clone());
            }
        }
    }
    candidates
}
