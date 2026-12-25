use std::io::Cursor;
use std::path::Path;

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use image::ImageFormat;
use lopdf::{Dictionary, Document as LopdfDoc, Object, StringFormat};
use serde::Serialize;

use crate::diff::dir::DirDiffReport;
use crate::diff::{ChangeKind, DiffChange, DiffReport, DiffStats};
use crate::doc::image_doc::rgba_from_render_image;
use crate::doc::pdf::render_pdf_page_rgba;
use crate::doc::{DocPayload, LoadedDocument, NormRect};
use crate::i18n::Lang;
use crate::session::{ReviewDecision, ReviewState};

/// 导出结构化 JSON 校对报告（适合 CI、审计归档与下游自动化消费）。
pub fn export_json_report(
    left: &LoadedDocument,
    right: &LoadedDocument,
    report: &DiffReport,
    review: &ReviewState,
) -> Result<String> {
    #[derive(Serialize)]
    struct JsonDocMeta<'a> {
        path: String,
        display_name: &'a str,
        format: String,
        units: String,
        total_chars: usize,
        ocr_pages: &'a [usize],
    }

    #[derive(Serialize)]
    struct JsonChange<'a> {
        #[serde(flatten)]
        change: &'a DiffChange,
        decision: ReviewDecision,
        note: &'a str,
    }

    #[derive(Serialize)]
    struct JsonReport<'a> {
        tool: &'static str,
        version: &'static str,
        left: JsonDocMeta<'a>,
        right: JsonDocMeta<'a>,
        stats: DiffStats,
        reviewed_count: usize,
        approved_count: usize,
        rejected_count: usize,
        elapsed_ms: u128,
        changes: Vec<JsonChange<'a>>,
    }

    let payload = JsonReport {
        tool: "DiffAny",
        version: env!("CARGO_PKG_VERSION"),
        left: JsonDocMeta {
            path: left.path.display().to_string(),
            display_name: &left.display_name,
            format: left.format_badge(),
            units: left.unit_count_label(),
            total_chars: left.total_chars,
            ocr_pages: &left.ocr_pages,
        },
        right: JsonDocMeta {
            path: right.path.display().to_string(),
            display_name: &right.display_name,
            format: right.format_badge(),
            units: right.unit_count_label(),
            total_chars: right.total_chars,
            ocr_pages: &right.ocr_pages,
        },
        stats: report.stats,
        reviewed_count: review.reviewed_count(),
        approved_count: review.approved_count(),
        rejected_count: review.rejected_count(),
        elapsed_ms: report.elapsed_ms,
        changes: report
            .changes
            .iter()
            .map(|c| JsonChange {
                change: c,
                decision: review.decision(c.id),
                note: review.note(c.id),
            })
            .collect(),
    };

    serde_json::to_string_pretty(&payload).context("序列化 JSON 报告失败")
}

/// 生成增强版 Markdown 差异校对报告（包含高敏感风险标签、移动块、审阅结论与备注）。
pub fn export_markdown_report(
    left: &LoadedDocument,
    right: &LoadedDocument,
    report: &DiffReport,
    review: &ReviewState,
    lang: Lang,
) -> String {
    let mut md = String::new();
    md.push_str(lang.pick("# DiffAny 文档差异校对报告\n\n", "# DiffAny Proofreading Report\n\n"));
    md.push_str(&format!(
        "- {}：`{}`（{}，{}，{} {}）\n",
        lang.pick("基准文档（左）", "Baseline (Left)"),
        left.path.display(),
        left.format_badge(),
        left.unit_count_label(),
        left.total_chars,
        lang.pick("字符", "chars"),
    ));
    md.push_str(&format!(
        "- {}：`{}`（{}，{}，{} {}）\n",
        lang.pick("校对文档（右）", "Target (Right)"),
        right.path.display(),
        right.format_badge(),
        right.unit_count_label(),
        right.total_chars,
        lang.pick("字符", "chars"),
    ));
    md.push_str(&format!(
        "- {}：**{}**（{} {} / {} {} / {} {} / {} {} / {} {} / {} {}，{} {}/{}），{} {} ms\n\n",
        lang.pick("差异统计", "Summary"),
        report.stats.total,
        lang.pick("修改", "Modified"),
        report.stats.replaced,
        lang.pick("新增", "Inserted"),
        report.stats.inserted,
        lang.pick("删除", "Deleted"),
        report.stats.deleted,
        lang.pick("移动", "Moved"),
        report.stats.moved,
        lang.pick("微移", "Layout"),
        report.stats.layout_shifted,
        lang.pick("高敏感", "High-Risk"),
        report.stats.high_risk,
        lang.pick("已核对", "Reviewed"),
        review.reviewed_count(),
        report.stats.total,
        lang.pick("耗时", "Elapsed"),
        report.elapsed_ms,
    ));

    if report.changes.is_empty() {
        md.push_str(lang.pick(
            "两份文档在当前校对规则下未发现差异。\n",
            "No differences found under the current proofreading rules.\n",
        ));
        return md;
    }

    md.push_str(lang.pick(
        "| 编号 | 审阅状态 | 类型 | 敏感风险 | 位置 | 原文（左） | 修订（右） | 备注 |\n",
        "| # | Status | Type | Risk | Location | Baseline (Left) | Target (Right) | Note |\n",
    ));
    md.push_str("| --- | --- | --- | --- | --- | --- | --- | --- |\n");

    for c in &report.changes {
        let dec = review.decision(c.id);
        let status = match lang {
            Lang::Zh => dec.label_zh(),
            Lang::En => dec.label_en(),
        };
        let kind_label = match (lang, c.kind, &c.layout_detail) {
            (Lang::Zh, ChangeKind::LayoutShift, Some(d)) => d.target.label_zh(),
            (Lang::En, ChangeKind::LayoutShift, Some(d)) => d.target.label_en(),
            (Lang::Zh, k, _) => k.label(),
            (Lang::En, k, _) => k.label_en(),
        };
        let risk_str = if c.risks.is_empty() {
            "—".to_string()
        } else {
            c.risks
                .iter()
                .map(|r| match lang {
                    Lang::Zh => r.label(),
                    Lang::En => r.label_en(),
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let note = escape_md_cell(review.note(c.id));
        md.push_str(&format!(
            "| #{} | {} | {} | {} | {} | {} | {} | {} |\n",
            c.id + 1,
            status,
            kind_label,
            risk_str,
            escape_md_cell(&c.location_label),
            escape_md_cell(&c.old_text),
            escape_md_cell(&c.new_text),
            note,
        ));
    }

    md
}

/// 生成现代化**单文件离线自包含交互式 HTML5 审阅报告**：
/// 内嵌深浅自适应 CSS、前端筛选/搜索/交互核对勾选脚本，并自动为视觉文档嵌入带差异页缩略对比图（最多 12 页）。
pub fn export_html_report(
    left: &LoadedDocument,
    right: &LoadedDocument,
    report: &DiffReport,
    review: &ReviewState,
    lang: Lang,
) -> String {
    let title = lang.pick("DiffAny 文档差异校对报告", "DiffAny Proofreading Report");

    // 收集包含差异的视觉页面缩略图（Base64 PNG，自动控制尺寸避免报告臃肿）
    let mut visual_previews_html = String::new();
    if left.is_visual() && right.is_visual() {
        let mut diff_pages: Vec<usize> = report
            .left_page_highlights
            .iter()
            .enumerate()
            .filter(|(_, h)| !h.is_empty())
            .map(|(i, _)| i)
            .chain(
                report
                    .right_page_highlights
                    .iter()
                    .enumerate()
                    .filter(|(_, h)| !h.is_empty())
                    .map(|(i, _)| i),
            )
            .collect();
        diff_pages.sort_unstable();
        diff_pages.dedup();
        diff_pages.truncate(10);

        for p_idx in diff_pages {
            let l_b64 = render_doc_page_thumb_b64(left, p_idx);
            let r_b64 = render_doc_page_thumb_b64(right, p_idx);
            if l_b64.is_some() || r_b64.is_some() {
                let l_img = l_b64
                    .map(|b| format!(r#"<img src="data:image/png;base64,{b}" alt="Left P{}" />"#, p_idx + 1))
                    .unwrap_or_else(|| "<div class='empty-thumb'>—</div>".to_string());
                let r_img = r_b64
                    .map(|b| format!(r#"<img src="data:image/png;base64,{b}" alt="Right P{}" />"#, p_idx + 1))
                    .unwrap_or_else(|| "<div class='empty-thumb'>—</div>".to_string());

                let l_boxes = report
                    .left_page_highlights
                    .get(p_idx)
                    .map(|v| build_svg_overlay_rects(v, report, true))
                    .unwrap_or_default();
                let r_boxes = report
                    .right_page_highlights
                    .get(p_idx)
                    .map(|v| build_svg_overlay_rects(v, report, false))
                    .unwrap_or_default();

                visual_previews_html.push_str(&format!(
                    r#"<div class="page-pair">
  <div class="page-pair-title">{} {}</div>
  <div class="page-pair-grid">
    <div class="page-frame"><div class="page-tag">{}</div><div class="img-wrap">{l_img}<svg class="hl-svg" viewBox="0 0 1000 1000" preserveAspectRatio="none">{l_boxes}</svg></div></div>
    <div class="page-frame"><div class="page-tag">{}</div><div class="img-wrap">{r_img}<svg class="hl-svg" viewBox="0 0 1000 1000" preserveAspectRatio="none">{r_boxes}</svg></div></div>
  </div>
</div>"#,
                    lang.pick("差异页视觉对照 · 第", "Visual Comparison · Page "),
                    p_idx + 1,
                    lang.pick("基准（左）", "Baseline (Left)"),
                    lang.pick("校对（右）", "Target (Right)"),
                ));
            }
        }
    }

    let mut rows_html = String::new();
    for c in &report.changes {
        let dec = review.decision(c.id);
        let kind_key = match c.kind {
            ChangeKind::Replace => "replace",
            ChangeKind::Insert => "insert",
            ChangeKind::Delete => "delete",
            ChangeKind::Moved => "moved",
            ChangeKind::LayoutShift => "layout",
        };
        let kind_label = match (lang, c.kind, &c.layout_detail) {
            (Lang::Zh, ChangeKind::LayoutShift, Some(d)) => d.target.label_zh(),
            (Lang::En, ChangeKind::LayoutShift, Some(d)) => d.target.label_en(),
            (Lang::Zh, k, _) => k.label(),
            (Lang::En, k, _) => k.label_en(),
        };
        let dec_label = match lang {
            Lang::Zh => dec.label_zh(),
            Lang::En => dec.label_en(),
        };
        let risk_badges: String = c
            .risks
            .iter()
            .map(|r| {
                let lbl = match lang {
                    Lang::Zh => r.label(),
                    Lang::En => r.label_en(),
                };
                format!(r#"<span class="badge risk">{}</span>"#, escape_html(lbl))
            })
            .collect();
        let note_html = if review.note(c.id).is_empty() {
            String::new()
        } else {
            format!(
                r#"<div class="note-box"><strong>{}:</strong> {}</div>"#,
                lang.pick("审阅备注", "Note"),
                escape_html(review.note(c.id))
            )
        };
        let checked_attr = if dec != ReviewDecision::Pending {
            "checked"
        } else {
            ""
        };

        rows_html.push_str(&format!(
            r#"<tr class="diff-row" data-kind="{kind_key}" data-risk="{}" data-dec="{:?}">
  <td class="col-id"><label><input type="checkbox" class="rev-cb" {checked_attr} /> #{}</label></td>
  <td><span class="badge {kind_key}">{}</span> {risk_badges}<div class="dec-pill">{dec_label}</div></td>
  <td class="col-loc">{}</td>
  <td class="col-old"><pre>{}</pre></td>
  <td class="col-new"><pre>{}</pre>{note_html}</td>
</tr>"#,
            if c.is_high_risk() { "1" } else { "0" },
            dec,
            c.id + 1,
            escape_html(kind_label),
            escape_html(&c.location_label),
            escape_html(if c.old_text.is_empty() { "—" } else { &c.old_text }),
            escape_html(if c.new_text.is_empty() { "—" } else { &c.new_text }),
        ));
    }

    let visual_section = if visual_previews_html.is_empty() {
        String::new()
    } else {
        format!(
            r#"<section class="card"><h2>{}</h2>{visual_previews_html}</section>"#,
            lang.pick("差异页面可视化缩略对照", "Visual Page Snapshots")
        )
    };

    format!(
        r#"<!DOCTYPE html>
<html lang="{html_lang}">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>{title}</title>
<style>
:root {{
  --bg:#f8fafc; --card:#ffffff; --fg:#0f172a; --muted:#64748b; --border:#e2e8f0;
  --rep:#d97706; --ins:#059669; --del:#dc2626; --mov:#2563eb; --lay:#7c3aed; --risk:#b91c1c;
  --rep-bg:#fef3c7; --ins-bg:#d1fae5; --del-bg:#fee2e2; --mov-bg:#dbeafe; --lay-bg:#ede9fe;
}}
@media (prefers-color-scheme: dark) {{
  :root {{
    --bg:#0b1120; --card:#111827; --fg:#f1f5f9; --muted:#94a3b8; --border:#1f2937;
    --rep-bg:rgba(217,119,6,.22); --ins-bg:rgba(5,150,105,.22); --del-bg:rgba(220,38,38,.22); --mov-bg:rgba(37,99,235,.22); --lay-bg:rgba(124,58,237,.24);
  }}
}}
* {{ box-sizing: border-box; }}
body {{ margin:0; font:14px/1.6 -apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Microsoft YaHei",sans-serif; background:var(--bg); color:var(--fg); }}
.wrap {{ max-width:1360px; margin:0 auto; padding:24px; display:flex; flex-direction:column; gap:18px; }}
.card {{ background:var(--card); border:1px solid var(--border); border-radius:12px; padding:18px 20px; box-shadow:0 1px 2px rgba(0,0,0,.04); }}
h1 {{ margin:0 0 8px; font-size:22px; }}
h2 {{ margin:0 0 14px; font-size:16px; }}
.meta {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(300px,1fr)); gap:10px; color:var(--muted); font-size:13px; }}
.meta strong {{ color:var(--fg); }}
.stats {{ display:flex; flex-wrap:wrap; gap:10px; margin-top:12px; }}
.stat {{ padding:8px 14px; border-radius:10px; border:1px solid var(--border); background:var(--bg); font-size:13px; }}
.stat b {{ font-size:16px; margin-left:6px; }}
.toolbar {{ display:flex; flex-wrap:wrap; gap:8px; align-items:center; justify-content:space-between; margin-bottom:12px; }}
.filters {{ display:flex; flex-wrap:wrap; gap:6px; }}
.btn {{ border:1px solid var(--border); background:var(--bg); color:var(--fg); padding:5px 12px; border-radius:8px; cursor:pointer; font-size:12px; }}
.btn.active {{ background:#2563eb; color:#fff; border-color:#2563eb; }}
.search {{ padding:6px 12px; border:1px solid var(--border); border-radius:8px; background:var(--bg); color:var(--fg); min-width:240px; }}
table {{ width:100%; border-collapse:collapse; font-size:13px; }}
th,td {{ border-bottom:1px solid var(--border); padding:10px 8px; vertical-align:top; text-align:left; }}
th {{ color:var(--muted); font-weight:600; position:sticky; top:0; background:var(--card); }}
pre {{ margin:0; white-space:pre-wrap; word-break:break-word; font-family:inherit; }}
.col-old pre {{ background:var(--del-bg); padding:6px 8px; border-radius:6px; }}
.col-new pre {{ background:var(--ins-bg); padding:6px 8px; border-radius:6px; }}
.badge {{ display:inline-block; padding:2px 7px; border-radius:6px; font-size:11px; font-weight:600; }}
.badge.replace {{ background:var(--rep-bg); color:var(--rep); }}
.badge.insert {{ background:var(--ins-bg); color:var(--ins); }}
.badge.delete {{ background:var(--del-bg); color:var(--del); }}
.badge.moved {{ background:var(--mov-bg); color:var(--mov); }}
.badge.layout {{ background:var(--lay-bg); color:var(--lay); }}
.badge.risk {{ background:#fee2e2; color:var(--risk); margin-left:4px; }}
.dec-pill {{ font-size:11px; color:var(--muted); margin-top:4px; }}
.note-box {{ margin-top:6px; padding:6px 8px; border-left:3px solid #2563eb; background:var(--bg); border-radius:4px; font-size:12px; }}
.diff-row.done {{ opacity:.58; }}
.page-pair {{ margin-bottom:18px; }}
.page-pair-title {{ font-weight:600; margin-bottom:8px; font-size:13px; color:var(--muted); }}
.page-pair-grid {{ display:grid; grid-template-columns:1fr 1fr; gap:12px; }}
.page-frame {{ border:1px solid var(--border); border-radius:8px; overflow:hidden; background:#fff; }}
.page-tag {{ padding:4px 10px; font-size:12px; background:var(--bg); color:var(--muted); border-bottom:1px solid var(--border); }}
.img-wrap {{ position:relative; width:100%; }}
.img-wrap img {{ display:block; width:100%; height:auto; }}
.hl-svg {{ position:absolute; inset:0; width:100%; height:100%; pointer-events:none; }}
.empty-thumb {{ padding:40px; text-align:center; color:#94a3b8; }}
@media (max-width:860px) {{ .page-pair-grid {{ grid-template-columns:1fr; }} }}
</style>
</head>
<body>
<div class="wrap">
  <header class="card">
    <h1>{title}</h1>
    <div class="meta">
      <div><strong>{lbl_left}:</strong> {left_name} ({left_badge} · {left_units})</div>
      <div><strong>{lbl_right}:</strong> {right_name} ({right_badge} · {right_units})</div>
    </div>
    <div class="stats">
      <div class="stat">{lbl_total}<b>{}</b></div>
      <div class="stat" style="color:var(--rep)">{lbl_rep}<b>{}</b></div>
      <div class="stat" style="color:var(--ins)">{lbl_ins}<b>{}</b></div>
      <div class="stat" style="color:var(--del)">{lbl_del}<b>{}</b></div>
      <div class="stat" style="color:var(--mov)">{lbl_mov}<b>{}</b></div>
      <div class="stat" style="color:var(--lay)">{lbl_lay}<b>{}</b></div>
      <div class="stat" style="color:var(--risk)">{lbl_risk}<b>{}</b></div>
      <div class="stat">{lbl_rev}<b id="rev-count">{}</b> / {}</div>
    </div>
  </header>
  {visual_section}
  <section class="card">
    <div class="toolbar">
      <div class="filters">
        <button class="btn active" data-filter="all">{f_all}</button>
        <button class="btn" data-filter="replace">{lbl_rep}</button>
        <button class="btn" data-filter="insert">{lbl_ins}</button>
        <button class="btn" data-filter="delete">{lbl_del}</button>
        <button class="btn" data-filter="moved">{lbl_mov}</button>
        <button class="btn" data-filter="layout">{lbl_lay}</button>
        <button class="btn" data-filter="risk">{lbl_risk}</button>
        <button class="btn" data-filter="unreviewed">{f_unrev}</button>
      </div>
      <input class="search" id="search-box" placeholder="{ph_search}" />
    </div>
    <table>
      <thead>
        <tr>
          <th style="width:76px">#</th>
          <th style="width:150px">{th_type}</th>
          <th style="width:120px">{th_loc}</th>
          <th>{lbl_left}</th>
          <th>{lbl_right}</th>
        </tr>
      </thead>
      <tbody id="diff-tbody">{rows_html}</tbody>
    </table>
  </section>
</div>
<script>
const rows = Array.from(document.querySelectorAll('.diff-row'));
let curFilter = 'all';
const searchBox = document.getElementById('search-box');
const revCountEl = document.getElementById('rev-count');
function apply() {{
  const q = (searchBox.value || '').trim().toLowerCase();
  let rev = 0;
  for (const r of rows) {{
    const cb = r.querySelector('.rev-cb');
    const done = cb && cb.checked;
    if (done) rev++;
    r.classList.toggle('done', done);
    let ok = true;
    if (curFilter === 'risk') ok = r.dataset.risk === '1';
    else if (curFilter === 'unreviewed') ok = !done;
    else if (curFilter !== 'all') ok = r.dataset.kind === curFilter;
    if (ok && q) ok = r.textContent.toLowerCase().includes(q);
    r.style.display = ok ? '' : 'none';
  }}
  revCountEl.textContent = String(rev);
}}
document.querySelectorAll('.filters .btn').forEach(btn => {{
  btn.addEventListener('click', () => {{
    document.querySelectorAll('.filters .btn').forEach(b => b.classList.remove('active'));
    btn.classList.add('active');
    curFilter = btn.dataset.filter;
    apply();
  }});
}});
searchBox.addEventListener('input', apply);
document.querySelectorAll('.rev-cb').forEach(cb => cb.addEventListener('change', apply));
apply();
</script>
</body>
</html>"#,
        report.stats.total,
        report.stats.replaced,
        report.stats.inserted,
        report.stats.deleted,
        report.stats.moved,
        report.stats.layout_shifted,
        report.stats.high_risk,
        review.reviewed_count(),
        report.stats.total,
        html_lang = lang.pick("zh-CN", "en"),
        lbl_left = lang.pick("基准文档（左）", "Baseline (Left)"),
        lbl_right = lang.pick("校对文档（右）", "Target (Right)"),
        left_name = escape_html(&left.display_name),
        left_badge = escape_html(&left.format_badge()),
        left_units = escape_html(&left.unit_count_label()),
        right_name = escape_html(&right.display_name),
        right_badge = escape_html(&right.format_badge()),
        right_units = escape_html(&right.unit_count_label()),
        lbl_total = lang.pick("总差异", "Total"),
        lbl_rep = lang.pick("修改", "Modified"),
        lbl_ins = lang.pick("新增", "Inserted"),
        lbl_del = lang.pick("删除", "Deleted"),
        lbl_mov = lang.pick("移动", "Moved"),
        lbl_lay = lang.pick("微移", "Layout"),
        lbl_risk = lang.pick("高敏感", "High-Risk"),
        lbl_rev = lang.pick("已核对", "Reviewed"),
        f_all = lang.pick("全部", "All"),
        f_unrev = lang.pick("待核对", "Pending"),
        ph_search = lang.pick("搜索差异内容或位置...", "Filter diffs or locations..."),
        th_type = lang.pick("类型 / 风险", "Type / Risk"),
        th_loc = lang.pick("位置", "Location"),
    )
}

/// 导出带 ISO 32000 原生 `/Highlight` 批注的审阅 PDF（直接叠加到右侧或左侧原 PDF 页面上）。
/// Adobe Acrobat、Chrome、Edge、macOS 预览打开即可看到完整原生高亮与审阅批注弹窗。
pub fn export_annotated_pdf(
    target_doc: &LoadedDocument,
    page_highlights: &[Vec<crate::diff::HighlightBox>],
    report: &DiffReport,
    review: &ReviewState,
    out_path: &Path,
) -> Result<usize> {
    let DocPayload::Pdf {
        raw_bytes,
        password,
        ..
    } = &target_doc.payload
    else {
        bail!("原生 PDF 批注导出要求至少有一侧为 PDF 文档");
    };

    let mut pdf = match password.as_deref() {
        Some(pwd) if !pwd.is_empty() => LopdfDoc::load_mem_with_options(
            raw_bytes,
            lopdf::LoadOptions {
                password: Some(pwd.to_string()),
                ..Default::default()
            },
        )
        .map_err(|e| anyhow!("lopdf 解密加载 PDF 失败: {e}"))?,
        _ => LopdfDoc::load_mem(raw_bytes).map_err(|e| anyhow!("lopdf 加载 PDF 失败: {e}"))?,
    };

    let pages_map = pdf.get_pages();
    let mut written_annots = 0usize;

    for (page_idx, boxes) in page_highlights.iter().enumerate() {
        if boxes.is_empty() {
            continue;
        }
        let page_num = (page_idx + 1) as u32;
        let Some(&page_obj_id) = pages_map.get(&page_num) else {
            continue;
        };

        let (page_w, page_h) = extract_pdf_page_box(&pdf, page_obj_id).unwrap_or((595.0, 842.0));
        let mut new_annot_refs = Vec::with_capacity(boxes.len());

        for hbox in boxes {
            let (x0, y0, x1, y1) = norm_rect_to_pdf_coords(hbox.rect, page_w, page_h);
            let color = match hbox.kind {
                ChangeKind::Replace => vec![Object::Real(0.96), Object::Real(0.65), Object::Real(0.14)],
                ChangeKind::Insert => vec![Object::Real(0.18), Object::Real(0.76), Object::Real(0.49)],
                ChangeKind::Delete => vec![Object::Real(0.92), Object::Real(0.28), Object::Real(0.28)],
                ChangeKind::Moved => vec![Object::Real(0.24), Object::Real(0.52), Object::Real(0.96)],
                ChangeKind::LayoutShift => vec![Object::Real(0.56), Object::Real(0.32), Object::Real(0.94)],
            };

            let note_text = build_pdf_annot_contents(hbox.change_id, report, review);
            let mut annot = Dictionary::new();
            annot.set("Type", Object::Name(b"Annot".to_vec()));
            annot.set("Subtype", Object::Name(b"Highlight".to_vec()));
            annot.set(
                "Rect",
                Object::Array(vec![
                    Object::Real(x0),
                    Object::Real(y0),
                    Object::Real(x1),
                    Object::Real(y1),
                ]),
            );
            // QuadPoints 顺序：左上、右上、左下、右下（ISO 32000-1 §12.5.6.10）
            annot.set(
                "QuadPoints",
                Object::Array(vec![
                    Object::Real(x0),
                    Object::Real(y1),
                    Object::Real(x1),
                    Object::Real(y1),
                    Object::Real(x0),
                    Object::Real(y0),
                    Object::Real(x1),
                    Object::Real(y0),
                ]),
            );
            annot.set("C", Object::Array(color));
            annot.set("CA", Object::Real(0.45));
            annot.set("F", Object::Integer(4)); // Print flag
            annot.set("T", encode_pdf_utf16_string("DiffAny"));
            annot.set("Contents", encode_pdf_utf16_string(&note_text));

            let annot_id = pdf.add_object(Object::Dictionary(annot));
            new_annot_refs.push(Object::Reference(annot_id));
            written_annots += 1;
        }

        // 合并到页面既有的 /Annots 数组中（支持直接数组或间接对象引用）
        let existing_annots = pdf
            .get_object(page_obj_id)
            .ok()
            .and_then(|o| o.as_dict().ok())
            .and_then(|d| d.get(b"Annots").ok())
            .cloned();

        let mut merged_arr: Vec<Object> = match existing_annots {
            Some(Object::Array(arr)) => arr,
            Some(Object::Reference(ref_id)) => pdf
                .get_object(ref_id)
                .ok()
                .and_then(|o| o.as_array().ok())
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        merged_arr.extend(new_annot_refs);

        if let Ok(Object::Dictionary(page_dict)) = pdf.get_object_mut(page_obj_id) {
            page_dict.set("Annots", Object::Array(merged_arr));
        }
    }

    let mut file = std::fs::File::create(out_path)
        .with_context(|| format!("无法创建批注 PDF 文件: {}", out_path.display()))?;
    pdf.save_to(&mut file)
        .map_err(|e| anyhow!("保存带批注 PDF 失败: {e}"))?;

    Ok(written_annots)
}

/// 导出文件夹批量比对报告（Markdown）。
pub fn export_dir_markdown_report(report: &DirDiffReport, lang: Lang) -> String {
    let mut md = String::new();
    md.push_str(lang.pick(
        "# DiffAny 文件夹批量比对报告\n\n",
        "# DiffAny Directory Diff Report\n\n",
    ));
    md.push_str(&format!(
        "- {}：`{}`\n- {}：`{}`\n- {}：{} {} / {} {} / {} {} / {} {}（{} ms）\n\n",
        lang.pick("基准目录（左）", "Baseline Dir"),
        report.left_root.display(),
        lang.pick("校对目录（右）", "Target Dir"),
        report.right_root.display(),
        lang.pick("统计", "Summary"),
        lang.pick("有变更", "Changed"),
        report.changed_files,
        lang.pick("一致", "Identical"),
        report.identical_files,
        lang.pick("仅左", "Left Only"),
        report.only_left_files,
        lang.pick("仅右", "Right Only"),
        report.only_right_files,
        report.elapsed_ms,
    ));
    md.push_str(lang.pick(
        "| 相对路径 | 格式 | 状态 | 差异数 | 高敏感数 |\n| --- | --- | --- | --- | --- |\n",
        "| Relative Path | Format | Status | Diffs | High-Risk |\n| --- | --- | --- | --- | --- |\n",
    ));
    for e in &report.entries {
        let status = match lang {
            Lang::Zh => e.status.label(),
            Lang::En => e.status.label_en(),
        };
        md.push_str(&format!(
            "| `{}` | {} | {} | {} | {} |\n",
            escape_md_cell(&e.rel_path),
            escape_md_cell(&e.format_label),
            status,
            e.total_diffs,
            e.high_risk_diffs,
        ));
    }
    md
}

/// 导出文件夹批量比对报告（单文件交互式 HTML）。
pub fn export_dir_html_report(report: &DirDiffReport, lang: Lang) -> String {
    let mut rows = String::new();
    for e in &report.entries {
        let status = match lang {
            Lang::Zh => e.status.label(),
            Lang::En => e.status.label_en(),
        };
        rows.push_str(&format!(
            "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape_html(&e.rel_path),
            escape_html(&e.format_label),
            escape_html(status),
            e.total_diffs,
            e.high_risk_diffs,
        ));
    }
    format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>DiffAny Directory Diff</title>
<style>body{{font:14px/1.6 system-ui,sans-serif;max-width:1100px;margin:24px auto;padding:0 16px;}}
table{{width:100%;border-collapse:collapse;}}th,td{{border-bottom:1px solid #e2e8f0;padding:8px;text-align:left;}}</style>
</head><body><h1>{}</h1><p><code>{}</code> ↔ <code>{}</code></p>
<table><thead><tr><th>Path</th><th>Format</th><th>Status</th><th>Diffs</th><th>High-Risk</th></tr></thead>
<tbody>{rows}</tbody></table></body></html>"#,
        lang.pick("DiffAny 文件夹批量比对报告", "DiffAny Directory Diff Report"),
        escape_html(&report.left_root.display().to_string()),
        escape_html(&report.right_root.display().to_string()),
    )
}

fn extract_pdf_page_box(pdf: &LopdfDoc, page_id: lopdf::ObjectId) -> Option<(f64, f64)> {
    let dict = pdf.get_object(page_id).ok()?.as_dict().ok()?;
    let box_obj = dict
        .get(b"CropBox")
        .or_else(|_| dict.get(b"MediaBox"))
        .ok()?;
    let arr = match box_obj {
        Object::Array(a) => a.as_slice(),
        Object::Reference(id) => pdf.get_object(*id).ok()?.as_array().ok()?.as_slice(),
        _ => return None,
    };
    if arr.len() < 4 {
        return None;
    }
    let val = |o: &Object| -> f64 {
        match o {
            Object::Real(r) => *r,
            Object::Integer(i) => *i as f64,
            _ => 0.0,
        }
    };
    let w = (val(&arr[2]) - val(&arr[0])).abs().max(1.0);
    let h = (val(&arr[3]) - val(&arr[1])).abs().max(1.0);
    Some((w, h))
}

fn norm_rect_to_pdf_coords(r: NormRect, page_w: f64, page_h: f64) -> (f64, f64, f64, f64) {
    let x0 = (r.x as f64 * page_w).clamp(0.0, page_w);
    let x1 = (r.right() as f64 * page_w).clamp(x0 + 1.0, page_w);
    // PDF 坐标系原点在左下角，Y 轴向上
    let y1 = ((1.0 - r.y as f64) * page_h).clamp(0.0, page_h);
    let y0 = ((1.0 - r.bottom() as f64) * page_h).clamp(0.0, y1);
    (x0, y0, x1, y1)
}

fn encode_pdf_utf16_string(text: &str) -> Object {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.push(0xFE);
    bytes.push(0xFF);
    for u in text.encode_utf16() {
        bytes.push((u >> 8) as u8);
        bytes.push((u & 0xFF) as u8);
    }
    Object::String(bytes, StringFormat::Hexadecimal)
}

fn build_pdf_annot_contents(change_id: usize, report: &DiffReport, review: &ReviewState) -> String {
    let Some(c) = report.changes.get(change_id) else {
        return format!("DiffAny #{}", change_id + 1);
    };
    let kind_label = match (&c.kind, &c.layout_detail) {
        (ChangeKind::LayoutShift, Some(d)) => d.target.label_zh(),
        (k, _) => k.label(),
    };
    let mut s = format!("#{} [{}]", c.id + 1, kind_label);
    if !c.risks.is_empty() {
        let tags: Vec<&str> = c.risks.iter().map(|r| r.label()).collect();
        s.push_str(&format!(" [高敏感: {}]", tags.join("/")));
    }
    if c.kind == ChangeKind::LayoutShift {
        if !c.old_text.is_empty() {
            s.push_str(&format!("\n对象: {}", c.old_text));
        }
        if !c.new_text.is_empty() {
            s.push_str(&format!("\n变更: {}", c.new_text));
        }
    } else {
        if !c.old_text.is_empty() {
            s.push_str(&format!("\n原文: {}", c.old_text));
        }
        if !c.new_text.is_empty() {
            s.push_str(&format!("\n修订: {}", c.new_text));
        }
    }
    let note = review.note(c.id);
    if !note.is_empty() {
        s.push_str(&format!("\n审阅备注: {note}"));
    }
    s
}

fn render_doc_page_thumb_b64(doc: &LoadedDocument, page_index: usize) -> Option<String> {
    let rgba = match &doc.payload {
        DocPayload::Pdf {
            raw_bytes,
            password,
            ..
        } => render_pdf_page_rgba(raw_bytes.clone(), password.as_deref(), page_index, 1.0).ok()?,
        DocPayload::Images { rendered, .. } => {
            let r = rendered.get(page_index)?;
            let raw = rgba_from_render_image(&r.image)?;
            if raw.width() > 900 {
                let nh = (raw.height() as f32 * (900.0 / raw.width() as f32)) as u32;
                image::imageops::resize(&raw, 900, nh.max(1), image::imageops::FilterType::Triangle)
            } else {
                raw
            }
        }
        _ => return None,
    };

    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut buf, ImageFormat::Png)
        .ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(buf.into_inner()))
}

fn build_svg_overlay_rects(
    boxes: &[crate::diff::HighlightBox],
    report: &DiffReport,
    is_left: bool,
) -> String {
    let mut out = String::new();
    for b in boxes {
        if b.kind == ChangeKind::LayoutShift {
            if let Some(detail) = report
                .changes
                .get(b.change_id)
                .and_then(|c| c.layout_detail.as_ref())
            {
                let ghost = if is_left {
                    detail.ghost_right_rect
                } else {
                    detail.ghost_left_rect
                };
                if let Some(g) = ghost {
                    out.push_str(&format!(
                        r##"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="3" fill="none" stroke="#7c3aed" stroke-opacity="0.65" stroke-width="1.6" stroke-dasharray="5 3" />"##,
                        g.x * 1000.0,
                        g.y * 1000.0,
                        (g.w * 1000.0).max(4.0),
                        (g.h * 1000.0).max(6.0),
                    ));
                }
            }
        }
        let (fill, stroke) = match b.kind {
            ChangeKind::Replace => ("rgba(245,158,11,0.32)", "#d97706"),
            ChangeKind::Insert => ("rgba(16,185,129,0.30)", "#059669"),
            ChangeKind::Delete => ("rgba(239,68,68,0.30)", "#dc2626"),
            ChangeKind::Moved => ("rgba(59,130,246,0.30)", "#2563eb"),
            ChangeKind::LayoutShift => ("rgba(124,58,237,0.28)", "#7c3aed"),
        };
        out.push_str(&format!(
            r#"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="3" fill="{fill}" stroke="{stroke}" stroke-width="2" />"#,
            b.rect.x * 1000.0,
            b.rect.y * 1000.0,
            (b.rect.w * 1000.0).max(4.0),
            (b.rect.h * 1000.0).max(6.0),
        ));
    }
    out
}

fn escape_md_cell(s: &str) -> String {
    if s.is_empty() {
        "—".to_string()
    } else {
        s.replace('|', "\\|").replace('\n', " ")
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
