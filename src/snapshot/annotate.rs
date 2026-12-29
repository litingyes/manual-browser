use std::io::Cursor;

use png::{ColorType, Transformations};

use crate::error::{AppError, ErrorCode};
use crate::snapshot::font::{GLYPH_H, GLYPH_W, glyph_rows};
use crate::snapshot::tree::RefEntry;

const PALETTE: &[[u8; 3]] = &[
    [217, 56, 41],  // crimson
    [31, 111, 235], // cobalt
    [26, 127, 55],  // emerald
    [181, 71, 8],   // amber
    [122, 62, 200], // violet
    [14, 124, 134], // teal
];

/// Renders DPR-scaled bounding boxes and `@eN` badge labels directly onto an in-memory PNG buffer.
///
/// Zero CSS or DOM nodes are injected into the browser page.
pub fn annotate_png(png_bytes: &[u8], refs: &[RefEntry], dpr: f64) -> Result<Vec<u8>, AppError> {
    let scale_dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let (width, height, mut rgba) = decode_to_rgba(png_bytes)?;

    let w_i64 = width as i64;
    let h_i64 = height as i64;
    let stroke = (scale_dpr.round() as i64).clamp(1, 3);
    let glyph_scale = (scale_dpr.round() as i64).clamp(1, 3);

    for (idx, entry) in refs.iter().enumerate() {
        let Some(rect) = entry.viewport_box else {
            continue;
        };
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.width.is_finite()
            || !rect.height.is_finite()
            || rect.width <= 0.0
            || rect.height <= 0.0
        {
            continue;
        }

        let x0 = (rect.x * scale_dpr).round() as i64;
        let y0 = (rect.y * scale_dpr).round() as i64;
        let x1 = ((rect.x + rect.width) * scale_dpr).round() as i64;
        let y1 = ((rect.y + rect.height) * scale_dpr).round() as i64;

        if x1 <= 0 || y1 <= 0 || x0 >= w_i64 || y0 >= h_i64 || x1 <= x0 || y1 <= y0 {
            continue;
        }

        let color = PALETTE[idx % PALETTE.len()];
        let mut canvas = Canvas {
            rgba: &mut rgba,
            width,
            height,
        };
        canvas.draw_rect_outline(x0, y0, x1, y1, stroke, color);
        canvas.draw_badge(x0, y0, &entry.ref_id, glyph_scale, color);
    }

    encode_rgba_png(width, height, &rgba)
}

fn decode_to_rgba(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), AppError> {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| {
        AppError::new(
            ErrorCode::CdpError,
            format!("failed to decode PNG header for annotation: {e}"),
        )
    })?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).map_err(|e| {
        AppError::new(
            ErrorCode::CdpError,
            format!("failed to decode PNG frame for annotation: {e}"),
        )
    })?;
    let bytes = &buf[..info.buffer_size()];
    let pixel_count = (info.width as usize)
        .checked_mul(info.height as usize)
        .ok_or_else(|| AppError::new(ErrorCode::CdpError, "PNG dimensions overflow"))?;
    let mut rgba = vec![0u8; pixel_count * 4];

    match info.color_type {
        ColorType::Rgba => {
            let len = rgba.len();
            if bytes.len() < len {
                return Err(AppError::new(
                    ErrorCode::CdpError,
                    "truncated RGBA PNG pixel buffer",
                ));
            }
            rgba.copy_from_slice(&bytes[..len]);
        }
        ColorType::Rgb => {
            for (i, chunk) in bytes.chunks_exact(3).take(pixel_count).enumerate() {
                let dst = i * 4;
                rgba[dst] = chunk[0];
                rgba[dst + 1] = chunk[1];
                rgba[dst + 2] = chunk[2];
                rgba[dst + 3] = 255;
            }
        }
        ColorType::GrayscaleAlpha => {
            for (i, chunk) in bytes.chunks_exact(2).take(pixel_count).enumerate() {
                let dst = i * 4;
                rgba[dst] = chunk[0];
                rgba[dst + 1] = chunk[0];
                rgba[dst + 2] = chunk[0];
                rgba[dst + 3] = chunk[1];
            }
        }
        ColorType::Grayscale => {
            for (i, &g) in bytes.iter().take(pixel_count).enumerate() {
                let dst = i * 4;
                rgba[dst] = g;
                rgba[dst + 1] = g;
                rgba[dst + 2] = g;
                rgba[dst + 3] = 255;
            }
        }
        ColorType::Indexed => {
            return Err(AppError::new(
                ErrorCode::CdpError,
                "indexed PNG was not expanded to RGB/RGBA",
            ));
        }
    }

    Ok((info.width, info.height, rgba))
}

fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, AppError> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| {
            AppError::new(
                ErrorCode::CdpError,
                format!("failed to write annotated PNG header: {e}"),
            )
        })?;
        writer.write_image_data(rgba).map_err(|e| {
            AppError::new(
                ErrorCode::CdpError,
                format!("failed to encode annotated PNG data: {e}"),
            )
        })?;
    }
    Ok(out)
}

struct Canvas<'a> {
    rgba: &'a mut [u8],
    width: u32,
    height: u32,
}

impl Canvas<'_> {
    fn set_pixel(&mut self, x: i64, y: i64, rgb: [u8; 3]) {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.rgba[idx] = rgb[0];
        self.rgba[idx + 1] = rgb[1];
        self.rgba[idx + 2] = rgb[2];
        self.rgba[idx + 3] = 255;
    }

    fn fill_rect(&mut self, x0: i64, y0: i64, x1: i64, y1: i64, rgb: [u8; 3]) {
        let sx = x0.max(0);
        let sy = y0.max(0);
        let ex = x1.min(self.width as i64);
        let ey = y1.min(self.height as i64);
        for y in sy..ey {
            for x in sx..ex {
                self.set_pixel(x, y, rgb);
            }
        }
    }

    fn draw_rect_outline(&mut self, x0: i64, y0: i64, x1: i64, y1: i64, stroke: i64, rgb: [u8; 3]) {
        let t = stroke.min((x1 - x0).max(1)).min((y1 - y0).max(1));
        // Top and bottom edges.
        self.fill_rect(x0, y0, x1, y0 + t, rgb);
        self.fill_rect(x0, y1 - t, x1, y1, rgb);
        // Left and right edges.
        self.fill_rect(x0, y0, x0 + t, y1, rgb);
        self.fill_rect(x1 - t, y0, x1, y1, rgb);
    }

    fn draw_badge(&mut self, anchor_x: i64, anchor_y: i64, label: &str, scale: i64, bg: [u8; 3]) {
        if label.is_empty() {
            return;
        }
        let char_count = label.chars().count() as i64;
        let pad = scale;
        let spacing = scale;
        let text_w = char_count * (GLYPH_W as i64) * scale + (char_count - 1).max(0) * spacing;
        let text_h = (GLYPH_H as i64) * scale;
        let badge_w = text_w + pad * 2;
        let badge_h = text_h + pad * 2;

        let max_x = (self.width as i64 - badge_w).max(0);
        let badge_x = anchor_x.clamp(0, max_x);
        let badge_y = if anchor_y >= badge_h {
            anchor_y - badge_h
        } else {
            anchor_y.clamp(0, (self.height as i64 - badge_h).max(0))
        };

        self.fill_rect(badge_x, badge_y, badge_x + badge_w, badge_y + badge_h, bg);

        let mut cursor_x = badge_x + pad;
        let text_y = badge_y + pad;
        let fg = [255, 255, 255];

        for ch in label.chars() {
            let rows = glyph_rows(ch);
            for (ry, bits) in rows.iter().enumerate() {
                for rx in 0..GLYPH_W {
                    let mask = 1u8 << (GLYPH_W - 1 - rx);
                    if bits & mask != 0 {
                        let px = cursor_x + (rx as i64) * scale;
                        let py = text_y + (ry as i64) * scale;
                        self.fill_rect(px, py, px + scale, py + scale, fg);
                    }
                }
            }
            cursor_x += (GLYPH_W as i64) * scale + spacing;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::human::Rect;
    use crate::snapshot::tree::RefKey;

    fn solid_white_png(width: u32, height: u32) -> Vec<u8> {
        let rgba = vec![255u8; (width as usize) * (height as usize) * 4];
        encode_rgba_png(width, height, &rgba).unwrap()
    }

    fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
        [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
    }

    #[test]
    fn test_annotate_png_scales_by_dpr() {
        let input = solid_white_png(200, 200);
        let refs = vec![RefEntry {
            ref_id: "@e1".to_string(),
            key: RefKey {
                session_id: "sess-main".to_string(),
                frame_id: "frame-main".to_string(),
                backend_dom_node_id: 1,
            },
            role: "button".to_string(),
            name: "Submit".to_string(),
            value: None,
            viewport_box: Some(Rect {
                x: 10.0,
                y: 10.0,
                width: 40.0,
                height: 20.0,
            }),
            input_type: None,
        }];

        let output = annotate_png(&input, &refs, 2.0).unwrap();
        let (w, h, rgba) = decode_to_rgba(&output).unwrap();
        assert_eq!((w, h), (200, 200));

        let border_px = pixel_at(&rgba, w, 20, 20);
        assert_ne!(
            border_px,
            [255, 255, 255, 255],
            "physical border pixel (20, 20) should be painted"
        );

        let outside_px = pixel_at(&rgba, w, 10, 10);
        assert_eq!(
            outside_px,
            [255, 255, 255, 255],
            "physical pixel (10, 10) should remain untouched white"
        );
    }

    #[test]
    fn test_annotate_png_rejects_corrupt_bytes() {
        let err = annotate_png(b"not-a-png", &[], 1.0).unwrap_err();
        assert_eq!(err.code, ErrorCode::CdpError);
    }
}
