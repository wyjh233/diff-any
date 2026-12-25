use std::io::Write as _;

use crate::diff::dir::{DirEntryStatus, compare_directories};
use crate::diff::visual::compute_page_pixel_diff;
use crate::diff::{ChangeKind, DiffOptions, RiskTag, compute_diff};
use crate::doc::layout::{PositionedItem, reorder_reading_order_xy_cut};
use crate::doc::pdf::render_pdf_pages;
use crate::doc::sample::generate_sample_pdfs;
use crate::doc::{
    BlockKind, DocFormat, LoadOptions, NormRect, load_document, load_memory_text_document,
};
use crate::export::{
    export_annotated_pdf, export_dir_html_report, export_dir_markdown_report, export_html_report,
    export_json_report, export_markdown_report,
};
use crate::i18n::Lang;
use crate::session::{DiffSessionFile, ReviewDecision, ReviewState};

#[test]
fn sample_pdfs_extract_render_and_diff_accurately() {
    let (left_path, right_path) = generate_sample_pdfs().expect("生成示例 PDF 失败");
    let left = load_document(&left_path, LoadOptions::default()).expect("解析左 PDF 失败");
    let right = load_document(&right_path, LoadOptions::default()).expect("解析右 PDF 失败");

    assert_eq!(left.page_count(), 2);
    assert_eq!(right.page_count(), 2);
    assert!(left.total_chars > 50);

    let report = compute_diff(&left, &right, &DiffOptions::default());
    assert!(
        report.stats.total >= 5,
        "应检出多处差异，实际 {}",
        report.stats.total
    );
    assert!(!report.left_page_highlights[0].is_empty());
    assert!(!report.right_page_highlights[1].is_empty());
    assert!(report.stats.high_risk >= 1, "金额与日期变动应触发高敏感标签");

    if let crate::doc::DocPayload::Pdf { raw_bytes, .. } = &left.payload {
        let rendered = render_pdf_pages(raw_bytes.clone(), None, 1.0).expect("渲染 PDF 失败");
        assert_eq!(rendered.len(), 2);
    }

    let self_report = compute_diff(&left, &left, &DiffOptions::default());
    assert_eq!(self_report.stats.total, 0);
}

#[test]
fn force_ocr_batched_cache_and_cross_format_diff() {
    let ocr_status = crate::ocr::probe_ocr_status();
    assert!(
        ocr_status.available,
        "本地 PP-OCRv6 Small 与 libonnxruntime.so 应已就绪: {}",
        ocr_status.detail
    );

    let (left_path, right_path) = generate_sample_pdfs().expect("生成示例 PDF 失败");

    // 1. 强制 OCR + 动态 Batch 推理 + 磁盘缓存写入
    let opts = LoadOptions {
        force_ocr: true,
        use_ocr_cache: true,
        ..Default::default()
    };
    let left_ocr = load_document(&left_path, opts.clone()).expect("OCR 解析左 PDF 失败");
    let right_ocr = load_document(&right_path, opts.clone()).expect("OCR 解析右 PDF 失败");

    assert_eq!(left_ocr.ocr_pages, vec![0, 1]);
    assert!(
        left_ocr.total_chars >= 80,
        "PP-OCRv6 Batch 推理应准确识别大量中英文字符，实际 {}",
        left_ocr.total_chars
    );

    // 2. 二次打开应直接命中本地 SHA-256 OCR 磁盘缓存，耗时极短且结果完全一致
    let t0 = std::time::Instant::now();
    let left_cached = load_document(&left_path, opts).expect("缓存命中加载失败");
    let cached_ms = t0.elapsed().as_millis();
    assert_eq!(left_cached.total_chars, left_ocr.total_chars);
    assert!(cached_ms < 1500, "命中磁盘缓存后应极速加载，实际耗时 {cached_ms} ms");

    let ocr_report = compute_diff(&left_ocr, &right_ocr, &DiffOptions::default());
    assert!(ocr_report.stats.total >= 5, "OCR 对比应检出实质差异");
    assert!(!ocr_report.left_page_highlights[0].is_empty());

    // 3. 跨格式互比：左 Markdown ↔ 右 OCR 扫描 PDF
    let tmp_dir = std::env::temp_dir().join("diff-any-cross-v01-test");
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let md_path = tmp_dir.join("contract_v1.md");
    let md_content = left_ocr
        .lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&md_path, md_content).unwrap();

    let md_doc = load_document(&md_path, LoadOptions::default()).expect("加载 Markdown 失败");
    assert_eq!(md_doc.format, DocFormat::Markdown);
    let cross_report = compute_diff(&md_doc, &right_ocr, &DiffOptions::default());
    assert!(cross_report.stats.total >= 5);
    assert!(cross_report.left_block_highlights.iter().any(|v| !v.is_empty()));
    assert!(cross_report.right_page_highlights.iter().any(|v| !v.is_empty()));
}

#[test]
fn png_image_ocr_and_pixel_diff_work() {
    let (left_pdf, right_pdf) = generate_sample_pdfs().expect("生成示例 PDF 失败");
    let tmp_dir = std::env::temp_dir().join("diff-any-img-pixel-test");
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let png1 = tmp_dir.join("page1_v1.png");
    let png2 = tmp_dir.join("page1_v2.png");

    let mut rgba_pair = Vec::new();
    for (pdf_path, png_path) in [(&left_pdf, &png1), (&right_pdf, &png2)] {
        let bytes = std::sync::Arc::new(std::fs::read(pdf_path).unwrap());
        let rgba = crate::doc::pdf::render_pdf_page_rgba(bytes, None, 0, 1.8).unwrap();
        rgba.save(png_path).unwrap();
        rgba_pair.push(rgba);
    }

    // 1. 图片 ↔ 图片 PP-OCRv6 识别比对
    let img1 = load_document(&png1, LoadOptions::default()).expect("OCR 加载 png1 失败");
    let img2 = load_document(&png2, LoadOptions::default()).expect("OCR 加载 png2 失败");
    assert_eq!(img1.format, DocFormat::Image);
    assert_eq!(img1.ocr_pages, vec![0]);
    assert!(img1.total_chars >= 60);

    let report = compute_diff(&img1, &img2, &DiffOptions::default());
    assert!(report.stats.total >= 4);

    // 2. 视觉像素级比对（含人工绘制红色公章区域与模拟平移测试）
    let mut stamped = rgba_pair[0].clone();
    // 在右下角绘制模拟公章（纯视觉变化，文字层完全一致）
    let (w, h) = stamped.dimensions();
    for y in (h - 140)..(h - 40) {
        for x in (w - 160)..(w - 60) {
            stamped.put_pixel(x, y, image::Rgba([220, 32, 32, 255]));
        }
    }
    let p_diff = compute_page_pixel_diff(0, &rgba_pair[0], &stamped);
    assert!(p_diff.changed_pixels > 500, "应检出模拟公章的像素变化");
    assert!(!p_diff.regions.is_empty(), "应自动聚类出公章视觉变更区域框");

    let p_same = compute_page_pixel_diff(0, &rgba_pair[0], &rgba_pair[0]);
    assert_eq!(p_same.changed_pixels, 0, "完全相同图像像素差异应为 0");
}

#[test]
fn ignore_rules_width_trad_simp_page_numbers_and_regex() {
    let left = load_memory_text_document(
        "left.txt".into(),
        "第 1 页 / 共 5 页\n合作協議書：金額為 １００，０００ 元\n流水号: SN-20250101\n正文条款完全一致。\n".into(),
    );
    let right = load_memory_text_document(
        "right.txt".into(),
        "第 2 页 / 共 6 页\n合作协议书: 金额为 100,000 元\n流水号: SN-20261225\n正文条款完全一致。\n".into(),
    );

    // 未开启高级忽略规则时应检出多处差异
    let raw_rep = compute_diff(&left, &right, &DiffOptions::default());
    assert!(raw_rep.stats.total >= 3);

    // 开启繁简等价 + 全半角归一 + 忽略页码行 + 正则忽略流水号后，差异应精确归零！
    let opts = DiffOptions {
        normalize_width: true,
        ignore_traditional_simplified: true,
        ignore_page_numbers: true,
        ignore_regex_pattern: r"SN-\d+".to_string(),
        ..Default::default()
    };
    let clean_rep = compute_diff(&left, &right, &opts);
    assert_eq!(
        clean_rep.stats.total, 0,
        "开启繁简/全半角/页码/正则过滤后差异应归零，实际残留: {:?}",
        clean_rep.changes
    );
}

#[test]
fn moved_block_detection_and_high_risk_tagging() {
    let clause_a = "第一条 服务范围与质量标准：乙方应按照国家相关技术规范与行业最佳实践，向甲方提供全周期软件架构设计与系统集成交付服务，并确保系统高可用性达到百分之九十九点九以上。";
    let clause_b = "第二条 保密义务与知识产权归属：双方在履行本协议过程中知悉的对方的商业秘密与核心源代码，均应严格承担保密义务，未经对方书面许可不得向任何第三方披露。";

    // 1. 段落顺序互换应被识别为 Moved，而不是大段 Delete + Insert
    let d1 = load_memory_text_document("v1.txt".into(), format!("标题：技术协议\n{clause_a}\n{clause_b}\n"));
    let d2 = load_memory_text_document("v2.txt".into(), format!("标题：技术协议\n{clause_b}\n{clause_a}\n"));
    let rep_move = compute_diff(&d1, &d2, &DiffOptions::default());
    assert!(
        rep_move.stats.moved >= 1,
        "段落位置互换应触发 Moved 移动块检测，实际 stats={:?}",
        rep_move.stats
    );
    assert!(
        rep_move.changes.iter().any(|c| c.kind == ChangeKind::Moved),
        "变更列表中应包含 ChangeKind::Moved"
    );

    // 2. 高敏感风险标签（金额 / 日期 / 否定词）
    let r1 = load_memory_text_document(
        "r1.txt".into(),
        "合同总价为 ¥128,000.00 元。\n交付日期为 2025年6月30日。\n甲方不得单方解除合同。\n".into(),
    );
    let r2 = load_memory_text_document(
        "r2.txt".into(),
        "合同总价为 ¥156,800.00 元。\n交付日期为 2025年9月15日。\n甲方可单方解除合同。\n".into(),
    );
    let rep_risk = compute_diff(&r1, &r2, &DiffOptions::default());
    assert!(rep_risk.stats.high_risk >= 3);
    assert!(rep_risk.changes.iter().any(|c| c.risks.contains(&RiskTag::Amount)));
    assert!(rep_risk.changes.iter().any(|c| c.risks.contains(&RiskTag::Date)));
    assert!(rep_risk.changes.iter().any(|c| c.risks.contains(&RiskTag::Negation)));
}

#[test]
fn xy_cut_multi_column_reading_order() {
    #[derive(Debug, Clone)]
    struct BoxItem {
        id: &'static str,
        rect: NormRect,
    }
    impl PositionedItem for BoxItem {
        fn item_rect(&self) -> NormRect {
            self.rect
        }
    }

    // 构造经典双栏排版：顶部通栏标题 + 左栏 4 行 + 右栏 4 行 + 底部通栏页脚（故意打乱输入顺序）
    let items = vec![
        BoxItem { id: "R2", rect: NormRect::new(0.54, 0.25, 0.36, 0.03) },
        BoxItem { id: "L3", rect: NormRect::new(0.08, 0.35, 0.36, 0.03) },
        BoxItem { id: "FOOTER", rect: NormRect::new(0.10, 0.90, 0.80, 0.03) },
        BoxItem { id: "R1", rect: NormRect::new(0.54, 0.15, 0.36, 0.03) },
        BoxItem { id: "L1", rect: NormRect::new(0.08, 0.15, 0.36, 0.03) },
        BoxItem { id: "HEADER", rect: NormRect::new(0.10, 0.04, 0.80, 0.04) },
        BoxItem { id: "R4", rect: NormRect::new(0.54, 0.45, 0.36, 0.03) },
        BoxItem { id: "L2", rect: NormRect::new(0.08, 0.25, 0.36, 0.03) },
        BoxItem { id: "R3", rect: NormRect::new(0.54, 0.35, 0.36, 0.03) },
        BoxItem { id: "L4", rect: NormRect::new(0.08, 0.45, 0.36, 0.03) },
    ];

    let ordered = reorder_reading_order_xy_cut(items);
    let ids: Vec<&str> = ordered.iter().map(|i| i.id).collect();
    assert_eq!(
        ids,
        vec!["HEADER", "L1", "L2", "L3", "L4", "R1", "R2", "R3", "R4", "FOOTER"],
        "XY-Cut 应精确输出 通栏标题 -> 左栏 -> 右栏 -> 通栏页脚"
    );
}

#[test]
fn docx_extras_and_excel_key_column_alignment() {
    let tmp_dir = std::env::temp_dir().join("diff-any-office-v01-test");
    std::fs::create_dir_all(&tmp_dir).unwrap();

    // 1. 构造含 word/comments.xml 与 word/footnotes.xml 的真实 .docx 压缩包
    let base_docx = tmp_dir.join("base.docx");
    let mut ir = office_oxide::ir::DocumentIR::default();
    ir.sections.push(office_oxide::ir::Section {
        title: None,
        elements: vec![office_oxide::ir::Element::Paragraph(
            office_oxide::ir::Paragraph {
                content: vec![office_oxide::ir::InlineContent::Text(
                    office_oxide::ir::TextSpan {
                        text: "正文第一段：合同金额十万元。".into(),
                        ..Default::default()
                    },
                )],
                ..Default::default()
            },
        )],
        ..Default::default()
    });
    office_oxide::create::create_from_ir(&ir, office_oxide::DocumentFormat::Docx, &base_docx)
        .expect("生成基础 docx 失败");

    // 注入 word/comments.xml 到新 docx
    let annotated_docx = tmp_dir.join("with_comments.docx");
    {
        let src_file = std::fs::File::open(&base_docx).unwrap();
        let mut src_zip = zip::ZipArchive::new(src_file).unwrap();
        let dst_file = std::fs::File::create(&annotated_docx).unwrap();
        let mut dst_zip = zip::ZipWriter::new(dst_file);
        for i in 0..src_zip.len() {
            let mut f = src_zip.by_index(i).unwrap();
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut data).unwrap();
            dst_zip
                .start_file(f.name(), zip::write::SimpleFileOptions::default())
                .unwrap();
            dst_zip.write_all(&data).unwrap();
        }
        dst_zip
            .start_file("word/comments.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        dst_zip
            .write_all(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:comment w:id="1" w:author="法务部"><w:p><w:r><w:t>请核对违约金上限比例</w:t></w:r></w:p></w:comment>
</w:comments>"#
                    .as_bytes(),
            )
            .unwrap();
        dst_zip.finish().unwrap();
    }

    let loaded_docx = load_document(&annotated_docx, LoadOptions::default()).expect("加载含批注 docx 失败");
    let blocks = loaded_docx.rich_blocks().unwrap();
    assert!(
        blocks
            .iter()
            .any(|b| b.kind == BlockKind::Annotation && b.text.contains("请核对违约金上限比例")),
        "应深度提取 DOCX 批注为 Annotation 块"
    );

    // 2. 乱序 CSV 表格按主键列（A 列 ID）对齐测试
    let csv1 = tmp_dir.join("key_v1.csv");
    let csv2 = tmp_dir.join("key_v2.csv");
    std::fs::write(&csv1, "ID,名称,金额\nA01,服务器,10000\nA02,数据库,20000\nA03,存储,5000\n").unwrap();
    // 打乱顺序，仅把 A02 的金额从 20000 改为 25000
    std::fs::write(&csv2, "ID,名称,金额\nA03,存储,5000\nA01,服务器,10000\nA02,数据库,25000\n").unwrap();

    let t1 = load_document(&csv1, LoadOptions::default()).unwrap();
    let t2 = load_document(&csv2, LoadOptions::default()).unwrap();
    let key_opts = DiffOptions {
        table_key_column: Some(0),
        ..Default::default()
    };
    let rep = compute_diff(&t1, &t2, &key_opts);
    assert_eq!(
        rep.stats.total, 1,
        "按主键列 A 对齐乱序表格时应只检出 A02 金额 1 处单元格修改，实际: {:?}",
        rep.changes
    );
    assert_eq!(rep.changes[0].old_text, "20000");
    assert_eq!(rep.changes[0].new_text, "25000");
    assert_eq!(
        DocFormat::from_path(std::path::Path::new("old.doc")),
        Some(DocFormat::Doc)
    );
}

#[test]
fn directory_batch_diff_session_and_all_exports_work() {
    let tmp_dir = std::env::temp_dir().join("diff-any-export-dir-v01-test");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let dir_l = tmp_dir.join("left_folder");
    let dir_r = tmp_dir.join("right_folder");
    std::fs::create_dir_all(&dir_l).unwrap();
    std::fs::create_dir_all(&dir_r).unwrap();

    std::fs::write(dir_l.join("same.txt"), "完全相同的条款内容\n").unwrap();
    std::fs::write(dir_r.join("same.txt"), "完全相同的条款内容\n").unwrap();
    std::fs::write(dir_l.join("changed.md"), "# 预算\n总价 ¥100,000 元\n").unwrap();
    std::fs::write(dir_r.join("changed.md"), "# 预算\n总价 ¥120,000 元\n").unwrap();
    std::fs::write(dir_l.join("only_left.txt"), "旧文档\n").unwrap();
    std::fs::write(dir_r.join("only_right.txt"), "新文档\n").unwrap();

    let dir_rep = compare_directories(&dir_l, &dir_r, &LoadOptions::default(), &DiffOptions::default())
        .expect("目录批量比对失败");
    assert_eq!(dir_rep.identical_files, 1);
    assert_eq!(dir_rep.changed_files, 1);
    assert_eq!(dir_rep.only_left_files, 1);
    assert_eq!(dir_rep.only_right_files, 1);
    assert!(
        dir_rep
            .entries
            .iter()
            .any(|e| e.rel_path == "changed.md" && e.status == DirEntryStatus::Changed && e.high_risk_diffs >= 1)
    );
    assert!(export_dir_markdown_report(&dir_rep, Lang::Zh).contains("changed.md"));
    assert!(export_dir_html_report(&dir_rep, Lang::En).contains("changed.md"));

    // 测试全套交付物导出（HTML5 / 原生批注 PDF / JSON / Markdown）与 .diffany 会话持久化
    let (pdf_l, pdf_r) = generate_sample_pdfs().unwrap();
    let d_l = load_document(&pdf_l, LoadOptions::default()).unwrap();
    let d_r = load_document(&pdf_r, LoadOptions::default()).unwrap();
    let report = compute_diff(&d_l, &d_r, &DiffOptions::default());

    let mut review = ReviewState::default();
    review.set_decision(0, ReviewDecision::Approved);
    review.set_note(0, "法务已确认此金额调整".to_string());

    // 1. Session .diffany round-trip
    let sess_path = tmp_dir.join("audit.diffany");
    let session = DiffSessionFile {
        version: DiffSessionFile::CURRENT_VERSION,
        left_paths: vec![pdf_l.clone()],
        right_paths: vec![pdf_r.clone()],
        force_ocr: false,
        diff_options: DiffOptions::default(),
        review: review.clone(),
    };
    session.save_to_path(&sess_path).unwrap();
    let loaded_sess = DiffSessionFile::load_from_path(&sess_path).unwrap();
    assert_eq!(loaded_sess.review.decision(0), ReviewDecision::Approved);
    assert_eq!(loaded_sess.review.note(0), "法务已确认此金额调整");

    // 2. HTML5 单文件交互式报告（含内嵌 PNG 缩略图与备注）
    let html = export_html_report(&d_l, &d_r, &report, &review, Lang::Zh);
    assert!(html.contains("<!DOCTYPE html>"));
    assert!(html.contains("data:image/png;base64,"));
    assert!(html.contains("法务已确认此金额调整"));

    // 3. JSON 报告
    let json_str = export_json_report(&d_l, &d_r, &report, &review).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed["tool"], "DiffAny");
    assert_eq!(parsed["approved_count"], 1);

    // 4. Markdown 双语报告
    let md_zh = export_markdown_report(&d_l, &d_r, &report, &review, Lang::Zh);
    let md_en = export_markdown_report(&d_l, &d_r, &report, &review, Lang::En);
    assert!(md_zh.contains("法务已确认此金额调整"));
    assert!(md_en.contains("DiffAny Proofreading Report"));

    // 5. 原生 PDF 高亮批注导出（并用 lopdf 重新解析验证 /Annots 已写入！）
    let out_pdf = tmp_dir.join("annotated_output.pdf");
    let annot_count = export_annotated_pdf(
        &d_r,
        &report.right_page_highlights,
        &report,
        &review,
        &out_pdf,
    )
    .expect("导出原生高亮批注 PDF 失败");
    assert!(annot_count >= 5, "应写入多条标准 PDF Highlight 批注");

    let reloaded = lopdf::Document::load(&out_pdf).expect("导出的批注 PDF 应能被标准 PDF 解析器打开");
    let first_page_id = *reloaded.get_pages().get(&1).unwrap();
    let page_dict = reloaded.get_object(first_page_id).unwrap().as_dict().unwrap();
    assert!(
        page_dict.get(b"Annots").is_ok(),
        "导出 PDF 首页字典应包含标准 /Annots 数组"
    );
}

/// 使用 lopdf 构造包含精确坐标文字、嵌入位图 XObject 与矢量图形的原生 PDF（单位 pt）。
fn write_precision_test_pdf(
    path: &std::path::Path,
    text_lines: &[(&str, f32, f32, f32)], // (text, x_pt, pdf_y_from_bottom, font_size)
    images: &[(&[u8], u32, u32, f32, f32, f32, f32)], // (rgb_bytes, pw, ph, x, pdf_y_bottom, w, h)
    vectors: &[(f32, f32, f32, f32, f32, f32, f32)], // (x, pdf_y_bottom, w, h, r, g, b)
) {
    use lopdf::{Dictionary, Document, Object, Stream, dictionary};

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });

    let mut xobjects = Dictionary::new();
    let mut content = String::new();

    for (idx, (rgb, pw, ph, x, y, w, h)) in images.iter().enumerate() {
        let img_name = format!("Im{}", idx + 1);
        let img_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => *pw as i64,
                "Height" => *ph as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
            },
            rgb.to_vec(),
        ));
        xobjects.set(img_name.as_bytes(), Object::Reference(img_id));
        content.push_str(&format!("q {w:.3} 0 0 {h:.3} {x:.3} {y:.3} cm /{img_name} Do Q\n"));
    }

    for &(x, y, w, h, r, g, b) in vectors {
        content.push_str(&format!(
            "q {r:.3} {g:.3} {b:.3} rg {x:.3} {y:.3} {w:.3} {h:.3} re f Q\n"
        ));
    }

    for &(txt, x, y, size) in text_lines {
        content.push_str(&format!(
            "BT /F1 {size:.2} Tf 0 0 0 rg 1 0 0 1 {x:.3} {y:.3} Tm ({txt}) Tj ET\n"
        ));
    }

    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let mut res = dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    };
    if !xobjects.is_empty() {
        res.set("XObject", Object::Dictionary(xobjects));
    }
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Resources" => res,
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(path).expect("保存高精度测试 PDF 失败");
}

#[test]
fn pdf_precision_layout_detects_micro_shifts_images_vectors_and_styles() {
    use crate::diff::layout_diff::LayoutShiftTarget;
    use crate::diff::visual::{PixelDiffOptions, compute_page_pixel_diff_with_options};
    use crate::doc::pdf::render_pdf_page_rgba;

    let tmp_dir = std::env::temp_dir().join("diff-any-precision-pdf-test");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let make_rgb = |r: u8, g: u8, b: u8, seed: u8| -> Vec<u8> {
        let mut out = Vec::with_capacity(16 * 16 * 3);
        for y in 0..16u8 {
            for x in 0..16u8 {
                out.push(r.wrapping_add(x.wrapping_mul(seed)));
                out.push(g.wrapping_add(y.wrapping_mul(seed)));
                out.push(b);
            }
        }
        out
    };
    let img_stamp = make_rgb(200, 30, 30, 3);
    let img_chart = make_rgb(30, 150, 80, 5);
    let img_old_logo = make_rgb(40, 80, 210, 2);
    let img_new_logo = make_rgb(220, 140, 20, 7);

    let left_pdf = tmp_dir.join("precision_left.pdf");
    let right_pdf = tmp_dir.join("precision_right.pdf");

    // 基准版 PDF（注意 PDF 坐标系 y 向上，故向下移 +dy 等价于 y_bottom 减小 dy）
    write_precision_test_pdf(
        &left_pdf,
        &[
            ("Anchor Line Unchanged", 72.0, 760.0, 12.0),
            ("Micro Shift Text Line", 72.0, 720.0, 12.0),
            ("Font Size Inspection", 72.0, 680.0, 12.0),
        ],
        &[
            (&img_stamp, 16, 16, 80.0, 520.0, 64.0, 64.0),
            (&img_chart, 16, 16, 220.0, 520.0, 80.0, 60.0),
            (&img_old_logo, 16, 16, 380.0, 520.0, 70.0, 70.0),
        ],
        &[(80.0, 420.0, 140.0, 24.0, 0.15, 0.35, 0.85)],
    );

    // 校对版 PDF：
    // - 第 2 行文字仅向右 +1.8pt、向下 +1.2pt
    // - 第 3 行文字位置不变但字号从 12pt -> 10pt
    // - 图 1 同图向右 +2.4pt、向上 -1.5pt（y_bottom + 1.5）
    // - 图 2 同图原地加宽 +3.2pt
    // - 图 3 同位置替换为完全不同的图片内容
    // - 矢量蓝色横条向下微移 +2.0pt（y_bottom - 2.0）
    write_precision_test_pdf(
        &right_pdf,
        &[
            ("Anchor Line Unchanged", 72.0, 760.0, 12.0),
            ("Micro Shift Text Line", 73.8, 718.8, 12.0),
            ("Font Size Inspection", 72.0, 680.0, 10.0),
        ],
        &[
            (&img_stamp, 16, 16, 82.4, 521.5, 64.0, 64.0),
            (&img_chart, 16, 16, 220.0, 520.0, 83.2, 60.0),
            (&img_new_logo, 16, 16, 380.0, 520.0, 70.0, 70.0),
        ],
        &[(80.0, 418.0, 140.0, 24.0, 0.15, 0.35, 0.85)],
    );

    let d_l = load_document(&left_pdf, LoadOptions::default()).expect("加载左高精度 PDF 失败");
    let d_r = load_document(&right_pdf, LoadOptions::default()).expect("加载右高精度 PDF 失败");

    // 1. 默认关闭高精度排版模式时，纯文字完全一致 -> 0 差异（不打扰日常校对）
    let normal_report = compute_diff(&d_l, &d_r, &DiffOptions::default());
    assert_eq!(normal_report.stats.total, 0, "关闭高精模式时纯文字一致应为 0 差异");

    // 2. 开启高精度排版模式（阈值 0.5pt ≈ 0.18mm）
    let mut prec_opts = DiffOptions::default();
    prec_opts.precision_pdf_layout = true;
    prec_opts.layout_tolerance_pt = 0.5;
    prec_opts.detect_style_changes = true;

    let report = compute_diff(&d_l, &d_r, &prec_opts);
    assert!(
        report.stats.layout_shifted >= 6,
        "应检出文字微移、字号变化、图片微移、图片缩放、图片替换、矢量微移共 >=6 处，实际: {:#?}",
        report.changes
    );

    let find_target = |t: LayoutShiftTarget| {
        report
            .changes
            .iter()
            .find(|c| c.layout_detail.as_ref().is_some_and(|d| d.target == t))
    };

    let text_shift = find_target(LayoutShiftTarget::TextPosition)
        .expect("应精确检出第 2 行文字 1.8pt/1.2pt 微移");
    let td = text_shift.layout_detail.as_ref().unwrap();
    assert!((td.dx_pt - 1.8).abs() < 0.35, "文字 dx 应约 +1.8pt，实际 {}", td.dx_pt);
    assert!((td.dy_pt - 1.2).abs() < 0.35, "文字 dy 应约 +1.2pt，实际 {}", td.dy_pt);
    assert!(td.ghost_left_rect.is_some() && td.ghost_right_rect.is_some());

    let style_change = find_target(LayoutShiftTarget::TextStyle)
        .expect("应精确检出第 3 行字号 12pt -> 10pt 样式变化");
    assert!(
        style_change
            .layout_detail
            .as_ref()
            .unwrap()
            .style_summary
            .as_deref()
            .unwrap_or("")
            .contains("字号"),
        "样式变化摘要应包含字号信息: {:?}",
        style_change.layout_detail
    );

    let img_moved = find_target(LayoutShiftTarget::ImageMoved)
        .expect("应精确检出嵌入图片 +2.4pt / -1.5pt 微移");
    let imd = img_moved.layout_detail.as_ref().unwrap();
    assert!((imd.dx_pt - 2.4).abs() < 0.25, "图片 dx 应约 +2.4pt，实际 {}", imd.dx_pt);
    assert!((imd.dy_pt - (-1.5)).abs() < 0.25, "图片 dy 应约 -1.5pt，实际 {}", imd.dy_pt);

    let img_resized = find_target(LayoutShiftTarget::ImageResized)
        .expect("应精确检出嵌入图片宽度拉伸 +3.2pt");
    let ird = img_resized.layout_detail.as_ref().unwrap();
    assert!((ird.dw_pt - 3.2).abs() < 0.25, "图片 dw 应约 +3.2pt，实际 {}", ird.dw_pt);

    assert!(
        find_target(LayoutShiftTarget::ImageReplaced).is_some(),
        "应精确检出同位置图片内容被替换"
    );

    let vec_moved = find_target(LayoutShiftTarget::VectorMoved)
        .expect("应精确检出蓝色矢量图形 +2.0pt 微移");
    let vmd = vec_moved.layout_detail.as_ref().unwrap();
    assert!((vmd.dy_pt - 2.0).abs() < 0.25, "矢量 dy 应约 +2.0pt，实际 {}", vmd.dy_pt);

    // 3. 验证全格式导出完整携带高精度微移信息
    let review = ReviewState::default();
    let html = export_html_report(&d_l, &d_r, &report, &review, Lang::Zh);
    assert!(html.contains("data-kind=\"layout\""));
    let json = export_json_report(&d_l, &d_r, &report, &review).unwrap();
    assert!(json.contains("layout_detail"));
    assert!(json.contains("ImageMoved"));

    // 4. 验证高精 216 DPI 严格像素模式（锁定绝对坐标）
    let (l_bytes, r_bytes) = (
        std::sync::Arc::new(std::fs::read(&left_pdf).unwrap()),
        std::sync::Arc::new(std::fs::read(&right_pdf).unwrap()),
    );
    let l_rgba = render_pdf_page_rgba(l_bytes.clone(), None, 0, 3.0).unwrap();
    let r_rgba = render_pdf_page_rgba(r_bytes, None, 0, 3.0).unwrap();

    let strict_same =
        compute_page_pixel_diff_with_options(0, &l_rgba, &l_rgba, PixelDiffOptions::strict_pdf());
    assert_eq!(strict_same.changed_pixels, 0);
    assert!(strict_same.regions.is_empty());

    let strict_diff =
        compute_page_pixel_diff_with_options(0, &l_rgba, &r_rgba, PixelDiffOptions::strict_pdf());
    assert!(strict_diff.strict_precision);
    assert!(!strict_diff.auto_aligned);
    assert_eq!(strict_diff.alignment_shift, (0, 0));
    assert!(strict_diff.changed_pixels > 500, "高精像素模式应清晰检出微移边缘像素");
    assert!(
        strict_diff.regions.len() >= 4,
        "高精 4x4 细粒度聚类应检出多处独立微移视觉区域，实际 {}",
        strict_diff.regions.len()
    );
}

#[test]
fn pdf_precision_layout_coalesces_bulk_flow_shifts() {
    use crate::diff::layout_diff::LayoutShiftTarget;

    let tmp_dir = std::env::temp_dir().join("diff-any-flow-shift-test");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let left_pdf = tmp_dir.join("flow_left.pdf");
    let right_pdf = tmp_dir.join("flow_right.pdf");

    let left_lines = [
        ("Paragraph Line One", 72.0, 740.0, 12.0),
        ("Paragraph Line Two", 72.0, 715.0, 12.0),
        ("Paragraph Line Three", 72.0, 690.0, 12.0),
        ("Paragraph Line Four", 72.0, 665.0, 12.0),
        ("Paragraph Line Five", 72.0, 640.0, 12.0),
        ("Paragraph Line Six", 72.0, 615.0, 12.0),
        ("Paragraph Line Seven", 72.0, 590.0, 12.0),
    ];
    let right_lines: Vec<(&str, f32, f32, f32)> = left_lines
        .iter()
        .map(|&(t, x, y, s)| (t, x, y - 14.0, s))
        .collect();

    write_precision_test_pdf(&left_pdf, &left_lines, &[], &[]);
    write_precision_test_pdf(&right_pdf, &right_lines, &[], &[]);

    let d_l = load_document(&left_pdf, LoadOptions::default()).unwrap();
    let d_r = load_document(&right_pdf, LoadOptions::default()).unwrap();

    let mut opts = DiffOptions::default();
    opts.precision_pdf_layout = true;
    opts.layout_tolerance_pt = 0.8;
    let report = compute_diff(&d_l, &d_r, &opts);

    assert_eq!(
        report.stats.layout_shifted, 1,
        "7 行同向量整体下移 14pt 应智能聚类折叠为 1 条联动平移，实际: {:#?}",
        report.changes
    );
    let d = report.changes[0].layout_detail.as_ref().unwrap();
    assert_eq!(d.target, LayoutShiftTarget::GroupFlowShift);
    assert_eq!(d.grouped_count, 7);
    assert!((d.dy_pt - 14.0).abs() < 0.35, "整体平移 dy 应约 +14pt，实际 {}", d.dy_pt);
}
