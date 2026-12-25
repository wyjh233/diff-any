use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use similar::DiffOp;

use crate::doc::{
    DocAnchor, DocToken, GraphicObjectKind, LoadedDocument, NormRect, PageGraphicObject,
    TextStyleMeta, TokenKind, VisualPage,
};

use super::{ChangeKind, DiffChange, DiffOptions, HighlightBox};

/// 1 PostScript pt 对应的毫米数（ISO 32000: 1 inch = 72 pt = 25.4 mm）。
pub const PT_TO_MM: f32 = 25.4 / 72.0;

/// 高精度排版/图形微移的细分类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayoutShiftTarget {
    /// 文字位置发生微小偏移
    TextPosition,
    /// 文字字体/字号/粗斜体/颜色变化
    TextStyle,
    /// 嵌入图片/印章发生位移（同一张图）
    ImageMoved,
    /// 嵌入图片/印章发生缩放变形（同一张图）
    ImageResized,
    /// 原位置图片内容被替换
    ImageReplaced,
    /// 新增图片/印章
    ImageAdded,
    /// 删除图片/印章
    ImageDeleted,
    /// 矢量图形/线条/Logo 发生位移或旋转
    VectorMoved,
    /// 矢量图形形状/颜色变化或增删
    VectorChanged,
    /// 多元素同向量整体联动平移（防误报刷屏折叠块）
    GroupFlowShift,
}

impl LayoutShiftTarget {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::TextPosition => "文字微移",
            Self::TextStyle => "文字样式",
            Self::ImageMoved => "图片微移",
            Self::ImageResized => "图片缩放",
            Self::ImageReplaced => "图片替换",
            Self::ImageAdded => "新增图片",
            Self::ImageDeleted => "删除图片",
            Self::VectorMoved => "矢量微移",
            Self::VectorChanged => "矢量变更",
            Self::GroupFlowShift => "联动平移",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::TextPosition => "Text Shift",
            Self::TextStyle => "Text Style",
            Self::ImageMoved => "Image Shift",
            Self::ImageResized => "Image Resize",
            Self::ImageReplaced => "Image Replaced",
            Self::ImageAdded => "Image Added",
            Self::ImageDeleted => "Image Deleted",
            Self::VectorMoved => "Vector Shift",
            Self::VectorChanged => "Vector Changed",
            Self::GroupFlowShift => "Flow Shift",
        }
    }
}

/// 高精度排版/图形微移的结构化度量信息（用于画布幽灵框、偏移标注与报告导出）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutShiftDetail {
    pub target: LayoutShiftTarget,
    /// 水平位移（pt，右为正）
    pub dx_pt: f32,
    /// 垂直位移（pt，下为正）
    pub dy_pt: f32,
    /// 宽度变化（pt）
    pub dw_pt: f32,
    /// 高度变化（pt）
    pub dh_pt: f32,
    /// 旋转角变化（度）
    pub d_angle_deg: f32,
    /// 联动折叠项包含的元素数量（普通项为 1）
    pub grouped_count: usize,
    /// 左侧原位矩形（用于在右侧画布绘制“原位虚线幽灵框”）
    pub ghost_left_rect: Option<NormRect>,
    /// 右侧目标矩形（用于在左侧画布绘制“目标虚线幽灵框”）
    pub ghost_right_rect: Option<NormRect>,
    /// 样式变更摘要（如 `字号 12.0pt→10.5pt`）
    pub style_summary: Option<String>,
}

impl LayoutShiftDetail {
    /// 格式化紧凑偏移徽标（例如 `Δx +1.5pt, Δy -0.4pt`）。
    pub fn compact_delta_badge(&self) -> String {
        let mut parts = Vec::new();
        if self.dx_pt.abs() >= 0.05 || self.dy_pt.abs() >= 0.05 {
            parts.push(format!("Δx {:+.1}pt, Δy {:+.1}pt", self.dx_pt, self.dy_pt));
        }
        if self.dw_pt.abs() >= 0.1 || self.dh_pt.abs() >= 0.1 {
            parts.push(format!("Δw {:+.1}, Δh {:+.1}pt", self.dw_pt, self.dh_pt));
        }
        if self.d_angle_deg.abs() >= 0.5 {
            parts.push(format!("Δθ {:+.1}°", self.d_angle_deg));
        }
        if parts.is_empty() {
            if let Some(style) = &self.style_summary {
                return style.clone();
            }
            return self.target.label_zh().to_string();
        }
        parts.join(" · ")
    }

    /// 格式化含 pt 与 mm 双单位的详细度量字符串。
    pub fn detailed_metrics_string(&self) -> String {
        let mut parts = Vec::new();
        if self.dx_pt.abs() >= 0.05 || self.dy_pt.abs() >= 0.05 {
            let dx_mm = self.dx_pt * PT_TO_MM;
            let dy_mm = self.dy_pt * PT_TO_MM;
            parts.push(format!(
                "Δx {:+.2}pt ({:+.2}mm), Δy {:+.2}pt ({:+.2}mm)",
                self.dx_pt, dx_mm, self.dy_pt, dy_mm
            ));
        }
        if self.dw_pt.abs() >= 0.1 || self.dh_pt.abs() >= 0.1 {
            let dw_mm = self.dw_pt * PT_TO_MM;
            let dh_mm = self.dh_pt * PT_TO_MM;
            parts.push(format!(
                "尺寸 Δw {:+.2}pt ({:+.2}mm), Δh {:+.2}pt ({:+.2}mm)",
                self.dw_pt, dw_mm, self.dh_pt, dh_mm
            ));
        }
        if self.d_angle_deg.abs() >= 0.5 {
            parts.push(format!("旋转 {:+.1}°", self.d_angle_deg));
        }
        if let Some(style) = &self.style_summary {
            parts.push(style.clone());
        }
        parts.join(" | ")
    }
}

/// 内部候选项，用于在统一编号和联动聚类之前汇总各通道检测结果。
#[derive(Debug, Clone)]
struct LayoutCandidate {
    target: LayoutShiftTarget,
    left_page: Option<usize>,
    right_page: Option<usize>,
    left_rect: Option<NormRect>,
    right_rect: Option<NormRect>,
    dx_pt: f32,
    dy_pt: f32,
    dw_pt: f32,
    dh_pt: f32,
    d_angle_deg: f32,
    grouped_count: usize,
    old_label: String,
    new_label: String,
    style_summary: Option<String>,
}

/// 对双侧视觉 PDF 文档执行高精度排版微移、样式微变与图片/矢量对象差分，
/// 并将检出项直接追加到主 `changes` 与两侧 `page_highlights` 中。
#[allow(clippy::too_many_arguments)]
pub fn append_pdf_layout_precision_diffs(
    left: &LoadedDocument,
    right: &LoadedDocument,
    left_tokens: &[&DocToken],
    right_tokens: &[&DocToken],
    raw_ops: &[DiffOp],
    options: &DiffOptions,
    changes: &mut Vec<DiffChange>,
    left_page_highlights: &mut [Vec<HighlightBox>],
    right_page_highlights: &mut [Vec<HighlightBox>],
) -> usize {
    if !options.precision_pdf_layout {
        return 0;
    }
    let (Some(left_pages), Some(right_pages)) = (left.visual_pages(), right.visual_pages()) else {
        return 0;
    };
    if left_pages.is_empty() || right_pages.is_empty() {
        return 0;
    }

    let tol_pt = options.layout_tolerance_pt.clamp(0.1, 20.0);
    let page_pairs = build_page_pairs(
        left_pages.len(),
        right_pages.len(),
        options.left_page_range,
        options.right_page_range,
    );
    let pair_map: HashMap<usize, usize> = page_pairs.iter().copied().collect();

    let mut candidates: Vec<LayoutCandidate> = Vec::new();

    // 1. 已匹配文字的精确位置微移与字体/字号/颜色样式微变检测
    collect_matched_text_shifts(
        left_pages,
        right_pages,
        left_tokens,
        right_tokens,
        raw_ops,
        &pair_map,
        tol_pt,
        options.detect_style_changes,
        &mut candidates,
    );

    // 2. 页面内图片与矢量图形对象的微移、缩放、旋转、替换与增删检测
    for &(lp_idx, rp_idx) in &page_pairs {
        let lp = &left_pages[lp_idx];
        let rp = &right_pages[rp_idx];
        collect_page_graphic_diffs(
            lp_idx,
            rp_idx,
            lp,
            rp,
            options,
            tol_pt,
            left_page_highlights.get(lp_idx).map(|v| v.as_slice()).unwrap_or(&[]),
            right_page_highlights.get(rp_idx).map(|v| v.as_slice()).unwrap_or(&[]),
            &mut candidates,
        );
    }

    if candidates.is_empty() {
        return 0;
    }

    // 3. 联动顺移智能聚类（同页 >= 5 个纯位置微移共享同一平移向量时折叠为 1 条联动平移）
    let final_candidates = coalesce_flow_shifts(candidates);

    // 按页面与从上到下阅读顺序排序，确保 F7 跳转体验流畅自然
    let mut sorted = final_candidates;
    sorted.sort_by(|a, b| {
        let pa = a.right_page.or(a.left_page).unwrap_or(usize::MAX);
        let pb = b.right_page.or(b.left_page).unwrap_or(usize::MAX);
        let ya = a.right_rect.or(a.left_rect).map(|r| r.y).unwrap_or(0.0);
        let yb = b.right_rect.or(b.left_rect).map(|r| r.y).unwrap_or(0.0);
        pa.cmp(&pb).then_with(|| ya.total_cmp(&yb))
    });

    let added = sorted.len();
    for cand in sorted {
        let change_id = changes.len();
        let detail = LayoutShiftDetail {
            target: cand.target,
            dx_pt: cand.dx_pt,
            dy_pt: cand.dy_pt,
            dw_pt: cand.dw_pt,
            dh_pt: cand.dh_pt,
            d_angle_deg: cand.d_angle_deg,
            grouped_count: cand.grouped_count,
            ghost_left_rect: cand.left_rect,
            ghost_right_rect: cand.right_rect,
            style_summary: cand.style_summary.clone(),
        };

        if let (Some(lp), Some(lrect)) = (cand.left_page, cand.left_rect) {
            if let Some(list) = left_page_highlights.get_mut(lp) {
                list.push(HighlightBox {
                    change_id,
                    kind: ChangeKind::LayoutShift,
                    rect: lrect,
                });
            }
        }
        if let (Some(rp), Some(rrect)) = (cand.right_page, cand.right_rect) {
            if let Some(list) = right_page_highlights.get_mut(rp) {
                list.push(HighlightBox {
                    change_id,
                    kind: ChangeKind::LayoutShift,
                    rect: rrect,
                });
            }
        }

        let location_label = match (cand.left_page, cand.right_page) {
            (Some(lp), Some(rp)) if lp == rp => {
                format!("第 {} 页 · {}", lp + 1, cand.target.label_zh())
            }
            (Some(lp), Some(rp)) => {
                format!("第 {} → {} 页 · {}", lp + 1, rp + 1, cand.target.label_zh())
            }
            (Some(lp), None) => format!("左第 {} 页 · {}", lp + 1, cand.target.label_zh()),
            (None, Some(rp)) => format!("右第 {} 页 · {}", rp + 1, cand.target.label_zh()),
            (None, None) => cand.target.label_zh().to_string(),
        };

        let left_anchor = cand
            .left_page
            .zip(cand.left_rect)
            .map(|(page_index, rect)| DocAnchor::PageRect { page_index, rect });
        let right_anchor = cand
            .right_page
            .zip(cand.right_rect)
            .map(|(page_index, rect)| DocAnchor::PageRect { page_index, rect });

        let metrics = detail.detailed_metrics_string();
        changes.push(DiffChange {
            id: change_id,
            kind: ChangeKind::LayoutShift,
            old_text: cand.old_label,
            new_text: cand.new_label,
            context_before: String::new(),
            context_after: metrics,
            location_label,
            left_anchor,
            right_anchor,
            table_target: None,
            risks: Vec::new(),
            moved_similarity: None,
            layout_detail: Some(detail),
        });
    }

    added
}

fn build_page_pairs(
    left_len: usize,
    right_len: usize,
    left_range: Option<(usize, usize)>,
    right_range: Option<(usize, usize)>,
) -> Vec<(usize, usize)> {
    let l_indices: Vec<usize> = match left_range {
        Some((a, b)) => {
            let start = a.saturating_sub(1).min(left_len);
            let end = b.min(left_len);
            (start..end).collect()
        }
        None => (0..left_len).collect(),
    };
    let r_indices: Vec<usize> = match right_range {
        Some((a, b)) => {
            let start = a.saturating_sub(1).min(right_len);
            let end = b.min(right_len);
            (start..end).collect()
        }
        None => (0..right_len).collect(),
    };
    l_indices.into_iter().zip(r_indices).collect()
}

/// 检测 `DiffOp::Equal` 对齐文本中的坐标微移与字体/字号/颜色样式微变，并按同行同位移向量聚合。
#[allow(clippy::too_many_arguments)]
fn collect_matched_text_shifts(
    left_pages: &[VisualPage],
    right_pages: &[VisualPage],
    left_tokens: &[&DocToken],
    right_tokens: &[&DocToken],
    raw_ops: &[DiffOp],
    pair_map: &HashMap<usize, usize>,
    tol_pt: f32,
    detect_style: bool,
    out: &mut Vec<LayoutCandidate>,
) {
    struct ActiveRun {
        lp: usize,
        rp: usize,
        left_rect: NormRect,
        right_rect: NormRect,
        first_dx_pt: f32,
        first_dy_pt: f32,
        dx_sum: f32,
        dy_sum: f32,
        count: usize,
        pos_shifted: bool,
        style_summary: Option<String>,
        text: String,
    }

    let flush_run = |run: Option<ActiveRun>, out: &mut Vec<LayoutCandidate>| {
        let Some(r) = run else {
            return;
        };
        // 若存在样式变化（如字号从 12pt 改为 10pt），以首个词的起点与基线位移为准，
        // 避免字号缩放引起的字高/字宽自然收缩被误判为整行位置微移。
        let (dx_pt, dy_pt, is_pos_shift) = if r.style_summary.is_some() {
            let anchor_moved = r.first_dx_pt.abs() >= tol_pt || r.first_dy_pt.abs() >= tol_pt;
            if anchor_moved {
                (r.first_dx_pt, r.first_dy_pt, true)
            } else {
                (0.0, 0.0, false)
            }
        } else {
            (
                r.dx_sum / r.count.max(1) as f32,
                r.dy_sum / r.count.max(1) as f32,
                r.pos_shifted,
            )
        };
        let target = if is_pos_shift {
            LayoutShiftTarget::TextPosition
        } else {
            LayoutShiftTarget::TextStyle
        };
        let snippet = truncate_snippet(r.text.trim(), 48);
        let metrics_short = if is_pos_shift {
            format!(
                "偏移 Δx {:+.1}pt ({:+.2}mm), Δy {:+.1}pt ({:+.2}mm)",
                dx_pt,
                dx_pt * PT_TO_MM,
                dy_pt,
                dy_pt * PT_TO_MM
            )
        } else {
            r.style_summary
                .clone()
                .unwrap_or_else(|| "排版样式变化".to_string())
        };
        let new_label = if let (true, Some(style)) = (is_pos_shift, &r.style_summary) {
            format!("{metrics_short} · {style}")
        } else {
            metrics_short
        };
        out.push(LayoutCandidate {
            target,
            left_page: Some(r.lp),
            right_page: Some(r.rp),
            left_rect: Some(r.left_rect),
            right_rect: Some(r.right_rect),
            dx_pt,
            dy_pt,
            dw_pt: 0.0,
            dh_pt: 0.0,
            d_angle_deg: 0.0,
            grouped_count: 1,
            old_label: format!("「{snippet}」"),
            new_label,
            style_summary: r.style_summary,
        });
    };

    // 收集各页发生文本增/删/改的词元位置，用于过滤“同行前部改字长度变化”导致的后半行自然水平重排误报。
    let mut mutated_rects_by_rp: HashMap<usize, Vec<NormRect>> = HashMap::new();
    for op in raw_ops {
        match *op {
            DiffOp::Equal { .. } => {}
            DiffOp::Insert {
                new_index, new_len, ..
            } => {
                for tok in &right_tokens[new_index..(new_index + new_len)] {
                    if tok.kind != TokenKind::Whitespace {
                        if let DocAnchor::PageRect { page_index, rect } = tok.anchor {
                            mutated_rects_by_rp.entry(page_index).or_default().push(rect);
                        }
                    }
                }
            }
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                for tok in &left_tokens[old_index..(old_index + old_len)] {
                    if tok.kind != TokenKind::Whitespace {
                        if let DocAnchor::PageRect { page_index, rect } = tok.anchor {
                            if let Some(&rp) = pair_map.get(&page_index) {
                                mutated_rects_by_rp.entry(rp).or_default().push(rect);
                            }
                        }
                    }
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                for tok in &right_tokens[new_index..(new_index + new_len)] {
                    if tok.kind != TokenKind::Whitespace {
                        if let DocAnchor::PageRect { page_index, rect } = tok.anchor {
                            mutated_rects_by_rp.entry(page_index).or_default().push(rect);
                        }
                    }
                }
                for tok in &left_tokens[old_index..(old_index + old_len)] {
                    if tok.kind != TokenKind::Whitespace {
                        if let DocAnchor::PageRect { page_index, rect } = tok.anchor {
                            if let Some(&rp) = pair_map.get(&page_index) {
                                mutated_rects_by_rp.entry(rp).or_default().push(rect);
                            }
                        }
                    }
                }
            }
        }
    }

    for op in raw_ops {
        let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = *op
        else {
            continue;
        };

        let mut active: Option<ActiveRun> = None;

        for offset in 0..len {
            let lt = left_tokens[old_index + offset];
            let rt = right_tokens[new_index + offset];
            if lt.kind == TokenKind::Whitespace || rt.kind == TokenKind::Whitespace {
                continue;
            }
            let (
                DocAnchor::PageRect {
                    page_index: lp,
                    rect: lr,
                },
                DocAnchor::PageRect {
                    page_index: rp,
                    rect: rr,
                },
            ) = (lt.anchor, rt.anchor)
            else {
                flush_run(active.take(), out);
                continue;
            };

            if pair_map.get(&lp) != Some(&rp) {
                flush_run(active.take(), out);
                continue;
            }

            let lpage = &left_pages[lp];
            let rpage = &right_pages[rp];
            let style_summary = if detect_style {
                diff_text_style(lt.style.as_deref(), rt.style.as_deref())
            } else {
                None
            };

            let raw_dx_pt = rr.x * rpage.width_pt - lr.x * lpage.width_pt;
            let dy_top_pt = rr.y * rpage.height_pt - lr.y * lpage.height_pt;
            let dy_bottom_pt = rr.bottom() * rpage.height_pt - lr.bottom() * lpage.height_pt;
            let dh_pt = (rr.h * rpage.height_pt - lr.h * lpage.height_pt).abs();
            // 当文字字号/高度变化时，使用基线底边位移避免顶边因字高缩放产生假位移
            let dy_pt = if style_summary.is_some() && dh_pt >= 0.3 {
                dy_bottom_pt
            } else {
                dy_top_pt
            };

            // 若同一视觉行在当前词元左侧发生了文本增删改，则后继词元的纯水平移动属于正常行内重排，
            // 不应误报为排版微移（若存在垂直偏移或样式变更仍照常检出）。
            let preceded_by_inline_edit = mutated_rects_by_rp.get(&rp).is_some_and(|rects| {
                rects.iter().any(|m| {
                    let max_h = m.h.max(rr.h).max(0.006);
                    let same_row = (m.center_y() - rr.center_y()).abs() <= max_h * 0.65;
                    same_row && m.x < rr.x + 0.001
                })
            });
            let dx_pt = if preceded_by_inline_edit && dy_pt.abs() < tol_pt {
                0.0
            } else {
                raw_dx_pt
            };
            let pos_shifted = dx_pt.abs() >= tol_pt || dy_pt.abs() >= tol_pt;

            if !pos_shifted && style_summary.is_none() {
                flush_run(active.take(), out);
                continue;
            }

            let can_merge = if let Some(ref cur) = active {
                let same_line = cur.lp == lp
                    && cur.rp == rp
                    && cur.left_rect.can_merge_on_same_line(&lr)
                    && cur.right_rect.can_merge_on_same_line(&rr);
                if !same_line || cur.style_summary != style_summary {
                    false
                } else if style_summary.is_some() {
                    // 同行同样式变更（如整行改字号/字体导致后继词自然收缩）合并为一条样式变更
                    true
                } else {
                    let cur_dx = cur.dx_sum / cur.count.max(1) as f32;
                    let cur_dy = cur.dy_sum / cur.count.max(1) as f32;
                    cur.pos_shifted == pos_shifted
                        && (cur_dx - dx_pt).abs() <= 0.65
                        && (cur_dy - dy_pt).abs() <= 0.65
                }
            } else {
                false
            };

            if can_merge {
                if let Some(ref mut cur) = active {
                    cur.left_rect = cur.left_rect.union(&lr);
                    cur.right_rect = cur.right_rect.union(&rr);
                    cur.dx_sum += dx_pt;
                    cur.dy_sum += dy_pt;
                    cur.count += 1;
                    append_token_text(&mut cur.text, &lt.text);
                }
            } else {
                flush_run(active.take(), out);
                active = Some(ActiveRun {
                    lp,
                    rp,
                    left_rect: lr,
                    right_rect: rr,
                    first_dx_pt: dx_pt,
                    first_dy_pt: dy_pt,
                    dx_sum: dx_pt,
                    dy_sum: dy_pt,
                    count: 1,
                    pos_shifted,
                    style_summary,
                    text: lt.text.clone(),
                });
            }
        }

        flush_run(active.take(), out);
    }
}

fn append_token_text(buf: &mut String, token: &str) {
    if !buf.is_empty()
        && buf.chars().last().is_some_and(|c| c.is_ascii_alphanumeric())
        && token.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
    {
        buf.push(' ');
    }
    buf.push_str(token);
}

fn truncate_snippet(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in s.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn diff_text_style(
    left: Option<&TextStyleMeta>,
    right: Option<&TextStyleMeta>,
) -> Option<String> {
    let (Some(l), Some(r)) = (left, right) else {
        return None;
    };
    let mut notes = Vec::new();
    if (l.font_size - r.font_size).abs() >= 0.3 {
        notes.push(format!("字号 {:.1}pt→{:.1}pt", l.font_size, r.font_size));
    }
    if !l.font_name.is_empty() && !r.font_name.is_empty() && l.font_name != r.font_name {
        notes.push(format!("字体 {}→{}", l.font_name, r.font_name));
    }
    if l.is_bold != r.is_bold {
        notes.push(if r.is_bold {
            "常规→加粗".to_string()
        } else {
            "加粗→常规".to_string()
        });
    }
    if l.is_italic != r.is_italic {
        notes.push(if r.is_italic {
            "正体→斜体".to_string()
        } else {
            "斜体→正体".to_string()
        });
    }
    let color_delta = (l.color_rgb[0] as i32 - r.color_rgb[0] as i32)
        .abs()
        .max((l.color_rgb[1] as i32 - r.color_rgb[1] as i32).abs())
        .max((l.color_rgb[2] as i32 - r.color_rgb[2] as i32).abs());
    if color_delta >= 20 {
        notes.push(format!(
            "颜色 #{:02X}{:02X}{:02X}→#{:02X}{:02X}{:02X}",
            l.color_rgb[0],
            l.color_rgb[1],
            l.color_rgb[2],
            r.color_rgb[0],
            r.color_rgb[1],
            r.color_rgb[2]
        ));
    }
    if notes.is_empty() {
        None
    } else {
        Some(notes.join(" · "))
    }
}

/// 比对单页内的嵌入位图图片与矢量图形对象，检测微移、缩放、旋转、替换与增删。
#[allow(clippy::too_many_arguments)]
fn collect_page_graphic_diffs(
    lp_idx: usize,
    rp_idx: usize,
    lp: &VisualPage,
    rp: &VisualPage,
    options: &DiffOptions,
    tol_pt: f32,
    left_text_highlights: &[HighlightBox],
    right_text_highlights: &[HighlightBox],
    out: &mut Vec<LayoutCandidate>,
) {
    let header_cut = options.ignore_header_pct.clamp(0.0, 0.35);
    let footer_cut = 1.0 - options.ignore_footer_pct.clamp(0.0, 0.35);

    let is_in_body = |obj: &PageGraphicObject| -> bool {
        let cy = obj.norm.center_y();
        cy >= header_cut && cy <= footer_cut
    };

    let is_full_page_scan = |page: &VisualPage, obj: &PageGraphicObject| -> bool {
        if !page.ocr_applied || obj.kind != GraphicObjectKind::Image {
            return false;
        }
        let area = obj.rect_pt.2 * obj.rect_pt.3;
        let page_area = (page.width_pt * page.height_pt).max(1.0);
        area >= page_area * 0.85
    };

    let left_imgs: Vec<&PageGraphicObject> = lp
        .objects
        .iter()
        .filter(|o| o.kind == GraphicObjectKind::Image && is_in_body(o) && !is_full_page_scan(lp, o))
        .collect();
    let right_imgs: Vec<&PageGraphicObject> = rp
        .objects
        .iter()
        .filter(|o| o.kind == GraphicObjectKind::Image && is_in_body(o) && !is_full_page_scan(rp, o))
        .collect();

    diff_object_slice(
        lp_idx,
        rp_idx,
        &left_imgs,
        &right_imgs,
        GraphicObjectKind::Image,
        tol_pt,
        left_text_highlights,
        right_text_highlights,
        out,
    );

    let left_vecs: Vec<&PageGraphicObject> = lp
        .objects
        .iter()
        .filter(|o| o.kind == GraphicObjectKind::Vector && is_in_body(o))
        .collect();
    let right_vecs: Vec<&PageGraphicObject> = rp
        .objects
        .iter()
        .filter(|o| o.kind == GraphicObjectKind::Vector && is_in_body(o))
        .collect();

    diff_object_slice(
        lp_idx,
        rp_idx,
        &left_vecs,
        &right_vecs,
        GraphicObjectKind::Vector,
        tol_pt,
        left_text_highlights,
        right_text_highlights,
        out,
    );
}

#[allow(clippy::too_many_arguments)]
fn diff_object_slice(
    lp_idx: usize,
    rp_idx: usize,
    left_objs: &[&PageGraphicObject],
    right_objs: &[&PageGraphicObject],
    kind: GraphicObjectKind,
    tol_pt: f32,
    left_text_highlights: &[HighlightBox],
    right_text_highlights: &[HighlightBox],
    out: &mut Vec<LayoutCandidate>,
) {
    let mut used_l = vec![false; left_objs.len()];
    let mut used_r = vec![false; right_objs.len()];

    // 第一阶段：相同内容/形状指纹的对象优先按最小中心距配对（即使发生微小位移或缩放）
    let mut exact_pairs: Vec<(f32, usize, usize)> = Vec::new();
    for (li, lo) in left_objs.iter().enumerate() {
        for (ri, ro) in right_objs.iter().enumerate() {
            if lo.content_hash == ro.content_hash {
                let dist = rect_center_dist_pt(lo.rect_pt, ro.rect_pt);
                exact_pairs.push((dist, li, ri));
            }
        }
    }
    exact_pairs.sort_by(|a, b| a.0.total_cmp(&b.0));

    for (_, li, ri) in exact_pairs {
        if used_l[li] || used_r[ri] {
            continue;
        }
        used_l[li] = true;
        used_r[ri] = true;

        let lo = left_objs[li];
        let ro = right_objs[ri];
        let dx_pt = ro.rect_pt.0 - lo.rect_pt.0;
        let dy_pt = ro.rect_pt.1 - lo.rect_pt.1;
        let dw_pt = ro.rect_pt.2 - lo.rect_pt.2;
        let dh_pt = ro.rect_pt.3 - lo.rect_pt.3;
        let d_angle = angle_diff_deg(lo.rotation_deg, ro.rotation_deg);

        let moved = dx_pt.abs() >= tol_pt || dy_pt.abs() >= tol_pt || d_angle.abs() >= 0.5;
        let resized = dw_pt.abs() >= tol_pt || dh_pt.abs() >= tol_pt;
        if !moved && !resized {
            continue;
        }

        let target = match kind {
            GraphicObjectKind::Image => {
                if resized && (dw_pt.abs() + dh_pt.abs()) > (dx_pt.abs() + dy_pt.abs()) {
                    LayoutShiftTarget::ImageResized
                } else {
                    LayoutShiftTarget::ImageMoved
                }
            }
            GraphicObjectKind::Vector => LayoutShiftTarget::VectorMoved,
        };

        let obj_desc = describe_object(kind, lo);
        let change_desc = format_geo_delta(dx_pt, dy_pt, dw_pt, dh_pt, d_angle);
        out.push(LayoutCandidate {
            target,
            left_page: Some(lp_idx),
            right_page: Some(rp_idx),
            left_rect: Some(lo.norm),
            right_rect: Some(ro.norm),
            dx_pt,
            dy_pt,
            dw_pt,
            dh_pt,
            d_angle_deg: d_angle,
            grouped_count: 1,
            old_label: obj_desc,
            new_label: change_desc,
            style_summary: None,
        });
    }

    // 第二阶段：指纹不同但空间位置高度重叠的对象配对（图片替换 / 矢量形态或颜色变更）
    let mut overlap_pairs: Vec<(f32, usize, usize)> = Vec::new();
    let min_iou = if kind == GraphicObjectKind::Image { 0.40 } else { 0.55 };
    for (li, lo) in left_objs.iter().enumerate() {
        if used_l[li] {
            continue;
        }
        for (ri, ro) in right_objs.iter().enumerate() {
            if used_r[ri] {
                continue;
            }
            let iou = rect_iou_pt(lo.rect_pt, ro.rect_pt);
            if iou >= min_iou {
                overlap_pairs.push((iou, li, ri));
            }
        }
    }
    overlap_pairs.sort_by(|a, b| b.0.total_cmp(&a.0));

    for (_, li, ri) in overlap_pairs {
        if used_l[li] || used_r[ri] {
            continue;
        }
        used_l[li] = true;
        used_r[ri] = true;

        let lo = left_objs[li];
        let ro = right_objs[ri];
        let dx_pt = ro.rect_pt.0 - lo.rect_pt.0;
        let dy_pt = ro.rect_pt.1 - lo.rect_pt.1;
        let dw_pt = ro.rect_pt.2 - lo.rect_pt.2;
        let dh_pt = ro.rect_pt.3 - lo.rect_pt.3;
        let d_angle = angle_diff_deg(lo.rotation_deg, ro.rotation_deg);

        let target = match kind {
            GraphicObjectKind::Image => LayoutShiftTarget::ImageReplaced,
            GraphicObjectKind::Vector => LayoutShiftTarget::VectorChanged,
        };
        let old_label = describe_object(kind, lo);
        let new_label = match kind {
            GraphicObjectKind::Image => {
                let extra = format_geo_delta(dx_pt, dy_pt, dw_pt, dh_pt, d_angle);
                if extra.is_empty() {
                    format!("图片内容已替换 ({})", describe_object(kind, ro))
                } else {
                    format!("图片内容已替换 · {extra}")
                }
            }
            GraphicObjectKind::Vector => {
                let mut parts = Vec::new();
                if lo.color_rgb != ro.color_rgb {
                    if let (Some(lc), Some(rc)) = (lo.color_rgb, ro.color_rgb) {
                        parts.push(format!(
                            "颜色 #{:02X}{:02X}{:02X}→#{:02X}{:02X}{:02X}",
                            lc[0], lc[1], lc[2], rc[0], rc[1], rc[2]
                        ));
                    }
                }
                let geo = format_geo_delta(dx_pt, dy_pt, dw_pt, dh_pt, d_angle);
                if !geo.is_empty() {
                    parts.push(geo);
                }
                if parts.is_empty() {
                    "矢量路径形状发生变更".to_string()
                } else {
                    parts.join(" · ")
                }
            }
        };

        out.push(LayoutCandidate {
            target,
            left_page: Some(lp_idx),
            right_page: Some(rp_idx),
            left_rect: Some(lo.norm),
            right_rect: Some(ro.norm),
            dx_pt,
            dy_pt,
            dw_pt,
            dh_pt,
            d_angle_deg: d_angle,
            grouped_count: 1,
            old_label,
            new_label,
            style_summary: None,
        });
    }

    // 第三阶段：单侧独有的图片或显著矢量图形（新增 / 删除）
    for (li, lo) in left_objs.iter().enumerate() {
        if used_l[li] {
            continue;
        }
        if kind == GraphicObjectKind::Vector {
            // 忽略已被文字高亮覆盖的小装饰线，仅保留显著独立矢量图形
            if (lo.rect_pt.2 < 10.0 && lo.rect_pt.3 < 10.0)
                || overlaps_any_highlight(lo.norm, left_text_highlights)
            {
                continue;
            }
        }
        let target = match kind {
            GraphicObjectKind::Image => LayoutShiftTarget::ImageDeleted,
            GraphicObjectKind::Vector => LayoutShiftTarget::VectorChanged,
        };
        out.push(LayoutCandidate {
            target,
            left_page: Some(lp_idx),
            right_page: None,
            left_rect: Some(lo.norm),
            right_rect: None,
            dx_pt: 0.0,
            dy_pt: 0.0,
            dw_pt: 0.0,
            dh_pt: 0.0,
            d_angle_deg: 0.0,
            grouped_count: 1,
            old_label: describe_object(kind, lo),
            new_label: if kind == GraphicObjectKind::Image {
                "校对版中该图片已被移除".to_string()
            } else {
                "校对版中该矢量图形已被移除".to_string()
            },
            style_summary: None,
        });
    }

    for (ri, ro) in right_objs.iter().enumerate() {
        if used_r[ri] {
            continue;
        }
        if kind == GraphicObjectKind::Vector {
            if (ro.rect_pt.2 < 10.0 && ro.rect_pt.3 < 10.0)
                || overlaps_any_highlight(ro.norm, right_text_highlights)
            {
                continue;
            }
        }
        let target = match kind {
            GraphicObjectKind::Image => LayoutShiftTarget::ImageAdded,
            GraphicObjectKind::Vector => LayoutShiftTarget::VectorChanged,
        };
        out.push(LayoutCandidate {
            target,
            left_page: None,
            right_page: Some(rp_idx),
            left_rect: None,
            right_rect: Some(ro.norm),
            dx_pt: 0.0,
            dy_pt: 0.0,
            dw_pt: 0.0,
            dh_pt: 0.0,
            d_angle_deg: 0.0,
            grouped_count: 1,
            old_label: if kind == GraphicObjectKind::Image {
                "基准版无此图片".to_string()
            } else {
                "基准版无此矢量图形".to_string()
            },
            new_label: describe_object(kind, ro),
            style_summary: None,
        });
    }
}

/// 同页联动顺移聚类：当同一页中 >= 5 个纯位置位移项共享完全相同的 `(dx, dy)` 向量时，
/// 合并为一条「联动平移」卡片，防止页首增删一行导致全页数十条微移刷屏。
fn coalesce_flow_shifts(candidates: Vec<LayoutCandidate>) -> Vec<LayoutCandidate> {
    let mut bucket_indices: HashMap<(usize, i32, i32), Vec<usize>> = HashMap::new();
    for (idx, c) in candidates.iter().enumerate() {
        let is_pure_shift = matches!(
            c.target,
            LayoutShiftTarget::TextPosition
                | LayoutShiftTarget::ImageMoved
                | LayoutShiftTarget::VectorMoved
        ) && c.style_summary.is_none()
            && c.dw_pt.abs() < 0.5
            && c.dh_pt.abs() < 0.5
            && c.d_angle_deg.abs() < 0.5;
        if !is_pure_shift {
            continue;
        }
        let Some(page) = c.right_page.or(c.left_page) else {
            continue;
        };
        let qx = (c.dx_pt * 2.0).round() as i32;
        let qy = (c.dy_pt * 2.0).round() as i32;
        bucket_indices.entry((page, qx, qy)).or_default().push(idx);
    }

    let mut consumed = vec![false; candidates.len()];
    let mut grouped_out: Vec<LayoutCandidate> = Vec::new();

    for ((_, _, _), idxs) in bucket_indices {
        if idxs.len() < 5 {
            continue;
        }
        let mut left_rect: Option<NormRect> = None;
        let mut right_rect: Option<NormRect> = None;
        let mut dx_sum = 0.0f32;
        let mut dy_sum = 0.0f32;
        let mut lp = None;
        let mut rp = None;
        for &i in &idxs {
            consumed[i] = true;
            let c = &candidates[i];
            lp = lp.or(c.left_page);
            rp = rp.or(c.right_page);
            dx_sum += c.dx_pt;
            dy_sum += c.dy_pt;
            if let Some(lr) = c.left_rect {
                left_rect = Some(left_rect.map_or(lr, |acc| acc.union(&lr)));
            }
            if let Some(rr) = c.right_rect {
                right_rect = Some(right_rect.map_or(rr, |acc| acc.union(&rr)));
            }
        }
        let count = idxs.len();
        let avg_dx = dx_sum / count as f32;
        let avg_dy = dy_sum / count as f32;
        grouped_out.push(LayoutCandidate {
            target: LayoutShiftTarget::GroupFlowShift,
            left_page: lp,
            right_page: rp,
            left_rect,
            right_rect,
            dx_pt: avg_dx,
            dy_pt: avg_dy,
            dw_pt: 0.0,
            dh_pt: 0.0,
            d_angle_deg: 0.0,
            grouped_count: count,
            old_label: format!("联动区域（含 {count} 处文字/图形）"),
            new_label: format!(
                "整体顺移 Δx {:+.1}pt ({:+.2}mm), Δy {:+.1}pt ({:+.2}mm)",
                avg_dx,
                avg_dx * PT_TO_MM,
                avg_dy,
                avg_dy * PT_TO_MM
            ),
            style_summary: None,
        });
    }

    let mut result = Vec::with_capacity(candidates.len());
    for (idx, c) in candidates.into_iter().enumerate() {
        if !consumed[idx] {
            result.push(c);
        }
    }
    result.extend(grouped_out);
    result
}

fn describe_object(kind: GraphicObjectKind, obj: &PageGraphicObject) -> String {
    let (_, _, w, h) = obj.rect_pt;
    match kind {
        GraphicObjectKind::Image => {
            if let Some((pw, ph)) = obj.pixel_size {
                format!("图片 {w:.1}×{h:.1}pt ({pw}×{ph}px)")
            } else {
                format!("图片 {w:.1}×{h:.1}pt")
            }
        }
        GraphicObjectKind::Vector => format!("矢量图形 {w:.1}×{h:.1}pt"),
    }
}

fn format_geo_delta(dx: f32, dy: f32, dw: f32, dh: f32, d_angle: f32) -> String {
    let mut parts = Vec::new();
    if dx.abs() >= 0.05 || dy.abs() >= 0.05 {
        parts.push(format!(
            "偏移 Δx {:+.1}pt ({:+.2}mm), Δy {:+.1}pt ({:+.2}mm)",
            dx,
            dx * PT_TO_MM,
            dy,
            dy * PT_TO_MM
        ));
    }
    if dw.abs() >= 0.1 || dh.abs() >= 0.1 {
        parts.push(format!("尺寸 Δw {:+.1}pt, Δh {:+.1}pt", dw, dh));
    }
    if d_angle.abs() >= 0.5 {
        parts.push(format!("旋转 {:+.1}°", d_angle));
    }
    parts.join(" · ")
}

fn rect_center_dist_pt(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> f32 {
    let ax = a.0 + a.2 * 0.5;
    let ay = a.1 + a.3 * 0.5;
    let bx = b.0 + b.2 * 0.5;
    let by = b.1 + b.3 * 0.5;
    ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt()
}

fn rect_iou_pt(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> f32 {
    let x0 = a.0.max(b.0);
    let y0 = a.1.max(b.1);
    let x1 = (a.0 + a.2).min(b.0 + b.2);
    let y1 = (a.1 + a.3).min(b.1 + b.3);
    if x1 <= x0 || y1 <= y0 {
        return 0.0;
    }
    let inter = (x1 - x0) * (y1 - y0);
    let union = a.2 * a.3 + b.2 * b.3 - inter;
    if union <= 1e-6 { 0.0 } else { inter / union }
}

fn angle_diff_deg(a: f32, b: f32) -> f32 {
    let mut d = (b - a) % 360.0;
    if d > 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    d
}

fn overlaps_any_highlight(rect: NormRect, highlights: &[HighlightBox]) -> bool {
    highlights.iter().any(|h| {
        let x0 = rect.x.max(h.rect.x);
        let y0 = rect.y.max(h.rect.y);
        let x1 = rect.right().min(h.rect.right());
        let y1 = rect.bottom().min(h.rect.bottom());
        x1 > x0 && y1 > y0
    })
}
