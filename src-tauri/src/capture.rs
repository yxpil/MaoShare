//! 桌面屏幕采集：优先主显示器，缩放后编码为 JPEG，供 WebView canvas 推流。

use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, RgbaImage};
use std::io::Cursor;
use xcap::Monitor;

pub fn capture_primary_jpeg() -> Result<String, String> {
    let monitors = Monitor::all().map_err(|e| format!("无法读取显示器列表: {e}"))?;
    let monitor = monitors
        .into_iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .or_else(|| Monitor::all().ok().and_then(|m| m.into_iter().next()))
        .ok_or_else(|| "没有可采集的显示器".to_string())?;
    let name = monitor.name().unwrap_or_else(|_| "未知显示器".to_string());
    let rgba = monitor
        .capture_image()
        .map_err(|e| format!("屏幕采集失败（{name}），请检查系统屏幕录制权限: {e}"))?;
    let image = downscale(rgba);
    let mut jpeg = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut jpeg, 72)
        .encode_image(&image)
        .map_err(|e| format!("画面编码失败: {e}"))?;
    Ok(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(jpeg.into_inner())
    ))
}

fn downscale(rgba: RgbaImage) -> DynamicImage {
    let (width, height) = rgba.dimensions();
    if width <= 1600 {
        return DynamicImage::ImageRgba8(rgba);
    }
    let height = ((height as f64 * 1600.0 / width as f64).round() as u32).max(1);
    DynamicImage::ImageRgba8(rgba).resize(1600, height, image::imageops::FilterType::Triangle)
}
