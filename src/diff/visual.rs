use std::collections::VecDeque;
use std::sync::Arc;

use gpui_kit::RenderImage;
use image::{Frame, Rgba, RgbaImage, imageops::FilterType};
use serde::{Deserialize, Serialize};
use smallvec::smallvec;

use crate::doc::NormRect;

/// 像素级视觉比对选项（支持常规扫描件模式与 PDF 高精度微移严格模式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelDiffOptions {
    /// 高精严格模式：放开分辨率上限至 2600px、启用 4×4 细粒度区域检出（捕捉 1~2px 微移边）
    pub strict_precision: bool,
    /// 自动平移配准（扫描件进纸偏移推荐开启；检测电子 PDF 微移时建议关闭以锁定绝对页面坐标）
    pub auto_align: bool,
    /// 单通道色彩差异阈值（标准 28；高精严格 10；极严 4）
    pub color_threshold: i32,
}

impl PixelDiffOptions {
    pub fn standard() -> Self {
        Self {
            strict_precision: false,
            auto_align: true,
            color_threshold: 28,
        }
    }

    pub fn strict_pdf() -> Self {
        Self {
            strict_precision: true,
            auto_align: false,
            color_threshold: 10,
        }
    }
}

impl Default for PixelDiffOptions {
    fn default() -> Self {
        Self::standard()
    }
}

/// 视觉像素比对显示模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelViewMode {
    /// 传统文字差异框高亮
    TextHighlights,
    /// 红蓝双色像素叠图（相同呈灰度，左独有偏红，右独有偏青蓝）
    RedBlueOverlay,
    /// 像素差异热区高亮（检出公章、签名、LOGO、插图与排版微移）
    Heatmap,
    /// 滑动卷帘对比（左右实时拉帘透视）
    Curtain,
}

/// 像素差分聚类得到的视觉变化区域（如新增公章、签名、插图修改、LOGO 替换）。
#[derive(Debug, Clone)]
pub struct PixelDiffRegion {
    pub rect: NormRect,
}

/// 单页的视觉像素级比对结果。
#[derive(Clone)]
pub struct PagePixelDiff {
    pub page_index: usize,
    pub analyzed_size: (u32, u32),
    pub strict_precision: bool,
    pub auto_aligned: bool,
    pub changed_pixels: usize,
    pub total_pixels: usize,
    pub changed_percent: f32,
    pub alignment_shift: (i32, i32),
    pub regions: Vec<PixelDiffRegion>,
    /// 红蓝叠图（BGRA8，供 GPUI 渲染）
    pub overlay_image: Arc<RenderImage>,
    /// 差异热区图（BGRA8，供 GPUI 渲染）
    pub heatmap_image: Arc<RenderImage>,
    /// 配准对齐后的左右原图（供滑动卷帘对比）
    pub left_aligned: Arc<RenderImage>,
    pub right_aligned: Arc<RenderImage>,
}

/// 对左右两页 RGBA 图像执行标准像素差分分析（默认兼容扫描件自动配准）。
#[cfg(test)]
pub fn compute_page_pixel_diff(
    page_index: usize,
    left_src: &RgbaImage,
    right_src: &RgbaImage,
) -> PagePixelDiff {
    compute_page_pixel_diff_with_options(
        page_index,
        left_src,
        right_src,
        PixelDiffOptions::standard(),
    )
}

/// 按指定精度与配准选项执行像素差分分析，支持电子 PDF 绝对坐标微移严格检核与高分辨率红青叠图。
pub fn compute_page_pixel_diff_with_options(
    page_index: usize,
    left_src: &RgbaImage,
    right_src: &RgbaImage,
    opts: PixelDiffOptions,
) -> PagePixelDiff {
    let (max_w, max_h) = if opts.strict_precision {
        (2400u32, 3200u32)
    } else {
        (1100u32, 1450u32)
    };
    let target_w = left_src.width().max(right_src.width()).clamp(320, max_w);
    let target_h = left_src.height().max(right_src.height()).clamp(320, max_h);

    let filter = if opts.strict_precision {
        FilterType::CatmullRom
    } else {
        FilterType::Triangle
    };

    let left = if left_src.width() != target_w || left_src.height() != target_h {
        image::imageops::resize(left_src, target_w, target_h, filter)
    } else {
        left_src.clone()
    };
    let right_raw = if right_src.width() != target_w || right_src.height() != target_h {
        image::imageops::resize(right_src, target_w, target_h, filter)
    } else {
        right_src.clone()
    };

    // 根据模式决定是否执行全局自动平移配准（抓微移时关闭配准，锁定绝对坐标）
    let (dx, dy) = if opts.auto_align {
        estimate_translation_shift(&left, &right_raw, 24)
    } else {
        (0, 0)
    };
    let right = if dx != 0 || dy != 0 {
        shift_image(&right_raw, dx, dy)
    } else {
        right_raw
    };

    let w = target_w as usize;
    let h = target_h as usize;
    let total_pixels = w * h;

    let mut overlay_raw = vec![0u8; total_pixels * 4];
    let mut heatmap_raw = vec![0u8; total_pixels * 4];
    let mut diff_mask = vec![false; total_pixels];
    let mut changed_pixels = 0usize;

    let diff_threshold = opts.color_threshold.clamp(2, 80);
    let left_raw = left.as_raw();
    let right_raw_slice = right.as_raw();

    for idx in 0..total_pixels {
        let base = idx * 4;
        let lr = left_raw[base];
        let lg = left_raw[base + 1];
        let lb = left_raw[base + 2];
        let rr = right_raw_slice[base];
        let rg = right_raw_slice[base + 1];
        let rb = right_raw_slice[base + 2];

        let max_d = (lr as i32 - rr as i32)
            .abs()
            .max((lg as i32 - rg as i32).abs())
            .max((lb as i32 - rb as i32).abs());

        let l_gray = ((lr as u32 * 299 + lg as u32 * 587 + lb as u32 * 114) / 1000) as u8;
        let r_gray = ((rr as u32 * 299 + rg as u32 * 587 + rb as u32 * 114) / 1000) as u8;

        // 1. 红青叠图（BGRA 通道顺序！[B, G, R, A]）：
        //    相同像素呈现柔和灰度；左侧独有墨迹显洋红/鲜红，右侧独有墨迹显青蓝色。
        let (ov_r, ov_g, ov_b, hm_r, hm_g, hm_b) = if max_d <= diff_threshold {
            let g = ((l_gray as u16 + r_gray as u16) >> 1) as u8;
            let soft = (g as u16 * 3 / 4 + 63).min(255) as u8;
            let faded_r = (rr as u16 * 45 / 100 + 140).min(255) as u8;
            let faded_g = (rg as u16 * 45 / 100 + 140).min(255) as u8;
            let faded_b = (rb as u16 * 45 / 100 + 140).min(255) as u8;
            (soft, soft, soft, faded_r, faded_g, faded_b)
        } else {
            changed_pixels += 1;
            diff_mask[idx] = true;
            let ov_r = if r_gray < l_gray { (r_gray as u16 * 6 / 10) as u8 } else { 242 };
            let ov_g = (l_gray.min(r_gray) as u16 * 7 / 10) as u8;
            let ov_b = if l_gray < r_gray { (l_gray as u16 * 6 / 10) as u8 } else { 245 };

            let intensity = ((max_d - diff_threshold) as f32 / 140.0).clamp(0.45, 1.0);
            let hm_r = 235u8;
            let hm_g = ((1.0 - intensity) * 115.0) as u8;
            let hm_b = ((1.0 - intensity) * 50.0) as u8;
            (ov_r, ov_g, ov_b, hm_r, hm_g, hm_b)
        };

        overlay_raw[base] = ov_b;
        overlay_raw[base + 1] = ov_g;
        overlay_raw[base + 2] = ov_r;
        overlay_raw[base + 3] = 255;

        heatmap_raw[base] = hm_b;
        heatmap_raw[base + 1] = hm_g;
        heatmap_raw[base + 2] = hm_r;
        heatmap_raw[base + 3] = 255;
    }

    let overlay_bgra = RgbaImage::from_raw(target_w, target_h, overlay_raw)
        .expect("overlay buffer length matches image dimensions");
    let heatmap_bgra = RgbaImage::from_raw(target_w, target_h, heatmap_raw)
        .expect("heatmap buffer length matches image dimensions");

    let regions = cluster_pixel_diff_regions(&diff_mask, w, h, opts.strict_precision);
    let changed_percent = if total_pixels > 0 {
        (changed_pixels as f32 / total_pixels as f32) * 100.0
    } else {
        0.0
    };

    PagePixelDiff {
        page_index,
        analyzed_size: (target_w, target_h),
        strict_precision: opts.strict_precision,
        auto_aligned: opts.auto_align,
        changed_pixels,
        total_pixels,
        changed_percent,
        alignment_shift: (dx, dy),
        regions,
        overlay_image: Arc::new(RenderImage::new(smallvec![Frame::new(overlay_bgra)])),
        heatmap_image: Arc::new(RenderImage::new(smallvec![Frame::new(heatmap_bgra)])),
        left_aligned: rgba_to_render_image(&left),
        right_aligned: rgba_to_render_image(&right),
    }
}

fn rgba_to_render_image(src: &RgbaImage) -> Arc<RenderImage> {
    let mut bgra = src.clone();
    for px in bgra.pixels_mut() {
        px.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(smallvec![Frame::new(bgra)]))
}

/// 基于 1D 水平/垂直暗度投影的快速平移配准（应对扫描仪进纸轻微偏移）。
fn estimate_translation_shift(left: &RgbaImage, right: &RgbaImage, max_shift: i32) -> (i32, i32) {
    let (w, h) = left.dimensions();
    let step = 2usize;

    let mut lx = vec![0.0f32; w as usize];
    let mut rx = vec![0.0f32; w as usize];
    let mut ly = vec![0.0f32; h as usize];
    let mut ry = vec![0.0f32; h as usize];

    for y in (0..h as usize).step_by(step) {
        for x in (0..w as usize).step_by(step) {
            let lp = left.get_pixel(x as u32, y as u32);
            let rp = right.get_pixel(x as u32, y as u32);
            let l_ink = 255.0 - (lp[0] as f32 * 0.299 + lp[1] as f32 * 0.587 + lp[2] as f32 * 0.114);
            let r_ink = 255.0 - (rp[0] as f32 * 0.299 + rp[1] as f32 * 0.587 + rp[2] as f32 * 0.114);
            lx[x] += l_ink;
            rx[x] += r_ink;
            ly[y] += l_ink;
            ry[y] += r_ink;
        }
    }

    let best_shift_1d = |a: &[f32], b: &[f32]| -> i32 {
        let n = a.len() as i32;
        let zero_err = shift_l1_error(a, b, 0, n);
        let mut best_s = 0;
        let mut best_err = zero_err;
        for s in -max_shift..=max_shift {
            if s == 0 {
                continue;
            }
            let err = shift_l1_error(a, b, s, n);
            // 仅当平移后误差显著下降（> 8%）时才应用偏移，避免对完全对齐的矢量 PDF 产生误移
            if err < best_err && err < zero_err * 0.92 {
                best_err = err;
                best_s = s;
            }
        }
        best_s
    };

    (best_shift_1d(&lx, &rx), best_shift_1d(&ly, &ry))
}

fn shift_l1_error(a: &[f32], b: &[f32], shift: i32, n: i32) -> f32 {
    let mut sum = 0.0f32;
    let mut count = 0usize;
    for i in 0..n {
        let j = i - shift;
        if j >= 0 && j < n {
            sum += (a[i as usize] - b[j as usize]).abs();
            count += 1;
        }
    }
    if count == 0 {
        f32::INFINITY
    } else {
        sum / count as f32
    }
}

fn shift_image(src: &RgbaImage, dx: i32, dy: i32) -> RgbaImage {
    let (w, h) = src.dimensions();
    let mut out = RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]));
    for y in 0..h as i32 {
        let sy = y - dy;
        if sy < 0 || sy >= h as i32 {
            continue;
        }
        for x in 0..w as i32 {
            let sx = x - dx;
            if sx < 0 || sx >= w as i32 {
                continue;
            }
            out.put_pixel(x as u32, y as u32, *src.get_pixel(sx as u32, sy as u32));
        }
    }
    out
}

/// 在降采样网格上执行连通域聚类，提取视觉变化区域框（标准模式 8×8 抗噪；高精模式 4×4 捕捉 1~2px 微移边）。
fn cluster_pixel_diff_regions(
    mask: &[bool],
    w: usize,
    h: usize,
    strict_precision: bool,
) -> Vec<PixelDiffRegion> {
    let cell: usize = if strict_precision { 4 } else { 8 };
    let min_hits: usize = if strict_precision { 1 } else { 4 };
    let min_cells: usize = if strict_precision { 1 } else { 2 };
    let gw = w.div_ceil(cell);
    let gh = h.div_ceil(cell);
    let mut grid = vec![false; gw * gh];

    for gy in 0..gh {
        for gx in 0..gw {
            let mut hits = 0usize;
            let y0 = gy * cell;
            let y1 = (y0 + cell).min(h);
            let x0 = gx * cell;
            let x1 = (x0 + cell).min(w);
            for y in y0..y1 {
                for x in x0..x1 {
                    if mask[y * w + x] {
                        hits += 1;
                    }
                }
            }
            if hits >= min_hits {
                grid[gy * gw + gx] = true;
            }
        }
    }

    let mut visited = vec![false; gw * gh];
    let mut q = VecDeque::new();
    let mut raw_rects: Vec<NormRect> = Vec::new();

    for sy in 0..gh {
        for sx in 0..gw {
            let idx = sy * gw + sx;
            if visited[idx] || !grid[idx] {
                continue;
            }
            visited[idx] = true;
            q.push_back((sx, sy));

            let mut min_x = sx;
            let mut max_x = sx;
            let mut min_y = sy;
            let mut max_y = sy;
            let mut cells = 0usize;

            while let Some((cx, cy)) = q.pop_front() {
                cells += 1;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);

                let y_lo = cy.saturating_sub(2);
                let y_hi = (cy + 2).min(gh - 1);
                let x_lo = cx.saturating_sub(2);
                let x_hi = (cx + 2).min(gw - 1);
                for ny in y_lo..=y_hi {
                    for nx in x_lo..=x_hi {
                        let nidx = ny * gw + nx;
                        if !visited[nidx] && grid[nidx] {
                            visited[nidx] = true;
                            q.push_back((nx, ny));
                        }
                    }
                }
            }

            if cells < min_cells {
                continue;
            }
            let x0 = (min_x * cell) as f32 / w as f32;
            let y0 = (min_y * cell) as f32 / h as f32;
            let x1 = ((max_x + 1) * cell).min(w) as f32 / w as f32;
            let y1 = ((max_y + 1) * cell).min(h) as f32 / h as f32;
            raw_rects.push(NormRect::new(x0, y0, x1 - x0, y1 - y0));
            if raw_rects.len() >= 160 {
                break;
            }
        }
    }

    raw_rects
        .into_iter()
        .map(|rect| PixelDiffRegion { rect })
        .collect()
}
