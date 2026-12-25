use anyhow::{Context as _, Result, anyhow};
use arboard::Clipboard;
use image::{DynamicImage, RgbaImage};

/// 从系统剪贴板读取到的可比对内容（优先识别图像，其次纯文本）。
pub enum ClipboardContent {
    Image(DynamicImage),
    Text(String),
}

/// 读取当前系统剪贴板中的图像或文本内容（支持截图直接 OCR 比对或文本直贴比对）。
pub fn read_clipboard_content() -> Result<ClipboardContent> {
    let mut clipboard = Clipboard::new().context("无法访问系统剪贴板")?;

    if let Ok(img_data) = clipboard.get_image() {
        let w = img_data.width as u32;
        let h = img_data.height as u32;
        if w > 0 && h > 0 {
            if let Some(rgba) = RgbaImage::from_raw(w, h, img_data.bytes.into_owned()) {
                return Ok(ClipboardContent::Image(DynamicImage::ImageRgba8(rgba)));
            }
        }
    }

    if let Ok(text) = clipboard.get_text() {
        if !text.trim().is_empty() {
            return Ok(ClipboardContent::Text(text));
        }
    }

    Err(anyhow!("剪贴板中没有可用的图片或非空文本"))
}

/// 将文本写入系统剪贴板（用于一键复制差异原文/修订文）。
pub fn write_clipboard_text(text: &str) -> Result<()> {
    let mut clipboard = Clipboard::new().context("无法访问系统剪贴板")?;
    clipboard
        .set_text(text.to_string())
        .context("写入系统剪贴板失败")
}
