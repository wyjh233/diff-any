use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use super::office::build_tokens_and_lines_from_blocks;
use super::{BlockKind, DocFormat, DocPayload, LoadedDocument, RichBlock};

/// 读取文本字节并自动识别 UTF-8 / UTF-16 BOM / GB18030 中文编码。
pub fn decode_text_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_string();
    }
    let (cow, _, _) = encoding_rs::GB18030.decode(bytes);
    cow.into_owned()
}

/// 加载 Markdown / HTML / 纯文本 / 代码文件为结构化块与统一词元流。
pub fn load_text_document(path: &Path, format: DocFormat) -> Result<LoadedDocument> {
    let bytes =
        std::fs::read(path).with_context(|| format!("无法读取文本文件: {}", path.display()))?;
    let raw = decode_text_bytes(&bytes);
    let display_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("文本文件")
        .to_string();
    Ok(build_text_document(
        path.to_path_buf(),
        display_name,
        format,
        &raw,
    ))
}

/// 从内存字符串（例如系统剪贴板文本 `Ctrl+V`）即时构建文本文档。
pub fn load_memory_text(display_name: String, raw: String) -> LoadedDocument {
    build_text_document(
        PathBuf::from(&display_name),
        display_name,
        DocFormat::Text,
        &raw,
    )
}

fn build_text_document(
    path: PathBuf,
    display_name: String,
    format: DocFormat,
    raw: &str,
) -> LoadedDocument {
    let content = if format == DocFormat::Html {
        strip_html_to_text(raw)
    } else {
        raw.to_string()
    };

    let mut blocks = Vec::new();
    let mut in_code_fence = false;
    let mut code_buf = String::new();

    for line in content.lines() {
        let trimmed_end = line.trim_end_matches('\r');

        if format == DocFormat::Markdown && trimmed_end.trim_start().starts_with("```") {
            if in_code_fence {
                if !code_buf.trim().is_empty() {
                    let idx = blocks.len();
                    blocks.push(RichBlock {
                        block_index: idx,
                        section_index: 0,
                        kind: BlockKind::Code,
                        text: code_buf.trim_end().to_string(),
                    });
                }
                code_buf.clear();
                in_code_fence = false;
            } else {
                in_code_fence = true;
            }
            continue;
        }

        if in_code_fence {
            code_buf.push_str(trimmed_end);
            code_buf.push('\n');
            continue;
        }

        let trimmed = trimmed_end.trim();
        if trimmed.is_empty() {
            continue;
        }

        let (kind, text) = if format == DocFormat::Markdown {
            if let Some((lvl, heading_text)) = parse_md_heading(trimmed) {
                (BlockKind::Heading(lvl), heading_text.to_string())
            } else if trimmed.starts_with("- ")
                || trimmed.starts_with("* ")
                || trimmed.starts_with("+ ")
            {
                (BlockKind::ListItem, format!("• {}", trimmed[2..].trim()))
            } else if trimmed.starts_with('|') && trimmed.ends_with('|') {
                (BlockKind::TableRow, trimmed.to_string())
            } else {
                (BlockKind::Paragraph, trimmed.to_string())
            }
        } else {
            (BlockKind::Paragraph, trimmed_end.to_string())
        };

        let idx = blocks.len();
        blocks.push(RichBlock {
            block_index: idx,
            section_index: 0,
            kind,
            text,
        });
    }

    if in_code_fence && !code_buf.trim().is_empty() {
        let idx = blocks.len();
        blocks.push(RichBlock {
            block_index: idx,
            section_index: 0,
            kind: BlockKind::Code,
            text: code_buf.trim_end().to_string(),
        });
    }

    let (tokens, lines, total_chars) = build_tokens_and_lines_from_blocks(&blocks);

    LoadedDocument {
        path,
        display_name,
        format,
        payload: DocPayload::RichBlocks { blocks },
        tokens,
        lines,
        total_chars,
        ocr_pages: Vec::new(),
        warnings: Vec::new(),
    }
}

fn parse_md_heading(line: &str) -> Option<(u8, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        Some((hashes as u8, line[hashes + 1..].trim()))
    } else {
        None
    }
}

/// 轻量提取 HTML 可见正文（跳过 `<script>` / `<style>` 块，按块级标签换行）。
fn strip_html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let bytes = html.as_bytes();
    let mut i = 0;
    let mut skip_until: Option<&str> = None;

    while i < bytes.len() {
        if let Some(end_tag) = skip_until {
            if html[i..].to_lowercase().starts_with(end_tag) {
                i += end_tag.len();
                skip_until = None;
            } else {
                i += html[i..].chars().next().map_or(1, char::len_utf8);
            }
            continue;
        }

        if bytes[i] == b'<' {
            if let Some(close_rel) = html[i..].find('>') {
                let tag_raw = &html[i + 1..i + close_rel];
                let tag_lower = tag_raw.trim().to_lowercase();
                if tag_lower.starts_with("script") {
                    skip_until = Some("</script>");
                } else if tag_lower.starts_with("style") {
                    skip_until = Some("</style>");
                } else if matches!(
                    tag_lower.split_whitespace().next().unwrap_or(""),
                    "p" | "/p"
                        | "div"
                        | "/div"
                        | "br"
                        | "br/"
                        | "li"
                        | "/li"
                        | "tr"
                        | "/tr"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "/h1"
                        | "/h2"
                        | "/h3"
                        | "/h4"
                        | "/h5"
                        | "/h6"
                ) {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                } else if matches!(tag_lower.as_str(), "td" | "th") {
                    out.push_str(" | ");
                }
                i += close_rel + 1;
                continue;
            }
        }

        let ch = html[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}
