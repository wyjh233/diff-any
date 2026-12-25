use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Context as _, Result, anyhow, bail};
use gpui_kit::RenderImage;
use hayro::hayro_interpret::font::{FallbackFontQuery, FontData, FontQuery, GlyphRun};
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{
    BlendMode, CacheKey, ClipPath, Context as InterpretContext, Device, DrawMode, DrawProps, Image,
    ImageDrawProps, InterpreterCache, InterpreterSettings, Paint, SoftMask, interpret_page,
};
use hayro::hayro_syntax::Pdf as HayroPdf;
use hayro::hayro_syntax::page::Page as HayroPage;
use hayro::kurbo::{self, BezPath, PathEl, Rect, Shape};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use image::{DynamicImage, Frame, RgbaImage};
use pdf_oxide::document::PdfDocument;
use pdf_oxide::layout::{FontWeight, TextChar, TextSpan};
use sha2::{Digest, Sha256};
use smallvec::smallvec;

use crate::ocr;

use super::layout::{PositionedItem, reorder_reading_order_xy_cut};
use super::tokenize::{MappedChar, build_visual_lines, tokenize_mapped_chars};
use super::{
    DocAnchor, DocFormat, DocPayload, DocToken, GraphicObjectKind, LoadOptions, LoadedDocument,
    NormRect, PageGraphicObject, RenderedPage, TextLine, TextStyleMeta, TokenKind, VisualPage,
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
                                    style: None,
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

        let page_objects = hayro_page
            .map(|hp| extract_page_graphic_objects(hp, render_w, render_h, &interpreter_settings))
            .unwrap_or_default();

        all_tokens.extend(page_tokens);
        all_lines.extend(page_lines);
        pages.push(VisualPage {
            width_pt: render_w,
            height_pt: render_h,
            ocr_applied,
            objects: page_objects,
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
                    style: None,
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
                        style: None,
                    });
                }
            }
        }

        let span_style = Some(Arc::new(span_style_meta(span)));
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
                style: span_style.clone(),
            })
            .collect();

        tokenize_mapped_chars(page_idx, &mapped, &mut tokens);
        prev_span_rect = Some(span_norm);
    }

    tokens
}

/// 剥离 PDF 字体子集随机前缀（如 `ABCDEF+SimSun` -> `SimSun`），避免重新导出 PDF 引起误报。
fn normalize_pdf_font_name(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('/');
    let bytes = trimmed.as_bytes();
    if bytes.len() > 7
        && bytes[6] == b'+'
        && bytes[..6].iter().all(|b| b.is_ascii_uppercase())
    {
        trimmed[7..].to_string()
    } else {
        trimmed.to_string()
    }
}

fn span_style_meta(span: &TextSpan) -> TextStyleMeta {
    let is_bold = matches!(
        span.font_weight,
        FontWeight::SemiBold | FontWeight::Bold | FontWeight::ExtraBold | FontWeight::Black
    );
    TextStyleMeta {
        font_name: normalize_pdf_font_name(&span.font_name),
        font_size: span.font_size,
        is_bold,
        is_italic: span.is_italic,
        color_rgb: [
            (span.color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (span.color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (span.color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        ],
    }
}

/// 通过 `hayro_interpret::Device` 零光栅化解析单页 PDF 内容流，精确提取图片与矢量图形包围盒（pt 精度）与内容指纹。
fn extract_page_graphic_objects<'a>(
    page: &'a HayroPage<'a>,
    render_w: f32,
    render_h: f32,
    interpreter_settings: &InterpreterSettings,
) -> Vec<PageGraphicObject> {
    let rw = render_w.max(1.0);
    let rh = render_h.max(1.0);
    let page_rect = Rect::new(0.0, 0.0, rw as f64, rh as f64);
    let initial_transform = page.initial_transform(true).to_kurbo();
    let interp_cache = InterpreterCache::new();
    let mut ctx = InterpretContext::new(
        initial_transform,
        page_rect,
        &interp_cache,
        page.xref(),
        interpreter_settings.clone(),
    );

    let mut collector = LayoutObjectCollector {
        page_rect,
        render_w: rw,
        render_h: rh,
        clip_stack: Vec::new(),
        images: Vec::new(),
        vectors: Vec::new(),
    };

    interpret_page(page, &mut ctx, &mut collector);

    let mut objects = collector.images;
    let vectors = coalesce_dense_vectors(collector.vectors, rw, rh);
    objects.extend(vectors);
    objects
}

struct LayoutObjectCollector {
    page_rect: Rect,
    render_w: f32,
    render_h: f32,
    clip_stack: Vec<Rect>,
    images: Vec<PageGraphicObject>,
    vectors: Vec<PageGraphicObject>,
}

impl LayoutObjectCollector {
    fn current_clip(&self) -> Rect {
        self.clip_stack
            .last()
            .copied()
            .unwrap_or(self.page_rect)
    }

    fn clip_to_visible(&self, bbox: Rect) -> Option<Rect> {
        let vis = bbox.intersect(self.current_clip());
        if vis.width() <= 0.05 || vis.height() <= 0.05 {
            None
        } else {
            Some(vis)
        }
    }

    fn make_norm(&self, rect: Rect) -> NormRect {
        NormRect::new(
            (rect.x0 as f32) / self.render_w,
            (rect.y0 as f32) / self.render_h,
            (rect.width() as f32) / self.render_w,
            (rect.height() as f32) / self.render_h,
        )
    }
}

fn transform_rotation_deg(affine: kurbo::Affine) -> f32 {
    let [a, b, _, _, _, _] = affine.as_coeffs();
    if a.abs() < 1e-9 && b.abs() < 1e-9 {
        return 0.0;
    }
    let deg = b.atan2(a).to_degrees() as f32;
    if deg.abs() < 0.05 { 0.0 } else { deg }
}

fn paint_rgba8(paint: &Paint<'_>) -> Option<[u8; 4]> {
    match paint {
        Paint::Color(c) => Some(c.to_rgba().to_rgba8()),
        Paint::Pattern(_) => None,
    }
}

fn digest_prefix16(hasher: Sha256) -> [u8; 16] {
    let full = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

impl<'a> Device<'a> for LayoutObjectCollector {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, draw_mode: &DrawMode) {
        if matches!(draw_mode, DrawMode::Invisible) || self.vectors.len() >= 1500 {
            return;
        }
        let rgba = paint_rgba8(&props.paint);
        if let Some([_, _, _, a]) = rgba {
            if a < 8 {
                return;
            }
        }

        let raw_bbox = props.transform.transform_rect_bbox(path.bounding_box());
        let [a, b, c, d, _, _] = props.transform.as_coeffs();
        let scale = ((a * a + b * b).sqrt() + (c * c + d * d).sqrt()) * 0.5;
        let inflate = match draw_mode {
            DrawMode::Stroke(sp) | DrawMode::FillAndStroke(_, sp) => {
                ((sp.line_width as f64) * 0.5 * scale.max(0.1)).max(0.25)
            }
            DrawMode::Fill(_) | DrawMode::Invisible => 0.0,
        };
        let bbox = raw_bbox.inflate(inflate, inflate);
        let Some(vis) = self.clip_to_visible(bbox) else {
            return;
        };

        let w = vis.width() as f32;
        let h = vis.height() as f32;
        // 保留显著图形及细分隔线（宽或高 >= 10pt 且厚度 >= 0.25pt），过滤微尘点
        let is_line = (w >= 10.0 && h >= 0.25) || (h >= 10.0 && w >= 0.25);
        let is_shape = w >= 2.0 && h >= 2.0;
        if !is_line && !is_shape {
            return;
        }

        // 过滤覆盖页面 >= 92% 的纯白背景底板矩形
        let page_area = (self.render_w * self.render_h).max(1.0);
        let is_white = rgba.is_some_and(|[r, g, b, _]| r >= 248 && g >= 248 && b >= 248);
        if is_white && (w * h) >= page_area * 0.92 {
            return;
        }

        // 平移无关的相对几何 + 颜色指纹（量化至 0.1 pt），用于匹配同一矢量图形的微小位移
        let mut hasher = Sha256::new();
        hasher.update(match draw_mode {
            DrawMode::Fill(_) => b"F" as &[u8],
            DrawMode::Stroke(_) => b"S",
            DrawMode::FillAndStroke(_, _) => b"B",
            DrawMode::Invisible => b"I",
        });
        if let Some(c) = rgba {
            hasher.update(c);
        } else {
            hasher.update(props.paint.cache_key().to_le_bytes());
        }
        let ox = raw_bbox.x0;
        let oy = raw_bbox.y0;
        let feed_pt = |h: &mut Sha256, pt: kurbo::Point| {
            let t = props.transform * pt;
            let qx = ((t.x - ox) * 10.0).round() as i32;
            let qy = ((t.y - oy) * 10.0).round() as i32;
            h.update(qx.to_le_bytes());
            h.update(qy.to_le_bytes());
        };
        for el in path.elements().iter().take(256) {
            match *el {
                PathEl::MoveTo(p) => {
                    hasher.update(b"M");
                    feed_pt(&mut hasher, p);
                }
                PathEl::LineTo(p) => {
                    hasher.update(b"L");
                    feed_pt(&mut hasher, p);
                }
                PathEl::QuadTo(p1, p2) => {
                    hasher.update(b"Q");
                    feed_pt(&mut hasher, p1);
                    feed_pt(&mut hasher, p2);
                }
                PathEl::CurveTo(p1, p2, p3) => {
                    hasher.update(b"C");
                    feed_pt(&mut hasher, p1);
                    feed_pt(&mut hasher, p2);
                    feed_pt(&mut hasher, p3);
                }
                PathEl::ClosePath => {
                    hasher.update(b"Z");
                }
            }
        }

        self.vectors.push(PageGraphicObject {
            kind: GraphicObjectKind::Vector,
            rect_pt: (vis.x0 as f32, vis.y0 as f32, w, h),
            norm: self.make_norm(vis),
            content_hash: digest_prefix16(hasher),
            pixel_size: None,
            color_rgb: rgba.map(|[r, g, b, _]| [r, g, b]),
            rotation_deg: transform_rotation_deg(props.transform),
        });
    }

    fn push_clip_path(&mut self, clip_path: &ClipPath) {
        let cur = self.current_clip();
        let next = cur.intersect(clip_path.path.bounding_box());
        self.clip_stack.push(next);
    }

    fn push_clip_rect(&mut self, rect: &Rect) {
        let cur = self.current_clip();
        self.clip_stack.push(cur.intersect(*rect));
    }

    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }

    fn draw_glyph_run(
        &mut self,
        _: &GlyphRun<'_, 'a>,
        _: DrawProps<'a>,
        _: &DrawMode,
    ) {
    }

    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        let img_w = image.width();
        let img_h = image.height();
        if img_w == 0 || img_h == 0 || self.images.len() >= 512 {
            return;
        }
        let local = Rect::new(0.0, 0.0, img_w as f64, img_h as f64);
        let bbox = props.transform.transform_rect_bbox(local);
        let Some(vis) = self.clip_to_visible(bbox) else {
            return;
        };
        let w = vis.width() as f32;
        let h = vis.height() as f32;
        if w < 1.5 || h < 1.5 {
            return;
        }

        let mut hasher = Sha256::new();
        hasher.update(img_w.to_le_bytes());
        hasher.update(img_h.to_le_bytes());
        let color_rgb = match &image {
            Image::Raster(r) => {
                hasher.update(b"R");
                hasher.update(r.stream().raw_data().as_ref());
                None
            }
            Image::Stencil(s) => {
                hasher.update(b"S");
                hasher.update(s.stream().raw_data().as_ref());
                None
            }
        };

        self.images.push(PageGraphicObject {
            kind: GraphicObjectKind::Image,
            rect_pt: (vis.x0 as f32, vis.y0 as f32, w, h),
            norm: self.make_norm(vis),
            content_hash: digest_prefix16(hasher),
            pixel_size: Some((img_w, img_h)),
            color_rgb,
            rotation_deg: transform_rotation_deg(props.transform),
        });
    }

    fn pop_clip(&mut self) {
        self.clip_stack.pop();
    }

    fn pop_transparency_group(&mut self) {}
}

/// 当单页矢量路径过多（如复杂插图或转曲文字 > 64 条）时，利用空间网格哈希（均摊 O(N)）
/// 按空间邻近度聚合成组件块，并重新生成平移无关组合指纹，兼顾大页性能与精准微移定位。
fn coalesce_dense_vectors(
    vectors: Vec<PageGraphicObject>,
    render_w: f32,
    render_h: f32,
) -> Vec<PageGraphicObject> {
    if vectors.len() <= 64 {
        return vectors;
    }

    const MARGIN_PT: f32 = 3.0;
    const CELL_PT: f32 = 16.0;

    let n = vectors.len();
    let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::with_capacity(n);
    for (idx, obj) in vectors.iter().enumerate() {
        let (x, y, w, h) = obj.rect_pt;
        let gx0 = ((x - MARGIN_PT) / CELL_PT).floor() as i32;
        let gy0 = ((y - MARGIN_PT) / CELL_PT).floor() as i32;
        let gx1 = ((x + w + MARGIN_PT) / CELL_PT).floor() as i32;
        let gy1 = ((y + h + MARGIN_PT) / CELL_PT).floor() as i32;
        // 避免超大跨页背景边框塞满成千上万个网格桶
        if (gx1 - gx0) > 64 || (gy1 - gy0) > 64 {
            continue;
        }
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                grid.entry((gx, gy)).or_default().push(idx);
            }
        }
    }

    let mut visited = vec![false; n];
    let mut clusters: Vec<PageGraphicObject> = Vec::new();

    for start in 0..n {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut queue = vec![start];
        let mut members = Vec::new();
        let mut min_x = vectors[start].rect_pt.0;
        let mut min_y = vectors[start].rect_pt.1;
        let mut max_x = min_x + vectors[start].rect_pt.2;
        let mut max_y = min_y + vectors[start].rect_pt.3;

        while let Some(cur) = queue.pop() {
            members.push(cur);
            let (cx, cy, cw, ch) = vectors[cur].rect_pt;
            min_x = min_x.min(cx);
            min_y = min_y.min(cy);
            max_x = max_x.max(cx + cw);
            max_y = max_y.max(cy + ch);

            let gx0 = ((cx - MARGIN_PT) / CELL_PT).floor() as i32;
            let gy0 = ((cy - MARGIN_PT) / CELL_PT).floor() as i32;
            let gx1 = ((cx + cw + MARGIN_PT) / CELL_PT).floor() as i32;
            let gy1 = ((cy + ch + MARGIN_PT) / CELL_PT).floor() as i32;
            if (gx1 - gx0) > 64 || (gy1 - gy0) > 64 {
                continue;
            }
            for gy in gy0..=gy1 {
                for gx in gx0..=gx1 {
                    let Some(bucket) = grid.get(&(gx, gy)) else {
                        continue;
                    };
                    for &cand in bucket {
                        if visited[cand] {
                            continue;
                        }
                        let (ox, oy, ow, oh) = vectors[cand].rect_pt;
                        let h_overlap = ox <= cx + cw + MARGIN_PT && ox + ow + MARGIN_PT >= cx;
                        let v_overlap = oy <= cy + ch + MARGIN_PT && oy + oh + MARGIN_PT >= cy;
                        if h_overlap && v_overlap {
                            visited[cand] = true;
                            queue.push(cand);
                        }
                    }
                }
            }
        }

        if members.len() == 1 {
            clusters.push(vectors[members[0]].clone());
            continue;
        }

        // 平移无关组合指纹：按成员相对组件左上角的量化位置 + 成员指纹排序后哈希
        let mut sigs: Vec<(i32, i32, [u8; 16])> = members
            .iter()
            .map(|&idx| {
                let obj = &vectors[idx];
                let rx = ((obj.rect_pt.0 - min_x) * 4.0).round() as i32;
                let ry = ((obj.rect_pt.1 - min_y) * 4.0).round() as i32;
                (rx, ry, obj.content_hash)
            })
            .collect();
        sigs.sort_unstable();

        let mut hasher = Sha256::new();
        hasher.update(b"VCLUSTER");
        hasher.update((sigs.len() as u32).to_le_bytes());
        for (rx, ry, h) in sigs {
            hasher.update(rx.to_le_bytes());
            hasher.update(ry.to_le_bytes());
            hasher.update(h);
        }

        let w = (max_x - min_x).max(0.5);
        let h = (max_y - min_y).max(0.5);
        clusters.push(PageGraphicObject {
            kind: GraphicObjectKind::Vector,
            rect_pt: (min_x, min_y, w, h),
            norm: NormRect::new(min_x / render_w, min_y / render_h, w / render_w, h / render_h),
            content_hash: digest_prefix16(hasher),
            pixel_size: None,
            color_rgb: vectors[members[0]].color_rgb,
            rotation_deg: vectors[members[0]].rotation_deg,
        });
    }

    clusters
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
    let clamped_scale = scale.clamp(0.4, 4.0);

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
