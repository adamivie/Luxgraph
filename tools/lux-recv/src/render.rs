//! Terminal and PNG rendering of an assembled frame in spatial layout (front view: x right,
//! y up, z ignored).

use std::fmt::Write as _;
use std::io::{self, BufWriter};
use std::path::Path;

use lux_stage::LayoutJson;

/// Largest dot radius in PNG pixels.
const MAX_DOT_RADIUS: f32 = 16.0;
/// Margin around the stage as a fraction of the image size.
const MARGIN: f32 = 0.04;

/// Maps stage x/y to a `w × h` raster with y pointing down, preserving aspect ratio.
#[derive(Copy, Clone, Debug)]
struct Projection {
    min: [f32; 2],
    scale: f32,
    off: [f32; 2],
    h: f32,
}

impl Projection {
    fn new(layout: &LayoutJson, w: f32, h: f32, margin: f32) -> Self {
        let (mut min, mut max) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
        for p in &layout.pos {
            for a in 0..2 {
                if p[a].is_finite() {
                    min[a] = min[a].min(p[a]);
                    max[a] = max[a].max(p[a]);
                }
            }
        }
        if !min[0].is_finite() {
            // No finite positions: fall back to the declared bounds.
            min = [layout.bounds[0][0], layout.bounds[0][1]];
            max = [layout.bounds[1][0], layout.bounds[1][1]];
        }
        let ext = [(max[0] - min[0]).max(0.0), (max[1] - min[1]).max(0.0)];
        let (uw, uh) = (w * (1.0 - 2.0 * margin), h * (1.0 - 2.0 * margin));
        let scale = match (ext[0] > 0.0, ext[1] > 0.0) {
            (true, true) => (uw / ext[0]).min(uh / ext[1]),
            (true, false) => uw / ext[0],
            (false, true) => uh / ext[1],
            (false, false) => 1.0,
        };
        let off = [(w - ext[0] * scale) * 0.5, (h - ext[1] * scale) * 0.5];
        Self { min, scale, off, h }
    }

    /// Raster coordinates (continuous) of a stage point.
    fn map(&self, p: [f32; 3]) -> Option<(f32, f32)> {
        if !p[0].is_finite() || !p[1].is_finite() {
            return None;
        }
        let x = self.off[0] + (p[0] - self.min[0]) * self.scale;
        let y = self.h - (self.off[1] + (p[1] - self.min[1]) * self.scale);
        Some((x, y))
    }
}

/// Dot radius so that dots of a regular layout nearly touch: half the typical pixel spacing,
/// estimated from the occupied area (or length, for a line) and the pixel count.
fn dot_radius(layout: &LayoutJson, proj: &Projection) -> f32 {
    let n = layout.pos.len().max(1) as f32;
    let (mut min, mut max) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for p in &layout.pos {
        if let Some((x, y)) = proj.map(*p) {
            min = [min[0].min(x), min[1].min(y)];
            max = [max[0].max(x), max[1].max(y)];
        }
    }
    let (w, h) = ((max[0] - min[0]).max(0.0), (max[1] - min[1]).max(0.0));
    let spacing = if w > 1.0 && h > 1.0 {
        (w * h / n).sqrt()
    } else {
        w.max(h) / (n - 1.0).max(1.0)
    };
    (spacing * 0.45).clamp(1.0, MAX_DOT_RADIUS)
}

/// Renders the frame as an RGB8 raster of `size × size`.
#[must_use]
pub fn rasterize(layout: &LayoutJson, pixels: &[[u8; 3]], size: u32) -> Vec<u8> {
    let size = size.max(1);
    let s = size as usize;
    let mut img = vec![0u8; s * s * 3];
    let proj = Projection::new(layout, size as f32, size as f32, MARGIN);
    let r = dot_radius(layout, &proj);
    let r2 = r * r;
    for (p, c) in layout.pos.iter().zip(pixels) {
        let Some((cx, cy)) = proj.map(*p) else {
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
                    img[i..i + 3].copy_from_slice(c);
                }
            }
        }
    }
    img
}

/// Writes a `size × size` PNG plotting each pixel at its layout position (front view, x/y).
///
/// # Errors
/// File creation or PNG encoding errors.
pub fn write_png(
    path: &Path,
    layout: &LayoutJson,
    pixels: &[[u8; 3]],
    size: u32,
) -> io::Result<()> {
    let size = size.max(1);
    let img = rasterize(layout, pixels, size);
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(BufWriter::new(file), size, size);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(io::Error::other)?;
    w.write_image_data(&img).map_err(io::Error::other)?;
    w.finish().map_err(io::Error::other)
}

/// Renders the frame for an ANSI true-colour terminal, `cols` characters wide. Each character
/// cell shows two vertically stacked pixels with an upper half block (`▀`, foreground = top,
/// background = bottom). Where several layout pixels share a cell half, the brightest wins.
/// The string starts with "cursor home" so successive frames overwrite each other.
#[must_use]
pub fn render_terminal(layout: &LayoutJson, pixels: &[[u8; 3]], cols: u16) -> String {
    let cols = usize::from(cols.max(4));
    let probe = Projection::new(layout, 1.0, 1.0, 0.0);
    // Aspect of the content decides the number of half-block rows (one row = 1 unit tall).
    let (mut min, mut max) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for p in &layout.pos {
        if let Some((x, y)) = probe.map(*p) {
            min = [min[0].min(x), min[1].min(y)];
            max = [max[0].max(x), max[1].max(y)];
        }
    }
    let (w, h) = ((max[0] - min[0]).max(1e-6), (max[1] - min[1]).max(0.0));
    let half_rows = ((h / w) * cols as f32).round().clamp(2.0, 200.0) as usize;
    let half_rows = half_rows.next_multiple_of(2);
    let proj = Projection::new(layout, cols as f32, half_rows as f32, 0.0);

    let mut grid: Vec<Option<[u8; 3]>> = vec![None; cols * half_rows];
    let luma = |c: &[u8; 3]| u32::from(c[0]) * 2 + u32::from(c[1]) * 7 + u32::from(c[2]);
    for (p, c) in layout.pos.iter().zip(pixels) {
        let Some((x, y)) = proj.map(*p) else {
            continue;
        };
        let xi = (x.max(0.0) as usize).min(cols - 1);
        let yi = (y.max(0.0) as usize).min(half_rows - 1);
        let cell = &mut grid[yi * cols + xi];
        if cell.is_none_or(|old| luma(c) >= luma(&old)) {
            *cell = Some(*c);
        }
    }

    let mut out = String::with_capacity(cols * half_rows * 20);
    out.push_str("\x1b[H");
    for row in 0..half_rows / 2 {
        for x in 0..cols {
            let top = grid[(2 * row) * cols + x].unwrap_or([0; 3]);
            let bot = grid[(2 * row + 1) * cols + x].unwrap_or([0; 3]);
            // Writing into a String cannot fail.
            let _ = write!(
                out,
                "\x1b[38;2;{};{};{}m\x1b[48;2;{};{};{}m\u{2580}",
                top[0], top[1], top[2], bot[0], bot[1], bot[2]
            );
        }
        out.push_str("\x1b[0m\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use lux_model::SchemaTag;

    use super::*;

    fn layout(pos: Vec<[f32; 3]>) -> LayoutJson {
        LayoutJson {
            schema: SchemaTag::new("luxgraph/layout", 1, 0, 0),
            pixel_count: pos.len() as u32,
            bounds: [[0.0; 3], [1.0; 3]],
            emitters: vec![],
            pos,
            wire_index: vec![],
            wires: vec![],
        }
    }

    #[test]
    fn raster_places_corners_with_y_up() {
        let l = layout(vec![[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]]);
        let img = rasterize(&l, &[[255, 0, 0], [0, 0, 255]], 100);
        let px = |x: usize, y: usize| &img[(y * 100 + x) * 3..(y * 100 + x) * 3 + 3];
        // (0,0) bottom-left; (1,1) top-right, inside the 4 % margin.
        assert_eq!(px(5, 95), &[255, 0, 0]);
        assert_eq!(px(95, 4), &[0, 0, 255]);
        assert_eq!(px(50, 50), &[0, 0, 0]);
    }

    #[test]
    fn degenerate_layouts_do_not_panic() {
        for pos in [
            vec![],
            vec![[0.5, 0.5, 0.0]],
            vec![[f32::NAN, 0.0, 0.0], [1.0, 2.0, 3.0]],
            vec![[0.0, 0.0, 0.0], [0.0, 0.0, 0.0]],
        ] {
            let n = pos.len();
            let l = layout(pos);
            let px = vec![[9u8; 3]; n];
            assert_eq!(rasterize(&l, &px, 16).len(), 16 * 16 * 3);
            let _ = render_terminal(&l, &px, 10);
        }
    }

    #[test]
    fn terminal_line() {
        let l = layout((0..8).map(|i| [i as f32, 0.0, 0.0]).collect());
        let px: Vec<[u8; 3]> = (0..8).map(|i| [i * 30, 0, 0]).collect();
        let s = render_terminal(&l, &px, 8);
        assert!(s.starts_with("\x1b[H"));
        assert_eq!(s.matches('\u{2580}').count(), 8);
        assert!(s.contains("38;2;210;0;0") || s.contains("48;2;210;0;0"));
    }

    #[test]
    fn png_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lux-recv-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f.png");
        let l = layout(vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
        write_png(&path, &l, &[[1, 2, 3], [4, 5, 6]], 32).unwrap();
        let dec = png::Decoder::new(BufReader::new(std::fs::File::open(&path).unwrap()));
        let reader = dec.read_info().unwrap();
        assert_eq!(reader.info().width, 32);
        assert_eq!(reader.info().height, 32);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    use std::io::BufReader;
}
