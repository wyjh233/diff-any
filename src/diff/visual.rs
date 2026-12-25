use std::collections::VecDeque;
use std::sync::Arc;

use gpui_kit::RenderImage;
use image::{Frame, Rgba, RgbaImage, imageops::FilterType};
use smallvec::smallvec;

use crate::doc::NormRect;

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

/// 对左右两页 RGBA 图像执行自动微平移配准 + 像素差分分析，生成红蓝叠图、差异热区图与连通差异区域框。
pub fn compute_page_pixel_diff(
    page_index: usize,
    left_src: &RgbaImage,
    right_src: &RgbaImage,
) -> PagePixelDiff {
    // 归一化到统一且轻快的分析分辨率（最长边约 1100px，兼顾清晰度与实时响应）
    let target_w = left_src.width().max(right_src.width()).clamp(320, 1100);
    let target_h = left_src.height().max(right_src.height()).clamp(320, 1450);

    let left = if left_src.width() != target_w || left_src.height() != target_h {
        image::imageops::resize(left_src, target_w, target_h, FilterType::Triangle)
    } else {
        left_src.clone()
    };
    let right_raw = if right_src.width() != target_w || right_src.height() != target_h {
        image::imageops::resize(right_src, target_w, target_h, FilterType::Triangle)
    } else {
        right_src.clone()
    };

    // 基于水平/垂直灰度投影互相关估算扫描件轻微平移偏移（±24px 内自动配准）
    let (dx, dy) = estimate_translation_shift(&left, &right_raw, 24);
    let right = if dx != 0 || dy != 0 {
        shift_image(&right_raw, dx, dy)
    } else {
        right_raw
    };

    let w = target_w as usize;
    let h = target_h as usize;
    let total_pixels = w * h;

    let mut overlay_bgra = RgbaImage::new(target_w, target_h);
    let mut heatmap_bgra = RgbaImage::new(target_w, target_h);
    let mut diff_mask = vec![false; total_pixels];
    let mut changed_pixels = 0usize;

    const DIFF_THRESHOLD: i32 = 28;

    for y in 0..target_h {
        for x in 0..target_w {
            let lp = left.get_pixel(x, y);
            let rp = right.get_pixel(x, y);

            let dr = (lp[0] as i32 - rp[0] as i32).abs();
            let dg = (lp[1] as i32 - rp[1] as i32).abs();
            let db = (lp[2] as i32 - rp[2] as i32).abs();
            let max_d = dr.max(dg).max(db);

            let l_gray = ((lp[0] as u32 * 299 + lp[1] as u32 * 587 + lp[2] as u32 * 114) / 1000) as u8;
            let r_gray = ((rp[0] as u32 * 299 + rp[1] as u32 * 587 + rp[2] as u32 * 114) / 1000) as u8;

            // 1. 红青叠图（BGRA 通道顺序！[B, G, R, A]）：
            //    相同像素呈现柔和灰度；左侧独有墨迹显洋红/鲜红，右侧独有墨迹显青蓝色。
            let (ov_r, ov_g, ov_b) = if max_d <= DIFF_THRESHOLD {
                let g = ((l_gray as u16 + r_gray as u16) / 2) as u8;
                let soft = (g as u16 * 3 / 4 + 63).min(255) as u8;
                (soft, soft, soft)
            } else {
                changed_pixels += 1;
                diff_mask[y as usize * w + x as usize] = true;
                // 左深右浅（被删除内容）-> 鲜红；右深左浅（新增内容/公章）-> 亮蓝青
                let r = if r_gray < l_gray { (r_gray as u16 * 6 / 10) as u8 } else { 242 };
                let g = (l_gray.min(r_gray) as u16 * 7 / 10) as u8;
                let b = if l_gray < r_gray { (l_gray as u16 * 6 / 10) as u8 } else { 245 };
                (r, g, b)
            };
            overlay_bgra.put_pixel(x, y, Rgba([ov_b, ov_g, ov_r, 255]));

            // 2. 差异热区图（BGRA 通道顺序）：原图淡化，变化像素高亮为炽红/橙红
            let (hm_r, hm_g, hm_b) = if max_d <= DIFF_THRESHOLD {
                let faded_r = (rp[0] as u16 * 45 / 100 + 140).min(255) as u8;
                let faded_g = (rp[1] as u16 * 45 / 100 + 140).min(255) as u8;
                let faded_b = (rp[2] as u16 * 45 / 100 + 140).min(255) as u8;
                (faded_r, faded_g, faded_b)
            } else {
                let intensity = ((max_d - DIFF_THRESHOLD) as f32 / 140.0).clamp(0.35, 1.0);
                let r = 235u8;
                let g = ((1.0 - intensity) * 120.0) as u8;
                let b = ((1.0 - intensity) * 55.0) as u8;
                (r, g, b)
            };
            heatmap_bgra.put_pixel(x, y, Rgba([hm_b, hm_g, hm_r, 255]));
        }
    }

    let regions = cluster_pixel_diff_regions(&diff_mask, w, h);
    let changed_percent = if total_pixels > 0 {
        (changed_pixels as f32 / total_pixels as f32) * 100.0
    } else {
        0.0
    };

    PagePixelDiff {
        page_index,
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

/// 在降采样网格（8x8 块）上执行连通域聚类，提取视觉变化区域框（自动过滤零散噪点）。
fn cluster_pixel_diff_regions(mask: &[bool], w: usize, h: usize) -> Vec<PixelDiffRegion> {
    const CELL: usize = 8;
    let gw = w.div_ceil(CELL);
    let gh = h.div_ceil(CELL);
    let mut grid = vec![false; gw * gh];

    for gy in 0..gh {
        for gx in 0..gw {
            let mut hits = 0usize;
            let y0 = gy * CELL;
            let y1 = (y0 + CELL).min(h);
            let x0 = gx * CELL;
            let x1 = (x0 + CELL).min(w);
            for y in y0..y1 {
                for x in x0..x1 {
                    if mask[y * w + x] {
                        hits += 1;
                    }
                }
            }
            if hits >= 4 {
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

                // 2 格邻域合并，避免同一公章或同一行文字碎裂成几十个小方框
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

            if cells < 2 {
                continue;
            }
            let x0 = (min_x * CELL) as f32 / w as f32;
            let y0 = (min_y * CELL) as f32 / h as f32;
            let x1 = ((max_x + 1) * CELL).min(w) as f32 / w as f32;
            let y1 = ((max_y + 1) * CELL).min(h) as f32 / h as f32;
            raw_rects.push(NormRect::new(x0, y0, x1 - x0, y1 - y0));
            if raw_rects.len() >= 120 {
                break;
            }
        }
    }

    raw_rects
        .into_iter()
        .map(|rect| PixelDiffRegion { rect })
        .collect()
}
