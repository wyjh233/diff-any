use std::sync::Arc;

use super::{DocAnchor, DocToken, NormRect, TextStyleMeta, TokenKind};

#[derive(Debug, Clone)]
pub struct MappedChar {
    pub ch: char,
    pub rect: NormRect,
    pub style: Option<Arc<TextStyleMeta>>,
}

/// 将带归一化坐标的字符流切分为词元（汉字按单字、英文/数字按完整词、标点独立）。
pub fn tokenize_mapped_chars(
    page_index: usize,
    chars: &[MappedChar],
    out: &mut Vec<DocToken>,
) {
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i].ch;

        if ch.is_whitespace() {
            let mut text = String::new();
            let mut rect = chars[i].rect;
            while i < chars.len() && chars[i].ch.is_whitespace() {
                text.push(chars[i].ch);
                rect = rect.union(&chars[i].rect);
                i += 1;
            }
            if !out.last().is_some_and(|t| t.kind == TokenKind::Whitespace) {
                let normalized = if text.contains('\n') { "\n" } else { " " };
                out.push(DocToken {
                    text: normalized.to_string(),
                    kind: TokenKind::Whitespace,
                    anchor: DocAnchor::PageRect { page_index, rect },
                    style: None,
                });
            }
            continue;
        }

        if is_cjk_char(ch) {
            out.push(DocToken {
                text: ch.to_string(),
                kind: TokenKind::Word,
                anchor: DocAnchor::PageRect {
                    page_index,
                    rect: chars[i].rect,
                },
                style: chars[i].style.clone(),
            });
            i += 1;
            continue;
        }

        if is_word_core_char(ch) {
            let mut text = String::new();
            let mut rect = chars[i].rect;
            let style = chars[i].style.clone();
            text.push(ch);
            i += 1;

            while i < chars.len() {
                let cur = chars[i].ch;
                if is_word_core_char(cur) {
                    text.push(cur);
                    rect = rect.union(&chars[i].rect);
                    i += 1;
                } else if is_word_internal_joiner(cur, chars.get(i + 1).map(|c| c.ch), &text) {
                    text.push(cur);
                    rect = rect.union(&chars[i].rect);
                    i += 1;
                } else {
                    break;
                }
            }

            out.push(DocToken {
                text,
                kind: TokenKind::Word,
                anchor: DocAnchor::PageRect { page_index, rect },
                style,
            });
            continue;
        }

        let kind = if is_punctuation_or_symbol(ch) {
            TokenKind::Punctuation
        } else {
            TokenKind::Word
        };
        out.push(DocToken {
            text: ch.to_string(),
            kind,
            anchor: DocAnchor::PageRect {
                page_index,
                rect: chars[i].rect,
            },
            style: chars[i].style.clone(),
        });
        i += 1;
    }
}

/// 将结构化文本块中的字符串切分为带精确 UTF-8 字节区间锚点的词元。
pub fn tokenize_block_text(
    block_index: usize,
    text: &str,
    out: &mut Vec<DocToken>,
) {
    let indexed: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;

    while i < indexed.len() {
        let (byte_start, ch) = indexed[i];

        if ch.is_whitespace() {
            let mut has_newline = ch == '\n';
            let mut end = byte_start + ch.len_utf8();
            i += 1;
            while i < indexed.len() && indexed[i].1.is_whitespace() {
                if indexed[i].1 == '\n' {
                    has_newline = true;
                }
                end = indexed[i].0 + indexed[i].1.len_utf8();
                i += 1;
            }
            if !out.last().is_some_and(|t| t.kind == TokenKind::Whitespace) {
                out.push(DocToken {
                    text: if has_newline { "\n" } else { " " }.to_string(),
                    kind: TokenKind::Whitespace,
                    anchor: DocAnchor::BlockSpan {
                        block_index,
                        byte_start,
                        byte_end: end,
                    },
                    style: None,
                });
            }
            continue;
        }

        if is_cjk_char(ch) {
            let byte_end = byte_start + ch.len_utf8();
            out.push(DocToken {
                text: ch.to_string(),
                kind: TokenKind::Word,
                anchor: DocAnchor::BlockSpan {
                    block_index,
                    byte_start,
                    byte_end,
                },
                style: None,
            });
            i += 1;
            continue;
        }

        if is_word_core_char(ch) {
            let mut word = String::new();
            let mut byte_end = byte_start + ch.len_utf8();
            word.push(ch);
            i += 1;

            while i < indexed.len() {
                let (bpos, cur) = indexed[i];
                if is_word_core_char(cur)
                    || is_word_internal_joiner(cur, indexed.get(i + 1).map(|x| x.1), &word)
                {
                    word.push(cur);
                    byte_end = bpos + cur.len_utf8();
                    i += 1;
                } else {
                    break;
                }
            }

            out.push(DocToken {
                text: word,
                kind: TokenKind::Word,
                anchor: DocAnchor::BlockSpan {
                    block_index,
                    byte_start,
                    byte_end,
                },
                style: None,
            });
            continue;
        }

        let byte_end = byte_start + ch.len_utf8();
        let kind = if is_punctuation_or_symbol(ch) {
            TokenKind::Punctuation
        } else {
            TokenKind::Word
        };
        out.push(DocToken {
            text: ch.to_string(),
            kind,
            anchor: DocAnchor::BlockSpan {
                block_index,
                byte_start,
                byte_end,
            },
            style: None,
        });
        i += 1;
    }
}

pub fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0xAC00..=0xD7AF
            | 0x20000..=0x2A6DF
    )
}

fn is_word_core_char(ch: char) -> bool {
    !is_cjk_char(ch) && (ch.is_alphanumeric() || ch == '_')
}

fn is_decimal_digit(c: char) -> bool {
    c.is_ascii_digit() || ('０'..='９').contains(&c)
}

fn is_word_internal_joiner(ch: char, next: Option<char>, current_word: &str) -> bool {
    let Some(next_ch) = next else {
        return false;
    };
    let prev_is_digit = current_word.chars().last().is_some_and(is_decimal_digit);
    match ch {
        '.' | ',' | '．' | '，' => prev_is_digit && is_decimal_digit(next_ch),
        '-' | '\'' | '’' => is_word_core_char(next_ch),
        _ => false,
    }
}

pub fn is_punctuation_or_symbol(ch: char) -> bool {
    ch.is_ascii_punctuation()
        || matches!(
            ch,
            '，' | '。'
                | '、'
                | '；'
                | '：'
                | '？'
                | '！'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '（'
                | '）'
                | '【'
                | '】'
                | '《'
                | '》'
                | '—'
                | '…'
                | '·'
                | '「'
                | '」'
                | '『'
                | '』'
                | '¥'
                | '￥'
                | '€'
                | '£'
                | '§'
                | '•'
                | '–'
        )
}

/// 将按页提取的词元聚合成可读文本行。
pub fn build_visual_lines(page_index: usize, tokens: &[DocToken]) -> Vec<super::TextLine> {
    let mut lines: Vec<super::TextLine> = Vec::new();
    let mut current_idx: Option<usize> = None;

    for token in tokens {
        let DocAnchor::PageRect { rect, .. } = token.anchor else {
            continue;
        };
        if token.kind == TokenKind::Whitespace && token.text == "\n" {
            current_idx = None;
            continue;
        }

        let need_new_line = match current_idx {
            None => true,
            Some(idx) => {
                let line_rect = lines[idx].rect.unwrap_or(rect);
                let max_h = line_rect.h.max(rect.h).max(0.006);
                (line_rect.center_y() - rect.center_y()).abs() > max_h * 0.65
            }
        };

        if need_new_line {
            lines.push(super::TextLine {
                location_index: page_index,
                text: String::new(),
                rect: Some(rect),
            });
            current_idx = Some(lines.len() - 1);
        }

        let idx = current_idx.unwrap();
        let line = &mut lines[idx];
        line.rect = Some(line.rect.map_or(rect, |r| r.union(&rect)));
        if token.kind == TokenKind::Whitespace {
            if !line.text.is_empty() && !line.text.ends_with(' ') {
                line.text.push(' ');
            }
        } else {
            line.text.push_str(&token.text);
        }
    }

    for line in &mut lines {
        line.text = line.text.trim().to_string();
    }
    lines.retain(|l| !l.text.is_empty());
    lines
}
