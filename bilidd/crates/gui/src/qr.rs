//! 扫码登录二维码 → PNG data URL（后端渲染，前端不引 qrcode，Web#7）。
//!
//! 流程：session 给出二维码内容 URL（QrLoginFlow::qrcode_url）→ qrcode crate 生成
//! 模块矩阵 → 灰度位图（含 4 模块静区）→ png 编码 → base64 拼 data URL。
//! 固定 240×240 附近的方形图（前端按设计 §4 放 240×240 白卡，深色下强制浅色）。

use base64::Engine;
use qrcode::Color;

use crate::error::{CmdResult, CommandError};

/// 目标二维码像素边长（设计 §4：240×240 固定白卡）。
pub const QR_TARGET_PX: u32 = 240;
/// 静区模块数（二维码规范建议 4）。
const QUIET_MODULES: u32 = 4;
/// 单模块最小像素（打印机/高分屏下仍清晰）。
const MIN_MODULE_PX: u32 = 2;

/// 二维码内容 → PNG data URL（image/png;base64）。
pub fn qr_png_data_url(content: &str) -> CmdResult<String> {
    if content.trim().is_empty() {
        return Err(CommandError::fatal("二维码内容为空，无法渲染"));
    }
    let code = qrcode::QrCode::new(content.as_bytes())
        .map_err(|error| CommandError::fatal(format!("二维码编码失败: {error}")))?;
    let width = code.width() as u32;
    let colors = code.to_colors();
    let modules = width + QUIET_MODULES * 2;
    // 向上取整：保证成品边长不小于目标（前端按 240 卡位渲染，不缩小）。
    let scale = QR_TARGET_PX.div_ceil(modules).max(MIN_MODULE_PX);
    let pixels_per_side = modules * scale;
    let mut bitmap = vec![255u8; (pixels_per_side * pixels_per_side) as usize];
    for y in 0..width {
        for x in 0..width {
            let dark = colors[(y * width + x) as usize] == Color::Dark;
            if !dark {
                continue;
            }
            for dy in 0..scale {
                for dx in 0..scale {
                    let px = QUIET_MODULES + x;
                    let py = QUIET_MODULES + y;
                    let index = ((py * scale + dy) * pixels_per_side + (px * scale + dx)) as usize;
                    bitmap[index] = 0;
                }
            }
        }
    }
    let png_bytes = encode_gray8(&bitmap, pixels_per_side, pixels_per_side)?;
    let base64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    Ok(format!("data:image/png;base64,{base64}"))
}

/// 灰度 8 位 PNG 编码（png crate；行优先无过滤）。
fn encode_gray8(pixels: &[u8], width: u32, height: u32) -> CmdResult<Vec<u8>> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| CommandError::fatal(format!("PNG 编码失败（头）: {error}")))?;
        writer
            .write_image_data(pixels)
            .map_err(|error| CommandError::fatal(format!("PNG 编码失败（数据）: {error}")))?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_data_url(data_url: &str) -> Vec<u8> {
        let payload = data_url
            .strip_prefix("data:image/png;base64,")
            .expect("data URL 前缀");
        base64::engine::general_purpose::STANDARD
            .decode(payload)
            .expect("base64 解码")
    }

    #[test]
    fn renders_valid_png_data_url() {
        let url = qr_png_data_url(
            "https://passport.bilibili.com/h5-app/passport/login/scan?qrcode_key=abc",
        )
        .unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        let bytes = decode_data_url(&url);
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");

        let decoder = png::Decoder::new(std::io::Cursor::new(&bytes));
        let mut reader = decoder.read_info().unwrap();
        let buffer_size = reader.output_buffer_size().expect("PNG 输出缓冲大小");
        let mut buffer = vec![0; buffer_size];
        let info = reader.next_frame(&mut buffer).unwrap();
        assert_eq!(info.width, info.height, "二维码应为方形");
        assert!(info.width >= QR_TARGET_PX, "渲染尺寸不小于目标边长");
        // 有成片黑模块（不是全白图）。
        assert!(buffer.iter().any(|value| *value == 0));
        assert!(buffer.iter().any(|value| *value == 255));
    }

    #[test]
    fn different_content_produces_different_png() {
        let a = decode_data_url(&qr_png_data_url("https://example.invalid/a").unwrap());
        let b = decode_data_url(&qr_png_data_url("https://example.invalid/b").unwrap());
        assert_ne!(a, b);
    }

    #[test]
    fn empty_content_is_rejected() {
        assert!(qr_png_data_url("").is_err());
        assert!(qr_png_data_url("   ").is_err());
    }
}
