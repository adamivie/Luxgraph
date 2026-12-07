//! Spatial PNG previews of the master frame for `render-frames` (front view: world x to the
//! right, y up), plus the raw wire-byte dump format.
//!
//! The preview shows the *look* (linear master frame, explicit white added to RGB, clipped to
//! [0, 1] and sRGB-encoded for a monitor); the raw dump shows what goes on the wire.

use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::Path;

use lux_graph::FrameRef;
use lux_stage::LayoutJson;

use crate::engine::EngineError;
use crate::show::CompiledShow;

/// Image margin in pixels.
const MARGIN: f32 = 8.0;
/// Largest dot radius in pixels.
const MAX_DOT_RADIUS: f32 = 12.0;

/// sRGB transfer function of one linear value, clipped to [0, 1], as 8 bits.
#[must_use]
pub fn linear_to_srgb8(v: f32) -> u8 {
    let v = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let s = if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

/// Display colours of the master frame (`len` pixels).
#[must_use]
pub fn display_colors(frame: &FrameRef<'_>, len: usize) -> Vec<[u8; 3]> {
    (0..len)
        .map(|i| {
            let at = |p: &[f32]| p.get(i).copied().unwrap_or(0.0);
            let w = at(frame.w);
            [
                linear_to_srgb8(at(frame.r) + w),
                linear_to_srgb8(at(frame.g) + w),
                linear_to_srgb8(at(frame.b) + w),
            ]
        })
        .collect()
}

/// Rasterizes `colors` at the layout positions into a `size × size` RGB8 image.
#[must_use]
pub fn rasterize(layout: &LayoutJson, colors: &[[u8; 3]], size: u32) -> Vec<u8> {
    let size = size.max(1);
    let s = size as usize;
    let mut img = vec![0u8; s * s * 3];
    let n = layout.pos.len().min(colors.len());
    if n == 0 {
        return img;
    }
    let (mut min, mut max) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for p in layout.pos.iter().take(n) {
        if p[0].is_finite() && p[1].is_finite() {
            min = [min[0].min(p[0]), min[1].min(p[1])];
            max = [max[0].max(p[0]), max[1].max(p[1])];
        }
    }
    if !min[0].is_finite() {
        return img;
    }
    let span = (max[0] - min[0]).max(max[1] - min[1]).max(1e-6);
    let usable = (size as f32 - 2.0 * MARGIN).max(1.0);
    let scale = usable / span;
    // Centre the occupied box.
    let off_x = MARGIN + (usable - (max[0] - min[0]) * scale) * 0.5;
    let off_y = MARGIN + (usable - (max[1] - min[1]) * scale) * 0.5;
    let map = |p: [f32; 3]| -> Option<(f32, f32)> {
        (p[0].is_finite() && p[1].is_finite()).then(|| {
            (
                off_x + (p[0] - min[0]) * scale,
                // Image rows grow downwards; world y grows upwards.
                size as f32 - off_y - (p[1] - min[1]) * scale,
            )
        })
    };
    // Dot radius: half the typical spacing (area-based for 2-D layouts, length-based for lines).
    let (w, h) = ((max[0] - min[0]) * scale, (max[1] - min[1]) * scale);
    let spacing = if w > 1.0 && h > 1.0 {
        (w * h / n as f32).sqrt()
    } else {
        w.max(h) / (n as f32 - 1.0).max(1.0)
    };
    let r = (spacing * 0.45).clamp(1.0, MAX_DOT_RADIUS);
    let r2 = r * r;
    for (p, c) in layout.pos.iter().zip(colors).take(n) {
        let Some((cx, cy)) = map(*p) else {
            continue;
        };
        let x0 = (cx - r).floor().max(0.0) as usize;
        let y0 = (cy - r).floor().max(0.0) as usize;
        let x1 = ((cx + r).ceil().max(0.0) as usize).min(s - 1);
        let y1 = ((cy + r).ceil().max(0.0) as usize).min(s - 1);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                if dx * dx + dy * dy <= r2 {
                    let i = (y * s + x) * 3;
                    if let Some(px) = img.get_mut(i..i + 3) {
                        px.copy_from_slice(c);
                    }
                }
            }
        }
    }
    img
}

/// Writes a spatial PNG preview of `frame`.
///
/// # Errors
/// [`EngineError::Io`] on file or encoding errors.
pub fn write_png(
    path: &Path,
    layout: &LayoutJson,
    frame: &FrameRef<'_>,
    size: u32,
) -> Result<(), EngineError> {
    let ctx = || format!("writing {}", path.display());
    let size = size.max(1);
    let colors = display_colors(frame, layout.pos.len());
    let img = rasterize(layout, &colors, size);
    let file = File::create(path).map_err(|e| EngineError::io(ctx(), e))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), size, size);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc
        .write_header()
        .map_err(|e| EngineError::io(ctx(), std::io::Error::other(e)))?;
    w.write_image_data(&img)
        .map_err(|e| EngineError::io(ctx(), std::io::Error::other(e)))?;
    w.finish()
        .map_err(|e| EngineError::io(ctx(), std::io::Error::other(e)))
}

/// Writes `devices.json`: where each device's wire bytes sit in a raw frame dump.
///
/// # Errors
/// [`EngineError::Io`].
pub fn write_device_index(path: &Path, show: &CompiledShow) -> Result<(), EngineError> {
    let devices: Vec<serde_json::Value> = show
        .output_plan
        .devices
        .iter()
        .enumerate()
        .map(|(i, d)| {
            serde_json::json!({
                "index": i,
                "controller": d.id.to_string(),
                "name": d.name,
                "protocol": format!("{:?}", d.protocol),
                "dest": d.dest.to_string(),
                "payload": [d.payload.start, d.payload.end],
                "packets": d.packets.len(),
            })
        })
        .collect();
    let doc = serde_json::json!({
        "epoch": show.epoch.0,
        "arena_bytes": show.output_plan.arena_bytes,
        "devices": devices,
    });
    let text = serde_json::to_string_pretty(&doc)
        .map_err(|e| EngineError::io("serializing devices.json", std::io::Error::other(e)))?;
    std::fs::write(path, text)
        .map_err(|e| EngineError::io(format!("writing {}", path.display()), e))
}

/// Writes the used part of an encoded arena.
///
/// # Errors
/// [`EngineError::Io`].
pub fn write_raw(path: &Path, bytes: &[u8]) -> Result<(), EngineError> {
    let ctx = || format!("writing {}", path.display());
    let mut f = BufWriter::new(File::create(path).map_err(|e| EngineError::io(ctx(), e))?);
    f.write_all(bytes).map_err(|e| EngineError::io(ctx(), e))?;
    f.flush().map_err(|e| EngineError::io(ctx(), e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_endpoints_and_monotonic() {
        assert_eq!(linear_to_srgb8(0.0), 0);
        assert_eq!(linear_to_srgb8(1.0), 255);
        assert_eq!(linear_to_srgb8(7.0), 255);
        assert_eq!(linear_to_srgb8(f32::NAN), 0);
        assert_eq!(linear_to_srgb8(-1.0), 0);
        // 18 % grey is about 46 % in sRGB.
        assert_eq!(linear_to_srgb8(0.18), 118);
        let mut prev = 0;
        for i in 0..=1000 {
            let v = linear_to_srgb8(i as f32 / 1000.0);
            assert!(v >= prev);
            prev = v;
        }
    }
}
