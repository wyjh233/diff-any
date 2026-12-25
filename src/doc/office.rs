use std::io::Read as _;
use std::path::Path;

use anyhow::{Context as _, Result};
use office_oxide::Document as OfficeDocument;
use office_oxide::ir::{Element, InlineContent, List};
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event;

use super::tokenize::tokenize_block_text;
use super::{
    BlockKind, DocAnchor, DocFormat, DocPayload, DocToken, LoadedDocument, RichBlock, TextLine,
    TokenKind,
};

/// 使用纯 Rust `office_oxide` 解析 `.docx` / `.doc` / `.pptx` / `.ppt` 为结构化块与统一词元流；
/// 对 `.docx` 额外深度提取批注（Comments）、脚注/尾注与 Word 修订删除痕迹（Track Changes `w:delText`）。
pub fn load_office_document(path: &Path, format: DocFormat) -> Result<LoadedDocument> {
    let doc = OfficeDocument::open(path)
        .with_context(|| format!("无法解析 {} 文件: {}", format.label(), path.display()))?;
    let ir = doc.to_ir();

    let mut blocks: Vec<RichBlock> = Vec::new();
    let mut warnings = Vec::new();

    for (sec_idx, section) in ir.sections.iter().enumerate() {
        if let Some(title) = &section.title {
            let trimmed = title.trim();
            if !trimmed.is_empty() {
                let label = if matches!(format, DocFormat::Pptx | DocFormat::Ppt) {
                    format!("幻灯片 {} · {}", sec_idx + 1, trimmed)
                } else {
                    trimmed.to_string()
                };
                push_block(&mut blocks, sec_idx, BlockKind::SectionTitle, label);
            }
        } else if matches!(format, DocFormat::Pptx | DocFormat::Ppt) && ir.sections.len() > 1 {
            push_block(
                &mut blocks,
                sec_idx,
                BlockKind::SectionTitle,
                format!("幻灯片 {}", sec_idx + 1),
            );
        }

        for element in &section.elements {
            collect_element(element, sec_idx, &mut blocks);
        }
    }

    if blocks.is_empty() {
        let plain = doc.plain_text();
        for line in plain.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                push_block(&mut blocks, 0, BlockKind::Paragraph, trimmed.to_string());
            }
        }
    }

    // 对 .docx 深度提取批注、脚注/尾注及 Word 修订删除痕迹，避免审阅法务合同时漏掉审阅信息
    if format == DocFormat::Docx {
        if let Ok(extras) = extract_docx_extras(path) {
            let base_sec = ir.sections.len();
            if !extras.comments.is_empty() {
                push_block(
                    &mut blocks,
                    base_sec,
                    BlockKind::SectionTitle,
                    "文档批注 (Comments)".to_string(),
                );
                for c in extras.comments {
                    push_block(&mut blocks, base_sec, BlockKind::Annotation, c);
                }
            }
            if !extras.footnotes.is_empty() {
                push_block(
                    &mut blocks,
                    base_sec + 1,
                    BlockKind::SectionTitle,
                    "脚注与尾注 (Footnotes)".to_string(),
                );
                for f in extras.footnotes {
                    push_block(&mut blocks, base_sec + 1, BlockKind::Annotation, f);
                }
            }
            if !extras.deleted_revisions.is_empty() {
                warnings.push(format!(
                    "检测到 {} 处 Word 未接受的修订删除痕迹（w:delText），已附于文末审阅区",
                    extras.deleted_revisions.len()
                ));
                push_block(
                    &mut blocks,
                    base_sec + 2,
                    BlockKind::SectionTitle,
                    "Word 修订删除痕迹 (Track Changes)".to_string(),
                );
                for d in extras.deleted_revisions {
                    push_block(&mut blocks, base_sec + 2, BlockKind::Annotation, d);
                }
            }
        }
    }

    if blocks.is_empty() {
        warnings.push("未在该文档中提取到正文文本".to_string());
    }

    let (tokens, lines, total_chars) = build_tokens_and_lines_from_blocks(&blocks);

    let display_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Office文档")
        .to_string();

    Ok(LoadedDocument {
        path: path.to_path_buf(),
        display_name,
        format,
        payload: DocPayload::RichBlocks { blocks },
        tokens,
        lines,
        total_chars,
        ocr_pages: Vec::new(),
        warnings,
    })
}

struct DocxExtras {
    comments: Vec<String>,
    footnotes: Vec<String>,
    deleted_revisions: Vec<String>,
}

fn extract_docx_extras(path: &Path) -> Result<DocxExtras> {
    let file = std::fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut extras = DocxExtras {
        comments: Vec::new(),
        footnotes: Vec::new(),
        deleted_revisions: Vec::new(),
    };

    if let Some(xml) = read_zip_text(&mut archive, "word/comments.xml") {
        extras.comments = parse_docx_grouped_items(&xml, b"comment", "批注");
    }
    if let Some(xml) = read_zip_text(&mut archive, "word/footnotes.xml") {
        extras
            .footnotes
            .extend(parse_docx_grouped_items(&xml, b"footnote", "脚注"));
    }
    if let Some(xml) = read_zip_text(&mut archive, "word/endnotes.xml") {
        extras
            .footnotes
            .extend(parse_docx_grouped_items(&xml, b"endnote", "尾注"));
    }
    if let Some(xml) = read_zip_text(&mut archive, "word/document.xml") {
        extras.deleted_revisions = parse_docx_deleted_revisions(&xml);
    }

    Ok(extras)
}

fn read_zip_text(archive: &mut zip::ZipArchive<std::fs::File>, entry_name: &str) -> Option<String> {
    let mut f = archive.by_name(entry_name).ok()?;
    let mut s = String::new();
    f.read_to_string(&mut s).ok()?;
    Some(s)
}

fn parse_docx_grouped_items(xml: &str, item_local_name: &[u8], kind_label: &str) -> Vec<String> {
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    let mut items = Vec::new();
    let mut in_item = false;
    let mut in_text = false;
    let mut cur_author = String::new();
    let mut cur_id = String::new();
    let mut cur_text = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let lname = e.local_name();
                if lname.as_ref() == item_local_name {
                    in_item = true;
                    cur_author.clear();
                    cur_id.clear();
                    cur_text.clear();
                    for attr in e.attributes().flatten() {
                        let key = attr.key.local_name();
                        if key.as_ref() == b"author" {
                            cur_author = attr.unescape_value().unwrap_or_default().into_owned();
                        } else if key.as_ref() == b"id" {
                            cur_id = attr.unescape_value().unwrap_or_default().into_owned();
                        }
                    }
                } else if in_item && lname.as_ref() == b"t" {
                    in_text = true;
                }
            }
            Ok(Event::End(e)) => {
                let lname = e.local_name();
                if lname.as_ref() == b"t" {
                    in_text = false;
                } else if lname.as_ref() == item_local_name && in_item {
                    in_item = false;
                    let trimmed = cur_text.trim();
                    // Word 内部占位分隔脚注（id = -1 / 0）跳过
                    if !trimmed.is_empty() && cur_id != "-1" && cur_id != "0" {
                        if !cur_author.is_empty() {
                            items.push(format!("[{kind_label} · {cur_author}] {trimmed}"));
                        } else {
                            items.push(format!("[{kind_label}] {trimmed}"));
                        }
                    }
                }
            }
            Ok(Event::Text(t)) if in_item && in_text => {
                if let Ok(s) = t.unescape() {
                    cur_text.push_str(&s);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    items
}

fn parse_docx_deleted_revisions(xml: &str) -> Vec<String> {
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut in_del = false;
    let mut in_del_text = false;
    let mut cur_author = String::new();
    let mut cur_text = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let lname = e.local_name();
                if lname.as_ref() == b"del" {
                    in_del = true;
                    cur_author.clear();
                    cur_text.clear();
                    for attr in e.attributes().flatten() {
                        if attr.key.local_name().as_ref() == b"author" {
                            cur_author = attr.unescape_value().unwrap_or_default().into_owned();
                        }
                    }
                } else if in_del && lname.as_ref() == b"delText" {
                    in_del_text = true;
                }
            }
            Ok(Event::End(e)) => {
                let lname = e.local_name();
                if lname.as_ref() == b"delText" {
                    in_del_text = false;
                } else if lname.as_ref() == b"del" && in_del {
                    in_del = false;
                    let trimmed = cur_text.trim();
                    if !trimmed.is_empty() {
                        if !cur_author.is_empty() {
                            out.push(format!("[修订删除 · {cur_author}] {trimmed}"));
                        } else {
                            out.push(format!("[修订删除] {trimmed}"));
                        }
                    }
                }
            }
            Ok(Event::Text(t)) if in_del && in_del_text => {
                if let Ok(s) = t.unescape() {
                    cur_text.push_str(&s);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

fn push_block(blocks: &mut Vec<RichBlock>, section_index: usize, kind: BlockKind, text: String) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let block_index = blocks.len();
    blocks.push(RichBlock {
        block_index,
        section_index,
        kind,
        text: trimmed.to_string(),
    });
}

fn flatten_inlines(inlines: &[InlineContent]) -> String {
    let mut out = String::new();
    for item in inlines {
        match item {
            InlineContent::Text(span) => out.push_str(&span.text),
            InlineContent::LineBreak => out.push('\n'),
            InlineContent::FootnoteRef(f) | InlineContent::EndnoteRef(f) => {
                if let Some(m) = &f.marker {
                    out.push_str(m);
                }
            }
            InlineContent::CommentStart(_) | InlineContent::CommentRef(_) => {}
            _ => {}
        }
    }
    out
}

fn collect_element(element: &Element, section_index: usize, blocks: &mut Vec<RichBlock>) {
    match element {
        Element::Heading(h) => {
            let text = flatten_inlines(&h.content);
            push_block(
                blocks,
                section_index,
                BlockKind::Heading(h.level.clamp(1, 6)),
                text,
            );
        }
        Element::Paragraph(p) => {
            let text = flatten_inlines(&p.content);
            push_block(blocks, section_index, BlockKind::Paragraph, text);
        }
        Element::List(list) => {
            collect_list(list, section_index, 0, blocks);
        }
        Element::Table(table) => {
            for row in &table.rows {
                let mut cell_texts = Vec::with_capacity(row.cells.len());
                for cell in &row.cells {
                    let mut cell_parts = Vec::new();
                    for child in &cell.content {
                        let s = extract_plain_element(child);
                        if !s.is_empty() {
                            cell_parts.push(s);
                        }
                    }
                    cell_texts.push(cell_parts.join(" "));
                }
                let joined = cell_texts.join(" | ");
                push_block(blocks, section_index, BlockKind::TableRow, joined);
            }
        }
        Element::CodeBlock(cb) => {
            push_block(blocks, section_index, BlockKind::Code, cb.content.clone());
        }
        Element::TextBox(tb) => {
            for child in &tb.content {
                collect_element(child, section_index, blocks);
            }
        }
        Element::Footnote(note) | Element::Endnote(note) => {
            for child in &note.content {
                collect_element(child, section_index, blocks);
            }
        }
        Element::Image(_)
        | Element::ThematicBreak
        | Element::PageBreak
        | Element::ColumnBreak
        | Element::Shape(_) => {}
        _ => {}
    }
}

fn collect_list(list: &List, section_index: usize, depth: usize, blocks: &mut Vec<RichBlock>) {
    let indent = "  ".repeat(depth);
    for (idx, item) in list.items.iter().enumerate() {
        let mut parts = Vec::new();
        for child in &item.content {
            let s = extract_plain_element(child);
            if !s.is_empty() {
                parts.push(s);
            }
        }
        let body = parts.join(" ");
        if !body.is_empty() {
            let prefix = if list.ordered {
                format!("{}{}. ", indent, list.start_number.unwrap_or(1) as usize + idx)
            } else {
                format!("{indent}• ")
            };
            push_block(
                blocks,
                section_index,
                BlockKind::ListItem,
                format!("{prefix}{body}"),
            );
        }
        if let Some(nested) = &item.nested {
            collect_list(nested, section_index, depth + 1, blocks);
        }
    }
}

fn extract_plain_element(el: &Element) -> String {
    match el {
        Element::Heading(h) => flatten_inlines(&h.content).trim().to_string(),
        Element::Paragraph(p) => flatten_inlines(&p.content).trim().to_string(),
        Element::CodeBlock(cb) => cb.content.trim().to_string(),
        Element::List(list) => list
            .items
            .iter()
            .map(|it| {
                it.content
                    .iter()
                    .map(extract_plain_element)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("; "),
        Element::Table(t) => t
            .rows
            .iter()
            .map(|r| {
                r.cells
                    .iter()
                    .map(|c| {
                        c.content
                            .iter()
                            .map(extract_plain_element)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Element::TextBox(tb) => tb
            .content
            .iter()
            .map(extract_plain_element)
            .collect::<Vec<_>>()
            .join(" "),
        Element::Footnote(n) | Element::Endnote(n) => n
            .content
            .iter()
            .map(extract_plain_element)
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

/// 从结构化块列表生成统一词元流与逐行视图数据（供 Office、文本和表格跨格式复用）。
pub fn build_tokens_and_lines_from_blocks(
    blocks: &[RichBlock],
) -> (Vec<DocToken>, Vec<TextLine>, usize) {
    let mut tokens = Vec::new();
    let mut lines = Vec::new();

    for block in blocks {
        tokenize_block_text(block.block_index, &block.text, &mut tokens);
        let end = block.text.len();
        tokens.push(DocToken {
            text: "\n".to_string(),
            kind: TokenKind::Whitespace,
            anchor: DocAnchor::BlockSpan {
                block_index: block.block_index,
                byte_start: end,
                byte_end: end,
            },
            style: None,
        });

        for sub_line in block.text.lines() {
            let trimmed = sub_line.trim();
            if !trimmed.is_empty() {
                lines.push(TextLine {
                    location_index: block.section_index,
                    text: trimmed.to_string(),
                    rect: None,
                });
            }
        }
    }

    let total_chars = tokens
        .iter()
        .filter(|t| t.kind != TokenKind::Whitespace)
        .map(|t| t.text.chars().count())
        .sum();

    (tokens, lines, total_chars)
}
