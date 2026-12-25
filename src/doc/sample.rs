use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Context as _, Result};
use pdf_oxide::writer::{DocumentBuilder, EmbeddedFont, PageSize};

use super::pdf::find_system_cjk_fonts;

static SAMPLE_GEN_LOCK: Mutex<()> = Mutex::new(());

/// 生成一对内置示例 PDF（旧版草案 vs 修订定稿），仅供自动化单元测试使用。
/// 使用进程内互斥锁与原子重命名，彻底避免并行测试同时覆写同一路径引发的半截文件读取竞态。
pub fn generate_sample_pdfs() -> Result<(PathBuf, PathBuf)> {
    let _guard = SAMPLE_GEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join("diff-any-samples");
    std::fs::create_dir_all(&dir).context("无法创建示例 PDF 目录")?;

    let left_path = dir.join("项目技术服务协议_V1草案.pdf");
    let right_path = dir.join("项目技术服务协议_V2修订版.pdf");
    if left_path.exists() && right_path.exists() {
        return Ok((left_path, right_path));
    }

    let cjk_font_bytes = load_complete_cjk_ttf_bytes();

    let left_bytes = build_sample_document(true, cjk_font_bytes.as_deref())?;
    let right_bytes = build_sample_document(false, cjk_font_bytes.as_deref())?;

    let tmp_left = dir.join(format!(".v1_{}.tmp", std::process::id()));
    let tmp_right = dir.join(format!(".v2_{}.tmp", std::process::id()));
    std::fs::write(&tmp_left, left_bytes)
        .with_context(|| format!("写入示例文件失败: {}", tmp_left.display()))?;
    std::fs::write(&tmp_right, right_bytes)
        .with_context(|| format!("写入示例文件失败: {}", tmp_right.display()))?;
    std::fs::rename(&tmp_left, &left_path)
        .with_context(|| format!("原子重命名示例文件失败: {}", left_path.display()))?;
    std::fs::rename(&tmp_right, &right_path)
        .with_context(|| format!("原子重命名示例文件失败: {}", right_path.display()))?;

    Ok((left_path, right_path))
}

pub fn load_complete_cjk_ttf_bytes() -> Option<Vec<u8>> {
    for path in find_system_cjk_fonts() {
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        let ttf_bytes = if raw.starts_with(b"ttcf") {
            extract_ttc_face(&raw, 0)?
        } else {
            raw
        };

        if let Ok(font) = EmbeddedFont::from_data(Some("CJKBody".to_string()), ttf_bytes.clone()) {
            let has_all = ['A', 'z', '0', '9', '%', '.', '中', '文', '协', '议']
                .into_iter()
                .all(|ch| font.glyph_id(ch as u32).is_some());
            if has_all {
                return Some(ttf_bytes);
            }
        }
    }
    None
}

fn extract_ttc_face(ttc: &[u8], face_index: usize) -> Option<Vec<u8>> {
    if ttc.len() < 16 || &ttc[0..4] != b"ttcf" {
        return None;
    }
    let num_fonts = u32::from_be_bytes(ttc[8..12].try_into().ok()?) as usize;
    if face_index >= num_fonts {
        return None;
    }
    let offset_pos = 12 + face_index * 4;
    let sfnt_offset =
        u32::from_be_bytes(ttc.get(offset_pos..offset_pos + 4)?.try_into().ok()?) as usize;
    let sfnt_header = ttc.get(sfnt_offset..sfnt_offset + 12)?;
    let num_tables = u16::from_be_bytes([sfnt_header[4], sfnt_header[5]]) as usize;
    if num_tables == 0 {
        return None;
    }

    let dir_start = sfnt_offset + 12;
    let dir_end = dir_start + num_tables * 16;
    let table_dir = ttc.get(dir_start..dir_end)?;

    let mut out = Vec::with_capacity(ttc.len() / num_fonts.max(1));
    out.extend_from_slice(sfnt_header);

    let mut next_data_offset = 12 + num_tables * 16;
    let mut table_slices: Vec<&[u8]> = Vec::with_capacity(num_tables);

    for i in 0..num_tables {
        let entry = &table_dir[i * 16..(i + 1) * 16];
        let tag = &entry[0..4];
        let checksum = &entry[4..8];
        let old_offset = u32::from_be_bytes(entry[8..12].try_into().ok()?) as usize;
        let length = u32::from_be_bytes(entry[12..16].try_into().ok()?) as usize;
        let data = ttc.get(old_offset..old_offset + length)?;

        out.extend_from_slice(tag);
        out.extend_from_slice(checksum);
        out.extend_from_slice(&(next_data_offset as u32).to_be_bytes());
        out.extend_from_slice(&(length as u32).to_be_bytes());

        table_slices.push(data);
        next_data_offset += (length + 3) & !3;
    }

    for data in table_slices {
        out.extend_from_slice(data);
        let pad = (4 - (data.len() % 4)) % 4;
        for _ in 0..pad {
            out.push(0);
        }
    }

    Some(out)
}

fn build_sample_document(is_v1: bool, cjk_ttf_bytes: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut builder = DocumentBuilder::new()
        .title(if is_v1 {
            "项目技术服务协议 V1 草案"
        } else {
            "项目技术服务协议 V2 修订版"
        })
        .author("diff-any");

    let (font_name, use_chinese) = if let Some(bytes) = cjk_ttf_bytes {
        match EmbeddedFont::from_data(Some("CJKBody".to_string()), bytes.to_vec()) {
            Ok(font) => {
                builder = builder.register_embedded_font("CJKBody", font);
                ("CJKBody", true)
            }
            Err(_) => ("Helvetica", false),
        }
    } else {
        ("Helvetica", false)
    };

    if use_chinese {
        build_chinese_pages(&mut builder, font_name, is_v1);
    } else {
        build_english_pages(&mut builder, font_name, is_v1);
    }

    builder
        .build()
        .map_err(|err| anyhow::anyhow!("生成示例 PDF 失败: {err}"))
}

fn build_chinese_pages(builder: &mut DocumentBuilder, font: &str, is_v1: bool) {
    let mut p1 = builder.page(PageSize::A4);
    p1 = p1
        .font(font, 18.0)
        .at(56.0, 775.0)
        .text(if is_v1 {
            "智能文档校对平台技术服务协议（V1.0 草案）"
        } else {
            "智能文档校对平台技术服务协议（V2.0 修订定稿）"
        })
        .font(font, 10.5)
        .at(56.0, 745.0)
        .text(if is_v1 {
            "协议编号：DA-2026-0108    签署日期：2026年10月15日    版本状态：初稿"
        } else {
            "协议编号：DA-2026-0108    签署日期：2026年12月25日    版本状态：终审版"
        })
        .line(56.0, 732.0, 539.0, 732.0)
        .font(font, 13.0)
        .at(56.0, 702.0)
        .text("第一条  服务范围与交付目标")
        .font(font, 11.0)
        .at(56.0, 678.0)
        .text("1.1 乙方负责为甲方开发并部署基于 Rust 与 GPUI Kit 的桌面端文档校对系统。")
        .at(56.0, 650.0)
        .text(if is_v1 {
            "1.2 本项目技术服务总费用为人民币 ¥128,000.00 元，30 个工作日内结算。"
        } else {
            "1.2 本项目技术服务总费用调整为人民币 ¥156,800.00 元，15 个工作日内结算。"
        })
        .font(font, 9.5)
        .at(260.0, 44.0)
        .text("第 1 页 / 共 2 页");
    p1.done();

    let mut p2 = builder.page(PageSize::A4);
    p2 = p2
        .font(font, 13.0)
        .at(56.0, 775.0)
        .text("第二条  交付指标与违约责任")
        .font(font, 11.0)
        .at(56.0, 745.0)
        .text(if is_v1 {
            "2.1 交付版本 v2.1，抽取准确率不低于 95%，内存低于 512MB。"
        } else {
            "2.1 交付版本 v2.4，抽取准确率不低于 99.5%，内存低于 256MB。"
        })
        .at(56.0, 715.0)
        .text(if is_v1 {
            "2.2 争议提交北京仲裁委员会按现行规则仲裁。"
        } else {
            "2.2 争议提交上海国际经济贸易仲裁委员会按现行规则仲裁。"
        })
        .font(font, 9.5)
        .at(260.0, 44.0)
        .text("第 2 页 / 共 2 页");
    p2.done();
}

fn build_english_pages(builder: &mut DocumentBuilder, font: &str, is_v1: bool) {
    let mut p1 = builder.page(PageSize::A4);
    p1 = p1
        .font(font, 18.0)
        .at(56.0, 775.0)
        .text(if is_v1 {
            "Software Service Agreement (Draft v1.0)"
        } else {
            "Software Service Agreement (Final v2.0)"
        })
        .font(font, 11.0)
        .at(56.0, 730.0)
        .text(if is_v1 {
            "1. Total fee is $128,000.00 payable within 30 business days."
        } else {
            "1. Total fee is $156,800.00 payable within 15 business days."
        });
    p1.done();

    let mut p2 = builder.page(PageSize::A4);
    p2 = p2
        .font(font, 11.0)
        .at(56.0, 760.0)
        .text(if is_v1 {
            "2. Delivery version v2.1 with accuracy >= 95%."
        } else {
            "2. Delivery version v2.4 with accuracy >= 99.5%."
        });
    p2.done();
}
