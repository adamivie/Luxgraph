//! `lux-recv` library: the reusable parts of the M0 virtual receiver (errata E15), so integration
//! tests (e.g. the two-track golden frame) can drive reassembly and rendering in-process.
//!
//! * [`assemble`]: [`Assembler`] maps decoded Art-Net / sACN / DDP payloads to pixels via the
//!   `layout_json` export (03 §19, `lux_stage::LayoutJson`).
//! * [`render`]: spatial PNG ([`render::write_png`]) and ANSI true-colour terminal output.
//! * [`load_layout`]: reads and schema-checks a layout file.
//!
//! **Owner:** output agent (receiver).

pub mod assemble;
pub mod render;

use std::path::Path;

pub use assemble::{AssembleError, Assembler, Filter, LayoutWarning};
use lux_model::SchemaTag;
use lux_model::schema::kinds;
use lux_stage::LayoutJson;

/// Error loading a layout file.
#[derive(Debug, thiserror::Error)]
pub enum LayoutError {
    /// I/O.
    #[error("cannot read layout: {0}")]
    Io(#[from] std::io::Error),
    /// JSON.
    #[error("invalid layout JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// Wrong schema kind or major version.
    #[error("unsupported layout schema: {0}")]
    Schema(String),
    /// `pos` does not have `pixel_count` entries.
    #[error("layout has {pos} positions for {pixels} pixels")]
    PixelCount {
        /// Positions.
        pos: usize,
        /// Declared pixels.
        pixels: u32,
    },
}

/// Reads a `layout_json` file and checks its schema tag (`luxgraph/layout@1.x`).
///
/// # Errors
/// [`LayoutError`].
pub fn load_layout(path: &Path) -> Result<LayoutJson, LayoutError> {
    let text = std::fs::read_to_string(path)?;
    parse_layout(&text)
}

/// Parses and checks a `layout_json` document.
///
/// # Errors
/// [`LayoutError`].
pub fn parse_layout(text: &str) -> Result<LayoutJson, LayoutError> {
    let layout: LayoutJson = serde_json::from_str(text)?;
    check_schema(&layout.schema)?;
    if layout.pos.len() != layout.pixel_count as usize {
        return Err(LayoutError::PixelCount {
            pos: layout.pos.len(),
            pixels: layout.pixel_count,
        });
    }
    Ok(layout)
}

fn check_schema(tag: &SchemaTag) -> Result<(), LayoutError> {
    let (kind, major) = kinds::LAYOUT;
    tag.check(kind, major)
        .map_err(|e| LayoutError::Schema(e.to_string()))
}
