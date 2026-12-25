use super::NormRect;

/// 具备归一化页面坐标的视觉行条目，供 XY-Cut 多栏阅读顺序重排复用（同时服务 PDF 与 OCR）。
pub trait PositionedItem {
    fn item_rect(&self) -> NormRect;
}

impl PositionedItem for NormRect {
    fn item_rect(&self) -> NormRect {
        *self
    }
}

/// 基于递归 XY-Cut 的现代多栏阅读顺序重排算法：
/// 1. 优先识别跨栏全宽标题/页眉/页脚（横向切分 Y-Cut），保留通栏结构；
/// 2. 在正文区域检测显著纵向分栏留白沟（X-Cut），将双栏/三栏论文或合同按栏从左到右、栏内从上到下排序；
/// 3. 对常规单栏或窄表格行退化为稳健的行聚类（同行从左到右、行间从上到下）。
pub fn reorder_reading_order_xy_cut<T: PositionedItem>(items: Vec<T>) -> Vec<T> {
    if items.len() <= 2 {
        return sort_single_column(items);
    }

    let indices: Vec<usize> = (0..items.len()).collect();
    let rects: Vec<NormRect> = items.iter().map(|it| it.item_rect()).collect();
    let ordered_indices = xy_cut_recursive(&indices, &rects, 0);

    let mut slots: Vec<Option<T>> = items.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(slots.len());
    for idx in ordered_indices {
        if let Some(item) = slots[idx].take() {
            out.push(item);
        }
    }
    out
}

fn xy_cut_recursive(indices: &[usize], rects: &[NormRect], depth: usize) -> Vec<usize> {
    if indices.len() <= 3 || depth >= 6 {
        return sort_indices_single_column(indices, rects);
    }

    // 计算当前区域的边界框与平均行高
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut sum_h = 0.0f32;
    for &i in indices {
        let r = rects[i];
        min_x = min_x.min(r.x);
        max_x = max_x.max(r.right());
        min_y = min_y.min(r.y);
        max_y = max_y.max(r.bottom());
        sum_h += r.h;
    }
    let avg_h = (sum_h / indices.len() as f32).max(0.008);
    let region_w = (max_x - min_x).max(0.01);
    let region_h = (max_y - min_y).max(0.01);

    // 1. 尝试寻找显著纵向分栏沟（X-Cut）：要求两侧各自拥有多行内容（至少 3 行且有一定纵向跨度），
    //    避免误把普通表格的两列或行内空格切成分栏。
    if region_w >= 0.42 && region_h >= avg_h * 3.2 {
        if let Some(split_x) = find_vertical_column_gutter(indices, rects, min_x, max_x, avg_h) {
            let mut left = Vec::new();
            let mut right = Vec::new();
            let mut spanning = Vec::new();

            for &i in indices {
                let r = rects[i];
                if r.right() <= split_x + 0.004 {
                    left.push(i);
                } else if r.x >= split_x - 0.004 {
                    right.push(i);
                } else {
                    spanning.push(i);
                }
            }

            if spanning.is_empty() && is_real_column_split(&left, &right, rects, avg_h) {
                let mut out = xy_cut_recursive(&left, rects, depth + 1);
                out.extend(xy_cut_recursive(&right, rects, depth + 1));
                return out;
            }

            // 如果存在通栏标题/页脚横跨分栏沟，按通栏元素的纵向区间切成多段（上通栏 -> 分栏正文 -> 下通栏）
            if !spanning.is_empty() && left.len() >= 3 && right.len() >= 3 {
                let mut span_intervals: Vec<(f32, f32)> = spanning
                    .iter()
                    .map(|&i| (rects[i].y, rects[i].bottom()))
                    .collect();
                span_intervals.sort_by(|a, b| a.0.total_cmp(&b.0));

                // 合并纵向重叠的通栏带
                let mut bands: Vec<(f32, f32)> = Vec::new();
                for (y0, y1) in span_intervals {
                    if let Some(last) = bands.last_mut() {
                        if y0 <= last.1 + avg_h * 0.4 {
                            last.1 = last.1.max(y1);
                            continue;
                        }
                    }
                    bands.push((y0, y1));
                }

                // 将所有元素分配到 bands 之间或内部，形成严格从上到下的水平切片
                let mut segments: Vec<Vec<usize>> = vec![Vec::new(); bands.len() * 2 + 1];
                for &i in indices {
                    let cy = rects[i].center_y();
                    let mut placed = false;
                    for (bi, &(by0, by1)) in bands.iter().enumerate() {
                        if cy < by0 {
                            segments[bi * 2].push(i);
                            placed = true;
                            break;
                        } else if cy <= by1 {
                            segments[bi * 2 + 1].push(i);
                            placed = true;
                            break;
                        }
                    }
                    if !placed {
                        segments[bands.len() * 2].push(i);
                    }
                }

                let non_empty_count = segments.iter().filter(|s| !s.is_empty()).count();
                if non_empty_count >= 2 {
                    let mut out = Vec::with_capacity(indices.len());
                    for seg in segments {
                        if !seg.is_empty() {
                            out.extend(xy_cut_recursive(&seg, rects, depth + 1));
                        }
                    }
                    return out;
                }
            }
        }
    }

    // 2. 尝试寻找显著水平大留白（Y-Cut，如通栏摘要与下方双栏正文之间的空隙）
    if let Some(split_y) = find_horizontal_gap(indices, rects, avg_h * 1.6) {
        let mut top = Vec::new();
        let mut bottom = Vec::new();
        for &i in indices {
            if rects[i].center_y() <= split_y {
                top.push(i);
            } else {
                bottom.push(i);
            }
        }
        if !top.is_empty() && !bottom.is_empty() {
            let mut out = xy_cut_recursive(&top, rects, depth + 1);
            out.extend(xy_cut_recursive(&bottom, rects, depth + 1));
            return out;
        }
    }

    sort_indices_single_column(indices, rects)
}

/// 在水平投影中寻找位于区域中间 25%~75% 范围内、宽度至少达到阈值且垂直贯穿的空白分栏沟。
fn find_vertical_column_gutter(
    indices: &[usize],
    rects: &[NormRect],
    min_x: f32,
    max_x: f32,
    avg_h: f32,
) -> Option<f32> {
    const BINS: usize = 200;
    let region_w = (max_x - min_x).max(0.01);
    let mut coverage = [0u32; BINS];

    for &i in indices {
        let r = rects[i];
        // 忽略极宽（> 72% 区域宽度）的通栏元素，允许后面用通栏切片策略拆开
        if r.w > region_w * 0.72 {
            continue;
        }
        let b0 = (((r.x - min_x) / region_w) * BINS as f32).floor().clamp(0.0, (BINS - 1) as f32) as usize;
        let b1 = (((r.right() - min_x) / region_w) * BINS as f32).ceil().clamp(0.0, BINS as f32) as usize;
        for c in &mut coverage[b0..b1.min(BINS)] {
            *c += 1;
        }
    }

    // 仅在 25% ~ 75% 的合理分栏位置搜索零覆盖连续沟
    let lo_bin = BINS / 4;
    let hi_bin = (BINS * 3) / 4;
    let min_gutter_width = (avg_h * 0.9).clamp(0.018, 0.05);
    let min_gutter_bins = ((min_gutter_width / region_w) * BINS as f32).ceil() as usize;

    let mut best_center: Option<(usize, usize)> = None; // (run_len, center_bin)
    let mut run_start: Option<usize> = None;

    for b in lo_bin..=hi_bin {
        let empty = b < hi_bin && coverage[b] == 0;
        if empty {
            if run_start.is_none() {
                run_start = Some(b);
            }
        } else if let Some(start) = run_start.take() {
            let len = b - start;
            if len >= min_gutter_bins.max(2) {
                let center = start + len / 2;
                if best_center.is_none_or(|(best_len, _)| len > best_len) {
                    best_center = Some((len, center));
                }
            }
        }
    }

    best_center.map(|(_, center)| min_x + (center as f32 + 0.5) / BINS as f32 * region_w)
}

/// 检验左右两侧是否真的是独立文本栏（而非普通表格或短键值对左右排布）。
fn is_real_column_split(left: &[usize], right: &[usize], rects: &[NormRect], avg_h: f32) -> bool {
    if left.len() < 3 || right.len() < 3 {
        return false;
    }

    let y_span = |group: &[usize]| -> (f32, f32, usize) {
        let mut ys: Vec<f32> = group.iter().map(|&i| rects[i].center_y()).collect();
        ys.sort_by(|a, b| a.total_cmp(b));
        let mut distinct_rows = 0usize;
        let mut last_y = f32::NEG_INFINITY;
        for y in &ys {
            if (*y - last_y).abs() > avg_h * 0.65 {
                distinct_rows += 1;
                last_y = *y;
            }
        }
        (*ys.first().unwrap_or(&0.0), *ys.last().unwrap_or(&0.0), distinct_rows)
    };

    let (ly0, ly1, l_rows) = y_span(left);
    let (ry0, ry1, r_rows) = y_span(right);
    if l_rows < 3 || r_rows < 3 {
        return false;
    }

    // 两侧必须在纵向上有明显并行重叠（真正的左右双栏），且两侧元素平均宽度不是极短单元格
    let overlap = ly1.min(ry1) - ly0.max(ry0);
    if overlap < avg_h * 2.2 {
        return false;
    }

    // 区分“双栏文章”与“双列表格（左列短键、右列值）”：
    // 若左侧和右侧每一行几乎完全一一对齐且左侧都是极窄短词，保留按行从左到右阅读（表格习惯）更自然。
    let l_avg_w = left.iter().map(|&i| rects[i].w).sum::<f32>() / left.len() as f32;
    let r_avg_w = right.iter().map(|&i| rects[i].w).sum::<f32>() / right.len() as f32;
    l_avg_w >= 0.14 && r_avg_w >= 0.14
}

fn find_horizontal_gap(indices: &[usize], rects: &[NormRect], min_gap: f32) -> Option<f32> {
    let mut sorted: Vec<usize> = indices.to_vec();
    sorted.sort_by(|&a, &b| rects[a].y.total_cmp(&rects[b].y));

    let mut running_bottom = rects[sorted[0]].bottom();
    let mut best_gap = min_gap;
    let mut split_y = None;

    for &i in &sorted[1..] {
        let r = rects[i];
        let gap = r.y - running_bottom;
        if gap > best_gap {
            best_gap = gap;
            split_y = Some(running_bottom + gap * 0.5);
        }
        running_bottom = running_bottom.max(r.bottom());
    }

    split_y
}

fn sort_indices_single_column(indices: &[usize], rects: &[NormRect]) -> Vec<usize> {
    let mut sorted = indices.to_vec();
    sorted.sort_by(|&a, &b| rects[a].y.total_cmp(&rects[b].y));

    let mut rows: Vec<Vec<usize>> = Vec::new();
    for idx in sorted {
        let rect = rects[idx];
        let placed = rows.iter_mut().find(|row| {
            let ref_r = rects[row[0]];
            let min_h = ref_r.h.min(rect.h).max(0.004);
            let overlap = ref_r.bottom().min(rect.bottom()) - ref_r.y.max(rect.y);
            overlap >= min_h * 0.38 || (ref_r.center_y() - rect.center_y()).abs() <= min_h * 0.48
        });
        if let Some(row) = placed {
            row.push(idx);
        } else {
            rows.push(vec![idx]);
        }
    }

    rows.sort_by(|a, b| {
        let ay = a
            .iter()
            .map(|&i| rects[i].y)
            .fold(f32::INFINITY, f32::min);
        let by = b
            .iter()
            .map(|&i| rects[i].y)
            .fold(f32::INFINITY, f32::min);
        ay.total_cmp(&by)
    });

    let mut ordered = Vec::with_capacity(indices.len());
    for mut row in rows {
        row.sort_by(|&a, &b| rects[a].x.total_cmp(&rects[b].x));
        ordered.extend(row);
    }
    ordered
}

fn sort_single_column<T: PositionedItem>(items: Vec<T>) -> Vec<T> {
    let rects: Vec<NormRect> = items.iter().map(|it| it.item_rect()).collect();
    let indices: Vec<usize> = (0..items.len()).collect();
    let ordered = sort_indices_single_column(&indices, &rects);
    let mut slots: Vec<Option<T>> = items.into_iter().map(Some).collect();
    ordered
        .into_iter()
        .filter_map(|i| slots[i].take())
        .collect()
}
