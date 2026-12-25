pub mod dir;
pub mod layout_diff;
pub mod table;
pub mod visual;

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use similar::{Algorithm, ChangeTag, DiffOp, TextDiff, capture_diff_slices};

use crate::doc::tokenize::is_punctuation_or_symbol;
use crate::doc::{DocAnchor, DocToken, LoadedDocument, NormRect, TokenKind};

use self::layout_diff::{LayoutShiftDetail, append_pdf_layout_precision_diffs};
use self::table::{TableDiffData, TableTarget, compute_table_diff};

fn default_layout_tolerance_pt() -> f32 {
    0.8
}

fn default_true() -> bool {
    true
}

/// 现代化文档与表格差异校对选项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffOptions {
    pub ignore_whitespace: bool,
    pub ignore_case: bool,
    pub ignore_punctuation: bool,
    /// 全角/半角统一（例如 `，` 与 `,`、`０-９` 与 `0-9` 视为等价）
    pub normalize_width: bool,
    /// 繁简体等价归一化（基于 fast2s FST 极速映射）
    pub ignore_traditional_simplified: bool,
    /// 忽略视觉页面顶部页眉区域高度比例（`0.0..=0.35`）
    pub ignore_header_pct: f32,
    /// 忽略视觉页面底部页脚区域高度比例（`0.0..=0.35`）
    pub ignore_footer_pct: f32,
    /// 自动忽略独立页码行（如 `第 3 页`、`3 / 10`、`- 12 -`、`Page 4 of 12`）
    pub ignore_page_numbers: bool,
    /// 自定义正则表达式忽略规则（匹配到的词元或整行不参与差异判定）
    pub ignore_regex_pattern: String,
    /// 自动识别整段/长句移动（标注为蓝色「移动」而非删+增）
    pub detect_moved_blocks: bool,
    /// 左侧视觉文档局部页码范围（1 基闭区间，例如 `Some((2, 8))`）
    pub left_page_range: Option<(usize, usize)>,
    /// 右侧视觉文档局部页码范围（1 基闭区间）
    pub right_page_range: Option<(usize, usize)>,
    /// 电子表格模式：开启时优先对比单元格原始公式（如 `=SUM(B2:B10)`），关闭时对比计算值
    pub table_compare_formulas: bool,
    /// 电子表格模式：指定 0 基主键列号（如第 A 列 `Some(0)`）按主键精准匹配行
    pub table_key_column: Option<usize>,
    /// 开启 PDF 高精度排版与图形微移校对（检测文字/图片/矢量微小位移、缩放与样式微变）
    #[serde(default)]
    pub precision_pdf_layout: bool,
    /// 高精度微移容差阈值（单位 pt，1 pt ≈ 0.3528 mm，默认 0.8 pt）
    #[serde(default = "default_layout_tolerance_pt")]
    pub layout_tolerance_pt: f32,
    /// 高精度模式下同时检出字体、字号、加粗/斜体与文字颜色微变
    #[serde(default = "default_true")]
    pub detect_style_changes: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            ignore_whitespace: true,
            ignore_case: false,
            ignore_punctuation: false,
            normalize_width: true,
            ignore_traditional_simplified: false,
            ignore_header_pct: 0.0,
            ignore_footer_pct: 0.0,
            ignore_page_numbers: false,
            ignore_regex_pattern: String::new(),
            detect_moved_blocks: true,
            left_page_range: None,
            right_page_range: None,
            table_compare_formulas: false,
            table_key_column: None,
            precision_pdf_layout: false,
            layout_tolerance_pt: default_layout_tolerance_pt(),
            detect_style_changes: true,
        }
    }
}

/// 差异类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangeKind {
    Replace,
    Insert,
    Delete,
    Moved,
    LayoutShift,
}

impl ChangeKind {
    pub fn label(self) -> &'static str {
        match self {
            ChangeKind::Replace => "修改",
            ChangeKind::Insert => "新增",
            ChangeKind::Delete => "删除",
            ChangeKind::Moved => "移动",
            ChangeKind::LayoutShift => "微移",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            ChangeKind::Replace => "Modified",
            ChangeKind::Insert => "Inserted",
            ChangeKind::Delete => "Deleted",
            ChangeKind::Moved => "Moved",
            ChangeKind::LayoutShift => "Layout",
        }
    }
}

/// 高敏感风险变更标签（法务/金融/标书重点关注）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RiskTag {
    Amount,
    Number,
    Date,
    Negation,
}

impl RiskTag {
    pub fn label(self) -> &'static str {
        match self {
            RiskTag::Amount => "金额",
            RiskTag::Number => "数字",
            RiskTag::Date => "日期",
            RiskTag::Negation => "否定词",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            RiskTag::Amount => "Amount",
            RiskTag::Number => "Number",
            RiskTag::Date => "Date",
            RiskTag::Negation => "Negation",
        }
    }
}

/// 渲染在单页视觉画布（PDF / 图片）上的高亮框。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HighlightBox {
    pub change_id: usize,
    pub kind: ChangeKind,
    pub rect: NormRect,
}

/// 渲染在结构化文本块（DOCX / DOC / PPT / MD / TXT）上的精确字节区间高亮。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockHighlight {
    pub change_id: usize,
    pub kind: ChangeKind,
    pub byte_start: usize,
    pub byte_end: usize,
}

/// 一处结构化的文字或表格差异项（统一驱动侧边栏、跳转与多格式报告导出）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffChange {
    pub id: usize,
    pub kind: ChangeKind,
    pub old_text: String,
    pub new_text: String,
    pub context_before: String,
    pub context_after: String,
    pub location_label: String,
    pub left_anchor: Option<DocAnchor>,
    pub right_anchor: Option<DocAnchor>,
    pub table_target: Option<TableTarget>,
    pub risks: Vec<RiskTag>,
    pub moved_similarity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_detail: Option<LayoutShiftDetail>,
}

impl DiffChange {
    pub fn is_high_risk(&self) -> bool {
        !self.risks.is_empty()
    }
}

/// 逐字文本对比视图中的内联高亮片段类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentStyle {
    Normal,
    Deleted,
    Inserted,
}

#[derive(Debug, Clone)]
pub struct InlineSegment {
    pub text: String,
    pub style: SegmentStyle,
}

/// 并排逐字文本对比视图中的一行。
#[derive(Debug, Clone)]
pub struct AlignedTextRow {
    pub left_loc: Option<String>,
    pub right_loc: Option<String>,
    pub kind: Option<ChangeKind>,
    pub left_segments: Vec<InlineSegment>,
    pub right_segments: Vec<InlineSegment>,
    pub linked_change_id: Option<usize>,
}

/// 差异统计汇总。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct DiffStats {
    pub total: usize,
    pub replaced: usize,
    pub inserted: usize,
    pub deleted: usize,
    pub moved: usize,
    #[serde(default)]
    pub layout_shifted: usize,
    pub high_risk: usize,
}

/// 完整比对结果（同时支持任意跨格式流式校对与双电子表格结构校对）。
#[derive(Debug, Clone)]
pub struct DiffReport {
    pub changes: Vec<DiffChange>,
    pub stats: DiffStats,
    pub left_page_highlights: Vec<Vec<HighlightBox>>,
    pub right_page_highlights: Vec<Vec<HighlightBox>>,
    pub left_block_highlights: Vec<Vec<BlockHighlight>>,
    pub right_block_highlights: Vec<Vec<BlockHighlight>>,
    pub text_rows: Vec<AlignedTextRow>,
    pub table_diff: Option<TableDiffData>,
    pub elapsed_ms: u128,
}

#[derive(Debug, Clone)]
struct IndexedToken<'a> {
    token: &'a DocToken,
    key: String,
}

static RE_PAGE_NUM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(第\s*\d+\s*页(\s*[/／]\s*共?\s*\d+\s*页?|\s*共\s*\d+\s*页?)?|[-—–·]\s*\d+\s*[-—–·]|page\s*\d+(\s*(of|/)\s*\d+)?|\d+\s*[/／]\s*\d+)\s*$")
        .unwrap()
});

static RE_AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(¥|￥|\$|€|£|RMB|USD|CNY|HKD|元|万元|亿元|千元|美元|欧元|港币|\d[\d,]*\.\d{2}\b)")
        .unwrap()
});

static RE_DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\d{4}\s*[年/\-\.]\s*\d{1,2}(\s*[月/\-\.]\s*\d{1,2}\s*日?)?|\d+\s*(个?工作日|自然日|天内|日内|个月|年))")
        .unwrap()
});

static RE_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+(?:[.,]\d+)?%?").unwrap());

static RE_NEGATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(不得|不应|不可|不能|无需|无须|免除|免责|禁止|除外|不承担|不构成|否则|不|非|无|免|\b(?:not|no|never|without|except|shall\s+not|must\s+not|neither|nor|unless|waive)\b)")
        .unwrap()
});

/// 检测单条差异文本（结合紧邻前后文短语窗口）是否涉及高敏感法务/金融要素（金额、日期、数字、否定词）。
pub fn detect_risk_tags(
    old_text: &str,
    new_text: &str,
    context_before: &str,
    context_after: &str,
) -> Vec<RiskTag> {
    let combined = format!("{old_text} {new_text}");
    let before_tail: String = context_before
        .chars()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let after_head: String = context_after.chars().take(8).collect();
    let phrase_window = format!("{before_tail}{old_text}{after_head} {before_tail}{new_text}{after_head}");
    let has_digit_change = RE_NUMBER.is_match(&combined);

    let mut tags = Vec::new();
    if RE_AMOUNT.is_match(&combined) || (has_digit_change && RE_AMOUNT.is_match(&phrase_window)) {
        tags.push(RiskTag::Amount);
    }
    if RE_DATE.is_match(&combined) || (has_digit_change && RE_DATE.is_match(&phrase_window)) {
        tags.push(RiskTag::Date);
    }
    if has_digit_change
        && !tags.contains(&RiskTag::Amount)
        && !tags.contains(&RiskTag::Date)
    {
        tags.push(RiskTag::Number);
    }
    let old_neg = RE_NEGATION.find_iter(old_text).count();
    let new_neg = RE_NEGATION.find_iter(new_text).count();
    if old_neg != new_neg {
        tags.push(RiskTag::Negation);
    }
    tags
}

/// 将单字符执行全角转半角归一化。
pub fn to_half_width_char(ch: char) -> char {
    match ch {
        '\u{3000}' => ' ',
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
        '。' => '.',
        '【' => '[',
        '】' => ']',
        '“' | '”' => '"',
        '‘' | '’' => '\'',
        '—' | '–' => '-',
        _ => ch,
    }
}

/// 对任意文本按 `DiffOptions` 执行标准化（供流式比对、行比对与表格单元格共用）。
pub fn normalize_text(text: &str, options: &DiffOptions) -> String {
    let pre = if options.ignore_traditional_simplified {
        fast2s::convert(text)
    } else {
        text.to_string()
    };

    let mut out = String::with_capacity(pre.len());
    for raw_ch in pre.chars() {
        let ch = if options.normalize_width {
            to_half_width_char(raw_ch)
        } else {
            raw_ch
        };
        if options.ignore_whitespace && ch.is_whitespace() {
            continue;
        }
        if options.ignore_punctuation && is_punctuation_or_symbol(ch) {
            continue;
        }
        if options.ignore_case {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// 对任意两份已加载文档执行智能差异比对：
/// - 双方均为电子表格时：启用专用工作表/单元格级比对引擎（支持公式比对与主键列对齐）；
/// - 其余任意组合：启用跨页/跨格式词/字级比对、页眉页脚/页码/正则过滤、段落移动识别与高敏感风险标签检测。
pub fn compute_diff(
    left: &LoadedDocument,
    right: &LoadedDocument,
    options: &DiffOptions,
) -> DiffReport {
    let start = std::time::Instant::now();

    if left.is_spreadsheet() && right.is_spreadsheet() {
        let (table_diff, changes, stats) = compute_table_diff(left, right, options);
        let text_rows = build_aligned_text_rows(left, right, options, &changes);
        return DiffReport {
            changes,
            stats,
            left_page_highlights: Vec::new(),
            right_page_highlights: Vec::new(),
            left_block_highlights: vec![Vec::new(); left.block_count()],
            right_block_highlights: vec![Vec::new(); right.block_count()],
            text_rows,
            table_diff: Some(table_diff),
            elapsed_ms: start.elapsed().as_millis(),
        };
    }

    let custom_regex = compile_ignore_regex(&options.ignore_regex_pattern);
    let left_tokens = collect_filtered_tokens(left, options, options.left_page_range, custom_regex.as_ref());
    let right_tokens = collect_filtered_tokens(right, options, options.right_page_range, custom_regex.as_ref());

    let left_keys: Vec<&str> = left_tokens.iter().map(|t| t.key.as_str()).collect();
    let right_keys: Vec<&str> = right_tokens.iter().map(|t| t.key.as_str()).collect();

    let raw_ops = capture_diff_slices(Algorithm::Myers, &left_keys, &right_keys);
    let ops = coalesce_nearby_ops(&raw_ops, &left_tokens, &right_tokens);

    // 段落移动检测：将足够长且内容高度相似的 (Delete, Insert) 配对提升为 Moved 差异块
    struct RawChangeOp {
        kind: ChangeKind,
        old_range: std::ops::Range<usize>,
        new_range: std::ops::Range<usize>,
        moved_similarity: Option<f32>,
    }

    let mut raw_changes: Vec<RawChangeOp> = Vec::new();
    for op in ops {
        match op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete {
                old_index,
                old_len,
                new_index,
            } => raw_changes.push(RawChangeOp {
                kind: ChangeKind::Delete,
                old_range: old_index..(old_index + old_len),
                new_range: new_index..new_index,
                moved_similarity: None,
            }),
            DiffOp::Insert {
                old_index,
                new_index,
                new_len,
            } => raw_changes.push(RawChangeOp {
                kind: ChangeKind::Insert,
                old_range: old_index..old_index,
                new_range: new_index..(new_index + new_len),
                moved_similarity: None,
            }),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => raw_changes.push(RawChangeOp {
                kind: ChangeKind::Replace,
                old_range: old_index..(old_index + old_len),
                new_range: new_index..(new_index + new_len),
                moved_similarity: None,
            }),
        }
    }

    let final_ops = if options.detect_moved_blocks {
        let mut consumed = vec![false; raw_changes.len()];
        let mut del_indices = Vec::new();
        let mut ins_indices = Vec::new();
        for (idx, rc) in raw_changes.iter().enumerate() {
            match rc.kind {
                ChangeKind::Delete if rc.old_range.len() >= 8 => del_indices.push(idx),
                ChangeKind::Insert if rc.new_range.len() >= 8 => ins_indices.push(idx),
                _ => {}
            }
        }

        let mut moved_pairs: Vec<(usize, usize, f32)> = Vec::new();
        for &di in &del_indices {
            let del_keys: Vec<&str> = left_tokens[raw_changes[di].old_range.clone()]
                .iter()
                .map(|t| t.key.as_str())
                .collect();
            let mut best: Option<(usize, f32)> = None;
            for &ii in &ins_indices {
                if consumed[ii] {
                    continue;
                }
                let ins_keys: Vec<&str> = right_tokens[raw_changes[ii].new_range.clone()]
                    .iter()
                    .map(|t| t.key.as_str())
                    .collect();
                let sim = token_dice_similarity(&del_keys, &ins_keys);
                if sim >= 0.80 && best.is_none_or(|(_, bsim)| sim > bsim) {
                    best = Some((ii, sim));
                }
            }
            if let Some((ii, sim)) = best {
                consumed[di] = true;
                consumed[ii] = true;
                moved_pairs.push((di, ii, sim));
            }
        }

        let mut merged_list: Vec<RawChangeOp> = Vec::with_capacity(raw_changes.len());
        let moved_by_del: std::collections::HashMap<usize, (usize, f32)> = moved_pairs
            .into_iter()
            .map(|(di, ii, sim)| (di, (ii, sim)))
            .collect();

        for (idx, rc) in raw_changes.iter().enumerate() {
            if let Some(&(ii, sim)) = moved_by_del.get(&idx) {
                merged_list.push(RawChangeOp {
                    kind: ChangeKind::Moved,
                    old_range: rc.old_range.clone(),
                    new_range: raw_changes[ii].new_range.clone(),
                    moved_similarity: Some(sim),
                });
            } else if !consumed[idx] {
                merged_list.push(RawChangeOp {
                    kind: rc.kind,
                    old_range: rc.old_range.clone(),
                    new_range: rc.new_range.clone(),
                    moved_similarity: None,
                });
            }
        }
        merged_list
    } else {
        raw_changes
    };

    let mut changes = Vec::new();
    let mut stats = DiffStats::default();
    let mut left_page_highlights = vec![Vec::new(); left.page_count()];
    let mut right_page_highlights = vec![Vec::new(); right.page_count()];
    let mut left_block_highlights = vec![Vec::new(); left.block_count()];
    let mut right_block_highlights = vec![Vec::new(); right.block_count()];

    for op in final_ops {
        let kind = op.kind;
        let old_range = op.old_range;
        let new_range = op.new_range;

        let change_id = changes.len();
        match kind {
            ChangeKind::Replace => stats.replaced += 1,
            ChangeKind::Insert => stats.inserted += 1,
            ChangeKind::Delete => stats.deleted += 1,
            ChangeKind::Moved => stats.moved += 1,
            ChangeKind::LayoutShift => stats.layout_shifted += 1,
        }
        stats.total += 1;

        let old_slice = &left_tokens[old_range.clone()];
        let new_slice = &right_tokens[new_range.clone()];

        let old_text = join_token_texts(old_slice);
        let new_text = join_token_texts(new_slice);
        let context_before = build_context_snippet(&left_tokens, old_range.start, true, 12);
        let context_after = build_context_snippet(&left_tokens, old_range.end, false, 12);

        let risks = if kind == ChangeKind::Moved && op.moved_similarity.unwrap_or(0.0) >= 0.99 {
            Vec::new()
        } else {
            detect_risk_tags(&old_text, &new_text, &context_before, &context_after)
        };
        if !risks.is_empty() {
            stats.high_risk += 1;
        }

        let left_boxes = merge_page_boxes(old_slice);
        let right_boxes = merge_page_boxes(new_slice);
        let left_spans = merge_block_spans(old_slice);
        let right_spans = merge_block_spans(new_slice);

        for &(page_idx, rect) in &left_boxes {
            if let Some(list) = left_page_highlights.get_mut(page_idx) {
                list.push(HighlightBox {
                    change_id,
                    kind,
                    rect,
                });
            }
        }
        for &(page_idx, rect) in &right_boxes {
            if let Some(list) = right_page_highlights.get_mut(page_idx) {
                list.push(HighlightBox {
                    change_id,
                    kind,
                    rect,
                });
            }
        }
        for &(block_idx, byte_start, byte_end) in &left_spans {
            if let Some(list) = left_block_highlights.get_mut(block_idx) {
                list.push(BlockHighlight {
                    change_id,
                    kind,
                    byte_start,
                    byte_end,
                });
            }
        }
        for &(block_idx, byte_start, byte_end) in &right_spans {
            if let Some(list) = right_block_highlights.get_mut(block_idx) {
                list.push(BlockHighlight {
                    change_id,
                    kind,
                    byte_start,
                    byte_end,
                });
            }
        }

        let left_anchor = first_anchor(old_slice)
            .or_else(|| nearest_anchor(&left_tokens, old_range.start));
        let right_anchor = first_anchor(new_slice)
            .or_else(|| nearest_anchor(&right_tokens, new_range.start));

        let location_label = format_cross_location(left, right, old_slice, new_slice);

        changes.push(DiffChange {
            id: change_id,
            kind,
            old_text,
            new_text,
            context_before,
            context_after,
            location_label,
            left_anchor,
            right_anchor,
            table_target: None,
            risks,
            moved_similarity: op.moved_similarity,
            layout_detail: None,
        });
    }

    if options.precision_pdf_layout {
        let left_tok_refs: Vec<&DocToken> = left_tokens.iter().map(|t| t.token).collect();
        let right_tok_refs: Vec<&DocToken> = right_tokens.iter().map(|t| t.token).collect();
        let layout_added = append_pdf_layout_precision_diffs(
            left,
            right,
            &left_tok_refs,
            &right_tok_refs,
            &raw_ops,
            options,
            &mut changes,
            &mut left_page_highlights,
            &mut right_page_highlights,
        );
        stats.layout_shifted += layout_added;
        stats.total += layout_added;
    }

    let text_rows = build_aligned_text_rows(left, right, options, &changes);

    DiffReport {
        changes,
        stats,
        left_page_highlights,
        right_page_highlights,
        left_block_highlights,
        right_block_highlights,
        text_rows,
        table_diff: None,
        elapsed_ms: start.elapsed().as_millis(),
    }
}

fn compile_ignore_regex(pattern: &str) -> Option<Regex> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return None;
    }
    Regex::new(trimmed).ok()
}

/// 计算两个词元序列的多重集 bigram Dice 相似度（`0.0..=1.0`），用于稳健检测移动段落。
fn token_dice_similarity(a: &[&str], b: &[&str]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let ratio = a.len().min(b.len()) as f32 / a.len().max(b.len()) as f32;
    if ratio < 0.65 {
        return 0.0;
    }

    let mut counts: std::collections::HashMap<(&str, &str), i32> = std::collections::HashMap::new();
    let a_bg = a.len().saturating_sub(1);
    let b_bg = b.len().saturating_sub(1);
    if a_bg == 0 || b_bg == 0 {
        return if a == b { 1.0 } else { 0.0 };
    }
    for w in a.windows(2) {
        *counts.entry((w[0], w[1])).or_insert(0) += 1;
    }
    let mut inter = 0usize;
    for w in b.windows(2) {
        if let Some(c) = counts.get_mut(&(w[0], w[1])) {
            if *c > 0 {
                *c -= 1;
                inter += 1;
            }
        }
    }
    (2.0 * inter as f32) / (a_bg + b_bg) as f32
}

fn collect_filtered_tokens<'a>(
    doc: &'a LoadedDocument,
    options: &DiffOptions,
    page_range: Option<(usize, usize)>,
    custom_regex: Option<&Regex>,
) -> Vec<IndexedToken<'a>> {
    // 预先计算视觉文档中匹配“独立页码行”或自定义正则的忽略行位置
    let mut ignored_visual_lines: Vec<(usize, NormRect)> = Vec::new();
    let mut ignored_blocks: HashSet<usize> = HashSet::new();

    if options.ignore_page_numbers || custom_regex.is_some() {
        if doc.is_visual() {
            for line in &doc.lines {
                let is_pg = options.ignore_page_numbers && RE_PAGE_NUM.is_match(&line.text);
                let is_re = custom_regex.is_some_and(|re| re.is_match(&line.text));
                if is_pg || is_re {
                    if let Some(rect) = line.rect {
                        ignored_visual_lines.push((line.location_index, rect));
                    }
                }
            }
        } else if let Some(blocks) = doc.rich_blocks() {
            for blk in blocks {
                let is_pg = options.ignore_page_numbers && RE_PAGE_NUM.is_match(&blk.text);
                let is_re = custom_regex.is_some_and(|re| re.is_match(&blk.text));
                if is_pg || is_re {
                    ignored_blocks.insert(blk.block_index);
                }
            }
        }
    }

    let header_cut = options.ignore_header_pct.clamp(0.0, 0.35);
    let footer_cut = 1.0 - options.ignore_footer_pct.clamp(0.0, 0.35);

    let mut out = Vec::new();
    for token in &doc.tokens {
        if options.ignore_whitespace && token.kind == TokenKind::Whitespace {
            continue;
        }
        if options.ignore_punctuation && token.kind == TokenKind::Punctuation {
            continue;
        }

        match token.anchor {
            DocAnchor::PageRect { page_index, rect } => {
                if let Some((start_p, end_p)) = page_range {
                    let p1 = page_index + 1;
                    if p1 < start_p || p1 > end_p {
                        continue;
                    }
                }
                let cy = rect.center_y();
                if (header_cut > 0.001 && cy < header_cut)
                    || (footer_cut < 0.999 && cy > footer_cut)
                {
                    continue;
                }
                if !ignored_visual_lines.is_empty()
                    && ignored_visual_lines.iter().any(|&(pi, lr)| {
                        pi == page_index
                            && rect.center_y() >= lr.y - 0.004
                            && rect.center_y() <= lr.bottom() + 0.004
                            && rect.x >= lr.x - 0.01
                            && rect.right() <= lr.right() + 0.01
                    })
                {
                    continue;
                }
            }
            DocAnchor::BlockSpan { block_index, .. } => {
                if ignored_blocks.contains(&block_index) {
                    continue;
                }
            }
        }

        if let Some(re) = custom_regex {
            if re.is_match(&token.text) {
                continue;
            }
        }

        let key = normalize_text(&token.text, options);
        if key.is_empty() && options.ignore_whitespace {
            continue;
        }
        out.push(IndexedToken { token, key });
    }
    out
}

fn coalesce_nearby_ops(
    ops: &[DiffOp],
    left: &[IndexedToken<'_>],
    right: &[IndexedToken<'_>],
) -> Vec<DiffOp> {
    let mut merged: Vec<DiffOp> = Vec::with_capacity(ops.len());
    let mut i = 0;

    while i < ops.len() {
        let cur = ops[i];
        if matches!(cur, DiffOp::Equal { .. }) {
            merged.push(cur);
            i += 1;
            continue;
        }

        let (_, old_start, mut old_end, new_start, mut new_end) = op_bounds(cur);
        i += 1;

        while i + 1 < ops.len() {
            let mid = ops[i];
            let next = ops[i + 1];
            let DiffOp::Equal {
                old_index: eq_old,
                new_index: eq_new,
                len: eq_len,
            } = mid
            else {
                break;
            };
            if matches!(next, DiffOp::Equal { .. }) {
                break;
            }

            if can_bridge_equal(left, right, eq_old, eq_new, eq_len, old_end, new_end) {
                let (_, _, next_old_end, _, next_new_end) = op_bounds(next);
                old_end = next_old_end;
                new_end = next_new_end;
                i += 2;
            } else {
                break;
            }
        }

        let old_len = old_end - old_start;
        let new_len = new_end - new_start;
        let combined = match (old_len, new_len) {
            (0, n) => DiffOp::Insert {
                old_index: old_start,
                new_index: new_start,
                new_len: n,
            },
            (o, 0) => DiffOp::Delete {
                old_index: old_start,
                old_len: o,
                new_index: new_start,
            },
            (o, n) => DiffOp::Replace {
                old_index: old_start,
                old_len: o,
                new_index: new_start,
                new_len: n,
            },
        };
        merged.push(combined);
    }

    merged
}

fn tokens_immediately_adjacent(a: &DocToken, b: &DocToken) -> bool {
    match (a.anchor, b.anchor) {
        (
            DocAnchor::PageRect {
                page_index: pa,
                rect: ra,
            },
            DocAnchor::PageRect {
                page_index: pb,
                rect: rb,
            },
        ) => pa == pb && ra.can_merge_on_same_line(&rb),
        (
            DocAnchor::BlockSpan {
                block_index: ba,
                byte_end: ea,
                ..
            },
            DocAnchor::BlockSpan {
                block_index: bb,
                byte_start: sb,
                ..
            },
        ) => ba == bb && sb.saturating_sub(ea) <= 2,
        _ => false,
    }
}

fn can_bridge_equal(
    left: &[IndexedToken<'_>],
    right: &[IndexedToken<'_>],
    eq_old: usize,
    eq_new: usize,
    eq_len: usize,
    prev_old_end: usize,
    prev_new_end: usize,
) -> bool {
    if eq_len == 0 || eq_len > 1 {
        return false;
    }
    let eq_l = left[eq_old].token;
    let eq_r = right[eq_new].token;

    if eq_l.kind == TokenKind::Whitespace || eq_l.kind == TokenKind::Punctuation {
        return false;
    }
    if eq_l.text.chars().count() > 2 {
        return false;
    }
    if eq_l
        .text
        .chars()
        .any(|c| matches!(c, '。' | '！' | '？' | '.' | '!' | '?' | '，' | ',' | '；' | ';'))
    {
        return false;
    }

    let left_ok = prev_old_end > 0
        && eq_old + eq_len < left.len()
        && tokens_immediately_adjacent(left[prev_old_end - 1].token, eq_l)
        && tokens_immediately_adjacent(eq_l, left[eq_old + eq_len].token);

    let right_ok = prev_new_end > 0
        && eq_new + eq_len < right.len()
        && tokens_immediately_adjacent(right[prev_new_end - 1].token, eq_r)
        && tokens_immediately_adjacent(eq_r, right[eq_new + eq_len].token);

    left_ok || right_ok
}

fn op_bounds(op: DiffOp) -> (bool, usize, usize, usize, usize) {
    match op {
        DiffOp::Equal {
            old_index,
            new_index,
            len,
        } => (true, old_index, old_index + len, new_index, new_index + len),
        DiffOp::Delete {
            old_index,
            old_len,
            new_index,
        } => (false, old_index, old_index + old_len, new_index, new_index),
        DiffOp::Insert {
            old_index,
            new_index,
            new_len,
        } => (false, old_index, old_index, new_index, new_index + new_len),
        DiffOp::Replace {
            old_index,
            old_len,
            new_index,
            new_len,
        } => (
            false,
            old_index,
            old_index + old_len,
            new_index,
            new_index + new_len,
        ),
    }
}

fn join_token_texts(tokens: &[IndexedToken<'_>]) -> String {
    let mut out = String::new();
    let mut prev_ascii_word = false;

    for item in tokens {
        let t = item.token;
        if t.kind == TokenKind::Whitespace {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            prev_ascii_word = false;
            continue;
        }
        let is_ascii_word = t.kind == TokenKind::Word
            && t.text.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
        if prev_ascii_word && is_ascii_word && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push_str(&t.text);
        prev_ascii_word = is_ascii_word;
    }

    out.trim().to_string()
}

fn build_context_snippet(
    tokens: &[IndexedToken<'_>],
    pivot: usize,
    before: bool,
    max_chars: usize,
) -> String {
    if tokens.is_empty() {
        return String::new();
    }
    let slice = if before {
        let start = pivot.saturating_sub(max_chars);
        &tokens[start..pivot.min(tokens.len())]
    } else {
        let start = pivot.min(tokens.len());
        let end = (start + max_chars).min(tokens.len());
        &tokens[start..end]
    };

    let joined = join_token_texts(slice);
    let chars: Vec<char> = joined.chars().collect();
    if chars.len() <= max_chars {
        joined
    } else if before {
        chars[chars.len() - max_chars..].iter().collect()
    } else {
        chars[..max_chars].iter().collect()
    }
}

fn merge_page_boxes(tokens: &[IndexedToken<'_>]) -> Vec<(usize, NormRect)> {
    let mut by_page: BTreeMap<usize, Vec<NormRect>> = BTreeMap::new();
    for item in tokens {
        if item.token.kind == TokenKind::Whitespace {
            continue;
        }
        if let DocAnchor::PageRect { page_index, rect } = item.token.anchor {
            by_page.entry(page_index).or_default().push(rect);
        }
    }

    let mut result = Vec::new();
    for (page_idx, rects) in by_page {
        let mut merged: Vec<NormRect> = Vec::new();
        for rect in rects {
            if let Some(last) = merged.last_mut() {
                if last.can_merge_on_same_line(&rect) {
                    *last = last.union(&rect);
                    continue;
                }
            }
            merged.push(rect);
        }

        for r in merged {
            let pad_x = 0.0025;
            let pad_y = (r.h * 0.14).clamp(0.0015, 0.0045);
            let padded = NormRect::new(
                r.x - pad_x,
                r.y - pad_y,
                r.w + pad_x * 2.0,
                r.h + pad_y * 2.0,
            );
            result.push((page_idx, padded));
        }
    }

    result
}

fn merge_block_spans(tokens: &[IndexedToken<'_>]) -> Vec<(usize, usize, usize)> {
    let mut by_block: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
    for item in tokens {
        if item.token.kind == TokenKind::Whitespace {
            continue;
        }
        if let DocAnchor::BlockSpan {
            block_index,
            byte_start,
            byte_end,
        } = item.token.anchor
        {
            if byte_end > byte_start {
                by_block
                    .entry(block_index)
                    .or_default()
                    .push((byte_start, byte_end));
            }
        }
    }

    let mut out = Vec::new();
    for (block_idx, mut ranges) in by_block {
        ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (s, e) in ranges {
            if let Some(last) = merged.last_mut() {
                if s <= last.1 + 1 {
                    last.1 = last.1.max(e);
                    continue;
                }
            }
            merged.push((s, e));
        }
        for (s, e) in merged {
            out.push((block_idx, s, e));
        }
    }
    out
}

fn first_anchor(tokens: &[IndexedToken<'_>]) -> Option<DocAnchor> {
    tokens
        .iter()
        .find(|t| t.token.kind != TokenKind::Whitespace)
        .map(|t| t.token.anchor)
}

fn nearest_anchor(tokens: &[IndexedToken<'_>], index: usize) -> Option<DocAnchor> {
    if tokens.is_empty() {
        return None;
    }
    let idx = if index < tokens.len() {
        index
    } else {
        tokens.len() - 1
    };
    Some(tokens[idx].token.anchor)
}

fn format_side_location(doc: &LoadedDocument, slice: &[IndexedToken<'_>]) -> String {
    if slice.is_empty() {
        return "—".to_string();
    }
    if doc.is_visual() {
        let mut pages: Vec<usize> = slice
            .iter()
            .filter_map(|t| match t.token.anchor {
                DocAnchor::PageRect { page_index, .. } => Some(page_index),
                _ => None,
            })
            .collect();
        pages.sort_unstable();
        pages.dedup();
        match (pages.first(), pages.last()) {
            (Some(&a), Some(&b)) if a == b => format!("P{}", a + 1),
            (Some(&a), Some(&b)) => format!("P{}-P{}", a + 1, b + 1),
            _ => "—".to_string(),
        }
    } else {
        let mut blocks: Vec<usize> = slice
            .iter()
            .filter_map(|t| match t.token.anchor {
                DocAnchor::BlockSpan { block_index, .. } => Some(block_index),
                _ => None,
            })
            .collect();
        blocks.sort_unstable();
        blocks.dedup();
        match (blocks.first(), blocks.last()) {
            (Some(&a), Some(&b)) if a == b => format!("段{}", a + 1),
            (Some(&a), Some(&b)) => format!("段{}-{}", a + 1, b + 1),
            _ => "—".to_string(),
        }
    }
}

fn format_cross_location(
    left: &LoadedDocument,
    right: &LoadedDocument,
    old_slice: &[IndexedToken<'_>],
    new_slice: &[IndexedToken<'_>],
) -> String {
    let l = format_side_location(left, old_slice);
    let r = format_side_location(right, new_slice);
    if l == r {
        l
    } else {
        format!("{l} → {r}")
    }
}

#[derive(Debug, Clone)]
struct FlatLine {
    loc: String,
    raw_text: String,
    compare_key: String,
}

fn collect_flat_lines(
    doc: &LoadedDocument,
    options: &DiffOptions,
    page_range: Option<(usize, usize)>,
) -> Vec<FlatLine> {
    let custom_regex = compile_ignore_regex(&options.ignore_regex_pattern);
    let header_cut = options.ignore_header_pct.clamp(0.0, 0.35);
    let footer_cut = 1.0 - options.ignore_footer_pct.clamp(0.0, 0.35);

    let mut lines = Vec::new();
    let is_visual = doc.is_visual();
    for (idx, line) in doc.lines.iter().enumerate() {
        if line.text.is_empty() {
            continue;
        }
        if is_visual {
            if let Some((start_p, end_p)) = page_range {
                let p1 = line.location_index + 1;
                if p1 < start_p || p1 > end_p {
                    continue;
                }
            }
            if let Some(rect) = line.rect {
                let cy = rect.center_y();
                if (header_cut > 0.001 && cy < header_cut)
                    || (footer_cut < 0.999 && cy > footer_cut)
                {
                    continue;
                }
            }
        }
        if options.ignore_page_numbers && RE_PAGE_NUM.is_match(&line.text) {
            continue;
        }
        if custom_regex.as_ref().is_some_and(|re| re.is_match(&line.text)) {
            continue;
        }
        let loc = if is_visual {
            format!("P{}:{}", line.location_index + 1, idx + 1)
        } else {
            format!("#{}", idx + 1)
        };
        lines.push(FlatLine {
            loc,
            raw_text: line.text.clone(),
            compare_key: normalize_text(&line.text, options),
        });
    }
    lines
}

fn build_aligned_text_rows(
    left: &LoadedDocument,
    right: &LoadedDocument,
    options: &DiffOptions,
    changes: &[DiffChange],
) -> Vec<AlignedTextRow> {
    let left_lines = collect_flat_lines(left, options, options.left_page_range);
    let right_lines = collect_flat_lines(right, options, options.right_page_range);

    let left_keys: Vec<&str> = left_lines.iter().map(|l| l.compare_key.as_str()).collect();
    let right_keys: Vec<&str> = right_lines.iter().map(|l| l.compare_key.as_str()).collect();

    let ops = capture_diff_slices(Algorithm::Myers, &left_keys, &right_keys);
    let mut rows = Vec::new();

    for op in ops {
        match op {
            DiffOp::Equal {
                old_index,
                new_index,
                len,
            } => {
                for offset in 0..len {
                    let l = &left_lines[old_index + offset];
                    let r = &right_lines[new_index + offset];
                    rows.push(AlignedTextRow {
                        left_loc: Some(l.loc.clone()),
                        right_loc: Some(r.loc.clone()),
                        kind: None,
                        left_segments: vec![InlineSegment {
                            text: l.raw_text.clone(),
                            style: SegmentStyle::Normal,
                        }],
                        right_segments: vec![InlineSegment {
                            text: r.raw_text.clone(),
                            style: SegmentStyle::Normal,
                        }],
                        linked_change_id: None,
                    });
                }
            }
            DiffOp::Delete {
                old_index,
                old_len,
                ..
            } => {
                for offset in 0..old_len {
                    let l = &left_lines[old_index + offset];
                    let linked = find_linked_change(changes, &l.raw_text, "");
                    rows.push(AlignedTextRow {
                        left_loc: Some(l.loc.clone()),
                        right_loc: None,
                        kind: Some(ChangeKind::Delete),
                        left_segments: vec![InlineSegment {
                            text: l.raw_text.clone(),
                            style: SegmentStyle::Deleted,
                        }],
                        right_segments: Vec::new(),
                        linked_change_id: linked,
                    });
                }
            }
            DiffOp::Insert {
                new_index,
                new_len,
                ..
            } => {
                for offset in 0..new_len {
                    let r = &right_lines[new_index + offset];
                    let linked = find_linked_change(changes, "", &r.raw_text);
                    rows.push(AlignedTextRow {
                        left_loc: None,
                        right_loc: Some(r.loc.clone()),
                        kind: Some(ChangeKind::Insert),
                        left_segments: Vec::new(),
                        right_segments: vec![InlineSegment {
                            text: r.raw_text.clone(),
                            style: SegmentStyle::Inserted,
                        }],
                        linked_change_id: linked,
                    });
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let paired = old_len.min(new_len);
                for offset in 0..paired {
                    let l = &left_lines[old_index + offset];
                    let r = &right_lines[new_index + offset];
                    let (left_segs, right_segs) = compute_inline_segments(&l.raw_text, &r.raw_text);
                    let linked = find_linked_change(changes, &l.raw_text, &r.raw_text);
                    rows.push(AlignedTextRow {
                        left_loc: Some(l.loc.clone()),
                        right_loc: Some(r.loc.clone()),
                        kind: Some(ChangeKind::Replace),
                        left_segments: left_segs,
                        right_segments: right_segs,
                        linked_change_id: linked,
                    });
                }
                for offset in paired..old_len {
                    let l = &left_lines[old_index + offset];
                    let linked = find_linked_change(changes, &l.raw_text, "");
                    rows.push(AlignedTextRow {
                        left_loc: Some(l.loc.clone()),
                        right_loc: None,
                        kind: Some(ChangeKind::Delete),
                        left_segments: vec![InlineSegment {
                            text: l.raw_text.clone(),
                            style: SegmentStyle::Deleted,
                        }],
                        right_segments: Vec::new(),
                        linked_change_id: linked,
                    });
                }
                for offset in paired..new_len {
                    let r = &right_lines[new_index + offset];
                    let linked = find_linked_change(changes, "", &r.raw_text);
                    rows.push(AlignedTextRow {
                        left_loc: None,
                        right_loc: Some(r.loc.clone()),
                        kind: Some(ChangeKind::Insert),
                        left_segments: Vec::new(),
                        right_segments: vec![InlineSegment {
                            text: r.raw_text.clone(),
                            style: SegmentStyle::Inserted,
                        }],
                        linked_change_id: linked,
                    });
                }
            }
        }
    }

    rows
}

fn compute_inline_segments(
    old_line: &str,
    new_line: &str,
) -> (Vec<InlineSegment>, Vec<InlineSegment>) {
    let diff = TextDiff::from_chars(old_line, new_line);
    let mut left_segs: Vec<InlineSegment> = Vec::new();
    let mut right_segs: Vec<InlineSegment> = Vec::new();

    for change in diff.iter_all_changes() {
        let text = change.value();
        match change.tag() {
            ChangeTag::Equal => {
                push_segment(&mut left_segs, text, SegmentStyle::Normal);
                push_segment(&mut right_segs, text, SegmentStyle::Normal);
            }
            ChangeTag::Delete => {
                push_segment(&mut left_segs, text, SegmentStyle::Deleted);
            }
            ChangeTag::Insert => {
                push_segment(&mut right_segs, text, SegmentStyle::Inserted);
            }
        }
    }

    (left_segs, right_segs)
}

fn push_segment(target: &mut Vec<InlineSegment>, text: &str, style: SegmentStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = target.last_mut() {
        if last.style == style {
            last.text.push_str(text);
            return;
        }
    }
    target.push(InlineSegment {
        text: text.to_string(),
        style,
    });
}

fn find_linked_change(changes: &[DiffChange], old_line: &str, new_line: &str) -> Option<usize> {
    changes.iter().find_map(|c| {
        let text_match = (!c.old_text.is_empty() && old_line.contains(&c.old_text))
            || (!c.new_text.is_empty() && new_line.contains(&c.new_text));
        text_match.then_some(c.id)
    })
}
